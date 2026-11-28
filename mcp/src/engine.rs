//! The campaign engine: upstream's work functions, ported one for one.
//!
//! Everything here is deterministic given an `Env`: the clock, the reference
//! generator, the registry fetcher and the mail transports are all injected,
//! which is what lets the test suite replay the Python reference's scenarios
//! exactly and lets the dry-run prove zero network egress.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use crate::classify;
use crate::error::{Error, Result};
use crate::law;
use crate::letters::{self, Ask};
use crate::mail::{self, ImapTransport, Outgoing, SmtpTransport};
use crate::model::{Broker, MailItem, Profile, Request, State};
use crate::registry::{self, Fetcher, SeedData};
use crate::store::Store;
use crate::text::{capitalize_py, collapse_ws, day_str, trunc_chars};

/// The injected environment: everything the engine needs from the world
/// except the mail transports, which are passed per call.
pub struct Env {
    /// Current time, epoch seconds.
    pub now: i64,
    /// Generates the 8 lowercase hex characters of a fresh reference or key.
    pub hex8: Box<dyn FnMut() -> String + Send>,
    /// The bundled seed data (broker list, platforms, learned phrases).
    pub seed: SeedData,
    /// The registry sources in force. Production uses `registry::SOURCES`;
    /// tests substitute lowered `least` thresholds, exactly as upstream's
    /// suite patches its SOURCES table.
    pub sources: Vec<registry::Source>,
}

impl Env {
    /// An environment with the production sources and the embedded seed.
    #[must_use]
    pub fn new(now: i64, hex8: Box<dyn FnMut() -> String + Send>) -> Self {
        Self {
            now,
            hex8,
            seed: registry::seed_data(),
            sources: registry::SOURCES.to_vec(),
        }
    }

    /// A fresh request reference: `req-xxxxxxxx`.
    pub fn new_ref(&mut self) -> String {
        format!("req-{}", (self.hex8)())
    }

    /// The classifier's full rule set: the person's taught rules first, then
    /// the bundled community rules (upstream checks them in that order).
    pub fn learned_rules(&self, state: &State) -> Vec<(String, String)> {
        let mut rules = state.learned.clone();
        if let Some(bundled) = self.seed.learned.as_array() {
            for pair in bundled {
                if let (Some(kind), Some(phrase)) = (
                    pair.get(0).and_then(Value::as_str),
                    pair.get(1).and_then(Value::as_str),
                ) {
                    rules.push((kind.to_string(), phrase.to_string()));
                }
            }
        }
        rules
    }
}

/// Production randomness for references: 4 bytes from the OS, hex-encoded.
///
/// # Panics
/// If the OS randomness source is unavailable, which no healthy host
/// allows; there is no honest fallback for a unique reference.
#[must_use]
pub fn os_hex8() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("OS randomness is available");
    let mut out = String::with_capacity(8);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// ---------------------------------------------------------------- profile

/// Save who the person is. Only the minimum is kept — the profile type has
/// no field for a street address, a birthday, or an ID, by design.
///
/// # Errors
/// `Fault` naming the first check that fails, in upstream's order and words.
///
/// # Panics
/// Only if the static email pattern fails to compile — a build
/// defect, never a runtime condition.
// The argument list mirrors upstream's `set_profile` one for one; the
// fields are the profile's own and grouping them would only hide that.
#[allow(clippy::too_many_arguments)]
pub fn set_profile(
    state: &mut State,
    name: &str,
    email: &str,
    city: &str,
    region: &str,
    country: &str,
    place: &str,
    email2: &str,
) -> Result<Profile> {
    static EMAIL_SHAPE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let shape = EMAIL_SHAPE
        .get_or_init(|| Regex::new(r"^[^@\s]+@[^@\s]+\.[^@\s]+$").expect("static pattern"));
    let name = collapse_ws(name);
    let email = email.trim().to_string();
    let email2 = email2.trim().to_string();
    let checks: [(bool, String); 4] = [
        (
            name.split_whitespace().count() >= 2,
            "Use your full legal name, first and last. Brokers file you under it.".to_string(),
        ),
        (
            shape.is_match(&email)
                && shape.is_match(if email2.is_empty() { &email } else { &email2 }),
            "That does not look like an email address.".to_string(),
        ),
        (
            email2.to_lowercase() != email.to_lowercase(),
            "The other email has to be different from the first one.".to_string(),
        ),
        (
            law::is_place(place),
            format!(
                "Where you live must be one of: {}",
                law::place_keys_joined()
            ),
        ),
    ];
    for (fine, why) in &checks {
        if !fine {
            return Err(Error::fault(why.clone()));
        }
    }
    let profile = Profile {
        name,
        email,
        email2: if email2.is_empty() {
            None
        } else {
            Some(email2)
        },
        city: city.trim().to_string(),
        region: region.trim().to_string(),
        country: country.trim().to_string(),
        place: place.to_string(),
    };
    state.profile = Some(profile.clone());
    Ok(profile)
}

/// The saved profile, or the plain instruction to run setup first.
///
/// # Errors
/// `Fault` when no profile has been saved yet.
pub fn need_profile(state: &State) -> Result<&Profile> {
    state
        .profile
        .as_ref()
        .ok_or_else(|| Error::fault("Tell me who you are first: run \"setup\"."))
}

/// The law key for the person's place.
///
/// # Errors
/// `Fault` when no profile has been saved yet.
pub fn law_of(state: &State) -> Result<&'static str> {
    let profile = need_profile(state)?;
    law::law_key_for_place(&profile.place)
        .ok_or_else(|| Error::fault("The saved profile names an unknown place."))
}

/// Free official steps beyond data brokers, for where the person lives.
///
/// # Errors
/// `Fault` when no profile has been saved yet.
pub fn more_steps(state: &State) -> Result<Vec<&'static str>> {
    let profile = need_profile(state)?;
    Ok(law::more_steps_for(&profile.place))
}

// ---------------------------------------------------------------- the list

