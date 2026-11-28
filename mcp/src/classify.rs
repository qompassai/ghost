//! What a broker's reply means: an ordered rule set over the reply text.
//!
//! Checked in order; the first match wins. Words that mention something
//! without saying it happened or is wanted are set aside first — "you do
//! *not* need to fill in the form" is not a form demand, "we will write
//! *once* it has been completed" is not done. Upstream expresses negation by
//! rule ordering and by these set-aside substitutions, not by regex
//! lookaround, which is why the set ports to Rust's `regex` crate unchanged:
//! every pattern below is upstream's, character for character.

use std::sync::OnceLock;

use regex::Regex;

use crate::error::{Error, Result};
use crate::model::State;
use crate::text::collapse_ws;

/// (kind, pattern) in upstream's checking order.
const REPLY_RULES: [(&str, &str); 10] = [
    (
        "bounced",
        r"\b(?:undeliverable|delivery (?:status notification|has failed|failed|incomplete)|could ?n[o\']t be delivered|address (?:not found|couldn\'?t be found)|mailbox (?:unavailable|not found|is full)|user unknown|no such (?:user|recipient|address)|recipient address rejected|mailer-daemon)\b",
    ),
    (
        "done",
        r"\b(?:has|have) been (?:deleted|removed|erased|suppressed|opted out|processed|completed)\b|\b(?:we have|we\'ve) (?:deleted|removed|erased|suppressed|completed|processed|opted you out)\b|\bsuccessfully (?:deleted|removed|opted|processed)\b|\brequest (?:is|has been) complete",
    ),
    (
        "click_link",
        r"\b(?:click|follow|open|use) (?:on )?(?:the|this) (?:link|button)\b|\bverification (?:link|code)\b|\b(?:verify|confirm) your e-?mail\b",
    ),
    (
        "wants_id",
        r"\b(?:government[- ]issued|photo id|driver\'?s licen[cs]e|passport|identity document|proof of identity|copy of (?:your )?id|notari[sz]ed|power of attorney)\b",
    ),
    (
        "wants_details",
        r"\b(?:additional|more|further) (?:information|details|identifiers)\b|\b(?:insufficient|not (?:have )?(?:sufficient|enough)|(?:do|does) not have (?:sufficient|enough)) information\b|\bplease (?:provide|reply with|send)\b[^.!?]{0,80}\b(?:date of birth|address|phone|full name)\b",
    ),
    (
        "no_record",
        r"\b(?:found no|did not (?:locate|find)|(?:were|are) unable to (?:locate|find)|could not (?:find|locate)|no records? (?:matching|found|were found))\b[^.!?]{0,120}\b(?:records?|information|data|match)|\b(?:have|has|hold|holds) no (?:records?|data|information)\b|\b(?:do|does) not (?:have|hold) (?:any )?(?:records?|data|personal information)\b[^.!?]{0,60}\b(?:about|on|for|matching|associated)\b",
    ),
    (
        "moved",
        r"\b(?:instead|no longer (?:monitored|used|in use|active)|not monitored|new (?:e-?mail )?address|(?:send|direct|forward|submit|resubmit) (?:your|this|the|all|any|such)\b[^.!?]{0,60}\bto)\b[^!?]{0,160}?[\w.+-]+@[\w-]+\.\w",
    ),
    (
        "use_form",
        r"\b(?:web ?form|online form|our form|privacy (?:portal|center|request page)|opt[- ]?out (?:form|page|portal)|submit (?:your|the|a) request (?:through|via|using|at|on)|complete (?:the|our) (?:form|portal)|does not (?:accept|process)[^.!?]{0,60}(?:by|via) e-?mail|not monitored)\b|\bto (?:opt[- ]?out|submit (?:a|your) request|exercise your (?:privacy )?rights)\b[^.!?]{0,80}\b(?:visit|go to|use)\b|\bplease visit\b[^.!?]{0,80}\b(?:opt[- ]?out|privacy|request)",
    ),
    (
        "refused",
        r"\b(?:unable to (?:process|verify|honou?r|complete|fulfil)|cannot (?:process|verify|honou?r|complete|fulfil)|can\'?t (?:process|verify)|(?:is|has been|are) (?:denied|declined|rejected)|we (?:deny|decline)|not (?:subject to|covered by|applicable)|does not apply|exempt)\b|\b(?:have|has) not (?:been )?(?:deleted|removed|erased|processed)\b|\bcannot be (?:deleted|removed|erased|processed|completed|honou?red)\b",
    ),
    (
        "received",
        r"\b(?:received|receipt of|acknowledge|thank you for (?:contacting|your)|ticket|case (?:number|id)|will (?:respond|review|process|get back)|will be (?:deleted|removed|erased|processed|completed))\b|\b(?:not (?:been )?(?:completed|processed|finished) yet|(?:stays?|remains?) open|on file|in progress|being processed|will (?:email|contact|notify|update) you|will be in touch)\b",
    ),
];

/// "You do not need to …" runs to the next comma or sentence end and is
/// removed before every rule is checked.
const NOT_NEEDED: &str = r"\b(?:(?:do|does|did) not|don\'?t|doesn\'?t|no) need to\b[^.!?;]*";

/// "Once/when/after … it has been deleted" is not done yet.
const NOT_YET: &str = r"\b(?:once|when|after|until|as soon as|if)\b[^,.!?;]*";

/// "If we need any additional information" is not a request for details.
const IF_WE_NEED: &str = r"\bif (?:we|they|our team) (?:need|require)s?\b[^,.!?;]*";

