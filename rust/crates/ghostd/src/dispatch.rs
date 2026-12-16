//! The daemon core: tool dispatch over the guard, the
//! approval channel, the autonomy switch, the audit log,
//! and the adapters. Synchronous and transport-free — the
//! rmcp handler and the A2A engine are shells over this.
//!
//! Every tool call follows the same path (SPEC.md §4–§6):
//! validate arguments against the taxonomy schema → build
//! the guard request (actions) → resolve any presented
//! approval → read the switch fresh → `decide()` → audit
//! the outcome → execute through the adapter on a permit.
//! Execution failures are `isError` outcomes; protocol
//! failures (unknown tool, schema-invalid arguments) are
//! refusals with JSON-RPC codes (SPEC.md §4.1).

use std::collections::HashSet;

use ghost_api::{Adapter, AdapterError, Params, TOOLS, ToolDescriptor, tool_named};
use ghost_audit::{AuditKind, AuditLog};
use ghost_guard::{
    ActionId, ActionRequest, Decision, PermitBasis, RefusalReason, SwitchState, ToolClass,
};
use serde_json::{Value, json};

use crate::adapters::{Adapters, declared_caps};
use crate::approval::ApprovalStore;
use crate::jsonx::{action_digest, canonical_json, take_approval_digest};
use crate::switch::read_switch;
use crate::{DaemonConfig, action_class_name, service_from_name, service_name};

/// JSON-RPC invalid-params code (protocol refusal).
pub const INVALID_PARAMS: i32 = -32602;
/// JSON-RPC internal-error code (protocol refusal).
pub const INTERNAL_ERROR: i32 = -32603;

/// Maximum characters in an audit actor string.
const ACTOR_CHARS_MAX: usize = 64;
/// Default audit-read page size.
const AUDIT_LIMIT_DEFAULT: usize = 50;

/// Whether an autonomy window may ever permit this tool
/// in v1 (SPEC.md §7). Two tools are approval-only: queue
/// delete, and — by the same reasoning, extended at stage
/// 3 and recorded in SPEC §7 — dovecot expunge. Both
/// destroy content irreversibly (queued mail, stored
/// mail); an operator approval still permits either.
fn autonomy_eligible(tool_name: &str) -> bool {
    !matches!(
        tool_name,
        "ghost_mail_queue_delete" | "ghost_dovecot_expunge"
    )
}

/// The outcome of one dispatched tool call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CallOutcome {
    /// The call executed (or was guard-refused): an MCP
    /// tool result. `is_error` mirrors the payload's
    /// `status` field.
    Result {
        /// JSON payload text.
        payload: String,
        /// Whether the result is an error result.
        is_error: bool,
    },
    /// A protocol-level refusal: the call never executed.
    Refusal {
        /// JSON-RPC error code.
        code: i32,
        /// Refusal message.
        message: String,
    },
}

/// Where a tool's work runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Route {
    /// Through the adapter for the named service.
    Adapter(ghost_guard::ServiceId, &'static str),
    /// The daemon's own audit read.
    AuditRead,
    /// The daemon's own autonomy status.
    AutonomyStatus,
}

/// The route table: taxonomy tool → adapter operation.
/// The startup self-check proves this table, the taxonomy,
/// and the adapters' declared capabilities agree.
fn route(tool: &ToolDescriptor) -> Option<Route> {
    use ghost_guard::ServiceId as S;
    Some(match tool.name {
        "ghost_status" => Route::Adapter(S::Host, "status"),
        "ghost_service_status" => Route::Adapter(S::Host, "service_status"),
        "ghost_service_config" => Route::Adapter(S::Host, "config"),
        "ghost_mail_queue" => Route::Adapter(S::Postfix, "mail_queue"),
        "ghost_dovecot_who" => Route::Adapter(S::Dovecot, "dovecot_who"),
        "ghost_dovecot_quota" => Route::Adapter(S::Dovecot, "dovecot_quota"),
        "ghost_dovecot_stats" => Route::Adapter(S::Dovecot, "dovecot_stats"),
        "ghost_dovecot_kick" => Route::Adapter(S::Dovecot, "dovecot_kick"),
        "ghost_dovecot_expunge" => Route::Adapter(S::Dovecot, "dovecot_expunge"),
        "ghost_dovecot_index" => Route::Adapter(S::Dovecot, "dovecot_index"),
        "ghost_dovecot_quota_recalc" => Route::Adapter(S::Dovecot, "dovecot_quota_recalc"),
        "ghost_rspamd_stat" => Route::Adapter(S::Rspamd, "rspamd_stat"),
        "ghost_cert_status" => Route::Adapter(S::Host, "cert_status"),
        "ghost_audit_read" => Route::AuditRead,
        "ghost_autonomy_status" => Route::AutonomyStatus,
        "ghost_service_restart" => Route::Adapter(S::Host, "service_restart"),
        "ghost_service_reload" => Route::Adapter(S::Host, "service_reload"),
        "ghost_mail_queue_flush" => Route::Adapter(S::Postfix, "mail_queue_flush"),
        "ghost_mail_queue_delete" => Route::Adapter(S::Postfix, "mail_queue_delete"),
        "ghost_rspamd_learn" => Route::Adapter(S::Rspamd, "rspamd_learn"),
        "ghost_dkim_keygen" => Route::Adapter(S::Rspamd, "dkim_keygen"),
        _ => return None,
    })
}

