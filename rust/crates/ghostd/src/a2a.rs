//! The A2A face (SPEC.md §5): the agent card plus a task
//! lifecycle over the same dispatch core the MCP face
//! uses. `input-required` is entered exactly when an action
//! awaits operator approval — the A2A spelling of the §6
//! flow — and a follow-up message carrying the approval
//! reference resumes the same task.
//!
//! Transport posture: A2A's HTTP binding rides the same
//! OD-1 seam as the MCP network bind. This engine is the
//! protocol core — JSON-RPC request in, response out —
//! served locally over a line channel until OD-1 lands; the
//! lifecycle, the guard, and the audit are the real ones.

use std::sync::{Arc, Mutex};

use ghost_api::{A2A_TASKS_CONCURRENT_MAX, A2A_TASKS_RETAINED_MAX, TaskState, agent_card_json};
use ghost_audit::AuditKind;
use serde_json::{Value, json};

use crate::dispatch::{CallOutcome, Daemon};

/// JSON-RPC code for a task that does not exist.
const TASK_NOT_FOUND: i32 = -32001;
/// JSON-RPC code for task-capacity refusal.
const TASK_CAPACITY: i32 = -32002;

/// One A2A task.
#[derive(Clone, Debug)]
struct Task {
    id: String,
    context_id: String,
    state: TaskState,
    tool: String,
    args: Value,
    detail: String,
}

/// The A2A engine: a bounded task store over the shared
/// daemon core.
pub struct A2aEngine {
    daemon: Arc<Mutex<Daemon>>,
    tasks: Vec<Task>,
    next_id: u64,
}

impl A2aEngine {
    /// Builds an engine over the daemon core.
    #[must_use]
    pub fn new(daemon: Arc<Mutex<Daemon>>) -> Self {
        Self {
            daemon,
            tasks: Vec::new(),
            next_id: 1,
        }
    }

