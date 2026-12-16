//! ghost-api — the Ghost control plane's protocol surfaces
//! as data.
//!
//! One taxonomy drives both faces of the daemon: the MCP
//! tool list (rmcp, modern era only, SPEC.md §4) and the A2A
//! agent card (§5) are generated from the descriptors in
//! this crate, so the two surfaces cannot drift. Handlers and
//! transports live in `ghostd`; this crate is definitions and
//! the invariants over them, all pinned by tests.
//!
//! Tiger Style MCP rules honoured here: one domain (Ghost
//! host service management), a tool count inside the 25-tool
//! soft budget, an explicit `properties` key in every input
//! schema, and behaviour annotations declared from birth.

#![forbid(unsafe_code)]

use ghost_guard::{ActionClass, ServiceId, ToolClass};

/// Soft per-server tool budget (Tiger Style MCP Rule 1).
pub const TOOLS_MAX: usize = 25;

/// Maximum concurrent A2A tasks (SPEC.md §3).
pub const A2A_TASKS_CONCURRENT_MAX: usize = 4;

/// Maximum retained terminal A2A tasks (SPEC.md §5).
pub const A2A_TASKS_RETAINED_MAX: usize = 256;

/// The (service, action class) an action tool binds to. For
/// the two parameterised lifecycle tools the service is
/// `ServiceId::Host`, meaning "the unit named by the call's
/// parameter"; the guard request is built from the actual
/// parameter at call time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActionBinding {
    /// Service the action targets.
    pub service: ServiceId,
    /// Action class for guard scoping.
    pub class: ActionClass,
}

/// One tool in the taxonomy. Mirrors the MCP tool shape:
/// name, class, annotations, and a complete input schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolDescriptor {
    /// Tool name, `ghost_` prefixed, unique in the taxonomy.
    pub name: &'static str,
    /// Observe or action class.
    pub class: ToolClass,
    /// Guard binding; present exactly for action tools.
    pub action: Option<ActionBinding>,
    /// MCP `readOnlyHint`: true exactly for observe tools.
    pub read_only_hint: bool,
    /// MCP `destructiveHint`.
    pub destructive_hint: bool,
    /// MCP `idempotentHint`.
    pub idempotent_hint: bool,
    /// One-line summary for tool lists.
    pub summary: &'static str,
    /// JSON Schema (object, explicit `properties`).
    pub input_schema_json: &'static str,
}

const NO_ARGS_SCHEMA: &str =
    "{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false}";

const SERVICE_SCHEMA: &str = "{\"type\":\"object\",\"properties\":{\"service\":{\"type\":\"string\",\"enum\":[\"host\",\"dovecot\",\"postfix\",\"rspamd\",\"clamav\",\"prosody\",\"nginx\",\"mariadb\",\"redis\",\"kresd\"]}},\"required\":[\"service\"],\"additionalProperties\":false}";

/// The lifecycle tools' schema: the service parameter plus
/// the out-of-band approval reference (SPEC.md §6 step 3 —
/// the caller names the approval's digest; the daemon
/// resolves it against the approval channel).
const SERVICE_ACTION_SCHEMA: &str = "{\"type\":\"object\",\"properties\":{\"service\":{\"type\":\"string\",\"enum\":[\"host\",\"dovecot\",\"postfix\",\"rspamd\",\"clamav\",\"prosody\",\"nginx\",\"mariadb\",\"redis\",\"kresd\"]},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"service\"],\"additionalProperties\":false}";

const OBSERVE: ToolClass = ToolClass::Observe;
const ACTION: ToolClass = ToolClass::Action;

const fn action_tool(
    name: &'static str,
    service: ServiceId,
    class: ActionClass,
    destructive: bool,
    idempotent: bool,
    summary: &'static str,
    input_schema_json: &'static str,
) -> ToolDescriptor {
    ToolDescriptor {
        name,
        class: ACTION,
        action: Some(ActionBinding { service, class }),
        read_only_hint: false,
        destructive_hint: destructive,
        idempotent_hint: idempotent,
        summary,
        input_schema_json,
    }
}

const fn observe_tool(
    name: &'static str,
    summary: &'static str,
    input_schema_json: &'static str,
) -> ToolDescriptor {
    ToolDescriptor {
        name,
        class: OBSERVE,
        action: None,
        read_only_hint: true,
        destructive_hint: false,
        idempotent_hint: true,
        summary,
        input_schema_json,
    }
}