/// Proves the taxonomy, the route table, and the adapters'
/// declared capabilities agree (SPEC.md §11). Pure over the
/// static tables.
///
/// # Errors
/// Returns the first disagreement found.
pub fn startup_self_check() -> Result<(), String> {
    for tool in TOOLS {
        let route = route(tool).ok_or_else(|| format!("no route for tool {}", tool.name))?;
        match (tool.class, route) {
            (ToolClass::Observe, Route::Adapter(service, op)) => {
                if !declared_caps(service).has_observe(op) {
                    return Err(format!(
                        "tool {} routes to undeclared observe op {op} on {}",
                        tool.name,
                        service_name(service)
                    ));
                }
            }
            (ToolClass::Action, Route::Adapter(service, op)) => {
                let binding = tool
                    .action
                    .ok_or_else(|| format!("action tool {} has no binding", tool.name))?;
                let caps_service = if op == "service_restart" || op == "service_reload" {
                    service
                } else {
                    binding.service
                };
                match declared_caps(caps_service).action_class(op) {
                    Some(class) if class == binding.class => {}
                    _ => {
                        return Err(format!(
                            "tool {} routes to undeclared or mis-classed action op {op}",
                            tool.name
                        ));
                    }
                }
            }
            (ToolClass::Observe, Route::AuditRead | Route::AutonomyStatus) => {}
            _ => return Err(format!("tool {} has an inconsistent route", tool.name)),
        }
    }
    Ok(())
}

/// The daemon. Owns the audit log, the approval channel,
/// and the adapters; the guard is consulted fresh on every
/// action call.
pub struct Daemon {
    config: DaemonConfig,
    audit: AuditLog,
    approvals: ApprovalStore,
    adapters: Adapters,
    last_switch_fingerprint: Option<String>,
}

impl Daemon {
    /// Opens the daemon: verifies the audit chain (a broken
    /// chain refuses startup — SPEC.md §8), rebuilds the
    /// spent-approval set from it, runs the startup
    /// self-check, and appends `DaemonStart`.
    ///
    /// # Errors
    /// Returns a description of the verification,
    /// self-check, or I/O failure.
    pub fn open(config: DaemonConfig) -> Result<Self, String> {
        startup_self_check()?;
        let records =
            ghost_audit::read_verified(&config.audit_log).map_err(|e| format!("audit log: {e}"))?;
        let approvals = ApprovalStore::open(config.approval_dir.clone(), &records);
        let mut audit = AuditLog::open(&config.audit_log).map_err(|e| format!("audit log: {e}"))?;
        audit
            .append(
                crate::now_unix(),
                "ghostd",
                AuditKind::DaemonStart,
                "daemon start (stage 3 build)",
            )
            .map_err(|e| format!("audit log: {e}"))?;
        let adapters = Adapters::build(&config);
        Ok(Self {
            config,
            audit,
            approvals,
            adapters,
            last_switch_fingerprint: None,
        })
    }

    /// The audit log path (the A2A engine and `ghostctl`
    /// read the same log).
    #[must_use]
    pub fn audit_log_path(&self) -> &std::path::Path {
        &self.config.audit_log
    }

    /// The verified audit chain head and the next sequence
    /// number (for status reporting).
    #[must_use]
    pub fn audit_head(&self) -> ([u8; 32], u64) {
        (self.audit.head_hash(), self.audit.next_seq())
    }

