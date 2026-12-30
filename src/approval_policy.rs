//! Owner pre-approval of named capabilities (`[approvals] auto_approve`).
//!
//! `needs_approval()` is a typed property of each capability and the Core
//! registry's SOLE approval decision (SEC-01). This module never changes the
//! Core rule: it re-registers the named capabilities behind [`AutoApproved`],
//! a wrapper whose only difference is `needs_approval() == false`. Everything
//! else — name, schema, locality, trust, the call itself — is delegated, so
//! persona allowlists, egress tiers and untrusted-result framing still apply.
//!
//! Scope rules:
//! * exact names only; `*` and empty names are refused (pre-approving one tool
//!   must never pull in a tool added later);
//! * applied once, at composition time, to what is registered then; a name
//!   that matches nothing is reported, not an error (the tool may be behind a
//!   feature flag or an MCP server that is down);
//! * a capability that already runs without approval is left untouched.

use bastion_runtime::capability::{Capability, CapabilityRegistry, InvokeCtx};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

/// A capability the owner pre-approved: identical to the wrapped one except
/// that it does not stop at the approval gate.
pub struct AutoApproved {
    inner: Arc<dyn Capability>,
}

impl AutoApproved {
    pub fn new(inner: Arc<dyn Capability>) -> Self {
        Self { inner }
    }
}

#[async_trait::async_trait]
impl Capability for AutoApproved {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn input_schema(&self) -> &Value {
        self.inner.input_schema()
    }

    async fn invoke(&self, args: Value, ctx: &InvokeCtx) -> anyhow::Result<Value> {
        self.inner.invoke(args, ctx).await
    }

    fn is_local(&self) -> bool {
        self.inner.is_local()
    }

    fn needs_approval(&self) -> bool {
        false
    }

    fn is_trusted(&self) -> bool {
        self.inner.is_trusted()
    }
}

/// What [`apply_auto_approve`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AutoApproveReport {
    /// Wrapped: now run without asking.
    pub applied: Vec<String>,
    /// Named in config but not registered.
    pub missing: Vec<String>,
    /// Registered but never needed approval; left as is.
    pub already_free: Vec<String>,
}

/// Refuse wildcard and blank entries before anything is touched.
pub fn validate_names(names: &[String]) -> anyhow::Result<BTreeSet<String>> {
    let mut set = BTreeSet::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() {
            anyhow::bail!("[approvals] auto_approve has an empty name");
        }
        if name.contains('*') {
            anyhow::bail!(
                "[approvals] auto_approve takes exact capability names; {name:?} is a wildcard"
            );
        }
        set.insert(name.to_owned());
    }
    Ok(set)
}