/// The full tool taxonomy, sorted by name (deterministic
/// order is part of the contract). SPEC.md §4.2 is the
/// human-readable rendering of this table.
pub const TOOLS: &[ToolDescriptor] = &[
    observe_tool(
        "ghost_audit_read",
        "Read the audit log tail; the chain is verified on read.",
        "{\"type\":\"object\",\"properties\":{\"limit\":{\"type\":\"integer\",\"minimum\":1,\"maximum\":200}},\"additionalProperties\":false}",
    ),
    observe_tool(
        "ghost_autonomy_status",
        "Report the autonomy switch state as the daemon sees it.",
        NO_ARGS_SCHEMA,
    ),
    observe_tool(
        "ghost_cert_status",
        "Certificate expiry and ACME renewal state per scheme.",
        NO_ARGS_SCHEMA,
    ),
    action_tool(
        "ghost_dkim_keygen",
        ServiceId::Rspamd,
        ActionClass::ConfigChange,
        true,
        false,
        "Generate a DKIM keypair for one domain; refuses to overwrite an existing key.",
        "{\"type\":\"object\",\"properties\":{\"domain\":{\"type\":\"string\"},\"selector\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"domain\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_dovecot_expunge",
        ServiceId::Dovecot,
        ActionClass::AccountAdmin,
        true,
        false,
        "Expunge one user's messages older than a bound in one mailbox (doveadm-expunge class). Never autonomy-eligible in v1.",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"},\"mailbox\":{\"type\":\"string\"},\"older_than_days\":{\"type\":\"integer\",\"minimum\":1,\"maximum\":3650},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"user\",\"mailbox\",\"older_than_days\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_dovecot_index",
        ServiceId::Dovecot,
        ActionClass::AccountAdmin,
        false,
        true,
        "Rebuild the search index for one user's mailbox (doveadm-index class).",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"},\"mailbox\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"user\",\"mailbox\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_dovecot_kick",
        ServiceId::Dovecot,
        ActionClass::AccountAdmin,
        true,
        false,
        "Disconnect one user's live dovecot sessions (doveadm-kick class).",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"user\"],\"additionalProperties\":false}",
    ),
    observe_tool(
        "ghost_dovecot_quota",
        "Read one user's quota usage (doveadm-quota-get class).",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"}},\"required\":[\"user\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_dovecot_quota_recalc",
        ServiceId::Dovecot,
        ActionClass::AccountAdmin,
        false,
        true,
        "Recalculate one user's quota from the mail store (doveadm-quota-recalc class).",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"user\"],\"additionalProperties\":false}",
    ),
    observe_tool(
        "ghost_dovecot_stats",
        "Dovecot service counters (doveadm-stats class): auth, LMTP, session totals.",
        NO_ARGS_SCHEMA,
    ),
    observe_tool(
        "ghost_dovecot_who",
        "List current dovecot sessions (doveadm-who class).",
        "{\"type\":\"object\",\"properties\":{\"user\":{\"type\":\"string\"}},\"additionalProperties\":false}",
    ),
    observe_tool(
        "ghost_mail_queue",
        "List queued mail (showq class), paged and counted by the server.",
        "{\"type\":\"object\",\"properties\":{\"queue\":{\"type\":\"string\",\"enum\":[\"all\",\"active\",\"deferred\",\"hold\",\"corrupt\"]},\"limit\":{\"type\":\"integer\",\"minimum\":1,\"maximum\":200}},\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_mail_queue_delete",
        ServiceId::Postfix,
        ActionClass::QueueAdmin,
        true,
        false,
        "Delete one queued message by queue id. Never autonomy-eligible in v1.",
        "{\"type\":\"object\",\"properties\":{\"queue_id\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"queue_id\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_mail_queue_flush",
        ServiceId::Postfix,
        ActionClass::QueueAdmin,
        false,
        true,
        "Flush the mail queue, or one queue id if given.",
        "{\"type\":\"object\",\"properties\":{\"queue_id\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_rspamd_learn",
        ServiceId::Rspamd,
        ActionClass::LearningAdmin,
        false,
        false,
        "Learn one referenced message as spam or ham.",
        "{\"type\":\"object\",\"properties\":{\"verdict\":{\"type\":\"string\",\"enum\":[\"spam\",\"ham\"]},\"message_ref\":{\"type\":\"string\"},\"approval_digest\":{\"type\":\"string\"}},\"required\":[\"verdict\",\"message_ref\"],\"additionalProperties\":false}",
    ),
    observe_tool(
        "ghost_rspamd_stat",
        "Rspamd controller counters (stat class).",
        NO_ARGS_SCHEMA,
    ),
    observe_tool(
        "ghost_service_config",
        "Read back one service's effective configuration; secret keys are masked.",
        "{\"type\":\"object\",\"properties\":{\"service\":{\"type\":\"string\"},\"section\":{\"type\":\"string\"}},\"required\":[\"service\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_service_reload",
        ServiceId::Host,
        ActionClass::ConfigChange,
        false,
        true,
        "Reload one service; a config test runs first where supported.",
        SERVICE_ACTION_SCHEMA,
    ),
    action_tool(
        "ghost_service_restart",
        ServiceId::Host,
        ActionClass::ServiceLifecycle,
        true,
        false,
        "Restart one named service unit.",
        SERVICE_ACTION_SCHEMA,
    ),
    observe_tool(
        "ghost_service_status",
        "Unit state and a bounded journal tail for one service.",
        SERVICE_SCHEMA,
    ),
    observe_tool(
        "ghost_status",
        "Host overview: unit states, queue depth, certificate summary.",
        NO_ARGS_SCHEMA,
    ),
];

