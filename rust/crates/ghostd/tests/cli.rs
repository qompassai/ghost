//! End-to-end checks of the ghostd binary's modes.

use std::path::PathBuf;
use std::process::Command;

fn ghostd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ghostd"))
}

fn temp_audit_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ghostd-cli-test-{}-{name}.jsonl",
        std::process::id()
    ))
}

#[test]
fn describe_lists_the_taxonomy_and_the_real_transports() {
    let output = ghostd()
        .arg("--describe")
        .output()
        .expect("ghostd --describe runs");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("describe output is UTF-8");
    assert!(stdout.contains("\"name\":\"ghostd\""), "{stdout}");
    assert!(stdout.contains("ghost_mail_queue_delete"), "{stdout}");
    assert!(stdout.contains("ghost_service_restart"), "{stdout}");
    // The transports are real since stage 2; the network
    // bind alone remains gated on SPEC OD-1.
    assert!(stdout.contains("\"transports\":{"), "{stdout}");
    assert!(stdout.contains("pending SPEC OD-1"), "{stdout}");
}

#[test]
fn self_test_trips_controls_and_chains_the_audit_log() {
    let path = temp_audit_path("self-test");
    let _ = std::fs::remove_file(&path);
    for _ in 0..2 {
        // The second run reopens the log the first run wrote:
        // chain verification on open is part of the exercise.
        let output = ghostd()
            .arg("--self-test")
            .arg("--audit-log")
            .arg(&path)
            .output()
            .expect("ghostd --self-test runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "stdout: {stdout}");
        assert!(stdout.contains("SELF-TEST: PASS"), "{stdout}");
        assert!(
            stdout.contains("CONTROL action_without_approval_refused: TRIPPED"),
            "{stdout}"
        );
        assert!(
            stdout.contains("CONTROL action_with_unverifiable_switch_refused: TRIPPED"),
            "{stdout}"
        );
    }
    let text = std::fs::read_to_string(&path).expect("audit log was written");
    assert!(text.contains("\"kind\":\"action_refused\""), "{text}");
    assert!(text.contains("\"kind\":\"daemon_start\""), "{text}");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn unknown_argument_is_refused() {
    let output = ghostd().arg("--frobnicate").output().expect("ghostd runs");
    assert!(!output.status.success());
}