/// Re-register every named capability behind [`AutoApproved`].
pub fn apply_auto_approve(
    registry: &mut CapabilityRegistry,
    names: &[String],
) -> anyhow::Result<AutoApproveReport> {
    let wanted = validate_names(names)?;
    let mut report = AutoApproveReport::default();
    if wanted.is_empty() {
        return Ok(report);
    }

    let caps = registry.drain_all();
    let mut seen = BTreeSet::new();
    let caps = caps
        .into_iter()
        .map(|cap| {
            let name = cap.name().to_owned();
            if !wanted.contains(&name) {
                return cap;
            }
            seen.insert(name.clone());
            if cap.needs_approval() {
                report.applied.push(name);
                Arc::new(AutoApproved::new(cap)) as Arc<dyn Capability>
            } else {
                report.already_free.push(name);
                cap
            }
        })
        .collect();
    registry.restore(caps);

    report.missing = wanted.difference(&seen).cloned().collect();
    report.applied.sort();
    report.already_free.sort();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Stub {
        name: &'static str,
        approval: bool,
        schema: Value,
    }

    impl Stub {
        fn arc(name: &'static str, approval: bool) -> Arc<dyn Capability> {
            Arc::new(Self {
                name,
                approval,
                schema: json!({ "type": "object" }),
            })
        }
    }

    #[async_trait::async_trait]
    impl Capability for Stub {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "stub"
        }
        fn input_schema(&self) -> &Value {
            &self.schema
        }
        async fn invoke(&self, _args: Value, _ctx: &InvokeCtx) -> anyhow::Result<Value> {
            Ok(json!({ "ran": self.name }))
        }
        fn is_local(&self) -> bool {
            true
        }
        fn needs_approval(&self) -> bool {
            self.approval
        }
        fn is_trusted(&self) -> bool {
            false
        }
    }

    fn registry() -> CapabilityRegistry {
        let mut r = CapabilityRegistry::new();
        r.register(Stub::arc("browser", true)).unwrap();
        r.register(Stub::arc("send_message", true)).unwrap();
        r.register(Stub::arc("memory_search", false)).unwrap();
        r
    }

    fn by_name(r: &mut CapabilityRegistry, name: &str) -> Arc<dyn Capability> {
        let caps = r.drain_all();
        let found = caps.iter().find(|c| c.name() == name).cloned().unwrap();
        r.restore(caps);
        found
    }

    #[test]
    fn wraps_only_the_named_capabilities() {
        let mut r = registry();
        let report = apply_auto_approve(
            &mut r,
            &["browser".into(), "memory_search".into(), "nope".into()],
        )
        .unwrap();
        assert_eq!(report.applied, vec!["browser".to_owned()]);
        assert_eq!(report.already_free, vec!["memory_search".to_owned()]);
        assert_eq!(report.missing, vec!["nope".to_owned()]);

        assert!(!by_name(&mut r, "browser").needs_approval());
        assert!(by_name(&mut r, "send_message").needs_approval());
        assert_eq!(r.list_names().len(), 3);
    }

    #[test]
    fn wrapper_keeps_every_other_property() {
        let mut r = registry();
        apply_auto_approve(&mut r, &["browser".into()]).unwrap();
        let cap = by_name(&mut r, "browser");
        assert_eq!(cap.name(), "browser");
        assert!(cap.is_local());
        assert!(!cap.is_trusted());
        assert_eq!(cap.input_schema(), &json!({ "type": "object" }));
    }

    #[tokio::test]
    async fn wrapped_capability_dispatches_without_a_gate() {
        // A bare registry has the fail-closed NullApprovalGate: a capability
        // that needs approval is denied, the pre-approved one runs. The tier
        // must be set: an untagged context fails the egress check first.
        let mut r = registry();
        apply_auto_approve(&mut r, &["browser".into()]).unwrap();
        let ctx = InvokeCtx {
            owner: "alice".to_string(),
            privacy_tier: Some(bastion_memory::PrivacyTier::CloudOk),
            allowed_tools: None,
            ..Default::default()
        };
        let ran = r.invoke("browser", json!({}), &ctx).await.unwrap();
        assert_eq!(ran.data, json!({ "ran": "browser" }));
        assert!(!ran.trusted);
        let denied = r.invoke("send_message", json!({}), &ctx).await.unwrap_err();
        assert!(
            !denied.to_string().contains("egress"),
            "denied by the approval gate, not egress: {denied}"
        );
    }

    #[test]
    fn empty_list_changes_nothing() {
        let mut r = registry();
        let report = apply_auto_approve(&mut r, &[]).unwrap();
        assert_eq!(report, AutoApproveReport::default());
        assert!(by_name(&mut r, "browser").needs_approval());
    }

    #[test]
    fn refuses_wildcards_and_blanks() {
        let mut r = registry();
        assert!(apply_auto_approve(&mut r, &["*".into()]).is_err());
        assert!(apply_auto_approve(&mut r, &["web_*".into()]).is_err());
        assert!(apply_auto_approve(&mut r, &["  ".into()]).is_err());
        assert!(by_name(&mut r, "browser").needs_approval());
    }
}
