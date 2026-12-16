//! ghostd — the Ghost control-plane daemon.
//!
//! Modes:
//! - `--describe` prints the agent card and tool taxonomy
//!   as JSON (the surfaces, without serving them).
//! - `--agent-card` prints the A2A agent card as JSON.
//! - `--self-test` runs the guard's planted-control battery
//!   (SPEC.md §4.4) through the real `decide()`, auditing
//!   every outcome.
//! - `--serve` serves the MCP face (rmcp, modern era only)
//!   over stdio, the local channel.
//! - `--a2a` serves the A2A face as JSON-RPC over stdio
//!   lines, the local channel.
//! - `--serve-net` refuses: the network bind waits on the
//!   PQ VPN interface facts (SPEC OD-1) and is never
//!   guessed.
//! - With no mode flag, the daemon opens (verifying the
//!   audit chain and running the startup self-check),
//!   appends `DaemonStart`, and reports its head. A log it
//!   cannot verify refuses startup — this is the daemon's
//!   own verify path, exercised by the tamper gate.
//!
//! Configuration flags (all modes that open the daemon):
//! `--audit-log`, `--switch-file`, `--switch-owner-uid`,
//! `--approval-dir`, `--backend system|fixture`,
//! `--fixture-root`, `--config-root`, `--learn-spool`,
//! `--dkim-key-dir`, `--cert-file` (repeatable).

#![forbid(unsafe_code)]

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use ghost_api::{TOOLS, agent_card_json};
use ghost_audit::{AuditKind, AuditLog};
use ghost_guard::{
    ActionClass, ActionId, ActionRequest, Approval, AutonomyWindow, Decision, PermitBasis,
    RefusalReason, Scope, ServiceId, SwitchState, ToolClass,
};
use ghostd::a2a::A2aEngine;
use ghostd::dispatch::Daemon;
use ghostd::handler::serve_stdio;
use ghostd::{BackendKind, DaemonConfig, action_class_name, now_unix, service_name};

/// Maximum command-line arguments accepted.
const ARGS_MAX: usize = 48;

/// Fixed clock for self-test decisions: the battery must be
/// deterministic, so `decide()` is fed this constant. Audit
/// timestamps use the real clock.
const SELF_TEST_NOW_UNIX: u64 = 1_700_000_000;

#[derive(Default)]
struct Cli {
    describe: bool,
    agent_card: bool,
    self_test: bool,
    serve: bool,
    a2a: bool,
    serve_net: bool,
    audit_log: Option<PathBuf>,
    switch_file: Option<PathBuf>,
    switch_owner_uid: Option<u32>,
    approval_dir: Option<PathBuf>,
    backend: Option<String>,
    fixture_root: Option<PathBuf>,
    config_root: Option<PathBuf>,
    learn_spool: Option<PathBuf>,
    dkim_key_dir: Option<PathBuf>,
    cert_files: Vec<PathBuf>,
}

const USAGE: &str = "usage: ghostd [--describe] [--agent-card] [--self-test] [--serve] \
                     [--a2a] [--serve-net] [--audit-log <path>] [--switch-file <path>] \
                     [--switch-owner-uid <uid>] [--approval-dir <path>] \
                     [--backend system|fixture] [--fixture-root <path>] \
                     [--config-root <path>] [--learn-spool <path>] \
                     [--dkim-key-dir <path>] [--cert-file <path>]";

fn parse_cli() -> Result<Cli, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() > ARGS_MAX {
        return Err(format!("too many arguments (max {ARGS_MAX})"));
    }
    let mut cli = Cli::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let mut take = |name: &str| {
            iter.next()
                .ok_or_else(|| format!("{name} needs a value argument"))
        };
        match arg.as_str() {
            "--describe" => cli.describe = true,
            "--agent-card" => cli.agent_card = true,
            "--self-test" => cli.self_test = true,
            "--serve" => cli.serve = true,
            "--a2a" => cli.a2a = true,
            "--serve-net" => cli.serve_net = true,
            "--audit-log" => cli.audit_log = Some(PathBuf::from(take("--audit-log")?)),
            "--switch-file" => cli.switch_file = Some(PathBuf::from(take("--switch-file")?)),
            "--switch-owner-uid" => {
                cli.switch_owner_uid = Some(
                    take("--switch-owner-uid")?
                        .parse()
                        .map_err(|_| "--switch-owner-uid needs a numeric uid".to_owned())?,
                );
            }
            "--approval-dir" => cli.approval_dir = Some(PathBuf::from(take("--approval-dir")?)),
            "--backend" => cli.backend = Some(take("--backend")?),
            "--fixture-root" => cli.fixture_root = Some(PathBuf::from(take("--fixture-root")?)),
            "--config-root" => cli.config_root = Some(PathBuf::from(take("--config-root")?)),
            "--learn-spool" => cli.learn_spool = Some(PathBuf::from(take("--learn-spool")?)),
            "--dkim-key-dir" => cli.dkim_key_dir = Some(PathBuf::from(take("--dkim-key-dir")?)),
            "--cert-file" => cli.cert_files.push(PathBuf::from(take("--cert-file")?)),
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cli)
}