/// Merge freshly found brokers into the state, per-field, new values
/// winning (upstream `take`).
pub fn take(state: &mut State, found: &BTreeMap<String, Broker>) -> Value {
    let added = found
        .keys()
        .filter(|key| !state.brokers.contains_key(*key))
        .count();
    for (key, broker) in found {
        let entry = state.brokers.entry(key.clone()).or_default();
        entry.name.clone_from(&broker.name);
        entry.email.clone_from(&broker.email);
        entry.website.clone_from(&broker.website);
        entry.rights_url.clone_from(&broker.rights_url);
        entry.source.clone_from(&broker.source);
        if broker.same_as.is_some() {
            entry.same_as.clone_from(&broker.same_as);
        }
        if broker.delete_url.is_some() {
            entry.delete_url.clone_from(&broker.delete_url);
        }
        if broker.export_url.is_some() {
            entry.export_url.clone_from(&broker.export_url);
        }
    }
    json!({
        "in_registry": found.len(),
        "new": added,
        "with_email": found.values().filter(|broker| !broker.email.is_empty()).count(),
    })
}

/// Get the broker list: live from every registry, with the copy shipped
/// with this tool standing in for any registry that cannot be reached.
///
/// # Errors
/// Infallible in practice: registry problems are reported inside
/// the result value, never raised.
pub fn load_brokers(state: &mut State, env: &Env, fetcher: &dyn Fetcher) -> Result<Value> {
    let (gathered, problems) = registry::gather(
        &env.seed.bundled,
        fetcher,
        false,
        &BTreeMap::new(),
        env.now,
        &env.seed,
        &env.sources,
    );
    let found = registry::usable(&gathered.brokers);
    if found.is_empty() {
        return Err(Error::fault(
            "Could not reach any registry and there is no bundled list. Check your connection and try again.",
        ));
    }
    let live = env
        .sources
        .iter()
        .filter(|source| !source.url.is_empty())
        .count();
    let from = if problems.len() < live {
        "the live registry and the list shipped with this tool"
    } else {
        "the list shipped with this tool"
    };
    let mut out = take(state, &found);
    out["from"] = json!(from);
    Ok(out)
}

/// Import brokers: with `text`, read one California registry file (the
/// tests' route); without, fetch every source.
///
/// # Errors
/// `Fault` when the text does not parse, or yields too few brokers
/// to be a registry.
pub fn import_registry(
    state: &mut State,
    env: &Env,
    fetcher: &dyn Fetcher,
    text: Option<&str>,
) -> Result<Value> {
    match text {
        None => load_brokers(state, env, fetcher),
        Some(text) => {
            let found = registry::read_registry(text)?;
            if found.len() < 20 {
                return Err(Error::fault(
                    "The registry returned almost nothing, so nothing was imported.",
                ));
            }
            Ok(take(state, &found))
        }
    }
}

/// Add one broker by hand. Returns its key.
///
/// # Errors
/// `Fault` naming the first missing piece.
pub fn add_broker(
    state: &mut State,
    env: &mut Env,
    name: &str,
    email: &str,
    website: &str,
) -> Result<String> {
    let name = collapse_ws(name);
    let email = registry::clean_email(email);
    if name.is_empty() || email.is_empty() {
        return Err(Error::fault(
            "A broker needs a name and a privacy email address.",
        ));
    }
    let key = format!("me-{}", (env.hex8)());
    state.brokers.insert(
        key.clone(),
        Broker {
            name,
            email,
            website: website.trim().to_string(),
            rights_url: String::new(),
            source: "added by you".to_string(),
            ..Broker::default()
        },
    );
    Ok(key)
}

/// Look through the list by name, so the person can see who is on it before
/// anyone is written to.
pub fn find_brokers(state: &State, text: &str, limit: usize) -> Value {
    let asked: HashSet<&str> = state
        .requests
        .iter()
        .map(|request| request.broker.as_str())
        .collect();
    let skipped: HashSet<&str> = state.skip.iter().map(String::as_str).collect();
    let want = text.trim().to_lowercase();
    let mut sorted: Vec<(&String, &Broker)> = state.brokers.iter().collect();
    sorted.sort_by_key(|(_, broker)| broker.name.to_lowercase());
    let found: Vec<Value> = sorted
        .into_iter()
        .filter(|(_, broker)| broker.name.to_lowercase().contains(&want))
        .map(|(key, broker)| {
            json!({
                "name": broker.name,
                "email": broker.email,
                "website": broker.website,
                "from": broker.source,
                "status": if skipped.contains(key.as_str()) {
                    "skipped by you"
                } else if asked.contains(key.as_str()) {
                    "already asked"
                } else {
                    "not asked yet"
                },
            })
        })
        .collect();
    json!({"matching": found.len(), "brokers": found.into_iter().take(limit).collect::<Vec<_>>()})
}

/// Leave brokers out: a skipped broker is never written to, and a letter
/// already written for it but not yet sent is thrown away. A letter already
/// sent is never thrown away.
///
/// # Errors
/// Infallible in practice; the fallible shape matches the other
/// tools.
pub fn skip_brokers(state: &mut State, text: &str, undo: bool) -> Result<Value> {
    let want = text.trim().to_lowercase();
    if want.is_empty() {
        return Err(Error::fault("Say which brokers: a word from their name."));
    }
    let keys: Vec<String> = state
        .brokers
        .iter()
        .filter(|(_, broker)| broker.name.to_lowercase().contains(&want))
        .map(|(key, _)| key.clone())
        .collect();
    let mut skipped: HashSet<String> = state.skip.iter().cloned().collect();
    if undo {
        for key in &keys {
            skipped.remove(key);
        }
    } else {
        for key in &keys {
            skipped.insert(key.clone());
        }
        let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
        state.requests.retain(|request| {
            !(key_set.contains(request.broker.as_str())
                && request.state == "draft"
                && request.sent_at == 0)
        });
    }
    let mut skip_sorted: Vec<String> = skipped.into_iter().collect();
    skip_sorted.sort();
    state.skip = skip_sorted;
    let mut names: Vec<String> = keys
        .iter()
        .map(|key| state.brokers[key].name.clone())
        .collect();
    names.sort();
    Ok(json!({"brokers": names, "skipped_now": !undo}))
}

