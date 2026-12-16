//! ghostctl — the Owner's host-local tool for the Ghost
//! control plane's out-of-band channels (SPEC.md §6, §7;
//! the OD-6 UX decision, recorded in STAGE2-RECORD.md).
//!
//! ghostctl is the ONLY writer of approval artefacts and
//! the autonomy switch. It runs as the Owner on the host;
//! no MCP or A2A call can do what it does. Commands:
//!
//! - `ghostctl pending --audit-log <path>
//!   [--approval-dir <path>]` — list action proposals
//!   awaiting a decision (read from the audit log).
//! - `ghostctl approve <digest-hex> --approval-dir <path>
//!   [--ttl <secs>] [--approver <name>]` — approve one
//!   proposed action, bound to its digest, ≤15 minutes.
//! - `ghostctl deny <digest-hex> --approval-dir <path>
//!   [--horizon <secs>] [--approver <name>]` — deny one
//!   proposal; it cannot be re-proposed unchanged within
//!   the horizon.
//! - `ghostctl autonomy on --switch-file <path>
//!   --scope <service:class> [--scope ...] --for-secs <n>`
//!   — flip autonomy on, scoped and time-boxed (≤24 h).
//! - `ghostctl autonomy off --switch-file <path>` —
//!   remove the switch file (autonomy off).
//! - `ghostctl autonomy status --switch-file <path>` —
//!   show the switch as written.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use ghost_audit::AuditKind;
use ghost_guard::APPROVAL_TTL_SECONDS_MAX;
use ghostd::approval::{
    ApprovalArtefact, ApprovalStore, DenialArtefact, detail_digest, write_approval, write_denial,
};
use ghostd::now_unix;
use ghostd::switch::{ScopeEntry, SwitchFile, next_generation, write_switch};

/// Default approval lifetime in seconds (10 minutes; the
/// SPEC bound is 15).
const APPROVAL_TTL_DEFAULT: u64 = 600;
/// Default denial horizon in seconds (the approval TTL
/// bound: a denied proposal is dead for one full TTL).
const DENIAL_HORIZON_DEFAULT: u64 = APPROVAL_TTL_SECONDS_MAX;
/// Maximum autonomy window in seconds (24 h, SPEC §7).
const AUTONOMY_SECONDS_MAX: u64 = 86_400;

const USAGE: &str = "usage: ghostctl <pending|approve|deny|autonomy> [options]\n\
                     \n\
                     ghostctl pending --audit-log <path> [--approval-dir <path>] [--limit <n>]\n\
                     ghostctl approve <digest-hex> --approval-dir <path> [--ttl <secs>] [--approver <name>]\n\
                     ghostctl deny <digest-hex> --approval-dir <path> [--horizon <secs>] [--approver <name>]\n\
                     ghostctl autonomy on --switch-file <path> --scope <service:class> [--scope ...] --for-secs <n>\n\
                     ghostctl autonomy off --switch-file <path>\n\
                     ghostctl autonomy status --switch-file <path>";

struct Args {
    positional: Vec<String>,
    audit_log: Option<PathBuf>,
    approval_dir: Option<PathBuf>,
    switch_file: Option<PathBuf>,
    ttl: Option<u64>,
    horizon: Option<u64>,
    for_secs: Option<u64>,
    limit: Option<usize>,
    approver: Option<String>,
    scopes: Vec<String>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        positional: Vec::new(),
        audit_log: None,
        approval_dir: None,
        switch_file: None,
        ttl: None,
        horizon: None,
        for_secs: None,
        limit: None,
        approver: None,
        scopes: Vec::new(),
    };
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        let mut take = |name: &str| -> Result<String, String> {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value argument"))
        };
        match arg.as_str() {
            "--audit-log" => args.audit_log = Some(PathBuf::from(take("--audit-log")?)),
            "--approval-dir" => {
                args.approval_dir = Some(PathBuf::from(take("--approval-dir")?));
            }
            "--switch-file" => args.switch_file = Some(PathBuf::from(take("--switch-file")?)),
            "--ttl" => {
                args.ttl = Some(
                    take("--ttl")?
                        .parse()
                        .map_err(|_| "--ttl needs a number of seconds".to_owned())?,
                );
            }
            "--horizon" => {
                args.horizon = Some(
                    take("--horizon")?
                        .parse()
                        .map_err(|_| "--horizon needs a number of seconds".to_owned())?,
                );
            }
            "--for-secs" => {
                args.for_secs = Some(
                    take("--for-secs")?
                        .parse()
                        .map_err(|_| "--for-secs needs a number of seconds".to_owned())?,
                );
            }
            "--limit" => {
                args.limit = Some(
                    take("--limit")?
                        .parse()
                        .map_err(|_| "--limit needs a count".to_owned())?,
                );
            }
            "--approver" => args.approver = Some(take("--approver")?),
            "--scope" => args.scopes.push(take("--scope")?),
            other if other.starts_with("--") => {
                return Err(format!("unknown option: {other}"));
            }
            other => args.positional.push(other.to_owned()),
        }
    }
    Ok(args)
}

