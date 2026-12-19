//! Bounded adapter capture. One ordered list represents the nonempty text
//! deltas for one request. A delta can contain any number of model tokens.
use super::Observation;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capture {
    schema: String,
    clock: String,
    resolution_ns: u64,
    models_sha: String,
    timing_sha: String,
    start_ns: String,
    sent_ns: String,
    chunks: Vec<Chunk>,
    end_ns: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefill: Option<Phase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<Phase>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    at_ns: String,
    bytes: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Phase {
    tokens: u32,
    duration_ns: String,
    resolution_ns: u64,
}

fn ns(value: &str) -> Result<u64> {
    let n: u64 = value.parse()?;
    ensure!(n.to_string() == value, "noncanonical time");
    Ok(n)
}

impl Capture {
    pub(super) fn verify(&self, obs: &Observation, text: &str) -> Result<()> {
        let start = ns(&self.start_ns)?;
        let end = ns(&self.end_ns)?;
        let mut prior = ns(&self.sent_ns)?;
        ensure!(
            self.schema == "chat.stream/1"
                && wire::id(&self.clock)
                && (1..=1_000_000_000).contains(&self.resolution_ns)
                && crate::catalog::sha(&self.models_sha)
                && crate::catalog::sha(&self.timing_sha)
                && start <= prior
                && prior <= end
                && (end - start) / 1000 == obs.elapsed_us
                && self.chunks.len() <= 4096,
            "invalid request timing"
        );
        let mut len = 0usize;
        for chunk in &self.chunks {
            let at = ns(&chunk.at_ns)?;
            let bytes = chunk.bytes as usize;
            ensure!(
                (prior..=end).contains(&at)
                    && bytes > 0
                    && bytes <= text.len() - len
                    && text.is_char_boundary(len + bytes),
                "invalid stream boundary"
            );
            prior = at;
            len += bytes;
        }
        ensure!(len == text.len(), "incomplete stream");
        for (phase, total) in [
            (&self.prefill, obs.prompt_tokens),
            (&self.generation, obs.completion_tokens),
        ] {
            if let Some(p) = phase {
                let duration = ns(&p.duration_ns)?;
                ensure!(
                    (1..=total).contains(&p.tokens)
                        && (1..=1_000_000_000).contains(&p.resolution_ns)
                        && duration > 0
                        && duration.is_multiple_of(p.resolution_ns)
                        && duration <= (end - start).saturating_add(p.resolution_ns),
                    "invalid reported phase"
                );
            }
        }
        Ok(())
    }
}
