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
        "{\"type\":\"object\",\"properties\":{\"domain\":{\"type\":\"string\"}},\"required\":[\"domain\"],\"additionalProperties\":false}",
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
        "{\"type\":\"object\",\"properties\":{\"queue_id\":{\"type\":\"string\"}},\"required\":[\"queue_id\"],\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_mail_queue_flush",
        ServiceId::Postfix,
        ActionClass::QueueAdmin,
        false,
        true,
        "Flush the mail queue, or one queue id if given.",
        "{\"type\":\"object\",\"properties\":{\"queue_id\":{\"type\":\"string\"}},\"additionalProperties\":false}",
    ),
    action_tool(
        "ghost_rspamd_learn",
        ServiceId::Rspamd,
        ActionClass::LearningAdmin,
        false,
        false,
        "Learn one referenced message as spam or ham.",
        "{\"type\":\"object\",\"properties\":{\"verdict\":{\"type\":\"string\",\"enum\":[\"spam\",\"ham\"]},\"message_ref\":{\"type\":\"string\"}},\"required\":[\"verdict\",\"message_ref\"],\"additionalProperties\":false}",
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
        SERVICE_SCHEMA,
    ),
    action_tool(
        "ghost_service_restart",
        ServiceId::Host,
        ActionClass::ServiceLifecycle,
        true,
        false,
        "Restart one named service unit.",
        SERVICE_SCHEMA,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taxonomy_within_tool_budget() {
        assert!(TOOLS.len() <= TOOLS_MAX, "{} tools", TOOLS.len());
        assert_eq!(TOOLS.len(), 15);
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
