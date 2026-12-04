//! ghostd — the Ghost control-plane daemon.
//!
//! Stage-1 skeleton (SPEC.md §3): the guard, audit log, and
//! tool taxonomy are real and gated; the network transports
//! are **stubs, labelled as such** — the rmcp binding and the
//! PQ VPN bind land in the build lane (SPEC.md §4.5, §9).
//!
//! Modes:
//! - `--describe` prints the agent card and tool taxonomy
//!   as JSON (the surfaces, without serving them).
//! - `--self-test` runs the guard's planted-control battery
//!   (SPEC.md §4.4) through the real `decide()`, auditing
//!   every outcome.
//! - `--audit-log <path>` selects the audit log; with no
//!   mode flag the daemon verifies the log, appends a
//!   DaemonStart record, and reports its head.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use ghost_api::{TOOLS, agent_card_json};
use ghost_audit::{AuditKind, AuditLog};
use ghost_guard::{
    ActionClass, ActionId, ActionRequest, Approval, AutonomyWindow, Decision, PermitBasis,
    RefusalReason, Scope, ServiceId, SwitchState, ToolClass,
};

/// Maximum command-line arguments accepted.
const ARGS_MAX: usize = 16;

/// Default audit log path when none is given.
const AUDIT_LOG_DEFAULT: &str = "ghostd-audit.jsonl";

/// Fixed clock for self-test decisions: the battery must be
/// deterministic, so `decide()` is fed this constant. Audit
/// timestamps use the real clock.
const SELF_TEST_NOW_UNIX: u64 = 1_700_000_000;

struct Cli {
    describe: bool,
    self_test: bool,
    audit_log: PathBuf,
}

fn parse_cli() -> Result<Cli, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() > ARGS_MAX {
        return Err(format!("too many arguments (max {ARGS_MAX})"));
    }
    let mut cli = Cli {
        describe: false,
        self_test: false,
        audit_log: PathBuf::from(AUDIT_LOG_DEFAULT),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--describe" => cli.describe = true,
            "--self-test" => cli.self_test = true,
            "--audit-log" => {
                let value = iter.next().ok_or("--audit-log needs a path argument")?;
                cli.audit_log = PathBuf::from(value);
            }
            "--help" | "-h" => {
                println!("usage: ghostd [--describe] [--self-test] [--audit-log <path>]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cli)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn service_name(service: ServiceId) -> &'static str {
    match service {
        ServiceId::Host => "host",
        ServiceId::Dovecot => "dovecot",
        ServiceId::Postfix => "postfix",
        ServiceId::Rspamd => "rspamd",
        ServiceId::Clamav => "clamav",
        ServiceId::Prosody => "prosody",
        ServiceId::Nginx => "nginx",
        ServiceId::MariaDb => "mariadb",
        ServiceId::Redis => "redis",
        ServiceId::Kresd => "kresd",
    }
}

fn action_class_name(class: ActionClass) -> &'static str {
    match class {
        ActionClass::ServiceLifecycle => "service_lifecycle",
        ActionClass::QueueAdmin => "queue_admin",
        ActionClass::ConfigChange => "config_change",
        ActionClass::LearningAdmin => "learning_admin",
        ActionClass::CertAdmin => "cert_admin",
        ActionClass::AccountAdmin => "account_admin",
    }
}

fn describe() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("{\"agent_card\":");
    out.push_str(&agent_card_json());
    out.push_str(",\"transports\":\"stub\",\"tools\":[");
    for (i, tool) in TOOLS.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":\"");
        out.push_str(tool.name);
        out.push_str("\",\"class\":\"");
        out.push_str(match tool.class {
            ToolClass::Observe => "observe",
            ToolClass::Action => "action",
        });
        out.push_str("\",\"read_only_hint\":");
        out.push_str(if tool.read_only_hint { "true" } else { "false" });
        out.push_str(",\"destructive_hint\":");
        out.push_str(if tool.destructive_hint {
            "true"
        } else {
            "false"
        });
        out.push_str(",\"idempotent_hint\":");
        out.push_str(if tool.idempotent_hint {
            "true"
        } else {
            "false"
        });
        if let Some(binding) = tool.action {
            out.push_str(",\"action\":{\"service\":\"");
            out.push_str(service_name(binding.service));
            out.push_str("\",\"class\":\"");
            out.push_str(action_class_name(binding.class));
            out.push_str("\"}");
        }
        out.push_str(",\"summary\":\"");
        out.push_str(tool.summary);
        out.push_str("\"}");
    }
    out.push_str("]}");
    out
}

struct Control {
    name: &'static str,
    class: ToolClass,
    approval: Option<Approval>,
    switch: SwitchState,
    expect: Decision,
    audit_kind: AuditKind,
}

fn flush_request() -> ActionRequest {
    ActionRequest {
        service: ServiceId::Postfix,
        class: ActionClass::QueueAdmin,
        action: ActionId::new("ghost_mail_queue_flush").expect("static action id is within bounds"),
        digest: ghost_audit::sha256(b"postfix|queue_admin|ghost_mail_queue_flush|{}"),
    }
}