/// Looks up a tool descriptor by name.
#[must_use]
pub fn tool_named(name: &str) -> Option<&'static ToolDescriptor> {
    TOOLS.iter().find(|tool| tool.name == name)
}

/// One A2A skill on the agent card.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AgentSkill {
    /// Skill id.
    pub id: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// What the skill covers.
    pub description: &'static str,
}

/// The A2A agent card (SPEC.md §5), generated from the same
/// taxonomy as the MCP surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AgentCard {
    /// Agent name.
    pub name: &'static str,
    /// What the agent manages.
    pub description: &'static str,
    /// Agent version.
    pub version: &'static str,
    /// Advertised skills.
    pub skills: &'static [AgentSkill],
}

const SKILLS: &[AgentSkill] = &[
    AgentSkill {
        id: "mail-operations",
        name: "Mail operations",
        description: "Observe and, under guard, operate the dovecot and postfix services.",
    },
    AgentSkill {
        id: "filter-operations",
        name: "Filter operations",
        description: "Rspamd statistics, learning, and DKIM operations under guard.",
    },
    AgentSkill {
        id: "host-operations",
        name: "Host operations",
        description: "Service lifecycle, certificate state, and audit access under guard.",
    },
];

/// The daemon's agent card of record.
#[must_use]
pub fn agent_card() -> AgentCard {
    AgentCard {
        name: "ghostd",
        description: "Control plane for the Ghost host: observe freely, act under the guard.",
        version: env!("CARGO_PKG_VERSION"),
        skills: SKILLS,
    }
}

fn escape_json(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
}

/// Renders the agent card as JSON (A2A card shape subset:
/// name, description, version, skills).
#[must_use]
pub fn agent_card_json() -> String {
    let card = agent_card();
    let mut out = String::with_capacity(512);
    out.push_str("{\"name\":\"");
    escape_json(card.name, &mut out);
    out.push_str("\",\"description\":\"");
    escape_json(card.description, &mut out);
    out.push_str("\",\"version\":\"");
    escape_json(card.version, &mut out);
    out.push_str("\",\"skills\":[");
    for (i, skill) in card.skills.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"id\":\"");
        escape_json(skill.id, &mut out);
        out.push_str("\",\"name\":\"");
        escape_json(skill.name, &mut out);
        out.push_str("\",\"description\":\"");
        escape_json(skill.description, &mut out);
        out.push_str("\"}");
    }
    out.push_str("]}");
    out
}

/// A2A task lifecycle states (SPEC.md §5). `InputRequired`
/// is entered exactly when an action awaits operator
/// approval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskState {
    /// Accepted, not yet running.
    Submitted,
    /// Running.
    Working,
    /// Blocked on operator approval.
    InputRequired,
    /// Finished successfully.
    Completed,
    /// Finished with a failure.
    Failed,
    /// Cancelled by the caller.
    Canceled,
}

impl TaskState {
    /// Wire spelling of the state.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Working => "working",
            Self::InputRequired => "input-required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    /// Whether the state is terminal.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }
}

// ----------------------------------------------------------------
// Per-service adapter contract (SPEC.md §11, refined by the
// build lane). One adapter per managed service; the daemon's
// startup self-check compares each adapter's declared
// capabilities against the taxonomy above and refuses to
// start on a mismatch.
// ----------------------------------------------------------------

/// Maximum bytes in one adapter error message.
pub const ADAPTER_MESSAGE_BYTES_MAX: usize = 512;

/// Maximum bytes in one adapter payload.
pub const ADAPTER_PAYLOAD_BYTES_MAX: usize = 65_536;