    /// Handles one JSON-RPC request value and returns the
    /// response value. Supported methods: `message/send`,
    /// `tasks/get`, `tasks/cancel`, and `agent/card` (the
    /// local channel's card retrieval; on the HTTP binding
    /// the card is the well-known GET of SPEC.md §5).
    pub fn handle(&mut self, request: &Value, actor: &str, now_unix: u64) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "message/send" => self.message_send(&params, actor, now_unix),
            "tasks/get" => self.tasks_get(&params),
            "tasks/cancel" => self.tasks_cancel(&params, actor),
            "agent/card" => serde_json::from_str(&agent_card_json())
                .map_err(|e| (-32603, format!("agent card does not parse: {e}"))),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        match result {
            Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": code, "message": message},
            }),
        }
    }

    fn message_send(
        &mut self,
        params: &Value,
        actor: &str,
        now_unix: u64,
    ) -> Result<Value, (i32, String)> {
        let message = params
            .get("message")
            .ok_or((-32602, "params.message is required".to_owned()))?;
        let data = message
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|parts| parts.iter().find_map(|p| p.get("data")))
            .ok_or((-32602, "message must carry a data part".to_owned()))?;
        let tool = data
            .get("tool")
            .and_then(Value::as_str)
            .ok_or((-32602, "data part must name a tool".to_owned()))?
            .to_owned();
        let mut args = data.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if let Some(digest) = data.get("approval_digest").and_then(Value::as_str) {
            if let Some(object) = args.as_object_mut() {
                object.insert(
                    "approval_digest".to_owned(),
                    Value::String(digest.to_owned()),
                );
            }
        }
        // Resume path: a taskId naming an input-required
        // task continues that task with the new arguments.
        if let Some(task_id) = message.get("taskId").and_then(Value::as_str) {
            return self.resume_task(task_id, &tool, &args, actor, now_unix);
        }
        let open = self.tasks.iter().filter(|t| !t.state.is_terminal()).count();
        if open >= A2A_TASKS_CONCURRENT_MAX {
            return Err((
                TASK_CAPACITY,
                format!("task capacity: {A2A_TASKS_CONCURRENT_MAX} non-terminal tasks"),
            ));
        }
        let id = format!("task-{}", self.next_id);
        self.next_id += 1;
        let context_id = message
            .get("contextId")
            .and_then(Value::as_str)
            .map_or_else(|| format!("ctx-{id}"), str::to_owned);
        let mut task = Task {
            id: id.clone(),
            context_id,
            state: TaskState::Submitted,
            tool,
            args: args.clone(),
            detail: String::new(),
        };
        self.transition(&mut task, TaskState::Working, actor)?;
        self.run_task(&mut task, actor, now_unix)?;
        let rendered = render_task(&task);
        self.tasks.push(task);
        self.prune_terminal();
        Ok(rendered)
    }

    fn resume_task(
        &mut self,
        task_id: &str,
        tool: &str,
        args: &Value,
        actor: &str,
        now_unix: u64,
    ) -> Result<Value, (i32, String)> {
        let index = self
            .tasks
            .iter()
            .position(|t| t.id == task_id)
            .ok_or((TASK_NOT_FOUND, format!("no such task: {task_id}")))?;
        let mut task = self.tasks[index].clone();
        if task.state != TaskState::InputRequired {
            return Err((
                -32602,
                format!(
                    "task {task_id} is {}, not input-required",
                    task.state.name()
                ),
            ));
        }
        if task.tool != tool {
            return Err((
                -32602,
                format!("task {task_id} awaits {}, not {tool}", task.tool),
            ));
        }
        task.args = args.clone();
        self.transition(&mut task, TaskState::Working, actor)?;
        self.run_task(&mut task, actor, now_unix)?;
        let rendered = render_task(&task);
        self.tasks[index] = task;
        Ok(rendered)
    }

    /// Runs the task's tool call through the shared
    /// dispatch and maps the outcome onto the lifecycle:
    /// success → completed; an approval-missing refusal →
    /// input-required; anything else → failed.
    fn run_task(
        &mut self,
        task: &mut Task,
        actor: &str,
        now_unix: u64,
    ) -> Result<(), (i32, String)> {
        let outcome = {
            let mut daemon = self
                .daemon
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            daemon.call_tool(&task.tool, &task.args, actor, now_unix)
        };
        match outcome {
            CallOutcome::Result {
                payload,
                is_error: false,
            } => {
                task.detail = payload;
                self.transition(task, TaskState::Completed, actor)?;
            }
            CallOutcome::Result { payload, .. } => {
                let parsed: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                let reason = parsed.get("reason").and_then(Value::as_str).unwrap_or("");
                task.detail = payload;
                if reason == "approval_missing" {
                    self.transition(task, TaskState::InputRequired, actor)?;
                } else {
                    self.transition(task, TaskState::Failed, actor)?;
                }
            }
            CallOutcome::Refusal { message, .. } => {
                task.detail = message;
                self.transition(task, TaskState::Failed, actor)?;
            }
        }
        Ok(())
    }

    fn tasks_get(&mut self, params: &Value) -> Result<Value, (i32, String)> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .ok_or((-32602, "params.id is required".to_owned()))?;
        self.tasks
            .iter()
            .find(|t| t.id == id)
            .map(render_task)
            .ok_or((TASK_NOT_FOUND, format!("no such task: {id}")))
    }

    fn tasks_cancel(&mut self, params: &Value, actor: &str) -> Result<Value, (i32, String)> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .ok_or((-32602, "params.id is required".to_owned()))?
            .to_owned();
        let index = self
            .tasks
            .iter()
            .position(|t| t.id == id)
            .ok_or((TASK_NOT_FOUND, format!("no such task: {id}")))?;
        let mut task = self.tasks[index].clone();
        if task.state.is_terminal() {
            return Err((
                -32602,
                format!("task {id} is already {}", task.state.name()),
            ));
        }
        self.transition(&mut task, TaskState::Canceled, actor)?;
        let rendered = render_task(&task);
        self.tasks[index] = task;
        Ok(rendered)
    }

    /// Audits a lifecycle transition, then commits it
    /// (validate → prepare → commit): an audit failure
    /// leaves the task in its previous state.
    fn transition(
        &mut self,
        task: &mut Task,
        to: TaskState,
        actor: &str,
    ) -> Result<(), (i32, String)> {
        let detail = format!("task={} {}->{}", task.id, task.state.name(), to.name());
        {
            let mut daemon = self
                .daemon
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            daemon
                .note(actor, AuditKind::TaskTransition, &detail)
                .map_err(|e| (-32603, format!("audit append failed: {e}")))?;
        }
        task.state = to;
        Ok(())
    }

    fn prune_terminal(&mut self) {
        let terminal = self.tasks.iter().filter(|t| t.state.is_terminal()).count();
        if terminal <= A2A_TASKS_RETAINED_MAX {
            return;
        }
        let mut to_drop = terminal - A2A_TASKS_RETAINED_MAX;
        self.tasks.retain(|t| {
            if to_drop > 0 && t.state.is_terminal() {
                to_drop -= 1;
                false
            } else {
                true
            }
        });
    }
}