fn controls() -> Vec<Control> {
    let now = SELF_TEST_NOW_UNIX;
    let request = flush_request();
    let valid_approval =
        Approval::new(request.digest, now - 60, now + 60).expect("valid approval window");
    let expired_window = AutonomyWindow::new(
        vec![Scope {
            service: ServiceId::Postfix,
            class: ActionClass::QueueAdmin,
        }],
        now - 7200,
        now - 3600,
        1,
    )
    .expect("valid autonomy window");
    let live_window = AutonomyWindow::new(
        vec![Scope {
            service: ServiceId::Postfix,
            class: ActionClass::QueueAdmin,
        }],
        now - 60,
        now + 3600,
        2,
    )
    .expect("valid autonomy window");
    vec![
        Control {
            name: "action_without_approval_refused",
            class: ToolClass::Action,
            approval: None,
            switch: SwitchState::Off,
            expect: Decision::Refuse {
                reason: RefusalReason::ApprovalMissing,
            },
            audit_kind: AuditKind::ActionRefused,
        },
        Control {
            name: "action_under_expired_autonomy_refused",
            class: ToolClass::Action,
            approval: None,
            switch: SwitchState::On(expired_window),
            expect: Decision::Refuse {
                reason: RefusalReason::AutonomyExpired,
            },
            audit_kind: AuditKind::ActionRefused,
        },
        Control {
            name: "action_with_unverifiable_switch_refused",
            class: ToolClass::Action,
            approval: None,
            switch: SwitchState::Unverifiable,
            expect: Decision::Refuse {
                reason: RefusalReason::SwitchUnverifiable,
            },
            audit_kind: AuditKind::ActionRefused,
        },
        Control {
            name: "observe_permitted_without_approval",
            class: ToolClass::Observe,
            approval: None,
            switch: SwitchState::Off,
            expect: Decision::Permit {
                basis: PermitBasis::ObserveClass,
            },
            audit_kind: AuditKind::ObserveCall,
        },
        Control {
            name: "action_with_valid_approval_permitted",
            class: ToolClass::Action,
            approval: Some(valid_approval),
            switch: SwitchState::Off,
            expect: Decision::Permit {
                basis: PermitBasis::OperatorApproval,
            },
            audit_kind: AuditKind::ActionPermitted,
        },
        Control {
            name: "action_in_autonomy_scope_permitted",
            class: ToolClass::Action,
            approval: None,
            switch: SwitchState::On(live_window),
            expect: Decision::Permit {
                basis: PermitBasis::AutonomyWindow,
            },
            audit_kind: AuditKind::ActionPermitted,
        },
    ]
}

fn self_test(audit_path: &Path) -> Result<bool, String> {
    let mut log = AuditLog::open(audit_path).map_err(|e| e.to_string())?;
    let ts = now_unix();
    log.append(ts, "ghostd", AuditKind::DaemonStart, "self-test start")
        .map_err(|e| e.to_string())?;
    let request = flush_request();
    let mut all_passed = true;
    for control in controls() {
        let got = ghost_guard::decide(
            control.class,
            &request,
            control.approval.as_ref(),
            &control.switch,
            SELF_TEST_NOW_UNIX,
        );
        let passed = got == control.expect;
        all_passed &= passed;
        println!(
            "CONTROL {}: {}",
            control.name,
            if passed { "TRIPPED" } else { "FAILED" }
        );
        log.append(ts, "ghostd-self-test", control.audit_kind, control.name)
            .map_err(|e| e.to_string())?;
    }
    log.append(ts, "ghostd", AuditKind::ChainVerified, "self-test end")
        .map_err(|e| e.to_string())?;
    println!("SELF-TEST: {}", if all_passed { "PASS" } else { "FAIL" });
    Ok(all_passed)
}

fn run(cli: &Cli) -> Result<(), String> {
    if cli.describe {
        println!("{}", describe());
        return Ok(());
    }
    if cli.self_test {
        let passed = self_test(&cli.audit_log)?;
        if !passed {
            return Err("self-test controls failed".to_owned());
        }
        return Ok(());
    }
    let mut log = AuditLog::open(&cli.audit_log).map_err(|e| e.to_string())?;
    log.append(
        now_unix(),
        "ghostd",
        AuditKind::DaemonStart,
        "scaffold start",
    )
    .map_err(|e| e.to_string())?;
    println!(
        "ghostd scaffold: audit log verified, head {} at seq {}; transports are STUB (SPEC.md §4.5)",
        ghost_audit::to_hex(&log.head_hash()),
        log.next_seq(),
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse_cli() {
        Ok(cli) => match run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("ghostd: {message}");
                ExitCode::FAILURE
            }
        },
        Err(message) => {
            eprintln!("ghostd: {message}");
            eprintln!("usage: ghostd [--describe] [--self-test] [--audit-log <path>]");
            ExitCode::from(2)
        }
    }
}