/// A typed adapter failure (SPEC.md §11). Every variant maps
/// to an `isError` tool result in the daemon — never to a
/// protocol error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdapterError {
    /// The service (or its management interface) is down or
    /// absent. For observe calls this is a fact, not a fault.
    Unavailable(String),
    /// The service rejected the operation.
    Refused(String),
    /// The operation exceeded its deadline.
    Timeout,
    /// The service answered in a shape the adapter cannot
    /// parse.
    Protocol(String),
    /// The adapter itself failed (I/O, spawn, bounds).
    Internal(String),
}

impl AdapterError {
    /// The error class name used in payloads and audit
    /// details.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => "unavailable",
            Self::Refused(_) => "refused",
            Self::Timeout => "timeout",
            Self::Protocol(_) => "protocol",
            Self::Internal(_) => "internal",
        }
    }

    /// The bounded message.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Unavailable(m) | Self::Refused(m) | Self::Protocol(m) | Self::Internal(m) => m,
            Self::Timeout => "operation exceeded its deadline",
        }
    }
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class(), self.message())
    }
}

impl std::error::Error for AdapterError {}

/// Bounds an adapter-bound message to
/// [`ADAPTER_MESSAGE_BYTES_MAX`] bytes on a char boundary.
#[must_use]
pub fn bounded_message(text: &str) -> String {
    if text.len() <= ADAPTER_MESSAGE_BYTES_MAX {
        return text.to_owned();
    }
    let mut end = ADAPTER_MESSAGE_BYTES_MAX;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push('…');
    out
}

/// Parameters for one adapter operation: an ordered set of
/// string pairs, validated by the daemon's dispatch before
/// the adapter sees them. Values are data, never shell text:
/// adapters pass them as argv elements or request fields.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Params {
    entries: Vec<(String, String)>,
}

impl Params {
    /// An empty parameter set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one parameter; returns `self` for chaining.
    #[must_use]
    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.entries.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Looks up a parameter by key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// What one adapter declares it can do: the observe
/// operations and the action operations (each with its
/// guard action class). Declared here, mirrored in the
/// taxonomy, checked at daemon startup (SPEC.md §11).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdapterCaps {
    /// The service this adapter manages.
    pub service: ServiceId,
    /// Observe operation names (read-only by construction).
    pub observe_ops: &'static [&'static str],
    /// Action operations with their action classes.
    pub action_ops: &'static [(&'static str, ActionClass)],
}

impl AdapterCaps {
    /// Whether `op` is a declared observe operation.
    #[must_use]
    pub fn has_observe(&self, op: &str) -> bool {
        self.observe_ops.contains(&op)
    }

    /// The declared class of an action operation, if any.
    #[must_use]
    pub fn action_class(&self, op: &str) -> Option<ActionClass> {
        self.action_ops
            .iter()
            .find(|(name, _)| *name == op)
            .map(|(_, class)| *class)
    }
}

/// One managed service's adapter (SPEC.md §11). Observe
/// paths are read-only by construction: an adapter's
/// observe side holds no handle that can write. Payloads
/// are bounded JSON text rendered by the adapter; counts in
/// payloads are computed by adapter code, never estimated.
pub trait Adapter {
    /// The adapter's declared capabilities.
    fn caps(&self) -> AdapterCaps;

    /// Runs one observe operation.
    ///
    /// # Errors
    /// A typed [`AdapterError`]; `Unavailable` is a normal
    /// outcome for a down service.
    fn observe(&self, op: &str, params: &Params) -> Result<String, AdapterError>;

    /// Runs one action operation. The daemon calls this only
    /// after the guard permits; the adapter does not
    /// re-decide authority.
    ///
    /// # Errors
    /// A typed [`AdapterError`].
    fn execute(&self, op: &str, params: &Params) -> Result<String, AdapterError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taxonomy_within_tool_budget() {
        assert!(TOOLS.len() <= TOOLS_MAX, "{} tools", TOOLS.len());
        assert_eq!(TOOLS.len(), 21);
    }

    #[test]
    fn tool_names_unique_and_sorted() {
        let mut names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
        let sorted = {
            let mut copy = names.clone();
            copy.sort_unstable();
            copy
        };
        assert_eq!(names, sorted, "taxonomy must be name-sorted");
        names.dedup();
        assert_eq!(names.len(), TOOLS.len(), "tool names must be unique");
    }

