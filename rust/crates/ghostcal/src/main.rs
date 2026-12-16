//! ghostcal — the Ghost calendar service daemon.
//!
//! Modes:
//! - (default) serve CalDAV: requires `--bind`, `--data-dir`,
//!   `--passwd-file`, `--audit-log`. The bind address must
//!   be private (loopback, RFC 1918, ULA, link-local) — a
//!   public bind is refused by construction.
//! - `--describe` prints the service's subset and bounds as
//!   JSON (ghostd-style, without serving).
//! - `--verify-vdir <dir>` parses every `.ics` under a vdir
//!   with this crate's parser in verify mode and reports
//!   per-file verdicts — the interop proof's tool: a
//!   directory the server wrote must re-read with zero loss
//!   (parse + canonical re-serialise == stored bytes).

#![forbid(unsafe_code)]

use std::net::{IpAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use ghost_audit::{AuditKind, AuditLog};
use ghostcal::dav::{AppState, handle};
use ghostcal::http::{is_private_bind, serve};
use ghostcal::ical::{parse_object, serialise};
use ghostcal::store::Store;
use ghostcal::{ARGS_MAX, DEFAULT_PORT, now_unix};

#[derive(Default)]
struct Cli {
    bind: Option<String>,
    port: Option<u16>,
    data_dir: Option<PathBuf>,
    passwd_file: Option<PathBuf>,
    audit_log: Option<PathBuf>,
    verify_vdir: Option<PathBuf>,
    describe: bool,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() > ARGS_MAX {
        eprintln!("ghostcal: too many arguments (max {ARGS_MAX})");
        return ExitCode::from(2);
    }
    let cli = match parse_cli(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("ghostcal: {msg}");
            return ExitCode::from(2);
        }
    };
    if cli.describe {
        print!("{}", describe_json());
        return ExitCode::SUCCESS;
    }
    if let Some(dir) = &cli.verify_vdir {
        return verify_vdir(dir);
    }
    serve_mode(&cli)
}

fn parse_cli(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--bind" => cli.bind = Some(take(&mut i)?),
            "--port" => {
                let raw = take(&mut i)?;
                cli.port = Some(raw.parse().map_err(|_| format!("bad --port {raw}"))?);
            }
            "--data-dir" => cli.data_dir = Some(PathBuf::from(take(&mut i)?)),
            "--passwd-file" => cli.passwd_file = Some(PathBuf::from(take(&mut i)?)),
            "--audit-log" => cli.audit_log = Some(PathBuf::from(take(&mut i)?)),
            "--verify-vdir" => cli.verify_vdir = Some(PathBuf::from(take(&mut i)?)),
            "--describe" => cli.describe = true,
            other => return Err(format!("unknown argument {other}")),
        }
        i += 1;
    }
    Ok(cli)
}

fn serve_mode(cli: &Cli) -> ExitCode {
    let (Some(bind_raw), Some(data_dir), Some(passwd_file), Some(audit_log)) =
        (&cli.bind, &cli.data_dir, &cli.passwd_file, &cli.audit_log)
    else {
        eprintln!("ghostcal: serve mode requires --bind, --data-dir, --passwd-file, --audit-log");
        return ExitCode::from(2);
    };
    let ip: IpAddr = match bind_raw.parse() {
        Ok(ip) => ip,
        Err(_) => {
            eprintln!("ghostcal: --bind {bind_raw} is not an IP address");
            return ExitCode::from(2);
        }
    };
    if !is_private_bind(&ip) {
        eprintln!(
            "ghostcal: refusing to bind {ip}: only loopback, RFC 1918, ULA, or link-local addresses are permitted"
        );
        return ExitCode::from(2);
    }
    let port = cli.port.unwrap_or(DEFAULT_PORT);
    let store = match Store::open(data_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ghostcal: cannot open data dir: {e}");
            return ExitCode::from(2);
        }
    };
    // Fail fast if the credential base cannot be loaded.
    if let Err(e) = ghostcal::auth::AuthDb::load(passwd_file) {
        eprintln!("ghostcal: cannot load passwd file: {e}");
        return ExitCode::from(2);
    }
    let mut audit = match AuditLog::open(audit_log) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ghostcal: audit log does not verify: {e:?}");
            return ExitCode::from(2);
        }
    };
    let detail = format!("ghostcal start bind={ip} port={port}");
    if let Err(e) = audit.append(now_unix(), "ghostcal", AuditKind::DaemonStart, &detail) {
        eprintln!("ghostcal: cannot append start record: {e:?}");
        return ExitCode::from(2);
    }
    let listener = match TcpListener::bind((ip, port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ghostcal: cannot bind {ip}:{port}: {e}");
            return ExitCode::from(2);
        }
    };
    eprintln!(
        "ghostcal: serving on {ip}:{port} (private bind), data dir {}",
        data_dir.display()
    );
    let state = Arc::new(AppState {
        store,
        passwd_path: passwd_file.clone(),
        audit: Mutex::new(audit),
    });
    let state_ref = Arc::clone(&state);
    match serve(listener, move |req| handle(&state_ref, req)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ghostcal: listener failed: {e}");
            ExitCode::from(1)
        }
    }
}

