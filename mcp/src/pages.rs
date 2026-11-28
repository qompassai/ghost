//! The offline send and forms pages (upstream `write_send_page` /
//! `write_forms_page`): one page the person opens in a browser, with a
//! button per letter that opens it in their own mail app, and copy buttons
//! if that fails. No server, no password. Every broker-controlled string
//! is HTML-escaped before it lands in the page.
//!
//! The template, the copy script, the card shapes and the page texts are
//! upstream's, verbatim; only the file names differ (`send.html`,
//! `forms.html` in the outbox, as upstream).

use crate::error::Result;
use crate::model::State;
use crate::registry;
use crate::store::Store;
use crate::text::{html_escape, url_quote};
use std::fmt::Write as _;

/// The page template (upstream `PAGE`, verbatim): title, card count,
/// heading, intro, cards — then the copy script is appended.
const PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title><style>html{background:#fff;color-scheme:light}body{background:#fff;color:#000;font:16px/1.5 system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem}section{border-top:2px solid #000;padding:1rem 0}pre{white-space:pre-wrap;background:#f4f4f4;padding:1rem}small{font-weight:400;color:#555}.go,button{display:inline-block;margin:.2rem .3rem .2rem 0;padding:.5rem .8rem;border:2px solid #000;background:#fff;color:#000;text-decoration:none;font:inherit;cursor:pointer}.go{background:#000;color:#fff}</style><h1>{count} {heading}</h1><p>{intro}</p>{cards}";

/// The copy-button script (upstream `COPY_SCRIPT`, verbatim): the modern
/// clipboard, an older method behind it, and an honest failure message.
const COPY_SCRIPT: &str = "<script>document.addEventListener(\"click\",function(e){var b=e.target,v=b.getAttribute&&b.getAttribute(\"data-copy\");if(v===null||v===undefined)return;function done(){b.textContent=\"Copied\"}function old(){var t=document.createElement(\"textarea\");t.value=v;t.setAttribute(\"readonly\",\"\");t.style.position=\"fixed\";t.style.top=\"0\";t.style.opacity=\"0\";document.body.appendChild(t);t.select();var ok=false;try{ok=document.execCommand(\"copy\")}catch(x){}document.body.removeChild(t);if(ok)done();else b.textContent=\"Could not copy. Select the text below.\"}if(navigator.clipboard&&navigator.clipboard.writeText)navigator.clipboard.writeText(v).then(done,old);else old();});</script>";

/// Some mail programs cut a longer link short, and a letter cut in half is
/// worse than none (upstream `MAILTO_LIMIT`).
const MAILTO_LIMIT: usize = 1_900;

fn write_page(
    store: &Store,
    name: &str,
    title: &str,
    heading: &str,
    intro: &str,
    cards: &[String],
) -> Result<String> {
    let text = PAGE
        .replace("{title}", title)
        .replace("{count}", &cards.len().to_string())
        .replace("{heading}", heading)
        .replace("{intro}", intro)
        .replace("{cards}", &cards.concat())
        + COPY_SCRIPT;
    store.write_page(name, &text)
}

fn mailto(to: &str, subject: &str, body: &str) -> String {
    format!(
        "mailto:{}?subject={}&body={}",
        url_quote(to),
        url_quote(subject),
        url_quote(body)
    )
}

/// The link behind "Open in my mail app", and whether the letter has to be
/// pasted in by hand because the full link would be too long.
fn mail_link(to: &str, subject: &str, body: &str) -> (String, bool) {
    let full = mailto(to, subject, body);
    if full.len() <= MAILTO_LIMIT {
        return (full, false);
    }
    (
        format!("mailto:{}?subject={}", url_quote(to), url_quote(subject)),
        true,
    )
}

fn gmail_link(to: &str, subject: &str, body: &str) -> String {
    format!(
        "https://mail.google.com/mail/?view=cm&fs=1&to={}&su={}&body={}",
        url_quote(to),
        url_quote(subject),
        url_quote(body)
    )
}

/// Write the send page for everything waiting, and say where it is.
///
/// # Errors
/// I/O faults from the store.
pub fn write_send_page(state: &State, store: &Store) -> Result<String> {
    let e = html_escape;
    let mut cards: Vec<String> = Vec::new();
    for item in crate::engine::unsent(state) {
        let (link, paste) = mail_link(&item.to, &item.subject, &item.body);
        let kind = if item.label == "request" {
            String::new()
        } else {
            format!(
                " <small>{}</small>",
                e(&item.label.replace(['-', '_'], " "))
            )
        };
        let mut card = String::new();
        let _ = write!(
            card,
            "<section><h2>{} <small>{}</small>{}</h2>",
            e(&item.broker),
            e(&item.ref_),
            kind
        );
        let _ = write!(
            card,
            "<p><a class=\"go\" href=\"{}\">Open in my mail app</a> <a class=\"go\" href=\"{}\" target=\"_blank\" rel=\"noopener\">Open in Gmail</a></p>",
            e(&link),
            e(&gmail_link(&item.to, &item.subject, &item.body)),
        );
        if paste {
            card.push_str("<p><strong>This letter is too long for some mail apps to open in one go.</strong> If it opens empty, press Copy letter and paste it in.</p>");
        }
        let _ = write!(
            card,
            "<p>Or copy and paste: <button data-copy=\"{}\">Copy address</button> <button data-copy=\"{}\">Copy subject</button> <button data-copy=\"{}\">Copy letter</button></p><pre>{}</pre></section>",
            e(&item.to),
            e(&item.subject),
            e(&item.body),
            e(&item.body),
        );
        cards.push(card);
    }
    write_page(
        store,
        "send.html",
        "Letters to send",
        "letters to send",
        "Each button opens a ready letter in your own email. Press send, then come back for the next one. When you are done, run <code>sent all</code> so the clock starts.",
        &cards,
    )
}

/// Write the forms page for every request waiting on a form.
///
/// # Errors
/// I/O faults from the store, or the profile fault when none is saved.
pub fn write_forms_page(state: &State, store: &Store) -> Result<String> {
    let profile = crate::engine::need_profile(state)?;
    let e = html_escape;
    let mut cards: Vec<String> = Vec::new();
    for request in &state.requests {
        if !request.form_waiting() {
            continue;
        }
        let broker = state
            .brokers
            .get(&request.broker)
            .cloned()
            .unwrap_or_default();
        let mut card = String::new();
        let _ = write!(
            card,
            "<section><h2>{} <small>{}</small></h2>",
            e(&broker.name),
            e(&request.ref_)
        );
        let _ = write!(
            card,
            "<p><a class=\"go\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Open their form</a></p>",
            e(&registry::form_url(&broker)),
        );
        let _ = write!(
            card,
            "<p>Paste as needed: <button data-copy=\"{}\">Copy name</button> <button data-copy=\"{}\">Copy email</button> ",
            e(&profile.name),
            e(&profile.email),
        );
        if let Some(email2) = &profile.email2 {
            let _ = write!(
                card,
                "<button data-copy=\"{}\">Copy other email</button> ",
                e(email2)
            );
        }
        let where_line = profile.where_line();
        if !where_line.is_empty() {
            let _ = write!(
                card,
                "<button data-copy=\"{}\">Copy city</button> ",
                e(&where_line)
            );
        }
        let _ = write!(
            card,
            "<button data-copy=\"{}\">Copy request text</button></p><pre>{}</pre></section>",
            e(&request.body),
            e(&request.body),
        );
        cards.push(card);
    }
    write_page(
        store,
        "forms.html",
        "Forms to fill in",
        "brokers that hide behind a form",
        "These ones will not act on an email, so you fill in their form. Open it, pick \"delete\" and \"do not sell or share\", paste your details, do their CAPTCHA, submit. Give them only what is on this page. If a form demands a photo of your ID, close the tab and run <code>noid</code> with that reference: the request carries on without the form. When you are done, run <code>sent</code> with the references you submitted.",
        &cards,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::UnsentItem;

    fn item(body: &str) -> UnsentItem {
        UnsentItem {
            ref_: "req-00000001".to_string(),
            label: "request".to_string(),
            broker: "Broker".to_string(),
            to: "privacy@broker.example.com".to_string(),
            subject: "Subject [req-00000001]".to_string(),
            body: body.to_string(),
        }
    }

    #[test]
    fn short_letter_gets_the_full_mailto() {
        let (link, paste) = mail_link("privacy@broker.example.com", "S", "Body");
        assert!(!paste);
        assert_eq!(
            link,
            "mailto:privacy%40broker.example.com?subject=S&body=Body"
        );
    }

    #[test]
    fn long_letter_falls_back_to_subject_only() {
        let body = "x".repeat(MAILTO_LIMIT + 100);
        let (link, paste) = mail_link("privacy@broker.example.com", "S", &body);
        assert!(paste);
        assert_eq!(link, "mailto:privacy%40broker.example.com?subject=S");
    }

    #[test]
    fn mailto_limit_matches_upstream_test_shape() {
        // Upstream's suite asserts every law's letter link fits the limit.
        let it = item("short body");
        let (link, _) = mail_link(&it.to, &it.subject, &it.body);
        assert!(link.len() <= MAILTO_LIMIT);
    }
}
