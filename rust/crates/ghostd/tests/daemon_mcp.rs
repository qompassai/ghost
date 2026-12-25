//! The stage-2 daemon gates over the real MCP face: an
//! rmcp client (modern Discover) against the spawned
//! ghostd binary, fixture backend throughout — no live
//! host is touched.
//!
//! Gate family: observe permitted without approval; action
//! refused without approval (and the fixture journal proves
//! nothing executed); a ghostctl approval executes exactly
//! once; replay and digest mismatch refused; expired
//! autonomy refused; an unverifiable switch refused; a live
//! in-scope autonomy window executes.

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation, JsonObject,
    ProtocolVersion,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use tokio::process::Command;

/// A per-test sandbox: the committed fixtures copied to a
/// writable temp tree (the fixture runner journals into its
/// root), plus audit/switch/approval paths.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("ghostd-mcp-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        copy_tree(&source, &root.join("fixtures"));
        std::fs::create_dir_all(root.join("approvals")).unwrap();
        std::fs::create_dir_all(root.join("dkim")).unwrap();
        Self { root }
    }

    fn ghostd_args(&self) -> Vec<String> {
        let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
        vec![
            "--serve".into(),
            "--backend".into(),
            "fixture".into(),
            "--fixture-root".into(),
            self.root.join("fixtures").display().to_string(),
            "--config-root".into(),
            self.root.join("fixtures/etc").display().to_string(),
            "--learn-spool".into(),
            self.root.join("fixtures/spool").display().to_string(),
            "--dkim-key-dir".into(),
            self.root.join("dkim").display().to_string(),
            "--audit-log".into(),
            self.root.join("audit.jsonl").display().to_string(),
            "--switch-file".into(),
            self.root.join("autonomy.json").display().to_string(),
            "--switch-owner-uid".into(),
            uid.to_string(),
            "--approval-dir".into(),
            self.root.join("approvals").display().to_string(),
            "--cert-file".into(),
            self.root
                .join("fixtures/etc/ssl/test.crt")
                .display()
                .to_string(),
        ]
    }

    fn journal(&self) -> String {
        std::fs::read_to_string(self.root.join("fixtures/journal.log")).unwrap_or_default()
    }

    fn proposal_digest(&self, tool: &str) -> String {
        let text = std::fs::read_to_string(self.root.join("audit.jsonl")).unwrap();
        for line in text.lines().rev() {
            let record: Value = serde_json::from_str(line).unwrap();
            if record["kind"] == "action_proposed"
                && record["detail"].as_str().unwrap_or("").contains(tool)
            {
                let detail = record["detail"].as_str().unwrap();
                let digest = detail
                    .split("digest=")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .expect("proposal detail carries a digest");
                return digest.to_owned();
            }
        }
        panic!("no proposal recorded for {tool}");
    }

    fn ghostctl(&self, args: &[&str]) {
        let output = StdCommand::new(env!("CARGO_BIN_EXE_ghostctl"))
            .args(args)
            .output()
            .expect("ghostctl runs");
        assert!(
            output.status.success(),
            "ghostctl {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_switch(&self, text: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.root.join("autonomy.json");
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

async fn connect(sandbox: &Sandbox) -> RunningService<RoleClient, ClientConfig> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ghostd"));
    command.args(sandbox.ghostd_args());
    let (transport, _stderr) = TokioChildProcess::builder(command)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn ghostd");
    // ClientConfig is itself the client handler (the phlow
    // pattern); Discover pins the modern era.
    let handler = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("ghostd-test-client", "0.1.0"),
    );
    handler
        .serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .expect("modern handshake")
}

async fn call(
    service: &RunningService<RoleClient, ClientConfig>,
    tool: &str,
    arguments: JsonObject,
) -> rmcp::model::CallToolResult {
    let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
    service
        .call_tool(params)
        .await
        .unwrap_or_else(|e| panic!("call {tool}: {e}"))
}

fn payload(result: &rmcp::model::CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("daemon results carry structured content")
}