/// The set-aside applied before one rule, where upstream applies one.
fn set_aside_for(kind: &str) -> Option<&'static str> {
    match kind {
        "done" => Some(NOT_YET),
        "wants_details" => Some(IF_WE_NEED),
        _ => None,
    }
}

/// What each kind of reply means, in upstream's words and order.
pub const MEANINGS: [(&str, &str); 11] = [
    (
        "done",
        "They say it is done. A broker saying so is a claim, not proof, but it is the answer you wanted.",
    ),
    (
        "no_record",
        "They say they hold nothing on you. Fine. One down.",
    ),
    (
        "click_link",
        "They want you to click a link to confirm. This tool never clicks links for you. Look at where the link goes: if it is on the broker's own website, click it yourself. If it goes anywhere else, ignore it.",
    ),
    (
        "wants_id",
        "They want your ID. A company that sells personal data wants more personal data. No.",
    ),
    (
        "use_form",
        "They want you to use their web form. You already asked in writing; they just prefer a form with a CAPTCHA.",
    ),
    (
        "wants_details",
        "They want more details about you before they will delete the details they have about you.",
    ),
    (
        "refused",
        "They refused. Answer once; if they refuse again, send the final notice.",
    ),
    (
        "received",
        "An automatic \"we got it\". Means nothing yet. The clock keeps running.",
    ),
    (
        "bounced",
        "Your letter bounced: that address is dead and nothing reached them. Look on their own website for a privacy address or a form.",
    ),
    (
        "moved",
        "They want the request sent to a different address. I only believe an address on the broker's own domain; check any other one on their website before you use it.",
    ),
    (
        "unclear",
        "I cannot tell what this means. Read it yourself; if they ask for a link click or an ID, do not.",
    ),
];

/// The explanation text for a kind.
#[must_use]
pub fn meaning(kind: &str) -> &'static str {
    MEANINGS
        .iter()
        .find(|(name, _)| *name == kind)
        .map_or("", |(_, text)| *text)
}

/// Whether a kind is a real classification (everything but `unclear` can be
/// taught; `unclear` itself is the absence of one).
#[must_use]
pub fn is_kind(kind: &str) -> bool {
    MEANINGS.iter().any(|(name, _)| *name == kind)
}

/// The teachable kinds, comma-joined, for messages: upstream's order.
#[must_use]
pub fn teachable_kinds() -> String {
    MEANINGS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| *name != "unclear")
        .collect::<Vec<_>>()
        .join(", ")
}

fn compiled_rules() -> &'static Vec<(&'static str, Regex)> {
    static RULES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        REPLY_RULES
            .iter()
            .map(|(kind, pattern)| {
                (
                    *kind,
                    Regex::new(pattern).expect("upstream pattern compiles"),
                )
            })
            .collect()
    })
}

fn not_needed() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(NOT_NEEDED).expect("static pattern"))
}

fn set_aside(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

/// Classify a broker's reply. `learned` is the person's taught rules followed
/// by the bundled community rules; taught rules are checked before the
/// built-in ones. Returns a kind, or `unclear`.
#[must_use]
pub fn classify(text: &str, learned: &[(String, String)]) -> &'static str {
    let flat = not_needed()
        .replace_all(&collapse_ws(&text.to_lowercase()), " ")
        .into_owned();
    for (kind, phrase) in learned {
        if is_kind(kind) && flat.contains(phrase.as_str()) {
            return kind_static(kind);
        }
    }
    for (kind, pattern) in compiled_rules() {
        let haystack = match set_aside_for(kind) {
            Some(aside) => set_aside(aside).replace_all(&flat, " ").into_owned(),
            None => flat.clone(),
        };
        if pattern.is_match(&haystack) {
            return kind;
        }
    }
    "unclear"
}

fn kind_static(kind: &str) -> &'static str {
    MEANINGS
        .iter()
        .map(|(name, _)| *name)
        .find(|name| *name == kind)
        .unwrap_or("unclear")
}

/// Teach the classifier one phrase: a reply it could not read costs the
/// person one line — a few words from it and what they meant — and from then
/// on it reads that reply by itself. The phrase guard (2–12 plain words, no
/// digits, `@` or `/`) is a PII guard on what can become a shared rule.
///
/// # Errors
/// `Fault` when the kind is unknown or the phrase fails the guard.
pub fn teach(state: &mut State, kind: &str, phrase: &str) -> Result<serde_json::Value> {
    let phrase = collapse_ws(&phrase.to_lowercase());
    if !is_kind(kind) || kind == "unclear" {
        return Err(Error::fault(format!(
            "What it meant must be one of: {}.",
            teachable_kinds()
        )));
    }
    let words = phrase.split_whitespace().count();
    if !(2..=12).contains(&words)
        || phrase
            .chars()
            .any(|ch| ch.is_ascii_digit() || ch == '@' || ch == '/')
    {
        return Err(Error::fault(
            "Give 2 to 12 plain words from the reply. No names, numbers, addresses or links: a rule is meant to be shared.",
        ));
    }
    state.learned.retain(|(_, existing)| *existing != phrase);
    state.learned.push((kind.to_string(), phrase));
    Ok(serde_json::json!({
        "rules_you_taught": state.learned.len(),
        "share": share(state),
    }))
}

/// What the person taught it, with nothing about them in it.
#[must_use]
pub fn share(state: &State) -> Vec<String> {
    state
        .learned
        .iter()
        .map(|(kind, phrase)| format!("{kind}: {phrase}"))
        .collect()
}
