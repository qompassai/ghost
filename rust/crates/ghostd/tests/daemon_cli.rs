//! Daemon-level CLI gates: the audit tamper control through
//! the daemon's own verify path (startup), the OD-1 network
//! refusal, and the A2A line channel end to end.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("ghostd-cli2-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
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

fn fixture_args(root: &Path) -> Vec<String> {
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
    vec![
        "--backend".into(),
        "fixture".into(),
        "--fixture-root".into(),
        root.join("fixtures").display().to_string(),
        "--config-root".into(),
        root.join("fixtures/etc").display().to_string(),
        "--learn-spool".into(),
        root.join("fixtures/spool").display().to_string(),
        "--dkim-key-dir".into(),
        root.join("dkim").display().to_string(),
        "--audit-log".into(),
        root.join("audit.jsonl").display().to_string(),
        "--switch-file".into(),
        root.join("autonomy.json").display().to_string(),
        "--switch-owner-uid".into(),
        uid.to_string(),
        "--approval-dir".into(),
        root.join("approvals").display().to_string(),
    ]
}

fn prepare(name: &str) -> PathBuf {
    let root = temp_root(name);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    copy_tree(&source, &root.join("fixtures"));
    std::fs::create_dir_all(root.join("approvals")).unwrap();
    std::fs::create_dir_all(root.join("dkim")).unwrap();
    root
}

#[test]
fn tampered_audit_log_refuses_daemon_startup() {
    let root = prepare("tamper");
    let audit = root.join("audit.jsonl");
    // A clean open writes DaemonStart and verifies.
    let output = Command::new(env!("CARGO_BIN_EXE_ghostd"))
        .args(fixture_args(&root))
        .output()
        .expect("ghostd opens");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("audit log verified"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    // Tamper: flip a character inside the first record.
    let mut text = std::fs::read_to_string(&audit).unwrap();
    let pos = text.find("daemon_start").expect("record present");
    text.replace_range(pos..pos + 1, "X");
    std::fs::write(&audit, &text).unwrap();
    // The daemon's own verify path now refuses startup.
    let output = Command::new(env!("CARGO_BIN_EXE_ghostd"))
        .args(fixture_args(&root))
        .output()
        .expect("ghostd runs");
    assert!(!output.status.success(), "tampered log must refuse startup");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("audit"), "{stderr}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn serve_net_refuses_with_the_od1_reason() {
    let output = Command::new(env!("CARGO_BIN_EXE_ghostd"))
        .arg("--serve-net")
        .output()
        .expect("ghostd runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("OD-1"), "{stderr}");
}

#[test]
fn a2a_line_channel_runs_the_task_lifecycle() {
    let root = prepare("a2a");
    let mut args = vec!["--a2a".to_owned()];
    args.extend(fixture_args(&root));
    let mut child = Command::new(env!("CARGO_BIN_EXE_ghostd"))
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("ghostd --a2a spawns");
    let send = |id: u64, tool: &str| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "message/send",
            "params": {"message": {"role": "user", "parts": [
                {"kind": "data", "data": {"tool": tool, "arguments": {}}}
            ]}},
        })
        .to_string()
    };
    let requests = [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "agent/card", "params": {}})
            .to_string(),
        send(2, "ghost_autonomy_status"),
        send(3, "ghost_mail_queue_flush"),
    ];
    {
        let stdin = child.stdin.as_mut().expect("stdin piped");
        for request in &requests {
            writeln!(stdin, "{request}").unwrap();
        }
    } // stdin closes: the channel ends at EOF.
    let output = child.wait_with_output().expect("ghostd exits at EOF");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each response is JSON"))
        .collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert_eq!(lines[0]["result"]["name"], "ghostd");
    assert_eq!(
        lines[1]["result"]["status"]["state"], "completed",
        "{stdout}"
    );
    assert_eq!(
        lines[2]["result"]["status"]["state"], "input-required",
        "{stdout}"
    );
    // The parked task carries the proposal digest — the
    // approval face of the A2A surface.
    let digest = lines[2]["result"]["detail"]["digest"]
        .as_str()
        .expect("input-required detail carries the digest");
    assert_eq!(digest.len(), 64, "{digest}");
    std::fs::remove_dir_all(&root).unwrap();
}
