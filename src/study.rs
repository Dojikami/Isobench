//! A prospective study reuses the normal experiment lifecycle twice.
//! The optimizer receives only the search record. Confirmation inputs are
//! materialized after a deterministic, durable choice.
mod measure;
mod portable;

use crate::{
    controller::{self, Record},
    storage::{Store, StudyRow, id},
    supervisor,
};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use contracts::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    MaximizeAccuracy,
    MinimizeCalls,
    MinimizeTokens,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Design {
    schema: String,
    goal: Goal,
    pub plan: Plan,
}

struct Policy<'a> {
    goal: Goal,
    limits: &'a Criteria,
}
impl Design {
    fn policy(&self) -> Policy<'_> {
        Policy {
            goal: self.goal,
            limits: self.plan.criteria.as_ref().expect("validated criteria"),
        }
    }
    pub fn validate(&self, external: bool) -> Result<Budget> {
        ensure!(
            self.schema == "study/1" && self.plan.schema == "experiment/1",
            "invalid study schema"
        );
        let mut b = self.plan.validate(external)?;
        ensure!(
            self.plan.criteria.is_some() && self.plan.variants.len() >= 2,
            "studies require frozen criteria, a baseline and a challenger"
        );
        ensure!(
            external || self.goal != Goal::MinimizeTokens,
            "token optimization needs reported usage"
        );
        // Inputs split across phases, so the full matrix bounds calls and
        // tokens. Confirmation also allocates two fresh runs per repetition.
        b.runs += 2 * self.plan.repetitions;
        ensure!(b.runs <= 32, "study exceeds combined run limit");
        let mut texts = std::collections::HashSet::new();
        for text in self
            .plan
            .tasks
            .iter()
            .map(|t| &t.text)
            .chain(self.plan.examples.iter().map(|e| &e.text))
        {
            let normalized = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            ensure!(texts.insert(normalized), "overlapping study material");
        }
        Ok(b)
    }
    pub fn search(&self) -> Plan {
        let mut p = self.plan.clone();
        p.tasks.retain(|t| t.split == Split::Search);
        p.criteria = None;
        p
    }
    fn confirmation(&self, index: usize) -> Plan {
        let mut p = self.plan.clone();
        p.schema = "confirmation/1".into();
        p.tasks.retain(|t| t.split == Split::Validation);
        // Reverse order for confirmation to avoid always measuring the baseline first.
        p.variants = vec![p.variants[index].clone(), p.variants[0].clone()];
        p
    }
}

// Both live readback and portable verification use the same reduction. The
// database additionally checks ownership of the reserved validation cases.
struct Snapshot {
    row: StudyRow,
    search: Record,
    confirmation: Option<Record>,
}
impl Snapshot {
    fn load(db: &Store, key: &str) -> Result<Self> {
        let row = db.study(key)?;
        let search = controller::verify(db, &row.search)?;
        let confirmation = row
            .confirmation
            .as_deref()
            .map(|k| controller::verify(db, k))
            .transpose()?;
        let s = Self {
            row,
            search,
            confirmation,
        };
        s.validate()?;
        Ok(s)
    }
    fn validate(&self) -> Result<()> {
        let row = &self.row;
        let e = &self.search.experiment;
        row.design.validate(e.external)?;
        ensure!(
            self.search.plan == row.design.search() && e.id == row.search && e.parent.is_none(),
            "search plan drift"
        );
        if let Some(choice) = &row.choice {
            ensure!(e.state != "active", "premature selection");
            let (recomputed, index) = measure::choose(&row.design.policy(), &self.search);
            ensure!(*choice == recomputed, "selection drift");
            match (index, &self.confirmation) {
                (Some(i), Some(c)) => {
                    let x = &c.experiment;
                    ensure!(
                        row.confirmation.as_ref() == Some(&x.id)
                            && x.parent.as_ref() == Some(&e.id)
                            && x.backend == e.backend
                            && x.external == e.external
                            && x.id != e.id
                            && c.plan == row.design.confirmation(i),
                        "confirmation drift"
                    );
                }
                (None, None) => {}
                _ => anyhow::bail!("confirmation missing or unauthorized"),
            }
            if let Some(d) = &row.decision {
                ensure!(
                    self.confirmation
                        .as_ref()
                        .is_none_or(|c| c.experiment.state != "active"),
                    "premature decision"
                );
                ensure!(
                    d == &measure::decision(
                        &row.design.policy(),
                        &self.search,
                        choice,
                        self.confirmation.as_ref()
                    ),
                    "decision drift"
                );
            }
        } else {
            ensure!(
                self.confirmation.is_none() && row.decision.is_none(),
                "missing selection"
            );
        }
        Ok(())
    }
    fn summary(&self) -> Result<Value> {
        let r = &self.row;
        let phase = if r.decision.is_some() {
            "concluded"
        } else if r.choice.is_none() {
            "search"
        } else {
            "confirmation"
        };
        let current = self.confirmation.as_ref().unwrap_or(&self.search);
        Ok(json!({
            "study_id":r.id,"command_id":self.search.experiment.command_id,
            "phase":phase,"design_sha":digest(&r.design)?,"goal":r.design.goal,
            "search_id":r.search,"confirmation_id":r.confirmation,
            "settled_operations":current.receipts.iter().map(Vec::len).sum::<usize>(),
            "choice":r.choice,"decision":r.decision
        }))
    }
}

