use super::*;
use crate::{bundle, evidence};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    study_id: String,
    design: Design,
    search_sha: String,
    confirmation_sha: Option<String>,
    choice: Value,
    decision: Value,
}
fn child(db: &Store, key: &str, dir: &Path) -> Result<String> {
    let receipt = bundle::export(db, key, dir)?;
    Ok(receipt["export_sha"]
        .as_str()
        .context("missing export digest")?
        .into())
}
pub fn export(db: &Store, key: &str, dir: &Path) -> Result<Value> {
    let row = Snapshot::load(db, key)?.row;
    let decision = row.decision.context("study incomplete")?;
    std::fs::create_dir(dir).context("choose a new study export directory")?;
    let manifest = Manifest {
        schema: "study.export/1".into(),
        study_id: row.id,
        design: row.design,
        search_sha: child(db, &row.search, &dir.join("search"))?,
        confirmation_sha: row
            .confirmation
            .map(|id| child(db, &id, &dir.join("confirmation")))
            .transpose()?,
        choice: row.choice.context("missing choice")?,
        decision,
    };
    let seal = evidence::save(&dir.join("study.json"), &manifest)?;
    check(dir, Some(&seal))
}
pub fn check(dir: &Path, expected: Option<&str>) -> Result<Value> {
    ensure!(
        std::fs::symlink_metadata(dir)?.is_dir(),
        "invalid study directory"
    );
    let data = evidence::bytes(&dir.join("study.json"))?;
    let seal = hash(&data);
    ensure!(expected.is_none_or(|s| s == seal), "study seal mismatch");
    let m: Manifest = serde_json::from_slice(&data)?;
    ensure!(
        m.schema == "study.export/1" && valid_id(&m.study_id),
        "invalid study manifest"
    );
    let search = bundle::read_record(&dir.join("search"), Some(&m.search_sha))?.0;
    let confirmation = m
        .confirmation_sha
        .map(|sha| bundle::read_record(&dir.join("confirmation"), Some(&sha)).map(|x| x.0))
        .transpose()?;
    let row = StudyRow {
        id: m.study_id,
        design: m.design,
        search: search.experiment.id.clone(),
        confirmation: confirmation.as_ref().map(|c| c.experiment.id.clone()),
        choice: Some(m.choice),
        decision: Some(m.decision),
    };
    let snapshot = Snapshot {
        row,
        search,
        confirmation,
    };
    snapshot.validate()?;
    Ok(json!({"integrity":"verified","study_sha":seal,"summary":snapshot.summary()?}))
}