fn args(value: Value) -> JsonObject {
    value.as_object().cloned().expect("arguments are an object")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_flow_end_to_end_against_the_real_daemon() {
    let sandbox = Sandbox::new("approval-flow");
    let service = connect(&sandbox).await;

    // The taxonomy on the wire: exactly 21 tools.
    let tools = service.list_all_tools().await.expect("list tools");
    assert_eq!(tools.len(), 21, "{tools:?}");

    // Observe is permitted without approval.
    let result = call(&service, "ghost_status", args(json!({}))).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let status = payload(&result);
    assert_eq!(
        status["units"].as_array().map(Vec::len),
        Some(9),
        "{status}"
    );
    assert_eq!(status["mail_queue_depth"], 2, "{status}");

    // Observe surfaces answer from fixtures: the planted
    // fake secret in main.cf must come back masked.
    let result = call(
        &service,
        "ghost_service_config",
        args(json!({"service": "postfix"})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let config = payload(&result);
    let rendered = config.to_string();
    assert!(rendered.contains("«redacted»"), "{rendered}");
    assert!(!rendered.contains("PLANTED-FAKE-SECRET"), "{rendered}");

    // Action without approval: refused, and the journal
    // proves nothing executed.
    let result = call(&service, "ghost_mail_queue_flush", args(json!({}))).await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_missing");
    assert!(!sandbox.journal().contains("run postqueue -f"));

    // Approve the recorded proposal with ghostctl, then the
    // action executes exactly once.
    let digest = sandbox.proposal_digest("ghost_mail_queue_flush");
    sandbox.ghostctl(&[
        "approve",
        &digest,
        "--approval-dir",
        sandbox.root.join("approvals").to_str().unwrap(),
    ]);
    let result = call(
        &service,
        "ghost_mail_queue_flush",
        args(json!({"approval_digest": digest})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(
        sandbox.journal().matches("run postqueue -f").count(),
        1,
        "{}",
        sandbox.journal()
    );

    // Replay of the same approval: refused (single-use).
    let result = call(
        &service,
        "ghost_mail_queue_flush",
        args(json!({"approval_digest": digest})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_mismatch");
    assert_eq!(sandbox.journal().matches("run postqueue -f").count(), 1);

    // Digest mismatch: an approval for a different digest
    // does not authorize this action.
    let result = call(
        &service,
        "ghost_mail_queue_delete",
        args(json!({"queue_id": "DEADBEEF"})),
    )
    .await;
    assert_eq!(payload(&result)["reason"], "approval_missing");
    let zeros = "0".repeat(64);
    sandbox.ghostctl(&[
        "approve",
        &zeros,
        "--approval-dir",
        sandbox.root.join("approvals").to_str().unwrap(),
    ]);
    let result = call(
        &service,
        "ghost_mail_queue_delete",
        args(json!({"queue_id": "DEADBEEF", "approval_digest": zeros})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_mismatch");
    assert!(!sandbox.journal().contains("run postsuper"));

    service.cancel().await.expect("clean shutdown");
    std::fs::remove_dir_all(&sandbox.root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dovecot_tool_set_against_the_real_daemon() {
    let sandbox = Sandbox::new("dovecot");
    let service = connect(&sandbox).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // Observe: quota and stats answer without approval.
    let result = call(
        &service,
        "ghost_dovecot_quota",
        args(json!({"user": "matt"})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let quota = payload(&result);
    assert_eq!(quota["user"], "matt", "{quota}");
    assert_eq!(quota["count"], 2, "{quota}");
    let result = call(&service, "ghost_dovecot_stats", args(json!({}))).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["counters"], 3);

    // Kick without approval: refused; the journal proves
    // doveadm never ran.
    let result = call(
        &service,
        "ghost_dovecot_kick",
        args(json!({"user": "matt"})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_missing");
    assert!(!sandbox.journal().contains("run doveadm kick"));

    // A ghostctl approval executes the kick exactly once.
    let digest = sandbox.proposal_digest("ghost_dovecot_kick");
    sandbox.ghostctl(&[
        "approve",
        &digest,
        "--approval-dir",
        sandbox.root.join("approvals").to_str().unwrap(),
    ]);
    let result = call(
        &service,
        "ghost_dovecot_kick",
        args(json!({"user": "matt", "approval_digest": digest})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(
        sandbox.journal().matches("run doveadm kick").count(),
        1,
        "{}",
        sandbox.journal()
    );

    // A live window covering (dovecot, account_admin)
    // executes the eligible maintenance action (index)
    // with no approval…
    sandbox.write_switch(
        &format!(
            "{{\"scopes\":[{{\"service\":\"dovecot\",\"class\":\"account_admin\"}}],\
             \"not_before\":{},\"expires\":{},\"generation\":1}}",
            now - 60,
            now + 3600
        ),
        0o600,
    );
    let result = call(
        &service,
        "ghost_dovecot_index",
        args(json!({"user": "matt", "mailbox": "INBOX"})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(
        sandbox.journal().matches("run doveadm index").count(),
        1,
        "{}",
        sandbox.journal()
    );

    // …but expunge is approval-only even inside that
    // covering window (the stage-3 §7 extension), and the
    // journal proves it never ran.
    let result = call(
        &service,
        "ghost_dovecot_expunge",
        args(json!({"user": "matt", "mailbox": "Trash", "older_than_days": 30})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "autonomy_scope_mismatch");
    assert!(!sandbox.journal().contains("run doveadm expunge"));

    service.cancel().await.expect("clean shutdown");
    std::fs::remove_dir_all(&sandbox.root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn autonomy_switch_states_against_the_real_daemon() {
    let sandbox = Sandbox::new("autonomy");
    let service = connect(&sandbox).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // Expired window: refused as expired.
    sandbox.write_switch(
        &format!(
            "{{\"scopes\":[{{\"service\":\"postfix\",\"class\":\"queue_admin\"}}],\
             \"not_before\":{},\"expires\":{},\"generation\":1}}",
            now - 7200,
            now - 3600
        ),
        0o600,
    );
    let result = call(&service, "ghost_mail_queue_flush", args(json!({}))).await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "autonomy_expired");
    assert!(!sandbox.journal().contains("run postqueue -f"));

    // Loose permissions: the switch is unverifiable and
    // every action refuses closed.
    sandbox.write_switch(
        &format!(
            "{{\"scopes\":[{{\"service\":\"postfix\",\"class\":\"queue_admin\"}}],\
             \"not_before\":{},\"expires\":{},\"generation\":2}}",
            now - 60,
            now + 3600
        ),
        0o644,
    );
    let result = call(&service, "ghost_mail_queue_flush", args(json!({}))).await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "switch_unverifiable");
    assert!(!sandbox.journal().contains("run postqueue -f"));

    // Live in-scope window: the eligible action executes
    // without an approval.
    sandbox.write_switch(
        &format!(
            "{{\"scopes\":[{{\"service\":\"postfix\",\"class\":\"queue_admin\"}}],\
             \"not_before\":{},\"expires\":{},\"generation\":3}}",
            now - 60,
            now + 3600
        ),
        0o600,
    );
    let result = call(&service, "ghost_mail_queue_flush", args(json!({}))).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(sandbox.journal().matches("run postqueue -f").count(), 1);

    // The §7 exclusion: queue delete is never
    // autonomy-eligible, even inside a covering window.
    let result = call(
        &service,
        "ghost_mail_queue_delete",
        args(json!({"queue_id": "DEADBEEF"})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "autonomy_scope_mismatch");
    assert!(!sandbox.journal().contains("run postsuper"));

    service.cancel().await.expect("clean shutdown");
    std::fs::remove_dir_all(&sandbox.root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_restart_executes_in_fixture_mode_c01_regression() {
    // C-01 regression (finding G-02): before the cure, an
    // approved ghost_service_restart died at the execution
    // layer — resolve_unit probes `systemctl show
    // -p LoadState <unit>`, and the committed fixture tree
    // carried only combined-prop recordings under an older
    // naming, which the current key scheme never looks up,
    // so the daemon reported "no loaded systemd unit". The
    // pre-cure suite stayed green throughout because it
    // asserted only the ghost_status unit COUNT. The cure
    // added the per-property recordings under the names the
    // current scheme computes; this test pins the whole
    // path over the real MCP face so the gap cannot return
    // silently.
    let sandbox = Sandbox::new("service-restart-c01");
    let service = connect(&sandbox).await;

    // Without approval: refused, and the journal proves the
    // restart never ran.
    let result = call(
        &service,
        "ghost_service_restart",
        args(json!({"service": "postfix"})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_missing");
    assert!(
        !sandbox.journal().contains("run systemctl restart"),
        "{}",
        sandbox.journal()
    );

    // Approve the recorded proposal with ghostctl; the
    // restart executes exactly once, resolving the unit
    // through the C-01 fixture recordings.
    let digest = sandbox.proposal_digest("ghost_service_restart");
    sandbox.ghostctl(&[
        "approve",
        &digest,
        "--approval-dir",
        sandbox.root.join("approvals").to_str().unwrap(),
    ]);
    let result = call(
        &service,
        "ghost_service_restart",
        args(json!({"service": "postfix", "approval_digest": digest})),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let restarted = payload(&result);
    assert_eq!(restarted["result"]["service"], "postfix", "{restarted}");
    assert_eq!(
        restarted["result"]["unit"], "postfix.service",
        "{restarted}"
    );
    assert_eq!(restarted["result"]["restarted"], true, "{restarted}");
    assert_eq!(
        sandbox
            .journal()
            .matches("run systemctl restart postfix.service")
            .count(),
        1,
        "{}",
        sandbox.journal()
    );

    // Replay of the spent approval: refused (single-use);
    // the restart count stays at one.
    let result = call(
        &service,
        "ghost_service_restart",
        args(json!({"service": "postfix", "approval_digest": digest})),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(payload(&result)["reason"], "approval_mismatch");
    assert_eq!(
        sandbox
            .journal()
            .matches("run systemctl restart postfix.service")
            .count(),
        1
    );

    service.cancel().await.expect("clean shutdown");
    std::fs::remove_dir_all(&sandbox.root).unwrap();
}
