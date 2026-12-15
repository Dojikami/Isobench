//! Cooperative panel protocol. Each role receives a fresh two-message context.
//! Commitments check the context declared by the adapter. They are not attestation.
use super::*;

impl Variant {
    pub(super) fn controls(&self) -> Result<[Self; 2]> {
        ensure!(self.method == Method::Panel, "ablation requires a panel");
        let policy = self
            .panel
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing panel policy"))?;
        let reader = |name: &str, instruction: &str| Self {
            name: name.into(),
            model: self.model.clone(),
            method: Method::Reader,
            instruction: instruction.into(),
            max_tokens: self.max_tokens,
            panel: None,
        };
        Ok([
            reader("first_only", &self.instruction),
            reader("peer_only", &policy.peer_instruction),
        ])
    }
}

pub(super) fn check_reader(w: &Work, input: &Input, call: &Call) -> Result<()> {
    ensure!(
        call.messages_sha.as_ref()
            == Some(&context(&w.variant.instruction, &w.examples, &input.text)?),
        "standalone reader context mismatch"
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arbitration {
    Always,
    OnDisagreement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub peer_instruction: String,
    pub arbiter_instruction: String,
    pub arbitration: Arbitration,
}

impl Panel {
    pub fn agree(first: &Call, peer: &Call, examples: &[Example]) -> bool {
        first.output == peer.output
            && first.finish == "stop"
            && peer.finish == "stop"
            && examples.iter().any(|e| e.label == first.output)
    }

    pub(super) fn validate(&self) -> Result<()> {
        for instruction in [&self.peer_instruction, &self.arbiter_instruction] {
            ensure!(
                nonempty(instruction) && instruction.len() <= 2048,
                "invalid panel instruction"
            );
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: &'a str,
}

fn context(instruction: &str, examples: &[Example], text: &str) -> Result<String> {
    let system = format!(
        "{instruction}\nExamples\n{}",
        serde_json::to_string(examples)?
    );
    digest(&[
        Message {
            role: "system",
            content: &system,
        },
        Message {
            role: "user",
            content: text,
        },
    ])
}

pub(super) fn check(w: &Work, input: &Input, group: &[Call]) -> Result<()> {
    let p = w
        .variant
        .panel
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing panel policy"))?;
    ensure!((2..=3).contains(&group.len()), "invalid panel size");
    let (first, peer) = (&group[0], &group[1]);
    let agree = Panel::agree(first, peer, &w.examples);
    let required = p.arbitration == Arbitration::Always || !agree;
    ensure!(
        required == (group.len() == 3),
        "incorrect arbitration branch"
    );
    let verify = |call: &Call, role: &str, instruction: &str, user: &str| -> Result<()> {
        ensure!(call.role == role, "incorrect panel role");
        ensure!(
            call.messages_sha.as_ref() == Some(&context(instruction, &w.examples, user)?),
            "panel context mismatch"
        );
        Ok(())
    };
    verify(first, "predict", &w.variant.instruction, &input.text)?;
    verify(peer, "peer", &p.peer_instruction, &input.text)?;
    if required {
        let user = serde_json::to_string(&[&input.text, &first.output, &peer.output])?;
        verify(&group[2], "arbitrate", &p.arbiter_instruction, &user)?;
    }
    Ok(())
}
