//! The campaign data model.
//!
//! The profile's shape is a safety property carried over from upstream: it
//! holds a legal name, one or two email addresses, city, region, country and
//! a jurisdiction key — and nothing else. There is deliberately no field for
//! a street address, a date of birth, a phone number, or an identity
//! document, so no code path in this crate can disclose one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Who the campaign speaks for. Serialized as upstream's profile dict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Full legal name, whitespace-collapsed.
    pub name: String,
    /// The address letters are sent from and replies return to.
    pub email: String,
    /// A second address brokers may also hold the person under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email2: Option<String>,
    /// City (no street address, ever).
    pub city: String,
    /// State or province.
    pub region: String,
    /// Country.
    pub country: String,
    /// Jurisdiction key: one of `law::PLACES`.
    pub place: String,
}

impl Profile {
    /// Every address the person may be filed under, primary first.
    #[must_use]
    pub fn own_emails(&self) -> Vec<&str> {
        let mut out = vec![self.email.as_str()];
        if let Some(second) = &self.email2 {
            out.push(second.as_str());
        }
        out
    }

    /// "City, Region, Country" with empty parts dropped (upstream `where`).
    #[must_use]
    pub fn where_line(&self) -> String {
        [
            self.city.as_str(),
            self.region.as_str(),
            self.country.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// One broker or platform, as the registries and lists describe it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Broker {
    /// Company name as registered.
    pub name: String,
    /// Privacy contact email, cleaned; empty when the broker is form-only.
    #[serde(default)]
    pub email: String,
    /// The broker's website, as registered (not necessarily a full URL).
    #[serde(default)]
    pub website: String,
    /// Where the broker takes privacy requests, as registered.
    #[serde(default)]
    pub rights_url: String,
    /// Which list this entry came from.
    #[serde(default)]
    pub source: String,
    /// Key of the canonical entry when this company is listed twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_as: Option<String>,
    /// Platforms only: the company's own account-deletion page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_url: Option<String>,
    /// Platforms only: the company's own data-export page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_url: Option<String>,
}

/// One request to one broker, and everything that has happened to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Unique reference, `req-xxxxxxxx`; carried in the letter's subject.
    #[serde(rename = "ref")]
    pub ref_: String,
    /// Key of the broker in the campaign's broker map.
    pub broker: String,
    /// Law key the letter quoted.
    pub law: String,
    /// Lifecycle state: draft, form, sent, acknowledged, answered, refused,
    /// bounced, done, `no_record`, or `id_wall`.
    pub state: String,
    /// The letter's subject line.
    pub subject: String,
    /// The letter's body (or the form text, for form requests).
    pub body: String,
    /// Epoch seconds when the letter was sent; 0 while unsent.
    #[serde(default)]
    pub sent_at: i64,
    /// Epoch seconds when the broker's answer is due; 0 while unsent.
    #[serde(default)]
    pub due_at: i64,
    /// Follow-up kinds already sent (answer kinds, then `final_notice`).
    #[serde(default)]
    pub answers: Vec<String>,
    /// `"form"` when the request waits on the broker's web form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// Path of the written draft file, for email requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// Epoch seconds when the reminder was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminded: Option<i64>,
    /// Epoch seconds when the final notice expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_due: Option<i64>,
    /// Dated human-readable history lines.
    #[serde(default)]
    pub log: Vec<String>,
}

impl Request {
    /// Whether this request is waiting on the person to fill in a form.
    #[must_use]
    pub fn form_waiting(&self) -> bool {
        self.state == "form" || (self.state == "draft" && self.via.as_deref() == Some("form"))
    }

    /// Append a dated line to the request's history.
    pub fn log_line(&mut self, now: i64, text: &str) {
        self.log
            .push(format!("{}  {}", crate::text::day_str(now), text));
    }
}

/// A follow-up email (answer, reminder, final notice) waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailItem {
    /// Reference of the request it belongs to.
    #[serde(rename = "ref")]
    pub ref_: String,
    /// `answer-<kind>`, `reminder`, or `final-notice`.
    pub label: String,
    /// Recipient (the broker's privacy address).
    pub to: String,
    /// Subject line.
    pub subject: String,
    /// Body text.
    pub body: String,
}

/// The whole campaign state: one JSON file, mode 0600, never in a repo.
///
/// Requests and mail are vectors, not maps: their order is the order things
/// happened, and the engine's outputs (send order, chase order) depend on it,
/// exactly as upstream's insertion-ordered dicts do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// The person, once `broker_setup` has run.
    #[serde(default)]
    pub profile: Option<Profile>,
    /// Every known broker and platform, by registry key.
    #[serde(default)]
    pub brokers: BTreeMap<String, Broker>,
    /// Every request ever written, in creation order.
    #[serde(default)]
    pub requests: Vec<Request>,
    /// Broker keys the person has chosen never to write to.
    #[serde(default)]
    pub skip: Vec<String>,
    /// Follow-up emails waiting to be sent, in queue order.
    #[serde(default)]
    pub mail: Vec<MailItem>,
    /// Reply-classification rules the person taught: (kind, phrase).
    #[serde(default)]
    pub learned: Vec<(String, String)>,
    /// Message-IDs already read from the mailbox.
    #[serde(default)]
    pub read: Vec<String>,
}

impl State {
    /// Find a request by its reference.
    #[must_use]
    pub fn request(&self, ref_: &str) -> Option<&Request> {
        self.requests.iter().find(|request| request.ref_ == ref_)
    }

    /// Find a request by its reference, mutably.
    pub fn request_mut(&mut self, ref_: &str) -> Option<&mut Request> {
        self.requests
            .iter_mut()
            .find(|request| request.ref_ == ref_)
    }
}
