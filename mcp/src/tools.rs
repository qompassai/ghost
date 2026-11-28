//! The tool surface: definitions and dispatch, shared by the rmcp server
//! and the test suite (which drives dispatch directly, so the surface the
//! tests prove is the surface the server serves).
//!
//! Names follow the commission: upstream's `fdb_*` tools are `broker_*`
//! here, plus the `ghost_*` foundation. Tool descriptions are upstream's
//! own words (renamed), because they carry operational instructions to the
//! driving agent — except `broker_send` and `broker_chase`, whose text
//! also states the gate: sends happen only under an operator approval.
//!
//! State discipline mirrors upstream's `call_tool`: load, dispatch, save
//! on success. A fault saves nothing.

use serde_json::{Value, json};

use crate::classify;
use crate::engine::{self, Env, PrepareOptions};
use crate::error::{Error, Result};
use crate::gate::{self, Batch};
use crate::ghost;
use crate::mail::{ImapTransport, SMTP_PASS_ENV, SmtpTransport};
use crate::model::State;
use crate::pages;
use crate::registry::{Fetcher, registry_credit};
use crate::store::Store;

/// Everything a tool call needs from the world, injected so tests can
/// substitute doubles for every network surface.
pub struct ToolCx<'a> {
    /// The campaign state store.
    pub store: &'a Store,
    /// Clock, reference generator, seed data.
    pub env: &'a mut Env,
    /// Registry fetcher (HTTP in production, fixtures in tests).
    pub fetcher: &'a dyn Fetcher,
    /// SMTP transport (lettre in production, a fake in tests).
    pub smtp: &'a mut dyn SmtpTransport,
    /// IMAP transport (rust-imap in production, a fake in tests).
    pub imap: &'a mut dyn ImapTransport,
    /// The mailbox credential, resolved from the environment by the
    /// server; `None` is the structured secret-unavailable case.
    pub smtp_password: Option<String>,
    /// Pause between sends (2 s in production, a no-op in tests).
    pub pace: &'a mut dyn FnMut(),
}

/// One tool definition: name, description, argument help, required args.
/// Every argument is a string at the surface, exactly as upstream's
/// hand-rolled server declared them.
pub struct ToolDef {
    /// Tool name.
    pub name: &'static str,
    /// What the tool does, in words the driving agent acts on.
    pub description: String,
    /// Argument name → help text, in declaration order.
    pub properties: Vec<(&'static str, &'static str)>,
    /// Arguments that must be present.
    pub required: Vec<&'static str>,
}

/// The full tool list, in upstream's order, with the ghost foundation last.
#[must_use]
pub fn tool_defs() -> Vec<ToolDef> {
    let places = crate::law::PLACES
        .iter()
        .map(|(key, _, _)| *key)
        .collect::<Vec<_>>()
        .join(", ");
    let mut defs = broker_tool_defs(&places);
    defs.extend(broker_tool_defs_more());
    defs.extend(ghost_tool_defs());
    defs
}

fn broker_tool_defs(places: &str) -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "broker_status",
            description: "Where things stand: who the person is, how many brokers are known, how many letters are out and what came back.".to_string(),
            properties: vec![],
            required: vec![],
        },
        ToolDef {
            name: "broker_setup",
            description: format!(
                "Save who the person is. Ask them for every value; never guess a name, email or place. place is one of: {places}."
            ),
            properties: vec![
                ("name", "Full legal name"),
                ("email", "Their own email address; brokers reply here, and letters are sent from it"),
                ("email2", "Optional second email brokers may also hold; leave out if none"),
                ("city", "City"),
                ("region", "State or province"),
                ("country", "Country"),
                ("place", "Which law applies"),
            ],
            required: vec!["name", "email", "place"],
        },
        ToolDef {
            name: "broker_import",
            description: "Download the public data broker registries (California's live; Oregon and Texas ride along in the shipped list).".to_string(),
            properties: vec![],
            required: vec![],
        },
        ToolDef {
            name: "broker_add",
            description: "Add one broker by hand. Use only a privacy email address published on the broker's own site.".to_string(),
            properties: vec![
                ("name", "Broker name"),
                ("email", "Privacy email address"),
                ("website", "Website"),
            ],
            required: vec!["name", "email"],
        },
        ToolDef {
            name: "broker_find",
            description: "Look through the broker list by name. Use it to show the person who is on the list before any letter is written.".to_string(),
            properties: vec![("text", "Part of a broker name; leave out to see the first 50")],
            required: vec![],
        },
        ToolDef {
            name: "broker_skip",
            description: "Leave out every broker whose name contains the text, so it is never written to. The person decides who gets a letter. Set undo to \"yes\" to put them back.".to_string(),
            properties: vec![
                ("text", "Part of a broker name"),
                ("undo", "\"yes\" to stop skipping them"),
            ],
            required: vec!["text"],
        },
    ]
}