// ---------------------------------------------------------------- letters

/// Options for `prepare`, grouped because upstream's four parameters are
/// four separate decisions.
#[derive(Debug, Clone, Default)]
pub struct PrepareOptions {
    /// How many letters at most.
    pub limit: usize,
    /// Only brokers whose name contains this text (case-insensitive).
    pub match_: String,
    /// Write form sheets for brokers with no email, instead of letters.
    pub forms: bool,
    /// For a named platform only: ask for everything, account included.
    /// Settable by a person at a terminal; no tool surface sets it.
    pub everything: bool,
}

/// Write first letters (or form sheets) for brokers not yet asked. Returns
/// the requests written, in the order they were written.
///
/// # Errors
/// `Fault` when no profile has been saved; I/O faults writing
/// drafts.
pub fn prepare(
    state: &mut State,
    store: &Store,
    env: &mut Env,
    options: &PrepareOptions,
) -> Result<Vec<Request>> {
    let profile = need_profile(state)?.clone();
    let law_key = law_of(state)?;
    let asked: HashSet<String> = state
        .requests
        .iter()
        .filter(|request| {
            options.forms
                || !matches!(request.state.as_str(), "done" | "no_record")
                || request.sent_at > env.now - law::AGAIN_DAYS * law::DAY
        })
        .map(|request| request.broker.clone())
        .collect();
    let skipped: HashSet<&str> = state.skip.iter().map(String::as_str).collect();
    let want = options.match_.trim().to_lowercase();
    let mut sorted: Vec<(&String, &Broker)> = state.brokers.iter().collect();
    sorted.sort_by_key(|(_, broker)| broker.name.to_lowercase());
    let order: Vec<(String, Broker)> = sorted
        .into_iter()
        .map(|(k, b)| (k.clone(), b.clone()))
        .collect();
    let mut made: Vec<Request> = Vec::new();
    for (key, broker) in &order {
        if made.len() >= options.limit {
            break;
        }
        let skip = asked.contains(key)
            || skipped.contains(key.as_str())
            || !broker.name.to_lowercase().contains(&want)
            || (key.starts_with("app-") && want.is_empty())
            || if options.forms {
                !broker.email.is_empty() || registry::form_url(broker).is_empty()
            } else {
                broker.email.is_empty()
            };
        if skip {
            continue;
        }
        let ref_ = env.new_ref();
        let (subject, body) = if options.forms {
            (
                format!("{} [{}]", law::law_name(law_key), ref_),
                letters::form_text(&profile, law_key, &ref_),
            )
        } else {
            let ask = if key.starts_with("app-") {
                if options.everything {
                    Ask::PlatformAll
                } else {
                    Ask::PlatformKeep
                }
            } else {
                Ask::Broker
            };
            letters::first_letter(&profile, broker, law_key, &ref_, ask)
        };
        let mut request = Request {
            ref_: ref_.clone(),
            broker: key.clone(),
            law: law_key.to_string(),
            state: "draft".to_string(),
            subject,
            body,
            sent_at: 0,
            due_at: 0,
            answers: Vec::new(),
            via: None,
            draft: None,
            reminded: None,
            notice_due: None,
            log: Vec::new(),
        };
        if options.forms {
            request.via = Some("form".to_string());
            request.log_line(env.now, "Form sheet written.");
        } else {
            request.draft = Some(store.write_draft(
                &profile.email,
                &broker.email,
                &request.subject,
                &request.body,
                &ref_,
                "request",
            )?);
            request.log_line(env.now, "Letter written.");
        }
        state.requests.push(request.clone());
        made.push(request);
    }
    Ok(made)
}

/// Form sheets for brokers with no email address.
///
/// # Errors
/// `Fault` when no profile has been saved; I/O faults writing
/// drafts.
pub fn prepare_forms(
    state: &mut State,
    store: &Store,
    env: &mut Env,
    limit: usize,
) -> Result<Vec<Request>> {
    prepare(
        state,
        store,
        env,
        &PrepareOptions {
            limit,
            forms: true,
            ..PrepareOptions::default()
        },
    )
}

/// One email waiting to go, with its broker's name resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsentItem {
    /// The request it belongs to.
    pub ref_: String,
    /// `request`, or the follow-up's label.
    pub label: String,
    /// Recipient.
    pub to: String,
    /// Subject.
    pub subject: String,
    /// Body.
    pub body: String,
    /// The broker's name.
    pub broker: String,
}

/// Every email waiting to go: first letters, then answers, reminders and
/// final notices.
#[must_use]
pub fn unsent(state: &State) -> Vec<UnsentItem> {
    let mut items: Vec<UnsentItem> = state
        .requests
        .iter()
        .filter(|request| request.state == "draft" && request.via.as_deref() != Some("form"))
        .filter_map(|request| {
            let broker = state.brokers.get(&request.broker)?;
            Some(UnsentItem {
                ref_: request.ref_.clone(),
                label: "request".to_string(),
                to: broker.email.clone(),
                subject: request.subject.clone(),
                body: request.body.clone(),
                broker: broker.name.clone(),
            })
        })
        .collect();
    for item in &state.mail {
        if let Some(request) = state.request(&item.ref_)
            && let Some(broker) = state.brokers.get(&request.broker)
        {
            items.push(UnsentItem {
                ref_: item.ref_.clone(),
                label: item.label.clone(),
                to: item.to.clone(),
                subject: item.subject.clone(),
                body: item.body.clone(),
                broker: broker.name.clone(),
            });
        }
    }
    items
}

/// Put a follow-up email in the queue and write it as a draft file too.
/// Returns the draft path.
///
/// # Errors
/// I/O faults writing the draft file.
// The argument list mirrors upstream's `queue()` one for one: a letter's
// parts, named separately because callers build them separately.
#[allow(clippy::too_many_arguments)]
pub fn queue(
    state: &mut State,
    store: &Store,
    profile: &Profile,
    broker: &Broker,
    ref_: &str,
    label: &str,
    subject: &str,
    body: &str,
) -> Result<String> {
    state.mail.push(MailItem {
        ref_: ref_.to_string(),
        label: label.to_string(),
        to: broker.email.clone(),
        subject: subject.to_string(),
        body: body.to_string(),
    });
    store.write_draft(&profile.email, &broker.email, subject, body, ref_, label)
}

