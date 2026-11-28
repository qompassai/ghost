//! The letters: first requests, answers to excuses, reminders, final notices.
//!
//! Every string here is golden-output surface, copied from the upstream
//! reference implementation. A letter discloses exactly three identifiers —
//! name, email, city — because `details` is the only place a letter takes
//! identity from, and the profile holds nothing more.

use crate::law::{self, DAY, NOTICE_DAYS, law_name, law_text, regulator};
use crate::model::{Broker, Profile, Request};
use crate::text::day_str;

/// The detail lines a letter carries so a broker can locate the records.
#[must_use]
pub fn details(profile: &Profile) -> Vec<String> {
    let mut lines = vec![
        format!("  Full legal name: {}", profile.name),
        format!("  Email address: {}", profile.email),
    ];
    if let Some(second) = &profile.email2 {
        lines.push(format!("  Other email address: {second}"));
    }
    let where_line = profile.where_line();
    if !where_line.is_empty() {
        lines.push(format!(
            "  City and region (no street address): {where_line}"
        ));
    }
    lines
}

/// What a broker is asked to do (upstream `BROKER_ASK`).
pub const BROKER_ASK: &str = "I am not pointing to one listing. Please locate only records matching me and the details below; do not affect people who share my name. Delete matching personal information, opt me out of its sale or sharing, and keep only the minimum suppression record needed to prevent re-listing. If you hold no matching record, please confirm that.";

/// A platform letter that leaves the person's account alone (upstream
/// `APP_KEEP`).
pub const APP_KEEP: &str = "I am limiting this request. I hold or may hold an account with you, and I am not asking you to close it or to delete what I keep in it. Please apply the request above to the personal information you hold about me outside that account, such as information obtained from other companies, from other websites and apps, or from other people, and to any sale, sharing or use of my personal information for targeted advertising. If you hold nothing of that kind, please confirm that.";

/// A platform letter covering everything, account included (upstream
/// `APP_ALL`). Only a person can ask for this; no tool surface sets it.
pub const APP_ALL: &str = "This request covers everything: any account registered to the email address below, everything in it, and any other personal information you hold about me. I understand that this closes the account and cannot be undone. If you need me to confirm it from inside the account, tell me how.";

/// Which ask a first letter carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// An ordinary broker: the full deletion/opt-out ask.
    Broker,
    /// A platform, account left alone.
    PlatformKeep,
    /// A platform, everything including the account.
    PlatformAll,
}

/// Write a first letter: (subject, body).
#[must_use]
pub fn first_letter(
    profile: &Profile,
    broker: &Broker,
    law: &str,
    ref_: &str,
    ask: Ask,
) -> (String, String) {
    let subject = format!("{} from {} [{}]", law_name(law), profile.name, ref_);
    let ask_text = match ask {
        Ask::Broker => BROKER_ASK,
        Ask::PlatformKeep => APP_KEEP,
        Ask::PlatformAll => APP_ALL,
    };
    let body = [
        format!("To the privacy contact at {},", broker.name),
        format!("I am {}. This is my own request about my own personal information.", profile.name),
        law_text(law).to_string(),
        ask_text.to_string(),
        format!("Details, provided only so that you can locate my records:\n{}", details(profile).join("\n")),
        "Please reply to this address with confirmation of the action taken and the date it was completed, or the specific reason any part of this request is declined. Please do not use these details for any purpose other than processing this request.".to_string(),
        format!("Reference {ref_}."),
        profile.name.clone(),
    ]
    .join("\n\n");
    (subject, body)
}

/// The reminder for a broker that went quiet: (subject, body).
#[must_use]
pub fn reminder_letter(
    profile: &Profile,
    broker: &Broker,
    request: &Request,
    now: i64,
) -> (String, String) {
    let days = ((now - request.sent_at) / DAY).max(1);
    let body = [
        format!("To the privacy contact at {},", broker.name),
        format!(
            "I sent you a privacy request on {} (reference {}). That was {} days ago and I have no answer.",
            day_str(request.sent_at),
            request.ref_,
            days
        ),
        "Please act on it now and confirm the action taken and the date, or state the specific reason any part is declined. If you hold no record matching the details in that request, a reply saying so settles it.".to_string(),
        profile.name.clone(),
    ]
    .join("\n\n");
    (format!("Re: {}", request.subject), body)
}