/// The `--describe` document: subset and bounds as JSON.
fn describe_json() -> String {
    format!(
        "{{\n  \"service\": \"ghostcal\",\n  \"version\": \"{}\",\n  \"protocol\": \"CalDAV (RFC 4791) / iCalendar (RFC 5545) / WebDAV (RFC 4918)\",\n  \"port_default\": {},\n  \"verbs\": [\"OPTIONS\", \"PROPFIND\", \"MKCALENDAR\", \"PUT\", \"GET\", \"HEAD\", \"DELETE\", \"REPORT\"],\n  \"reports\": [\"calendar-query\", \"calendar-multiget\"],\n  \"reports_cut\": [\"sync-collection\", \"free-busy\"],\n  \"components\": [\"VEVENT\", \"VTODO\", \"VALARM\", \"VTIMEZONE\"],\n  \"bind_policy\": \"loopback, RFC 1918, IPv6 ULA, link-local only; public binds refused\",\n  \"bounds\": {{\n    \"request_bytes_max\": {},\n    \"object_bytes_max\": {},\n    \"objects_per_calendar_max\": {},\n    \"calendars_per_user_max\": {},\n    \"connections_max\": {},\n    \"expansions_max\": {}\n  }}\n}}\n",
        env!("CARGO_PKG_VERSION"),
        DEFAULT_PORT,
        ghostcal::REQUEST_BYTES_MAX,
        ghostcal::OBJECT_BYTES_MAX,
        ghostcal::OBJECTS_PER_CALENDAR_MAX,
        ghostcal::CALENDARS_PER_USER_MAX,
        ghostcal::CONNECTIONS_MAX,
        ghostcal::EXPANSIONS_MAX,
    )
}

/// `--verify-vdir`: parse every `.ics` under `dir`.
fn verify_vdir(dir: &Path) -> ExitCode {
    let mut files = Vec::new();
    collect_ics(dir, &mut files);
    files.sort();
    let mut ok = 0usize;
    let mut lossy = 0usize;
    let mut failed = 0usize;
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => match parse_object(&bytes) {
                Ok(root) => {
                    if serialise(&root) == bytes {
                        ok += 1;
                        println!("OK {}\t{}", file.display(), bytes.len());
                    } else {
                        lossy += 1;
                        println!("CANONICAL-DIFF {}\t{}", file.display(), bytes.len());
                    }
                }
                Err(e) => {
                    failed += 1;
                    println!("PARSE-ERROR {}\t{}", file.display(), e);
                }
            },
            Err(e) => {
                failed += 1;
                println!("READ-ERROR {}\t{}", file.display(), e);
            }
        }
    }
    println!(
        "verify-vdir: {} files, {ok} byte-stable, {lossy} canonical-diff, {failed} failed",
        files.len()
    );
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn collect_ics(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ics(&path, out);
        } else if path.extension().is_some_and(|e| e == "ics") {
            out.push(path);
        }
    }
}