/// Record that letters were sent (by the person, or by the send path the
/// moment the server accepted each one). Returns the refs newly marked.
pub fn mark_sent(state: &mut State, now: i64, refs: &[String]) -> Vec<String> {
    state.mail.retain(|item| !refs.contains(&item.ref_));
    let mut done = Vec::new();
    for ref_ in refs {
        let Some(request) = state.request_mut(ref_) else {
            continue;
        };
        if !matches!(request.state.as_str(), "draft" | "form") {
            continue;
        }
        let words = if request.form_waiting() {
            "Form submitted"
        } else {
            "Sent"
        };
        request.state = "sent".to_string();
        if request.sent_at == 0 {
            request.sent_at = now;
        }
        request.due_at = now + law::deadline_days(&request.law.clone()) * law::DAY;
        let due = request.due_at;
        request.log_line(now, &format!("{words}. They have until {}.", day_str(due)));
        done.push(ref_.clone());
    }
    done
}

/// `mark_sent` with the person's shorthand: `all` means every drafted
/// letter (and clears the follow-up queue, as upstream does).
pub fn record_sent(state: &mut State, now: i64, refs: Vec<String>) -> Vec<String> {
    let refs = if refs == ["all"] {
        let all: Vec<String> = state
            .requests
            .iter()
            .filter(|request| request.state == "draft" && request.via.as_deref() != Some("form"))
            .map(|request| request.ref_.clone())
            .collect();
        state.mail.clear();
        all
    } else {
        refs
    };
    mark_sent(state, now, &refs)
}

// ---------------------------------------------------------------- sending

/// Send what is waiting: follow-ups first, then first letters, up to
/// `limit` letters. Each one is recorded the moment the mail server accepts
/// it and the record is saved, so stopping half way never sends anything
/// twice. `password` falls back to the environment, then to empty (which
/// the server will refuse — as an auth failure, explained, never a crash).
///
/// # Errors
/// `Fault` with upstream's wording: the help text when the provider is
/// unknown, the partial-send report when a batch stops half way, the
/// plain-language explanation otherwise.
#[allow(clippy::too_many_arguments)]
pub fn send_all(
    state: &mut State,
    store: &Store,
    env: &Env,
    smtp: &mut dyn SmtpTransport,
    password: Option<&str>,
    limit: usize,
    pace: &mut dyn FnMut(),
) -> Result<Vec<String>> {
    let profile = need_profile(state)?.clone();
    let host = mail::smtp_host(&profile);
    if host.is_empty() {
        return Err(Error::fault(mail::SMTP_HELP));
    }
    let waiting = unsent(state);
    let mut items: Vec<UnsentItem> = waiting
        .iter()
        .filter(|item| item.label != "request")
        .cloned()
        .collect();
    items.extend(
        waiting
            .iter()
            .filter(|item| item.label == "request")
            .take(limit)
            .cloned(),
    );
    let outgoing: Vec<Outgoing> = items
        .iter()
        .map(|item| Outgoing {
            from: profile.email.clone(),
            to: item.to.clone(),
            subject: item.subject.clone(),
            body: item.body.clone(),
        })
        .collect();
    let password = password
        .map(str::to_string)
        .or_else(|| std::env::var(mail::SMTP_PASS_ENV).ok())
        .unwrap_or_default();
    let mut done: Vec<String> = Vec::new();
    let mut next = 0usize;
    let result = {
        let mut on_sent = |_: &Outgoing| {
            let item = items[next].clone();
            next += 1;
            if item.label == "request" {
                mark_sent(state, env.now, std::slice::from_ref(&item.ref_));
            } else {
                state
                    .mail
                    .retain(|queued| !(queued.ref_ == item.ref_ && queued.label == item.label));
                if let Some(request) = state.request_mut(&item.ref_) {
                    let label = capitalize_py(&item.label.replace(['-', '_'], " "));
                    request.log_line(env.now, &format!("{label} sent."));
                }
            }
            done.push(if item.label == "request" {
                item.ref_.clone()
            } else {
                format!("{} ({})", item.ref_, item.label)
            });
            let _ = store.save_state(state);
        };
        smtp.send_batch(
            &host,
            mail::smtp_port(),
            &mail::smtp_user(&profile),
            &password,
            &outgoing,
            pace,
            &mut on_sent,
        )
    };
    match result {
        Ok(()) => Ok(done),
        Err(failure) => {
            if done.is_empty() {
                Err(Error::fault(mail::explain_smtp(&failure)))
            } else {
                Err(Error::fault(format!(
                    "{} sent and recorded, then it stopped: {} Run \"send\" again for the rest; nothing will be sent twice.",
                    done.len(),
                    mail::explain_smtp(&failure)
                )))
            }
        }
    }
}

// ---------------------------------------------------------------- replies

/// Find the request a reply belongs to: replies quote the subject line,
/// and the subject line carries the reference.
///
/// # Panics
/// Only if the static reference pattern fails to compile — a build
/// defect, never a runtime condition.
pub fn find_ref(state: &State, text: &str) -> Option<String> {
    static REF_SHAPE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let shape = REF_SHAPE.get_or_init(|| Regex::new(r"req-[0-9a-f]{8}").expect("static pattern"));
    let lowered = text.to_lowercase();
    shape
        .find_iter(&lowered)
        .map(|found| found.as_str().to_string())
        .find(|candidate| state.request(candidate).is_some())
}

/// What reading one reply produced, before JSON shaping.
struct ReplyOutcome {
    value: Value,
}