/// The stock answers to a broker's excuses, by reply kind.
#[must_use]
pub fn answer_text(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "use_form" => {
            "You have directed this request to your web form or portal. I made it in writing to this address, which you publish for privacy matters. Please act on it using the details in my original request and the information you hold. If you will not accept a request by email, reply stating the legal requirement you rely on."
        }
        "wants_id" => {
            "You have asked for an identity document. I do not agree to send one. Please verify this request from the details already provided and the information you hold. At the least, act on it as a request to stop publishing, selling and sharing the personal information that matches those details; that part discloses nothing to the requester. If you will not act without a document, reply stating the specific legal requirement you rely on."
        }
        "wants_details" => {
            "You have asked for more details. The details in my original request are the ones I am providing. Please act on them, or reply stating which single further detail is strictly necessary and why."
        }
        "refused" => {
            "You have declined this request. Please act on it at least as a request to stop publishing, selling and sharing the personal information that matches the details I provided. If you will not, reply stating the specific legal requirement you rely on."
        }
        _ => return None,
    })
}

/// The CCPA sentence appended to ID/refusal answers for Californians.
pub const CCPA_OPT_OUT: &str = "California's regulations (11 CCR section 7026) do not allow a business to require a verifiable consumer request for an opt-out of sale or sharing.";

/// Write the answer to a broker's excuse: (subject, body).
#[must_use]
pub fn answer_letter(
    profile: &Profile,
    broker: &Broker,
    law: &str,
    request: &Request,
    kind: &str,
) -> (String, String) {
    let mut parts = vec![
        format!("To the privacy contact at {},", broker.name),
        String::new(),
        format!(
            "This concerns my privacy request {} of {}.",
            request.ref_,
            day_str(request.sent_at)
        ),
        String::new(),
        answer_text(kind).unwrap_or("").to_string(),
    ];
    if law == "ccpa" && matches!(kind, "wants_id" | "refused") {
        parts.push(String::new());
        parts.push(CCPA_OPT_OUT.to_string());
    }
    parts.push(String::new());
    parts.push(profile.name.clone());
    (format!("Re: {}", request.subject), parts.join("\n"))
}

/// Write the final notice before a regulator complaint: (subject, body).
///
/// # Errors
/// `Fault` when no law backs the request — there is nobody to complain to,
/// and the tool never bluffs about one.
pub fn final_notice(
    profile: &Profile,
    broker: &Broker,
    law_key: &str,
    request: &Request,
    now: i64,
) -> crate::error::Result<(String, String)> {
    let (regulator_name, _) = regulator(law_key);
    if regulator_name.is_empty() {
        return Err(crate::error::Error::fault(
            "No privacy law backs this request, so there is nobody to complain to. Skip this one.",
        ));
    }
    let deadline = day_str(now + NOTICE_DAYS * DAY);
    let body = [
        format!("To the privacy contact at {},", broker.name),
        format!(
            "This concerns my privacy request {} of {}. You have declined it again.",
            request.ref_,
            day_str(request.sent_at)
        ),
        format!(
            "I would like to settle this with you directly. Please act on the request, or reply with a way to verify it that I can complete by email, by {deadline}."
        ),
        format!(
            "If the request is still refused after that date, I will file a complaint about this refusal with {regulator_name} and will include this request and your replies."
        ),
        "If you hold no record matching the details I provided, a reply saying so settles this request.".to_string(),
        profile.name.clone(),
    ]
    .join("\n\n");
    Ok((format!("Re: {}", request.subject), body))
}

/// The text a person pastes into a broker's form.
#[must_use]
pub fn form_text(profile: &Profile, law_key: &str, ref_: &str) -> String {
    format!(
        "{} Please locate only records matching me; do not affect people who share my name. Reference {}. {}",
        law::law_text(law_key),
        ref_,
        profile.name
    )
}

/// The paragraph inserted into a letter when a form demanded ID (upstream
/// `ID_WALL`).
pub const ID_WALL: &str = "Your web form will not accept this request without a government identity document, which I do not agree to provide. This letter is my request, made in writing to the address you publish for privacy matters.";

/// Why an ID-wall complaint is listed (upstream `WALL_WHY`).
pub const WALL_WHY: &str = "takes requests only through a form that demands an identity document";