fn approver(args: &Args) -> String {
    args.approver
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "owner".to_owned())
}

fn need<'a>(value: &'a Option<PathBuf>, flag: &str) -> Result<&'a PathBuf, String> {
    value
        .as_ref()
        .ok_or_else(|| format!("{flag} is required for this command"))
}

fn parse_digest(text: &str) -> Result<[u8; 32], String> {
    ghost_audit::from_hex(text).map_err(|_| format!("'{text}' is not a 32-byte hex digest"))
}

fn pending(args: &Args) -> Result<(), String> {
    let audit_log = need(&args.audit_log, "--audit-log")?;
    let records = ghost_audit::read_verified(audit_log)
        .map_err(|e| format!("audit log does not verify: {e}"))?;
    let store = args
        .approval_dir
        .as_ref()
        .map(|dir| ApprovalStore::open(dir.clone(), &records));
    let now = now_unix();
    let limit = args.limit.unwrap_or(20);
    let mut shown = 0;
    for record in records.iter().rev() {
        if shown >= limit {
            break;
        }
        if record.kind != AuditKind::ActionProposed {
            continue;
        }
        let Some(digest) = detail_digest(&record.detail) else {
            continue;
        };
        if let Some(store) = &store {
            if store.is_spent(&digest) || store.denied(&digest, now) {
                continue;
            }
        }
        println!(
            "{}  {}  (seq {}, {})",
            ghost_audit::to_hex(&digest),
            record.detail,
            record.seq,
            record.ts_unix,
        );
        shown += 1;
    }
    if shown == 0 {
        println!("no pending proposals");
    }
    Ok(())
}

fn approve(args: &Args) -> Result<(), String> {
    let digest_text = args
        .positional
        .first()
        .ok_or("approve needs a digest argument")?;
    let digest = parse_digest(digest_text)?;
    let dir = need(&args.approval_dir, "--approval-dir")?;
    let ttl = args.ttl.unwrap_or(APPROVAL_TTL_DEFAULT);
    if ttl == 0 || ttl > APPROVAL_TTL_SECONDS_MAX {
        return Err(format!(
            "--ttl must be within 1..={APPROVAL_TTL_SECONDS_MAX} seconds"
        ));
    }
    let now = now_unix();
    let artefact = ApprovalArtefact {
        digest: ghost_audit::to_hex(&digest),
        issued: now,
        expires: now + ttl,
        approver: approver(args),
    };
    let path = write_approval(dir, &artefact)?;
    println!(
        "approved {} until {} (artefact {})",
        artefact.digest,
        artefact.expires,
        path.display()
    );
    Ok(())
}

fn deny(args: &Args) -> Result<(), String> {
    let digest_text = args
        .positional
        .first()
        .ok_or("deny needs a digest argument")?;
    let digest = parse_digest(digest_text)?;
    let dir = need(&args.approval_dir, "--approval-dir")?;
    let horizon = args.horizon.unwrap_or(DENIAL_HORIZON_DEFAULT);
    if horizon == 0 || horizon > APPROVAL_TTL_SECONDS_MAX {
        return Err(format!(
            "--horizon must be within 1..={APPROVAL_TTL_SECONDS_MAX} seconds"
        ));
    }
    let denial = DenialArtefact {
        digest: ghost_audit::to_hex(&digest),
        expires: now_unix() + horizon,
        approver: approver(args),
    };
    let path = write_denial(dir, &denial)?;
    println!(
        "denied {} until {} (artefact {})",
        denial.digest,
        denial.expires,
        path.display()
    );
    Ok(())
}