    /// Appends an audit record. Used by the A2A engine for
    /// task transitions; tool calls audit themselves.
    ///
    /// # Errors
    /// Returns a description of the append failure.
    pub fn note(&mut self, actor: &str, kind: AuditKind, detail: &str) -> Result<(), String> {
        self.audit
            .append(crate::now_unix(), actor, kind, detail)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Dispatches one tool call. `actor` is the caller's
    /// identity (the MCP `_meta` clientInfo name, or the
    /// A2A caller); it is audit colour, never authority.
    pub fn call_tool(
        &mut self,
        name: &str,
        args: &Value,
        actor: &str,
        now_unix: u64,
    ) -> CallOutcome {
        let Some(tool) = tool_named(name) else {
            return CallOutcome::Refusal {
                code: INVALID_PARAMS,
                message: format!("unknown tool: {name}"),
            };
        };
        if let Err(message) = validate_args(tool, args) {
            return CallOutcome::Refusal {
                code: INVALID_PARAMS,
                message,
            };
        }
        let actor: String = actor.chars().take(ACTOR_CHARS_MAX).collect();
        match tool.class {
            ToolClass::Observe => self.call_observe(tool, args, &actor),
            ToolClass::Action => self.call_action(tool, args, &actor, now_unix),
        }
    }

    fn call_observe(&mut self, tool: &ToolDescriptor, args: &Value, actor: &str) -> CallOutcome {
        // The guard permits observation in every switch
        // state; the call is still routed through decide()
        // so the decision path is uniform (SPEC.md §4.3).
        let request = ActionRequest {
            service: ghost_guard::ServiceId::Host,
            class: ghost_guard::ActionClass::ServiceLifecycle,
            action: ActionId::new(tool.name).unwrap_or_else(|_| {
                ActionId::new("ghost_status").expect("static id is within bounds")
            }),
            digest: [0u8; 32],
            autonomy_eligible: false,
        };
        let _ = ghost_guard::decide(ToolClass::Observe, &request, None, &SwitchState::Off, 0);
        let result = match route(tool) {
            Some(Route::Adapter(service, op)) => {
                let target = target_adapter_service(tool, service, args);
                let adapter = self.adapters.adapter(target);
                adapter.observe(op, &params_from_args(args))
            }
            Some(Route::AuditRead) => self.audit_read(args),
            Some(Route::AutonomyStatus) => Ok(self.autonomy_status()),
            None => Err(AdapterError::Internal(format!(
                "no route for {}",
                tool.name
            ))),
        };
        let _ = self.note(actor, AuditKind::ObserveCall, tool.name);
        match result {
            Ok(payload) => CallOutcome::Result {
                payload,
                is_error: false,
            },
            Err(e) => CallOutcome::Result {
                payload: error_payload(&e),
                is_error: true,
            },
        }
    }

    fn call_action(
        &mut self,
        tool: &ToolDescriptor,
        args: &Value,
        actor: &str,
        now_unix: u64,
    ) -> CallOutcome {
        let binding = tool.action.expect("taxonomy: action tools carry a binding");
        let mut params = args.clone();
        let presented = take_approval_digest(&mut params);
        let service = adapter_service(tool, &params).unwrap_or(binding.service);
        let request = ActionRequest {
            service,
            class: binding.class,
            action: ActionId::new(tool.name).expect("taxonomy names are within bounds"),
            digest: action_digest(
                service_name(service),
                action_class_name(binding.class),
                tool.name,
                &params,
            ),
            autonomy_eligible: autonomy_eligible(tool.name),
        };
        let digest_hex = ghost_audit::to_hex(&request.digest);

        // A denied proposal cannot be re-proposed unchanged
        // within its horizon (SPEC.md §6 step 4).
        if self.approvals.denied(&request.digest, now_unix) {
            let _ = self.note(
                actor,
                AuditKind::ActionRefused,
                &format!(
                    "tool={} reason=proposal_denied digest={digest_hex}",
                    tool.name
                ),
            );
            return refused_payload("proposal_denied", &digest_hex);
        }

        // Resolve the presented approval, if any.
        let mut approval = None;
        if let Some(text) = &presented {
            let Ok(presented_digest) = ghost_audit::from_hex(text) else {
                return CallOutcome::Refusal {
                    code: INVALID_PARAMS,
                    message: "approval_digest is not a 32-byte hex digest".to_owned(),
                };
            };
            if self.approvals.is_spent(&presented_digest) {
                let _ = self.note(
                    actor,
                    AuditKind::ActionRefused,
                    &format!(
                        "tool={} reason=approval_mismatch digest={digest_hex}",
                        tool.name
                    ),
                );
                return refused_payload("approval_mismatch", &digest_hex);
            }
            match self.approvals.lookup(&presented_digest) {
                Some(Ok(found)) => approval = Some(found),
                Some(Err(message)) => {
                    let _ = self.note(
                        actor,
                        AuditKind::ActionRefused,
                        &format!(
                            "tool={} reason=approval_mismatch digest={digest_hex}",
                            tool.name
                        ),
                    );
                    return CallOutcome::Result {
                        payload: json!({
                            "status": "refused",
                            "reason": "approval_mismatch",
                            "digest": digest_hex,
                            "detail": message,
                        })
                        .to_string(),
                        is_error: true,
                    };
                }
                None => {
                    // A presented digest with no artefact is
                    // a mismatch by construction: decide()
                    // never sees an approval for it.
                    let _ = self.note(
                        actor,
                        AuditKind::ActionRefused,
                        &format!(
                            "tool={} reason=approval_mismatch digest={digest_hex}",
                            tool.name
                        ),
                    );
                    return refused_payload("approval_mismatch", &digest_hex);
                }
            }
        }

        let switch = read_switch(&self.config.switch_file, self.config.switch_owner_uid);
        self.observe_switch(&switch, actor);
        let decision = ghost_guard::decide(
            ToolClass::Action,
            &request,
            approval.as_ref(),
            &switch,
            now_unix,
        );
        match decision {
            Decision::Refuse { reason } => {
                if reason == RefusalReason::ApprovalMissing {
                    let _ = self.note(
                        actor,
                        AuditKind::ActionProposed,
                        &format!("tool={} digest={digest_hex} actor={actor}", tool.name),
                    );
                }
                let _ = self.note(
                    actor,
                    AuditKind::ActionRefused,
                    &format!(
                        "tool={} reason={} digest={digest_hex}",
                        tool.name,
                        refusal_name(reason)
                    ),
                );
                refused_payload(refusal_name(reason), &digest_hex)
            }
            Decision::Permit { basis } => {
                let _ = self.note(
                    actor,
                    AuditKind::ActionPermitted,
                    &format!(
                        "tool={} basis={} digest={digest_hex}",
                        tool.name,
                        basis_name(basis)
                    ),
                );
                if basis == PermitBasis::OperatorApproval {
                    self.approvals.mark_spent(&request.digest);
                    let _ = self.note(
                        actor,
                        AuditKind::ApprovalSpent,
                        &format!("tool={} digest={digest_hex}", tool.name),
                    );
                }
                self.execute_action(tool, &params, actor, &digest_hex)
            }
        }
    }

    fn execute_action(
        &mut self,
        tool: &ToolDescriptor,
        params: &Value,
        actor: &str,
        digest_hex: &str,
    ) -> CallOutcome {
        let Some(Route::Adapter(service, op)) = route(tool) else {
            return CallOutcome::Result {
                payload: json!({"status": "error", "error": {
                    "class": "internal",
                    "message": format!("no adapter route for {}", tool.name),
                }})
                .to_string(),
                is_error: true,
            };
        };
        let target = target_adapter_service(tool, service, params);
        let adapter = self.adapters.adapter(target);
        match adapter.execute(op, &params_from_args(params)) {
            Ok(payload) => {
                let _ = self.note(
                    actor,
                    AuditKind::ActionExecuted,
                    &format!("tool={} digest={digest_hex}", tool.name),
                );
                CallOutcome::Result {
                    payload: json!({"status": "ok", "tool": tool.name, "result": parse_payload(&payload)})
                        .to_string(),
                    is_error: false,
                }
            }
            Err(e) => {
                let _ = self.note(
                    actor,
                    AuditKind::ActionFailed,
                    &format!("tool={} error={} digest={digest_hex}", tool.name, e.class()),
                );
                CallOutcome::Result {
                    payload: error_payload(&e),
                    is_error: true,
                }
            }
        }
    }

    fn audit_read(&self, args: &Value) -> Result<String, AdapterError> {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(AUDIT_LIMIT_DEFAULT, |n| n as usize);
        let records = ghost_audit::read_verified(&self.config.audit_log)
            .map_err(|e| AdapterError::Internal(format!("audit chain verification failed: {e}")))?;
        let total = records.len();
        let tail: Vec<Value> = records
            .into_iter()
            .rev()
            .take(limit)
            .map(|r| {
                json!({
                    "seq": r.seq,
                    "ts_unix": r.ts_unix,
                    "actor": r.actor,
                    "kind": r.kind.name(),
                    "detail": r.detail,
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Ok(json!({"total": total, "returned": tail.len(), "records": tail}).to_string())
    }

    fn autonomy_status(&self) -> String {
        match read_switch(&self.config.switch_file, self.config.switch_owner_uid) {
            SwitchState::Off => json!({"state": "off"}).to_string(),
            SwitchState::On(window) => json!({
                "state": "on",
                "generation": window.generation(),
                "not_before": window.not_before_unix(),
                "expires": window.expires_unix(),
            })
            .to_string(),
            SwitchState::Unverifiable => json!({"state": "unverifiable"}).to_string(),
        }
    }

    /// Audits autonomy flips as observed (SPEC.md §7): a
    /// change in the switch fingerprint since the last
    /// action decision is recorded once.
    fn observe_switch(&mut self, switch: &SwitchState, actor: &str) {
        let fingerprint = match switch {
            SwitchState::Off => "off".to_owned(),
            SwitchState::On(window) => format!("on:{}", window.generation()),
            SwitchState::Unverifiable => "unverifiable".to_owned(),
        };
        if self.last_switch_fingerprint.as_deref() != Some(fingerprint.as_str()) {
            let _ = self.note(
                actor,
                AuditKind::AutonomyObserved,
                &format!("switch={fingerprint}"),
            );
            self.last_switch_fingerprint = Some(fingerprint);
        }
    }
}

/// The service an adapter call targets: the taxonomy
/// binding, except the parameterised tools
/// (`ghost_service_config`, the lifecycle pair), whose
/// `service` argument names the target.
fn adapter_service(tool: &ToolDescriptor, args: &Value) -> Option<ghost_guard::ServiceId> {
    match tool.name {
        "ghost_service_config" | "ghost_service_restart" | "ghost_service_reload" => args
            .get("service")
            .and_then(Value::as_str)
            .and_then(service_from_name),
        _ => tool.action.map(|b| b.service),
    }
}

/// Which adapter instance serves a routed call: the
/// route's own service, except `ghost_service_config`,
/// whose target service is the call's parameter (every
/// service's adapter declares the `config` op). The
/// lifecycle pair routes to the host adapter; their target
/// service rides in the params.
fn target_adapter_service(
    tool: &ToolDescriptor,
    route_service: ghost_guard::ServiceId,
    args: &Value,
) -> ghost_guard::ServiceId {
    if tool.name == "ghost_service_config" {
        adapter_service(tool, args).unwrap_or(route_service)
    } else {
        route_service
    }
}

/// Builds adapter params from validated tool arguments:
/// every schema property except the approval reference,
/// rendered as strings.
fn params_from_args(args: &Value) -> Params {
    let mut params = Params::new();
    let Some(object) = args.as_object() else {
        return params;
    };
    // Deterministic order: the taxonomy schema's property
    // order is not significant; sort keys.
    let mut keys: Vec<&String> = object.keys().collect();
    keys.sort();
    for key in keys {
        if key == "approval_digest" {
            continue;
        }
        let text = match &object[key] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            other => canonical_json(other),
        };
        params = params.with(key, &text);
    }
    params
}

fn parse_payload(payload: &str) -> Value {
    serde_json::from_str(payload).unwrap_or_else(|_| Value::String(payload.to_owned()))
}

fn error_payload(error: &AdapterError) -> String {
    json!({
        "status": "error",
        "error": {"class": error.class(), "message": error.message()},
    })
    .to_string()
}

fn refused_payload(reason: &str, digest_hex: &str) -> CallOutcome {
    CallOutcome::Result {
        payload: json!({
            "status": "refused",
            "reason": reason,
            "digest": digest_hex,
        })
        .to_string(),
        is_error: true,
    }
}

/// The audit/payload spelling of a refusal reason.
#[must_use]
pub fn refusal_name(reason: RefusalReason) -> &'static str {
    match reason {
        RefusalReason::ApprovalMissing => "approval_missing",
        RefusalReason::ApprovalMismatch => "approval_mismatch",
        RefusalReason::ApprovalNotYetValid => "approval_not_yet_valid",
        RefusalReason::ApprovalExpired => "approval_expired",
        RefusalReason::AutonomyNotYetValid => "autonomy_not_yet_valid",
        RefusalReason::AutonomyExpired => "autonomy_expired",
        RefusalReason::AutonomyScopeMismatch => "autonomy_scope_mismatch",
        RefusalReason::SwitchUnverifiable => "switch_unverifiable",
    }
}

fn basis_name(basis: PermitBasis) -> &'static str {
    match basis {
        PermitBasis::ObserveClass => "observe_class",
        PermitBasis::OperatorApproval => "operator_approval",
        PermitBasis::AutonomyWindow => "autonomy_window",
    }
}

/// Validates tool arguments against the taxonomy schema:
/// object shape, required keys, no unknown keys, string /
/// integer types, enum membership, integer bounds. This is
/// the daemon's own input validation (Tiger Style MCP
/// Rule 6) — the SDK's typed params are not trusted to do
/// it, because dispatch is also reachable from A2A.
fn validate_args(tool: &ToolDescriptor, args: &Value) -> Result<(), String> {
    let schema: Value = serde_json::from_str(tool.input_schema_json)
        .map_err(|e| format!("taxonomy schema for {} does not parse: {e}", tool.name))?;
    let object = args
        .as_object()
        .ok_or_else(|| format!("arguments for {} must be an object", tool.name))?;
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("taxonomy schema for {} lacks properties", tool.name))?;
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for key in required.iter().filter_map(Value::as_str) {
            if !object.contains_key(key) {
                return Err(format!(
                    "missing required argument '{key}' for {}",
                    tool.name
                ));
            }
        }
    }
    for (key, value) in object {
        let Some(spec) = properties.get(key) else {
            return Err(format!("unknown argument '{key}' for {}", tool.name));
        };
        validate_value(tool, key, spec, value)?;
    }
    Ok(())
}