fn render_task(task: &Task) -> Value {
    let mut rendered = json!({
        "id": task.id,
        "contextId": task.context_id,
        "status": {"state": task.state.name()},
        "tool": task.tool,
    });
    if !task.detail.is_empty() {
        let detail = serde_json::from_str(&task.detail)
            .unwrap_or_else(|_| Value::String(task.detail.clone()));
        rendered["detail"] = detail;
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::Daemon;
    use crate::{BackendKind, DaemonConfig};
    use std::path::PathBuf;

    fn fixture_daemon(name: &str) -> (Arc<Mutex<Daemon>>, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("ghostd-a2a-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("approvals")).unwrap();
        let mut config = DaemonConfig {
            audit_log: root.join("audit.jsonl"),
            switch_file: root.join("autonomy.json"),
            approval_dir: root.join("approvals"),
            backend: BackendKind::Fixture,
            fixture_root: root.join("fixtures"),
            config_root: root.join("etc"),
            learn_spool: root.join("spool"),
            dkim_key_dir: root.join("dkim"),
            ..DaemonConfig::default()
        };
        config.switch_owner_uid =
            std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
        let daemon = Daemon::open(config).expect("daemon opens on fixtures");
        (Arc::new(Mutex::new(daemon)), root)
    }

    fn send(engine: &mut A2aEngine, tool: &str, args: Value) -> Value {
        engine.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "message/send",
                "params": {"message": {"role": "user", "parts": [
                    {"kind": "data", "data": {"tool": tool, "arguments": args}}
                ]}},
            }),
            "a2a-test",
            1_700_000_000,
        )
    }

    #[test]
    fn action_task_parks_at_input_required_then_completes_with_approval() {
        let (daemon, root) = fixture_daemon("lifecycle");
        // A fixture for the flush action: postqueue -f
        // succeeds (empty output, exit 0).
        let cmd_dir = root.join("fixtures/cmd");
        std::fs::create_dir_all(&cmd_dir).unwrap();
        std::fs::write(cmd_dir.join("postqueue__-f.out"), "").unwrap();
        let mut engine = A2aEngine::new(Arc::clone(&daemon));
        // No approval: the task parks at input-required with
        // the proposal digest in its detail.
        let response = send(&mut engine, "ghost_mail_queue_flush", json!({}));
        let task = &response["result"];
        assert_eq!(task["status"]["state"], "input-required", "{response}");
        let digest = task["detail"]["digest"].as_str().unwrap().to_owned();
        let task_id = task["id"].as_str().unwrap().to_owned();
        // Approve out-of-band, as the Owner would.
        let artefact = crate::approval::ApprovalArtefact {
            digest: digest.clone(),
            issued: 1_700_000_000 - 60,
            expires: 1_700_000_000 + 600,
            approver: "owner".to_owned(),
        };
        crate::approval::write_approval(&root.join("approvals"), &artefact).unwrap();
        // Resume the same task with the approval reference.
        let response = engine.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "message/send",
                "params": {"message": {
                    "role": "user",
                    "taskId": task_id,
                    "parts": [{"kind": "data", "data": {
                        "tool": "ghost_mail_queue_flush",
                        "arguments": {"approval_digest": digest},
                    }}],
                }},
            }),
            "a2a-test",
            1_700_000_000,
        );
        assert_eq!(
            response["result"]["status"]["state"], "completed",
            "{response}"
        );
        // The fixture journal proves the action executed
        // exactly once, on the approved resume.
        let journal = std::fs::read_to_string(root.join("fixtures/journal.log")).unwrap();
        assert_eq!(journal.matches("run postqueue -f").count(), 1, "{journal}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn observe_task_completes_and_unknown_task_is_refused() {
        let (daemon, root) = fixture_daemon("observe");
        let mut engine = A2aEngine::new(daemon);
        let response = send(&mut engine, "ghost_autonomy_status", json!({}));
        assert_eq!(
            response["result"]["status"]["state"], "completed",
            "{response}"
        );
        let response = engine.handle(
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tasks/get", "params": {"id": "task-999"}}),
            "a2a-test",
            1_700_000_000,
        );
        assert_eq!(response["error"]["code"], TASK_NOT_FOUND, "{response}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