fn config_from(cli: &Cli) -> Result<DaemonConfig, String> {
    // Precedence: flags > XDG config file > compiled defaults.
    let file = ghostd::config::FileConfig::load()?;
    let mut config = DaemonConfig::default();
    file.apply(&mut config)?;
    if let Some(path) = &cli.audit_log {
        config.audit_log = path.clone();
    }
    if let Some(path) = &cli.switch_file {
        config.switch_file = path.clone();
    }
    if let Some(uid) = cli.switch_owner_uid {
        config.switch_owner_uid = uid;
    }
    if let Some(path) = &cli.approval_dir {
        config.approval_dir = path.clone();
    }
    if let Some(backend) = &cli.backend {
        config.backend = match backend.as_str() {
            "system" => BackendKind::System,
            "fixture" => BackendKind::Fixture,
            other => return Err(format!("unknown backend '{other}' (system|fixture)")),
        };
    }
    if let Some(path) = &cli.fixture_root {
        config.fixture_root = path.clone();
    }
    if let Some(path) = &cli.config_root {
        config.config_root = path.clone();
    }
    if let Some(path) = &cli.learn_spool {
        config.learn_spool = path.clone();
    }
    if let Some(path) = &cli.dkim_key_dir {
        config.dkim_key_dir = path.clone();
    }
    if !cli.cert_files.is_empty() {
        config.cert_files = cli.cert_files.clone();
    }
    Ok(config)
}

fn describe() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("{\"agent_card\":");
    out.push_str(&agent_card_json());
    out.push_str(
        ",\"transports\":{\"mcp\":\"rmcp 3.8.0, modern era only, stdio local channel; \
         network bind pending SPEC OD-1\",\"a2a\":\"json-rpc line channel (local); \
         HTTP bind pending SPEC OD-1\"},\"tools\":[",
    );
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
        autonomy_eligible: true,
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

fn self_test(audit_path: &std::path::Path) -> Result<bool, String> {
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

fn run_a2a(config: DaemonConfig) -> Result<(), String> {
    let daemon = Arc::new(Mutex::new(Daemon::open(config)?));
    let mut engine = A2aEngine::new(daemon);
    let stdin = std::io::stdin();
    let lines = stdin.lock().lines();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in lines {
        let line = line.map_err(|e| format!("stdin: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let request: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("request is not JSON: {e}"))?;
        let response = engine.handle(&request, "a2a-stdio", now_unix());
        writeln!(out, "{response}").map_err(|e| format!("stdout: {e}"))?;
        out.flush().map_err(|e| format!("stdout: {e}"))?;
    }
    Ok(())
}

fn run(cli: &Cli) -> Result<(), String> {
    if cli.describe {
        println!("{}", describe());
        return Ok(());
    }
    if cli.agent_card {
        println!("{}", agent_card_json());
        return Ok(());
    }
    if cli.serve_net {
        return Err(
            "network serving is gated on SPEC OD-1 (PQ VPN interface facts); \
             refusing to bind a guessed interface"
                .to_owned(),
        );
    }
    let config = config_from(cli)?;
    if cli.self_test {
        let passed = self_test(&config.audit_log)?;
        if !passed {
            return Err("self-test controls failed".to_owned());
        }
        return Ok(());
    }
    if cli.serve {
        let daemon = Arc::new(Mutex::new(Daemon::open(config)?));
        return serve_stdio(daemon);
    }
    if cli.a2a {
        return run_a2a(config);
    }
    let daemon = Daemon::open(config)?;
    let (head, next_seq) = daemon.audit_head();
    println!(
        "ghostd: audit log verified, head {} at seq {}; startup self-check passed; \
         faces serve on local channels (network bind pending SPEC OD-1)",
        ghost_audit::to_hex(&head),
        next_seq,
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
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