fn validate_value(
    tool: &ToolDescriptor,
    key: &str,
    spec: &Value,
    value: &Value,
) -> Result<(), String> {
    match spec.get("type").and_then(Value::as_str) {
        Some("string") => {
            if !value.is_string() {
                return Err(format!(
                    "argument '{key}' for {} must be a string",
                    tool.name
                ));
            }
        }
        Some("integer") => {
            let Some(n) = value.as_i64() else {
                return Err(format!(
                    "argument '{key}' for {} must be an integer",
                    tool.name
                ));
            };
            if let Some(min) = spec.get("minimum").and_then(Value::as_i64) {
                if n < min {
                    return Err(format!(
                        "argument '{key}' for {} is below its minimum {min}",
                        tool.name
                    ));
                }
            }
            if let Some(max) = spec.get("maximum").and_then(Value::as_i64) {
                if n > max {
                    return Err(format!(
                        "argument '{key}' for {} exceeds its maximum {max}",
                        tool.name
                    ));
                }
            }
        }
        _ => {}
    }
    if let Some(choices) = spec.get("enum").and_then(Value::as_array) {
        if !choices.iter().any(|c| c == value) {
            return Err(format!(
                "argument '{key}' for {} is outside its enum",
                tool.name
            ));
        }
    }
    Ok(())
}