/// The broker tools' second half: writing, sending, and reading replies.
fn broker_tool_defs_more() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "broker_letters",
            description: "Write deletion and opt-out letters for brokers not yet asked. Returns each letter and its draft file. Sends nothing. Each letter gives the broker the person's name, email address and city, and nothing else.".to_string(),
            properties: vec![
                ("limit", "How many (default 20)"),
                ("match", "Only brokers whose name contains this text"),
            ],
            required: vec![],
        },
        ToolDef {
            name: "broker_forms",
            description: "For brokers that answered \"use our form\", or publish no email address: returns each broker's own form page and the exact values to enter. If you have a browser tool you may open the page and fill the fields while the person watches; the person completes any CAPTCHA and presses submit themselves. Enter only the values given. Never upload an identity document. Afterwards call broker_mark_sent.".to_string(),
            properties: vec![("limit", "How many (default 10)")],
            required: vec![],
        },
        ToolDef {
            name: "broker_noid",
            description: "Call this when a broker's form will not go through without a photo of the person's identity document. Never upload one. The request carries on by email, or the tool says where to complain.".to_string(),
            properties: vec![("ref", "Request reference")],
            required: vec!["ref"],
        },
        ToolDef {
            name: "broker_send",
            description: "Send the written letters through the campaign mailbox. Gated: an operator must first approve this batch out of band (ghost-mcp approve, naming the broker set, the count and the mailbox); without a covering approval the gate refuses and nothing is sent. Also needs the mailbox credential in the server environment. Without either, give the person the send page from broker_letters.".to_string(),
            properties: vec![("limit", "How many first letters (default 20); follow-ups always go first")],
            required: vec![],
        },
        ToolDef {
            name: "broker_mark_sent",
            description: "Record that the person sent these letters themselves.".to_string(),
            properties: vec![("refs", "Comma-separated references, or \"all\"")],
            required: vec!["refs"],
        },
        ToolDef {
            name: "broker_read_reply",
            description: "Give it a broker's reply text. It says what the reply means and writes the answer to send, if one is needed. Never click links in a reply and never send an identity document.".to_string(),
            properties: vec![
                ("ref", "Request reference, like req-1a2b3c4d. Leave out if the reply text contains it."),
                ("text", "The reply text, including its subject line"),
            ],
            required: vec!["text"],
        },
        ToolDef {
            name: "broker_routine",
            description: "Do everything that needs no decision in one call: refresh the broker list, write the next letters, write reminders for late brokers and rebuild the pages. Sends nothing — sending is broker_send, under the gate. Good for a regular check-in.".to_string(),
            properties: vec![("limit", "How many new letters (default 20)")],
            required: vec![],
        },
        ToolDef {
            name: "broker_teach",
            description: format!(
                "When broker_read_reply says \"unclear\" and you can see what the reply means, teach the tool so it reads the next one itself. Give the meaning and 2 to 12 plain words copied from the reply that carry it. Never include a name, number, address or link. Then read the reply again. One of: {}.",
                classify::teachable_kinds()
            ),
            properties: vec![
                ("kind", "What the reply meant"),
                ("phrase", "A few words from the reply"),
            ],
            required: vec!["kind", "phrase"],
        },
        ToolDef {
            name: "broker_more",
            description: "Free official steps beyond data brokers for where the person lives: do-not-call lists, credit freezes and the like. Each was read on the official page it links to. Tell the person about them; do none of them yourself.".to_string(),
            properties: vec![],
            required: vec![],
        },
        ToolDef {
            name: "broker_apps",
            description: "Social media, shops and big tech, with each company's own privacy, data download and account deletion pages. These are never written to unless the person names one: then call broker_letters with match. That letter leaves the person's account alone. You cannot ask for an account to be deleted; only the person can.".to_string(),
            properties: vec![("text", "Part of a company name; leave out for all")],
            required: vec![],
        },
        ToolDef {
            name: "broker_chase",
            description: "Write reminders for brokers past their deadline, and list where to complain about the ones that refused twice. The reminders are drafts: sending them goes through broker_send, under the same per-batch approval as first letters.".to_string(),
            properties: vec![],
            required: vec![],
        },
    ]
}

/// The Ghost foundation tools: deliberately small and read-only.
fn ghost_tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "ghost_status",
            description: "Read-only status of the Ghost mail server itself, from its exported account configuration. Says plainly when Ghost is not present on this host.".to_string(),
            properties: vec![],
            required: vec![],
        },
        ToolDef {
            name: "ghost_identities",
            description: "List the identities Ghost knows: its virtual accounts (vaccounts) and aliases (valias), read-only.".to_string(),
            properties: vec![],
            required: vec![],
        },
    ]
}