fn autonomy(args: &Args) -> Result<(), String> {
    let action = args
        .positional
        .first()
        .map(String::as_str)
        .ok_or("autonomy needs a subcommand: on|off|status")?;
    let path = need(&args.switch_file, "--switch-file")?;
    match action {
        "off" => {
            match std::fs::remove_file(path) {
                Ok(()) => println!("autonomy off (switch file removed)"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("autonomy already off (no switch file)");
                }
                Err(e) => return Err(format!("remove switch file: {e}")),
            }
            Ok(())
        }
        "status" => {
            match std::fs::read_to_string(path) {
                Ok(text) => match ghostd::switch::parse_switch(&text) {
                    Ok(file) => {
                        println!(
                            "autonomy on: generation {}, window [{}, {}), {} scope(s)",
                            file.generation,
                            file.not_before,
                            file.expires,
                            file.scopes.len()
                        );
                    }
                    Err(message) => println!("autonomy unverifiable: {message}"),
                },
                Err(_) => println!("autonomy off (no switch file)"),
            }
            Ok(())
        }
        "on" => {
            if args.scopes.is_empty() {
                return Err("autonomy on needs at least one --scope <service:class>".to_owned());
            }
            let for_secs = args.for_secs.ok_or("autonomy on needs --for-secs <n>")?;
            if for_secs == 0 || for_secs > AUTONOMY_SECONDS_MAX {
                return Err(format!(
                    "--for-secs must be within 1..={AUTONOMY_SECONDS_MAX} (the 24 h bound)"
                ));
            }
            let mut scopes = Vec::with_capacity(args.scopes.len());
            for raw in &args.scopes {
                let (service, class) = raw
                    .split_once(':')
                    .ok_or_else(|| format!("scope '{raw}' must be <service:class>"))?;
                if ghostd::service_from_name(service).is_none() {
                    return Err(format!("scope '{raw}': unknown service '{service}'"));
                }
                if ghostd::action_class_from_name(class).is_none() {
                    return Err(format!("scope '{raw}': unknown action class '{class}'"));
                }
                scopes.push(ScopeEntry {
                    service: service.to_owned(),
                    class: class.to_owned(),
                });
            }
            let now = now_unix();
            let file = SwitchFile {
                scopes,
                not_before: now,
                expires: now + for_secs,
                generation: next_generation(path),
            };
            write_switch(path, &file)?;
            println!(
                "autonomy on: generation {}, window [{}, {}), {} scope(s)",
                file.generation,
                file.not_before,
                file.expires,
                file.scopes.len()
            );
            if file
                .scopes
                .iter()
                .any(|s| s.service == "postfix" && s.class == "queue_admin")
            {
                println!(
                    "note: ghost_mail_queue_delete stays approval-only under \
                     autonomy (SPEC.md §7)"
                );
            }
            if file
                .scopes
                .iter()
                .any(|s| s.service == "dovecot" && s.class == "account_admin")
            {
                println!(
                    "note: ghost_dovecot_expunge stays approval-only under \
                     autonomy (SPEC.md §7)"
                );
            }
            Ok(())
        }
        other => Err(format!("unknown autonomy subcommand: {other}")),
    }
}

fn run() -> Result<(), String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv[0] == "--help" || argv[0] == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let command = argv[0].clone();
    let args = parse_args(&argv[1..])?;
    match command.as_str() {
        "pending" => pending(&args),
        "approve" => approve(&args),
        "deny" => deny(&args),
        "autonomy" => autonomy(&args),
        other => Err(format!("unknown command: {other}\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ghostctl: {message}");
            ExitCode::FAILURE
        }
    }
}