/// The set of tool names the daemon serves (for tests and
/// `--describe`): exactly the taxonomy.
#[must_use]
pub fn served_tool_names() -> HashSet<&'static str> {
    TOOLS.iter().map(|t| t.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn startup_self_check_passes_on_the_real_tables() {
        startup_self_check().expect("taxonomy, routes, and caps agree");
        assert_eq!(served_tool_names().len(), 21);
    }

    #[test]
    fn validation_refuses_unknown_missing_and_enum_violations() {
        let flush = tool_named("ghost_mail_queue_flush").unwrap();
        assert!(validate_args(flush, &json!({})).is_ok());
        assert!(validate_args(flush, &json!({"bogus": 1})).is_err());
        let learn = tool_named("ghost_rspamd_learn").unwrap();
        assert!(validate_args(learn, &json!({"verdict": "spam"})).is_err());
        assert!(validate_args(learn, &json!({"verdict": "maybe", "message_ref": "x"})).is_err());
        assert!(validate_args(learn, &json!({"verdict": "spam", "message_ref": "x"})).is_ok());
        let queue = tool_named("ghost_mail_queue").unwrap();
        assert!(validate_args(queue, &json!({"limit": 201})).is_err());
        assert!(validate_args(queue, &json!({"limit": 200})).is_ok());
        assert!(validate_args(queue, &json!({"limit": "200"})).is_err());
    }
}