fn arg_str(args: &Value, key: &str) -> String {
    match args.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

fn arg_limit(args: &Value, default: usize) -> Result<usize> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .ok_or_else(|| Error::fault("limit must be a whole number")),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(default),
        Some(Value::String(text)) => text
            .trim()
            .parse::<usize>()
            .map_err(|_| Error::fault(format!("limit is not a number: {text}"))),
        Some(_) => Err(Error::fault("limit must be a number")),
    }
}

/// Dispatch one tool call. The server wraps the outcome: a `Fault` is
/// shown as its plain message; anything else is reported as a failure
/// with its reason — upstream's MCP error discipline.
///
/// # Errors
/// Whatever the tool raised; state is saved only on success.
pub fn dispatch(cx: &mut ToolCx<'_>, name: &str, args: &Value) -> Result<Value> {
    // The ghost foundation reads no campaign state.
    match name {
        "ghost_status" => return ghost::ghost_status(),
        "ghost_identities" => return ghost::ghost_identities(),
        _ => {}
    }
    let mut state = cx.store.load_state()?;
    let out = dispatch_broker(cx, &mut state, name, args)?;
    cx.store.save_state(&state)?;
    Ok(out)
}

fn dispatch_broker(
    cx: &mut ToolCx<'_>,
    state: &mut State,
    name: &str,
    args: &Value,
) -> Result<Value> {
    match name {
        "broker_status" => Ok(engine::status(state, cx.env.now)),
        "broker_setup" => {
            let profile = engine::set_profile(
                state,
                &arg_str(args, "name"),
                &arg_str(args, "email"),
                &arg_str(args, "city"),
                &arg_str(args, "region"),
                &arg_str(args, "country"),
                &arg_str(args, "place"),
                &arg_str(args, "email2"),
            )?;
            let mut out = serde_json::to_value(&profile)?;
            if profile.place == "california" {
                out["tell_the_person"] = json!(crate::law::DROP_TIP);
            }
            Ok(out)
        }
        "broker_import" => {
            let mut out = engine::load_brokers(state, cx.env, cx.fetcher)?;
            out["credit"] = json!(registry_credit());
            Ok(out)
        }
        "broker_add" => Ok(json!({
            "added": engine::add_broker(
                state,
                cx.env,
                &arg_str(args, "name"),
                &arg_str(args, "email"),
                &arg_str(args, "website"),
            )?,
        })),
        "broker_find" => Ok(engine::find_brokers(state, &arg_str(args, "text"), 50)),
        "broker_skip" => {
            let undo_word = arg_str(args, "undo").trim().to_lowercase();
            let undo = matches!(undo_word.as_str(), "yes" | "true" | "1");
            engine::skip_brokers(state, &arg_str(args, "text"), undo)
        }
        "broker_letters" => tool_letters(cx, state, args),
        "broker_forms" => tool_forms(cx, state, args),
        "broker_noid" => engine::form_demands_id(state, cx.store, cx.env, &arg_str(args, "ref")),
        "broker_send" => send_gated(cx, state, arg_limit(args, 20)?),
        "broker_mark_sent" => {
            let refs = parse_refs(args);
            Ok(json!({ "marked_sent": engine::record_sent(state, cx.env.now, refs) }))
        }
        "broker_read_reply" => engine::read_reply(
            state,
            cx.store,
            cx.env,
            &arg_str(args, "ref"),
            &arg_str(args, "text"),
        ),
        "broker_routine" => {
            engine::routine(state, cx.store, cx.env, cx.fetcher, arg_limit(args, 20)?)
        }
        "broker_teach" => classify::teach(state, &arg_str(args, "kind"), &arg_str(args, "phrase")),
        "broker_more" => Ok(json!({ "steps": engine::more_steps(state)? })),
        "broker_apps" => Ok(json!({ "platforms": engine::apps(state, &arg_str(args, "text")) })),
        "broker_chase" => {
            let mut out = engine::chase(state, cx.store, cx.env)?;
            out["send_page"] = json!(pages::write_send_page(state, cx.store)?);
            Ok(out)
        }
        _ => Err(Error::fault(format!("Unknown tool: {name}"))),
    }
}

