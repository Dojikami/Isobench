//! Evidence of controller authorization. Neither type is an activation,
//! reservation, bearer credential or permission to forward a service request.
use crate::{
    Request,
    commands::{ActivityId, OperationId, RunId},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub schema: String,
    pub action: String,
    pub destination: String,
    pub run: RunId,
    pub activity: ActivityId,
    pub operation: OperationId,
    pub parameters_sha: String,
    pub expires: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub schema: String,
    pub installation: String,
    pub generation: String,
    pub caller: String,
    pub actor: String,
    pub authorization: String,
    pub target: String,
    pub activity: Option<ActivityId>,
    pub assignment: Option<crate::commands::AssignmentId>,
    pub request_sha: String,
    pub module_sha: String,
    pub issued: i64,
    pub expires: i64,
}
impl Exchange {
    /// The parent supplies the expected digest separately on the private
    /// process invocation. The guest never sees either binding.
    pub fn receive(
        bytes: &[u8],
        expected: Option<&str>,
        module: &[u8],
        request: &[u8],
        now: i64,
    ) -> Result<()> {
        ensure!(
            bytes.len() <= 4096 && expected == Some(crate::hash(bytes).as_str()),
            "exchange binding mismatch"
        );
        let scope: Self = crate::decode(bytes)?;
        scope.verify(module, &crate::decode(request)?, now)
    }
    pub fn verify(&self, module: &[u8], req: &Request, now: i64) -> Result<()> {
        let hex = |value: &str, n: usize| {
            value.len() == n
                && value
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        ensure!(
            self.schema == "local.exchange/1"
                && self.generation == "1"
                && hex(&self.installation, 32)
                && hex(&self.caller, 64)
                && crate::id(&self.actor)
                && hex(&self.authorization, 64)
                && hex(&self.target, 32)
                && self.activity.is_some() == self.assignment.is_some()
                && (self.assignment.is_some() || self.target == req.binding.run)
                && hex(&req.binding.operation, 32)
                && hex(&req.binding.run, 32)
                && matches!(
                    req.binding.role,
                    crate::Role::Executor | crate::Role::Assessor | crate::Role::Checker
                )
                && req.binding.request_sha == crate::digest(&req.body)?
                && self.issued > 0
                && self.issued <= now
                && now < self.expires
                && self.expires - self.issued <= 30
                && self.request_sha == crate::digest(req)?
                && self.module_sha == crate::hash(module),
            "invalid or stale exchange"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, Role, digest, hash};
    use serde_json::{json, to_vec};

    #[test]
    fn local_exchange_binds_both_ends_content_and_time() {
        let body = json!({"value":1});
        let mut request = Request {
            binding: Binding {
                schema: "method/1".into(),
                method: "fixture".into(),
                role: Role::Executor,
                run: "a".repeat(32),
                operation: "b".repeat(32),
                request_sha: digest(&body).unwrap(),
            },
            body,
        };
        let scope = Exchange {
            schema: "local.exchange/1".into(),
            installation: "e".repeat(32),
            generation: "1".into(),
            caller: "c".repeat(64),
            actor: "author".into(),
            authorization: "d".repeat(64),
            target: request.binding.run.clone(),
            activity: None,
            assignment: None,
            request_sha: digest(&request).unwrap(),
            module_sha: hash(b"code"),
            issued: 20,
            expires: 30,
        };
        let bytes = to_vec(&scope).unwrap();
        let expected = hash(&bytes);
        let accepts = |scope: &Exchange, code: &[u8], req: &Request, at| {
            Exchange::receive(
                &to_vec(scope).unwrap(),
                Some(&expected),
                code,
                &to_vec(req).unwrap(),
                at,
            )
            .is_ok()
        };
        assert!(accepts(&scope, b"code", &request, 20));
        assert!(!accepts(&scope, b"code", &request, 19));
        assert!(!accepts(&scope, b"code", &request, 30));
        assert!(!accepts(&scope, b"other", &request, 21));
        for field in [
            "generation",
            "installation",
            "caller",
            "actor",
            "target",
            "authorization",
        ] {
            let mut changed = serde_json::to_value(&scope).unwrap();
            changed[field] = "substitution".into();
            assert!(!accepts(
                &serde_json::from_value(changed).unwrap(),
                b"code",
                &request,
                21
            ));
        }
        request.binding.operation = "f".repeat(32);
        assert!(!accepts(&scope, b"code", &request, 21));
    }
}