/// Record a broker's reply and say what to do. Returns the result object
/// upstream returns: what it meant, and the answer to send if there is one.
///
/// # Errors
/// `Fault` for an empty paste, an unidentifiable request, an unknown
/// reference, or a letter that has not been sent yet.
pub fn read_reply(
    state: &mut State,
    store: &Store,
    env: &Env,
    ref_arg: &str,
    text: &str,
) -> Result<Value> {
    let profile = need_profile(state)?.clone();
    if text.trim().is_empty() {
        return Err(Error::fault(
            "That reply is empty. Paste what the broker wrote.",
        ));
    }
    let ref_ = if ref_arg.trim().is_empty() {
        find_ref(state, text).ok_or_else(|| {
            Error::fault(
                "I cannot tell which request this reply is about. Give the reference: it is in the subject line and looks like req-1a2b3c4d.",
            )
        })?
    } else {
        ref_arg.trim().to_string()
    };
    let request = state
        .request(&ref_)
        .ok_or_else(|| Error::fault(format!("No request with reference {ref_}.")))?
        .clone();
    if request.state == "draft" {
        return Err(Error::fault("That letter has not been sent yet."));
    }
    let mut broker = state
        .brokers
        .get(&request.broker)
        .cloned()
        .unwrap_or_default();
    let rules = env.learned_rules(state);
    let kind = classify::classify(text, &rules);
    let mut meaning = classify::meaning(kind).to_string();
    if let Some(request) = state.request_mut(&ref_) {
        request.log_line(env.now, &format!("Reply: {kind}."));
    }
    if kind == "unclear" {
        let _ = write!(
            meaning,
            " Then teach me, so I read the next one myself: teach KIND \"a few words from it\". KIND is one of: {}.",
            classify::teachable_kinds()
        );
    }
    let mut result = json!({
        "ref": ref_,
        "broker": broker.name,
        "kind": kind,
        "meaning": meaning,
        "answer": Value::Null,
    });
    let moved = if kind == "moved" {
        find_moved_address(text, &broker)
    } else {
        String::new()
    };
    if !moved.is_empty() {
        return handle_moved(
            state,
            store,
            &profile,
            &mut broker,
            &request,
            &ref_,
            &moved,
            result,
        );
    }
    let form = registry::form_url(&broker);
    if matches!(kind, "use_form" | "bounced") && !form.is_empty() {
        return Ok(apply_form_route(state, &profile, &ref_, &form, result));
    }
    match kind {
        "done" | "no_record" | "bounced" => {
            if let Some(request) = state.request_mut(&ref_) {
                request.state = kind.to_string();
            }
        }
        "received" => {
            if let Some(request) = state.request_mut(&ref_)
                && request.state == "sent"
            {
                request.state = "acknowledged".to_string();
            }
        }
        "use_form" | "wants_id" | "wants_details" | "refused" => {
            let outcome = answer_or_escalate(state, store, env, &profile, &broker, &request, kind)?;
            result = outcome.value;
        }
        _ => {}
    }
    Ok(result)
}

/// A broker's "we moved" reply, believed: point the broker's record and
/// the request at the new address and put the letter back on the send
/// page as a fresh draft.
///
/// # Errors
/// I/O faults writing the draft.
// The facts of one believed move, named separately because the caller
// holds them separately; a struct would only rename them.
#[allow(clippy::too_many_arguments)]
fn handle_moved(
    state: &mut State,
    store: &Store,
    profile: &Profile,
    broker: &mut Broker,
    request: &Request,
    ref_: &str,
    moved: &str,
    mut result: Value,
) -> Result<Value> {
    // Only an address on the broker's own domain reaches this point.
    if let Some(entry) = state.brokers.get_mut(&request.broker) {
        entry.email.clone_from(&moved.to_string());
    }
    broker.email.clone_from(&moved.to_string());
    let draft = store.write_draft(
        &profile.email,
        moved,
        &request.subject,
        &request.body,
        ref_,
        "request",
    )?;
    if let Some(request) = state.request_mut(ref_) {
        request.state = "draft".to_string();
        request.draft = Some(draft);
    }
    result["meaning"] = json!(format!(
        "{meaning} The letter now goes to {moved}. It is on your send page.",
        meaning = result["meaning"].as_str().unwrap_or("")
    ));
    Ok(result)
}