fn advance(
    db: &mut Store,
    key: &str,
    profile: Option<&Path>,
    search_only: bool,
    cancel: bool,
) -> Result<Value> {
    let mut s = Snapshot::load(db, key)?;
    if s.row.decision.is_some() {
        return s.summary();
    }
    if !cancel {
        ensure!(
            supervisor::identity(profile)? == s.search.experiment.backend,
            "backend drift"
        );
    }
    if s.row.choice.is_none() {
        if s.search.experiment.state == "active" {
            if cancel {
                db.close(&s.row.search, true)?;
            } else {
                controller::drive(db, &s.row.search, profile, None)
                    .with_context(|| format!("search interrupted; use study resume {key}"))?;
            }
            s = Snapshot::load(db, key)?;
            if s.search.experiment.state == "active" {
                return s.summary();
            }
        }
        let (choice, index) = measure::choose(&s.row.design.policy(), &s.search);
        let plan = index.map(|i| s.row.design.confirmation(i));
        db.freeze(&s.row, &choice, plan.as_ref())?;
        s = Snapshot::load(db, key)?;
    }
    if let Some(c) = &s.confirmation {
        if search_only {
            return s.summary();
        }
        if c.experiment.state == "active" {
            if cancel {
                db.close(&c.experiment.id, true)?;
            } else {
                controller::drive(db, &c.experiment.id, profile, None)
                    .with_context(|| format!("confirmation interrupted; use study resume {key}"))?;
            }
            s = Snapshot::load(db, key)?;
            if s.confirmation
                .as_ref()
                .is_some_and(|c| c.experiment.state == "active")
            {
                return s.summary();
            }
        }
    }
    let choice = s.row.choice.as_ref().context("unfrozen selection")?;
    let decision = measure::decision(
        &s.row.design.policy(),
        &s.search,
        choice,
        s.confirmation.as_ref(),
    );
    db.finish_study(key, &decision)?;
    Snapshot::load(db, key)?.summary()
}

#[derive(Subcommand)]
pub enum Command {
    /// Preview the study and conservative full-matrix budget without creating state.
    Plan { file: PathBuf },
    /// Reserve fresh cases, search, freeze one candidate and confirm it.
    Run {
        file: PathBuf,
        #[arg(long)]
        command_id: Option<String>,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        expect_backend: Option<String>,
        #[arg(long)]
        search_only: bool,
    },
    /// Reconcile and continue a study under its frozen backend.
    Resume {
        id: String,
        /// Stop at the frozen choice, including after an interrupted search.
        #[arg(long)]
        search_only: bool,
    },
    /// Cancel undispatched work while preserving all attempts and reservations.
    Cancel { id: String },
    /// List study IDs, command IDs and decision times.
    List,
    /// Inspect progress and frozen selection and decision records.
    Show { id: String },
    /// Recompute a completed study from both sets of receipts.
    Verify { id: String },
    /// Export both phases and decisions to a new private directory.
    Export { id: String, destination: PathBuf },
    /// Recompute a study without SQLite or a running model.
    Check {
        directory: PathBuf,
        #[arg(long)]
        expect: Option<String>,
    },
}
impl Command {
    pub fn execute(self, home: &Path, profile: Option<&Path>) -> Result<Value> {
        use Command::*;
        let write = matches!(self, Run { .. } | Resume { .. } | Cancel { .. });
        match &self {
            Plan { file } => {
                let d: Design = read(File::open(file)?)?;
                return Ok(
                    json!({"design_sha":digest(&d)?,"backend":supervisor::identity(profile)?,
                    "budget_ceiling":d.validate(profile.is_some())?,"goal":d.goal,
                    "search_tasks":d.search().tasks.len(),"validation_tasks":d.plan.tasks.len()-d.search().tasks.len(),
                    "variants":d.plan.variants,"criteria":d.plan.criteria}),
                );
            }
            Check { directory, expect } => return portable::check(directory, expect.as_deref()),
            _ => {}
        }
        let mut db = Store::open(home, write)?;
        match self {
            Run {
                file,
                command_id,
                expect,
                expect_backend,
                search_only,
            } => {
                let d: Design = read(File::open(file)?)?;
                let backend = supervisor::identity(profile)?;
                if let Some(sha) = expect {
                    ensure!(digest(&d)? == sha, "study_changed");
                }
                if let Some(sha) = expect_backend {
                    ensure!(sha == backend, "backend_changed");
                }
                let cmd = command_id.unwrap_or_else(id);
                let (key, new) =
                    db.start_study(&d, &backend, profile.is_some(), &cmd, search_only)?;
                eprintln!("study {key} command {cmd}");
                if new {
                    advance(&mut db, &key, profile, search_only, false)
                } else {
                    Snapshot::load(&db, &key)?.summary()
                }
            }
            Resume { id, search_only } => advance(&mut db, &id, profile, search_only, false),
            Cancel { id } => advance(&mut db, &id, profile, false, true),
            List => db.studies(),
            Show { id } => Snapshot::load(&db, &id)?.summary(),
            Verify { id } => {
                let s = Snapshot::load(&db, &id)?;
                ensure!(s.row.decision.is_some(), "study incomplete");
                Ok(json!({"integrity":"verified","summary":s.summary()?}))
            }
            Export { id, destination } => portable::export(&db, &id, &destination),
            _ => unreachable!(),
        }
    }
}
