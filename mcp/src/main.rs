//! ghost-mcp entry point.
//!
//! With no arguments, it serves MCP on stdio — that is the product.
//! The subcommands are the operator's out-of-band surface, deliberately
//! NOT MCP tools:
//!
//! - `ghost-mcp approve --brokers <key,key,…> --count <n> --mailbox <addr>
//!   [--ttl-minutes <m>]` — create a single-use send approval for one
//!   batch. This is the only way a send ever gets approved; the agent
//!   driving the MCP tools cannot do it.
//! - `ghost-mcp approvals` — list the approvals on file.
//! - `ghost-mcp inbox` — read the campaign mailbox once (upstream's CLI
//!   inbox; the MCP surface intentionally has no inbox tool, matching
//!   upstream's tool list).

use std::process::ExitCode;

use ghost_mcp::engine::{Env, os_hex8};
use ghost_mcp::error::Error;
use ghost_mcp::gate;
use ghost_mcp::mail::{RustImapTransport, SMTP_PASS_ENV};
use ghost_mcp::server::{GhostMcp, system_now};
use ghost_mcp::store::{Store, default_home};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => serve(),
        Some("approve") => approve(&args[1..]),
        Some("approvals") => approvals(),
        Some("inbox") => inbox(),
        Some("version" | "--version" | "-V") => {
            println!("ghost-mcp {}", ghost_mcp::VERSION);
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!(
                "ghost-mcp: unknown command \"{other}\". Commands: approve, approvals, inbox, version. With no command, it serves MCP on stdio."
            );
            ExitCode::FAILURE
        }
    }
}

fn open_store() -> Result<Store, Error> {
    Store::open(default_home())
}

fn serve() -> ExitCode {
    let store = match open_store() {
        Ok(store) => store,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot open the campaign store: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot start the async runtime: {problem}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(GhostMcp::new(store).serve_stdio()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("ghost-mcp: server stopped: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn approve(args: &[String]) -> ExitCode {
    let brokers: Vec<String> = flag(args, "--brokers")
        .unwrap_or_default()
        .split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    let count: Option<usize> = flag(args, "--count").and_then(|text| text.parse().ok());
    let mailbox = flag(args, "--mailbox").unwrap_or_default();
    let ttl_minutes: i64 = flag(args, "--ttl-minutes")
        .and_then(|text| text.parse().ok())
        .unwrap_or(60);
    if brokers.is_empty() || count.is_none() || mailbox.is_empty() {
        eprintln!(
            "usage: ghost-mcp approve --brokers <key,key,…> --count <n> --mailbox <addr> [--ttl-minutes <m>]"
        );
        return ExitCode::FAILURE;
    }
    let store = match open_store() {
        Ok(store) => store,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot open the campaign store: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let id = format!("{}{}", os_hex8(), os_hex8());
    match gate::create_approval(
        &store,
        system_now(),
        id,
        brokers,
        count.unwrap_or(0),
        mailbox,
        ttl_minutes * 60,
    ) {
        Ok(approval) => {
            println!(
                "approval {} created: up to {} message(s) to {} broker(s) from {}, expires {}",
                approval.id,
                approval.count,
                approval.brokers.len(),
                approval.mailbox,
                approval.expires,
            );
            println!("brokers: {}", approval.brokers.join(", "));
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("ghost-mcp: approval failed: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn approvals() -> ExitCode {
    let store = match open_store() {
        Ok(store) => store,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot open the campaign store: {problem}");
            return ExitCode::FAILURE;
        }
    };
    match gate::list_approvals(&store, system_now()) {
        Ok(list) if list.is_empty() => {
            println!("no approvals on file");
            ExitCode::SUCCESS
        }
        Ok(list) => {
            for (approval, live) in list {
                println!(
                    "{} {}: up to {} message(s), {} broker(s), from {}, expires {}",
                    approval.id,
                    if live { "live" } else { "EXPIRED" },
                    approval.count,
                    approval.brokers.len(),
                    approval.mailbox,
                    approval.expires,
                );
            }
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("ghost-mcp: cannot list approvals: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn inbox() -> ExitCode {
    let store = match open_store() {
        Ok(store) => store,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot open the campaign store: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let password = std::env::var(SMTP_PASS_ENV)
        .ok()
        .filter(|text| !text.is_empty());
    let Some(password) = password else {
        eprintln!(
            "{}",
            Error::SecretUnavailable {
                variable: SMTP_PASS_ENV
            }
        );
        return ExitCode::FAILURE;
    };
    let mut state = match store.load_state() {
        Ok(state) => state,
        Err(problem) => {
            eprintln!("ghost-mcp: cannot load campaign state: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let env = Env::new(system_now(), Box::new(os_hex8));
    let mut transport = RustImapTransport;
    match ghost_mcp::engine::inbox(&mut state, &store, &env, &mut transport, Some(&password)) {
        Ok(results) => {
            if let Err(problem) = store.save_state(&state) {
                eprintln!("ghost-mcp: results read but state not saved: {problem}");
                return ExitCode::FAILURE;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&results).unwrap_or_else(|_| "[]".to_string())
            );
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("ghost-mcp: inbox failed: {problem}");
            ExitCode::FAILURE
        }
    }
}