    #[test]
    fn class_and_annotations_agree() {
        for tool in TOOLS {
            match tool.class {
                ToolClass::Observe => {
                    assert!(tool.read_only_hint, "{}", tool.name);
                    assert!(tool.action.is_none(), "{}", tool.name);
                    assert!(!tool.destructive_hint, "{}", tool.name);
                }
                ToolClass::Action => {
                    assert!(!tool.read_only_hint, "{}", tool.name);
                    assert!(tool.action.is_some(), "{}", tool.name);
                }
            }
        }
    }

    #[test]
    fn every_schema_is_an_object_with_properties() {
        for tool in TOOLS {
            assert!(
                tool.input_schema_json.contains("\"type\":\"object\""),
                "{}",
                tool.name
            );
            assert!(
                tool.input_schema_json.contains("\"properties\""),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn queue_delete_is_destructive_and_bound() {
        let tool = tool_named("ghost_mail_queue_delete").unwrap();
        assert!(tool.destructive_hint);
        assert_eq!(
            tool.action,
            Some(ActionBinding {
                service: ServiceId::Postfix,
                class: ActionClass::QueueAdmin,
            })
        );
        assert!(tool_named("ghost_no_such_tool").is_none());
    }

    #[test]
    fn dovecot_tool_set_bindings() {
        // Stage 3: the dovecot tool set (CENSUS.md §1) binds
        // to (dovecot, account_admin); expunge is destructive
        // like queue delete, the maintenance pair is
        // idempotent.
        for name in [
            "ghost_dovecot_expunge",
            "ghost_dovecot_index",
            "ghost_dovecot_kick",
            "ghost_dovecot_quota_recalc",
        ] {
            let tool = tool_named(name).unwrap();
            assert_eq!(
                tool.action,
                Some(ActionBinding {
                    service: ServiceId::Dovecot,
                    class: ActionClass::AccountAdmin,
                }),
                "{name}"
            );
        }
        assert!(
            tool_named("ghost_dovecot_expunge")
                .unwrap()
                .destructive_hint
        );
        assert!(tool_named("ghost_dovecot_kick").unwrap().destructive_hint);
        assert!(tool_named("ghost_dovecot_index").unwrap().idempotent_hint);
        assert!(
            tool_named("ghost_dovecot_quota_recalc")
                .unwrap()
                .idempotent_hint
        );
        assert_eq!(
            tool_named("ghost_dovecot_quota").unwrap().class,
            ToolClass::Observe
        );
        assert_eq!(
            tool_named("ghost_dovecot_stats").unwrap().class,
            ToolClass::Observe
        );
    }

    #[test]
    fn action_tools_carry_the_approval_reference() {
        // SPEC.md §6 step 3: an action call names its
        // approval by digest. Observe tools never carry it.
        for tool in TOOLS {
            let carries = tool.input_schema_json.contains("\"approval_digest\"");
            match tool.class {
                ToolClass::Action => assert!(carries, "{}", tool.name),
                ToolClass::Observe => assert!(!carries, "{}", tool.name),
            }
        }
    }

    #[test]
    fn adapter_error_classes_are_stable() {
        assert_eq!(AdapterError::Unavailable("x".into()).class(), "unavailable");
        assert_eq!(AdapterError::Refused("x".into()).class(), "refused");
        assert_eq!(AdapterError::Timeout.class(), "timeout");
        assert_eq!(AdapterError::Protocol("x".into()).class(), "protocol");
        assert_eq!(AdapterError::Internal("x".into()).class(), "internal");
        let big = "é".repeat(ADAPTER_MESSAGE_BYTES_MAX);
        assert!(bounded_message(&big).len() <= ADAPTER_MESSAGE_BYTES_MAX + 4);
        assert_eq!(bounded_message("short"), "short");
    }

    #[test]
    fn agent_card_renders_from_taxonomy_data() {
        let json = agent_card_json();
        assert!(json.contains("\"name\":\"ghostd\""));
        assert!(json.contains("\"id\":\"mail-operations\""));
        assert!(json.contains("\"id\":\"filter-operations\""));
        assert!(json.contains("\"id\":\"host-operations\""));
        assert_eq!(agent_card().skills.len(), 3);
    }

    #[test]
    fn task_states_terminal_set() {
        assert!(!TaskState::Submitted.is_terminal());
        assert!(!TaskState::Working.is_terminal());
        assert!(!TaskState::InputRequired.is_terminal());
        assert!(TaskState::Completed.is_terminal());
        assert!(TaskState::Failed.is_terminal());
        assert!(TaskState::Canceled.is_terminal());
        assert_eq!(TaskState::InputRequired.name(), "input-required");
    }
}