/// A broker insisting on its form (or a bounce with a form on file): the
/// request moves to the forms page with the form-shaped letter body.
fn apply_form_route(
    state: &mut State,
    profile: &Profile,
    ref_: &str,
    form: &str,
    mut result: Value,
) -> Value {
    let law = state
        .request(ref_)
        .map(|request| request.law.clone())
        .unwrap_or_default();
    if let Some(request) = state.request_mut(ref_) {
        request.state = "form".to_string();
        request.via = Some("form".to_string());
        request.body = letters::form_text(profile, &law, ref_);
    }
    result["form"] = json!(form);
    result["meaning"] = json!(format!(
        "{} It is on your forms page now: run \"forms\".",
        result["meaning"].as_str().unwrap_or("")
    ));
    result
}
fn find_moved_address(text: &str, broker: &Broker) -> String {
    static ADDRESS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = ADDRESS
        .get_or_init(|| Regex::new(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+").expect("static pattern"));
    let lowered = text.to_lowercase();
    let broker_domain = broker.email.rsplit('@').next().unwrap_or("");
    pattern
        .find_iter(&lowered)
        .map(|found| found.as_str().to_string())
        .find(|address| {
            address != &broker.email && address.rsplit('@').next().unwrap_or("") == broker_domain
        })
        .unwrap_or_default()
}

/// The excuse ladder: answer once; a second excuse gets the final notice;
/// after the final notice, the answer is the regulator (named by `chase`).
fn answer_or_escalate(
    state: &mut State,
    store: &Store,
    env: &Env,
    profile: &Profile,
    broker: &Broker,
    request: &Request,
    kind: &str,
) -> Result<ReplyOutcome> {
    let ref_ = request.ref_.clone();
    let mut result = json!({
        "ref": ref_,
        "broker": broker.name,
        "kind": kind,
        "meaning": classify::meaning(kind),
        "answer": Value::Null,
    });
    let already = request
        .answers
        .iter()
        .any(|answer| answer == kind || answer == "final_notice");
    if !already {
        let (subject, body) = letters::answer_letter(profile, broker, &request.law, request, kind);
        let draft = queue(
            state,
            store,
            profile,
            broker,
            &ref_,
            &format!("answer-{kind}"),
            &subject,
            &body,
        )?;
        if let Some(request) = state.request_mut(&ref_) {
            request.answers.push(kind.to_string());
            request.state = "answered".to_string();
            request.log_line(env.now, &format!("Answer written ({kind})."));
        }
        result["answer"] = json!({
            "to": broker.email, "subject": subject, "body": body, "draft": draft, "kind": kind,
        });
        return Ok(ReplyOutcome { value: result });
    }
    if let Some(request) = state.request_mut(&ref_) {
        request.state = "refused".to_string();
    }
    if request
        .answers
        .iter()
        .any(|answer| answer == "final_notice")
    {
        result["meaning"] = json!(format!(
            "{} You already sent the final notice. See \"chase\" for where to complain.",
            result["meaning"].as_str().unwrap_or("")
        ));
        return Ok(ReplyOutcome { value: result });
    }
    let (regulator_name, _) = law::regulator(&request.law);
    if regulator_name.is_empty() {
        result["meaning"] = json!(format!(
            "{} No law backs this request, so it ends here.",
            result["meaning"].as_str().unwrap_or("")
        ));
        return Ok(ReplyOutcome { value: result });
    }
    let (subject, body) = letters::final_notice(profile, broker, &request.law, request, env.now)?;
    let draft = queue(
        state,
        store,
        profile,
        broker,
        &ref_,
        "final-notice",
        &subject,
        &body,
    )?;
    if let Some(request) = state.request_mut(&ref_) {
        request.answers.push("final_notice".to_string());
        request.notice_due = Some(env.now + law::NOTICE_DAYS * law::DAY);
        request.log_line(
            env.now,
            &format!("Final notice written. They have {} days.", law::NOTICE_DAYS),
        );
    }
    result["answer"] = json!({
        "to": broker.email, "subject": subject, "body": body, "draft": draft, "kind": "final_notice",
    });
    Ok(ReplyOutcome { value: result })
}

/// Read the brokers' replies straight from the campaign mailbox. It only
/// looks: the transport examines read-only and peeks, and a reply is acted
/// on only when it comes from the broker's own mail domain — anything else
/// is reported inert as a stranger.
///
/// # Errors
/// `Fault` when the provider is unknown or the mailbox refuses.
pub fn inbox(
    state: &mut State,
    store: &Store,
    env: &Env,
    imap: &mut dyn ImapTransport,
    password: Option<&str>,
) -> Result<Vec<Value>> {
    let profile = need_profile(state)?.clone();
    let host = mail::imap_host(&profile)?;
    let password = password
        .map(str::to_string)
        .or_else(|| std::env::var(mail::SMTP_PASS_ENV).ok())
        .unwrap_or_default();
    let refs: Vec<String> = state
        .requests
        .iter()
        .filter(|request| request.sent_at != 0 && request.state != "draft")
        .map(|request| request.ref_.clone())
        .collect();
    let fetched = imap.scan(&host, &mail::smtp_user(&profile), &password, &refs)?;
    let mut seen: HashSet<String> = state.read.iter().cloned().collect();
    let own: HashSet<String> = profile
        .own_emails()
        .iter()
        .map(|address| address.to_lowercase())
        .collect();
    let rules = env.learned_rules(state);
    let mut out: Vec<Value> = Vec::new();
    for message in &fetched {
        let Some(request) = state.request(&message.ref_).cloned() else {
            continue;
        };
        let broker = state
            .brokers
            .get(&request.broker)
            .cloned()
            .unwrap_or_default();
        let parsed = crate::mailparse::parse_message(&message.bytes);
        let sender = registry::clean_email(&parsed.from);
        let ident = parsed.message_id.clone();
        if seen.contains(&ident) || own.contains(&sender) {
            continue;
        }
        seen.insert(ident);
        let body = if parsed.body_is_html {
            crate::text::html_unescape(&strip_tags(&parsed.body))
        } else {
            parsed.body.clone()
        };
        let text = format!("{}\n{}", parsed.subject, body);
        let sender_domain = sender.rsplit('@').next().unwrap_or("");
        let broker_domain = broker.email.rsplit('@').next().unwrap_or("");
        if sender_domain == broker_domain || classify::classify(&text, &rules) == "bounced" {
            out.push(read_reply(state, store, env, &message.ref_, &text)?);
        } else {
            out.push(json!({
                "ref": message.ref_,
                "broker": broker.name,
                "kind": "stranger",
                "answer": Value::Null,
                "meaning": format!(
                    "A reply came from {sender}, which is not the broker's own address, so I changed nothing. Read it yourself; if it is theirs, paste it with \"reply\"."
                ),
            }));
        }
    }
    let mut read_sorted: Vec<String> = seen.into_iter().collect();
    read_sorted.sort();
    state.read = read_sorted;
    Ok(out)
}

fn strip_tags(html: &str) -> String {
    static TAGS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = TAGS.get_or_init(|| Regex::new(r"<[^>]+>").expect("static pattern"));
    pattern.replace_all(html, " ").into_owned()
}

// ---------------------------------------------------------------- forms

/// Their form wants a photo of the person's ID. Closing the tab is right,
/// and it is not the end: the request goes on in writing, and if they still
/// refuse it goes to the regulator.
///
/// # Errors
/// `Fault` for an unknown reference or a request not waiting on a form.
pub fn form_demands_id(
    state: &mut State,
    store: &Store,
    env: &Env,
    ref_arg: &str,
) -> Result<Value> {
    let ref_ = ref_arg.trim().to_string();
    let request = state
        .request(&ref_)
        .ok_or_else(|| Error::fault(format!("No request with reference {ref_}.")))?
        .clone();
    if !(request.form_waiting() || request.via.as_deref() == Some("form")) {
        return Err(Error::fault("That request is not waiting on a form."));
    }
    let profile = need_profile(state)?.clone();
    let broker = state
        .brokers
        .get(&request.broker)
        .cloned()
        .unwrap_or_default();
    if let Some(request) = state.request_mut(&ref_) {
        request.log_line(env.now, "Their form demands an identity document.");
    }
    if request.sent_at != 0 && !broker.email.is_empty() {
        // They already have the request by email and sent the person to the
        // form: the demand is answered as any ID demand is.
        return read_reply(
            state,
            store,
            env,
            &ref_,
            "Your form requires a government-issued photo ID.",
        );
    }
    let mut result = json!({
        "ref": ref_,
        "broker": broker.name,
        "kind": "wants_id",
        "answer": Value::Null,
    });
    if !broker.email.is_empty() {
        let (subject, mut body) =
            letters::first_letter(&profile, &broker, &request.law, &ref_, Ask::Broker);
        body = body.replace(
            &format!("\n\nReference {ref_}."),
            &format!("\n\n{}\n\nReference {ref_}.", letters::ID_WALL),
        );
        let draft = store.write_draft(
            &profile.email,
            &broker.email,
            &subject,
            &body,
            &ref_,
            "request",
        )?;
        if let Some(request) = state.request_mut(&ref_) {
            request.via = None;
            request.state = "draft".to_string();
            request.subject = subject;
            request.body = body;
            request.draft = Some(draft);
        }
        result["meaning"] = json!(
            "You did the right thing. Your request now goes to them by email instead, and says why. It is on your send page."
        );
        return Ok(result);
    }
    if let Some(request) = state.request_mut(&ref_) {
        request.state = "id_wall".to_string();
    }
    let (regulator_name, how) = law::regulator(&request.law);
    result["meaning"] = json!(if regulator_name.is_empty() {
        "This broker publishes no email address and its only form demands your ID. No privacy law backs this request, so it ends here.".to_string()
    } else {
        format!(
            "This broker publishes no email address and its only form demands your ID. That is a refusal. Complain to {regulator_name}. {how}"
        )
    });
    Ok(result)
}

// ---------------------------------------------------------------- chasing

/// Reminders for brokers that went quiet, and where to complain about the
/// ones that refused twice or never answered. Drafting only — sending what
/// this writes goes through the gated send path, like every send.
///
/// # Errors
/// `Fault` when no profile has been saved; I/O faults writing
/// drafts.
///
/// # Panics
/// Only if a request disappears between collecting its reference
/// and acting on it, which this function's own borrow pattern prevents.
pub fn chase(state: &mut State, store: &Store, env: &Env) -> Result<Value> {
    let profile = need_profile(state)?.clone();
    let mut reminders: Vec<Value> = Vec::new();
    let mut complaints: Vec<Value> = Vec::new();
    let refs: Vec<String> = state
        .requests
        .iter()
        .map(|request| request.ref_.clone())
        .collect();
    for ref_ in &refs {
        let request = state.request(ref_).cloned().expect("ref from state");
        let broker = state
            .brokers
            .get(&request.broker)
            .cloned()
            .unwrap_or_default();
        let waiting = matches!(request.state.as_str(), "sent" | "acknowledged" | "answered");
        if waiting && request.due_at != 0 && request.due_at < env.now && request.reminded.is_none()
        {
            let (subject, body) = letters::reminder_letter(&profile, &broker, &request, env.now);
            let draft = queue(
                state, store, &profile, &broker, ref_, "reminder", &subject, &body,
            )?;
            if let Some(request) = state.request_mut(ref_) {
                request.reminded = Some(env.now);
                request.log_line(env.now, "Reminder written.");
            }
            reminders.push(json!({
                "ref": ref_, "broker": broker.name, "to": broker.email,
                "subject": subject, "body": body, "draft": draft,
            }));
            continue;
        }
        let (regulator_name, how) = law::regulator(&request.law);
        let why = if request
            .answers
            .iter()
            .any(|answer| answer == "final_notice")
            && request.notice_due.unwrap_or(0) < env.now
            && !matches!(request.state.as_str(), "done" | "no_record")
        {
            "refused twice and ignored the final notice"
        } else if waiting
            && request
                .reminded
                .is_some_and(|reminded| reminded + law::SILENCE_DAYS * law::DAY < env.now)
        {
            "never answered, even after a reminder"
        } else if request.state == "id_wall" {
            letters::WALL_WHY
        } else {
            ""
        };
        if !why.is_empty() && !regulator_name.is_empty() {
            complaints.push(json!({
                "ref": ref_,
                "broker": broker.name,
                "why": why,
                "regulator": regulator_name,
                "how": how,
                "include": if why == letters::WALL_WHY {
                    "A screenshot of the form demanding the document, and the address of that page.".to_string()
                } else {
                    format!(
                        "Your original request ({}), anything the broker wrote back, and your reminder or final notice.",
                        day_str(request.sent_at)
                    )
                },
            }));
        }
    }
    Ok(json!({"reminders": reminders, "complaints": complaints}))
}

/// Everything that needs no decision, in one go: refresh the list, write
/// the next letters and form sheets, write reminders, rebuild the pages.
/// It never sends — sending is a gated act of its own, never a side effect
/// of a routine (upstream's scheduled `auto --send` shape is deliberately
/// not carried over).
///
/// # Errors
/// `Fault` when no profile has been saved; I/O faults from the
/// store.
pub fn routine(
    state: &mut State,
    store: &Store,
    env: &mut Env,
    fetcher: &dyn Fetcher,
    limit: usize,
) -> Result<Value> {
    need_profile(state)?;
    let mut notes: Vec<String> = Vec::new();
    let mut new_brokers = 0usize;
    match load_brokers(state, env, fetcher) {
        Ok(counts) => {
            new_brokers =
                usize::try_from(counts["new"].as_u64().unwrap_or(0)).unwrap_or(usize::MAX);
        }
        Err(problem) => {
            notes.push(format!(
                "The broker list was not refreshed: {}",
                trunc_chars(&problem.to_string(), 120)
            ));
        }
    }
    let letters_written = prepare(
        state,
        store,
        env,
        &PrepareOptions {
            limit,
            ..PrepareOptions::default()
        },
    )?
    .len();
    prepare_forms(state, store, env, limit)?;
    let forms_waiting = state
        .requests
        .iter()
        .filter(|request| request.form_waiting())
        .count();
    let chased = chase(state, store, env)?;
    let reminders_written = chased["reminders"].as_array().map_or(0, Vec::len);
    let complaints_ready = chased["complaints"].as_array().map_or(0, Vec::len);
    let waiting_to_send = unsent(state).len();
    let send_page = crate::pages::write_send_page(state, store)?;
    let forms_page = crate::pages::write_forms_page(state, store)?;
    Ok(json!({
        "new_brokers": new_brokers,
        "letters_written": letters_written,
        "forms_waiting": forms_waiting,
        "reminders_written": reminders_written,
        "complaints_ready": complaints_ready,
        "sent": [],
        "notes": notes,
        "waiting_to_send": waiting_to_send,
        "send_page": send_page,
        "forms_page": forms_page,
    }))
}

/// Where things stand. A sent letter is not a deletion; "done" means the
/// broker said so.
#[must_use]
pub fn status(state: &State, now: i64) -> Value {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for request in &state.requests {
        *counts.entry(request.state.as_str()).or_insert(0) += 1;
    }
    let mut by_state = serde_json::Map::new();
    for (state_name, count) in counts {
        if let Some(word) = law::state_word(state_name) {
            by_state.insert(word.to_string(), json!(count));
        }
    }
    json!({
        "you": state.profile.as_ref().map_or("", |profile| profile.name.as_str()),
        "brokers_known": state.brokers.len(),
        "brokers_with_email": state.brokers.values().filter(|broker| !broker.email.is_empty()).count(),
        "requests": state.requests.len(),
        "by_state": by_state,
        "overdue": state.requests.iter().filter(|request| {
            matches!(request.state.as_str(), "sent" | "acknowledged" | "answered")
                && request.due_at != 0
                && request.due_at < now
        }).count(),
        "note": "A sent letter is not a deletion. \"Done\" means the broker said so.",
    })
}

/// Social media, shops and big tech: each company's own pages, and how to
/// write to one. Nothing is ever written to one of these unless the person
/// names it.
#[must_use]
pub fn apps(state: &State, text: &str) -> Vec<Value> {
    let want = text.trim().to_lowercase();
    let mut sorted: Vec<&Broker> = state
        .brokers
        .iter()
        .filter(|(key, _)| key.starts_with("app-"))
        .map(|(_, broker)| broker)
        .collect();
    sorted.sort_by_key(|broker| broker.name.to_lowercase());
    sorted
        .into_iter()
        .filter(|broker| broker.name.to_lowercase().contains(&want))
        .map(|broker| {
            json!({
                "name": broker.name,
                "letter": if broker.email.is_empty() {
                    "they publish no privacy email; use their page".to_string()
                } else {
                    format!("letters --match \"{}\"", broker.name)
                },
                "their_privacy_page": registry::form_url(broker),
                "download_your_data_first": broker.export_url.clone().unwrap_or_default(),
                "close_your_account_yourself": broker.delete_url.clone().unwrap_or_default(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- list file

/// Rebuild the bundled-list file from every source and report what changed
/// (upstream `write_list`, the maintainer operation). The file's bytes are
/// Python-`json.dumps(indent=1, sort_keys=True)` shaped, so an unchanged
/// registry leaves the file byte for byte the same.
///
/// # Errors
/// I/O faults writing the list file.
pub fn write_list(
    target: &std::path::Path,
    env: &Env,
    fetcher: &dyn Fetcher,
    files: &BTreeMap<String, String>,
) -> Result<Value> {
    let old: Value = if target.exists() {
        serde_json::from_str(&std::fs::read_to_string(target)?)?
    } else {
        json!({})
    };
    let (gathered, problems) =
        registry::gather(&old, fetcher, true, files, env.now, &env.seed, &env.sources);
    if gathered.brokers.is_empty() {
        return Err(Error::fault(
            "No source could be reached and there is no earlier list. Nothing was written.",
        ));
    }
    let before = registry::usable(&parse_brokers(&old));
    let after = registry::usable(&gathered.brokers);
    let added = diff_names(&before, &after);
    let gone = diff_names(&after, &before);
    let mut root = serde_json::Map::new();
    root.insert("credit".to_string(), json!(registry::registry_credit()));
    if let Value::Object(map) = registry::gathered_json(&gathered) {
        for (key, value) in map {
            root.insert(key, value);
        }
    }
    let text = crate::text::py_dumps(&Value::Object(root)) + "\n";
    std::fs::write(target, text)?;
    let mut line = format!("Broker list: {} brokers", after.len());
    if !added.is_empty() || !gone.is_empty() {
        let _ = write!(line, ", {} new, {} gone", added.len(), gone.len());
    }
    Ok(json!({
        "brokers": after.len(),
        "with_email": after.values().filter(|broker| !broker.email.is_empty()).count(),
        "listed_twice": gathered.brokers.len() - after.len(),
        "new": added,
        "gone": gone,
        "problems": problems,
        "line": line,
    }))
}

fn parse_brokers(value: &Value) -> BTreeMap<String, Broker> {
    value
        .get("brokers")
        .and_then(|brokers| serde_json::from_value(brokers.clone()).ok())
        .unwrap_or_default()
}

fn diff_names(from: &BTreeMap<String, Broker>, to: &BTreeMap<String, Broker>) -> Vec<String> {
    let mut names: Vec<String> = to
        .keys()
        .filter(|key| !from.contains_key(*key))
        .map(|key| {
            let suffix = if key.starts_with("app-") {
                " (a platform, not a broker)"
            } else {
                ""
            };
            format!("{}{}", to[key].name, suffix)
        })
        .collect();
    names.sort();
    names
}

/// Silence unused-import noise for `Duration` when features shift.
const _: Option<Duration> = None;