fn tool_letters(cx: &mut ToolCx<'_>, state: &mut State, args: &Value) -> Result<Value> {
    let made = engine::prepare(
        state,
        cx.store,
        cx.env,
        &PrepareOptions {
            limit: arg_limit(args, 20)?,
            match_: arg_str(args, "match"),
            forms: false,
            everything: false,
        },
    )?;
    let letters: Vec<Value> = made
        .iter()
        .map(|request| {
            let broker = state
                .brokers
                .get(&request.broker)
                .cloned()
                .unwrap_or_default();
            json!({
                "ref": request.ref_,
                "to": broker.email,
                "broker": broker.name,
                "subject": request.subject,
                "draft": request.draft.clone().unwrap_or_default(),
            })
        })
        .collect();
    Ok(json!({
        "written": letters.len(),
        "letters": letters,
        "send_page": pages::write_send_page(state, cx.store)?,
        "next": "The person opens send_page in a browser and clicks one button per letter (free, no setup), then you call broker_mark_sent. Or use broker_send, which needs the mailbox credential in the server environment and an operator approval covering the batch.",
    }))
}

fn tool_forms(cx: &mut ToolCx<'_>, state: &mut State, args: &Value) -> Result<Value> {
    engine::prepare_forms(state, cx.store, cx.env, arg_limit(args, 10)?)?;
    let profile = engine::need_profile(state)?.clone();
    let mut enter = serde_json::Map::new();
    enter.insert("name".to_string(), json!(profile.name));
    enter.insert("email".to_string(), json!(profile.email));
    if let Some(email2) = &profile.email2 {
        enter.insert("email2".to_string(), json!(email2));
    }
    enter.insert("city".to_string(), json!(profile.city));
    enter.insert("region".to_string(), json!(profile.region));
    enter.insert("country".to_string(), json!(profile.country));
    let forms: Vec<Value> = state
        .requests
        .iter()
        .filter(|request| request.form_waiting())
        .map(|request| {
            let broker = state
                .brokers
                .get(&request.broker)
                .cloned()
                .unwrap_or_default();
            let mut enter = enter.clone();
            enter.insert("request_text".to_string(), json!(request.body));
            json!({
                "ref": request.ref_,
                "broker": broker.name,
                "form_page": crate::registry::form_url(&broker),
                "enter": enter,
            })
        })
        .collect();
    Ok(json!({
        "forms": forms,
        "page_for_the_person": pages::write_forms_page(state, cx.store)?,
    }))
}

fn parse_refs(args: &Value) -> Vec<String> {
    match args.get("refs") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|text| text.trim().to_string()))
            .filter(|text| !text.is_empty())
            .collect(),
        _ => arg_str(args, "refs")
            .split(',')
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect(),
    }
}

/// `broker_send`, through the gate. Order of refusals is deliberate and
/// matches upstream's shape where it applies: no profile → setup fault;
/// no credential → the structured secret-unavailable answer with the send
/// page; nothing waiting → an empty success (no approval needed to send
/// nothing); a batch with no covering approval → the gate's refusal,
/// logged. Only then does anything touch SMTP.
fn send_gated(cx: &mut ToolCx<'_>, state: &mut State, limit: usize) -> Result<Value> {
    let profile = engine::need_profile(state)?.clone();
    let password = match &cx.smtp_password {
        Some(password) if !password.is_empty() => password.clone(),
        _ => {
            let page = pages::write_send_page(state, cx.store)?;
            return Err(Error::fault(format!(
                "Sending from here needs {SMTP_PASS_ENV} set to the campaign mailbox credential, which only the operator can provide. Without it, give them the send page: {page}"
            )));
        }
    };
    // The batch the gate must judge: the same selection send_all makes —
    // follow-ups first (all of them), then up to `limit` first letters.
    let waiting = engine::unsent(state);
    let follow_ups: Vec<_> = waiting
        .iter()
        .filter(|item| item.label != "request")
        .collect();
    let firsts: Vec<_> = waiting
        .iter()
        .filter(|item| item.label == "request")
        .take(limit)
        .collect();
    let batch_items: Vec<_> = follow_ups.iter().chain(firsts.iter()).collect();
    if batch_items.is_empty() {
        return Ok(json!({ "sent": [] }));
    }
    let brokers: Vec<String> = batch_items
        .iter()
        .map(|item| {
            state
                .request(&item.ref_)
                .map(|request| request.broker.clone())
                .unwrap_or_default()
        })
        .collect();
    let batch = Batch {
        brokers,
        count: batch_items.len(),
        mailbox: profile.email.clone(),
    };
    let approval = gate::check_and_consume(cx.store, cx.env.now, &batch)?;
    let sent = engine::send_all(
        state,
        cx.store,
        cx.env,
        cx.smtp,
        Some(&password),
        limit,
        cx.pace,
    )?;
    gate::log_sent(cx.store, cx.env.now, &approval, &sent);
    Ok(json!({ "sent": sent }))
}
