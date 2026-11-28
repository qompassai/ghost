//! The law tables: which jurisdiction a profile lives under, the letter text
//! that jurisdiction quotes, how long a broker gets to answer, and where to
//! complain when it refuses.
//!
//! Copied verbatim from the upstream reference implementation
//! (`fuck_data_brokers.py`, MIT, pinned at b2d8a66) — these strings are
//! golden-output surface: a single changed character is a port defect.

/// Seconds in a day; upstream's `DAY`.
pub const DAY: i64 = 86_400;

/// Days the final notice gives a broker before the regulator is named.
pub const NOTICE_DAYS: i64 = 7;

/// Days of silence after a reminder before a complaint is listed.
pub const SILENCE_DAYS: i64 = 14;

/// Days before a broker that said "done" or "no record" is asked again.
pub const AGAIN_DAYS: i64 = 180;

/// The places a profile can live, in upstream's order: key, display name,
/// law key. The catch-all (`other`) stays last.
pub const PLACES: [(&str, &str, &str); 8] = [
    ("california", "California", "ccpa"),
    ("us_other", "Another US state", "us_other"),
    ("quebec", "Quebec", "quebec"),
    ("canada_other", "Canada, outside Quebec", "pipeda"),
    ("eu", "European Union", "gdpr"),
    ("uk", "United Kingdom", "uk_gdpr"),
    ("brazil", "Brazil", "lgpd"),
    ("other", "Anywhere else", "policy"),
];

/// The law key for a place key, if the place exists.
#[must_use]
pub fn law_key_for_place(place: &str) -> Option<&'static str> {
    PLACES
        .iter()
        .find(|(key, _, _)| *key == place)
        .map(|(_, _, law)| *law)
}

/// Whether a place key is one of the known places.
#[must_use]
pub fn is_place(place: &str) -> bool {
    law_key_for_place(place).is_some()
}

/// The comma-separated place keys, for error messages.
#[must_use]
pub fn place_keys_joined() -> String {
    PLACES
        .iter()
        .map(|(key, _, _)| *key)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Days a broker gets before it is chased, per law key.
#[must_use]
pub fn deadline_days(law: &str) -> i64 {
    match law {
        "ccpa" | "us_other" => 45,
        _ => 30,
    }
}

/// The subject-line name of the request, per law key.
#[must_use]
pub fn law_name(law: &str) -> &'static str {
    match law {
        "ccpa" => "California Consumer Privacy Act deletion and opt-out request",
        "us_other" => "State privacy law deletion and opt-out request",
        "pipeda" => "PIPEDA withdrawal of consent and deletion request",
        "quebec" => "Quebec Law 25 cessation of dissemination request",
        "gdpr" => "GDPR Article 17 erasure and Article 21 objection",
        "uk_gdpr" => "UK GDPR Article 17 erasure and Article 21 objection",
        "lgpd" => "LGPD Article 18 elimination and objection request",
        _ => "Deletion request under your privacy policy",
    }
}

/// The paragraph of law a first letter quotes, per law key.
#[must_use]
pub fn law_text(law: &str) -> &'static str {
    match law {
        "ccpa" => {
            "Under the California Consumer Privacy Act, Cal. Civ. Code section 1798.105, I request that you delete all personal information you hold about me and direct your service providers and contractors to do the same. Under section 1798.120 I also direct you not to sell or share my personal information. Please confirm within the time the law allows, and state the categories of information deleted or the specific reason any part of this request is declined."
        }
        "us_other" => {
            "Under the privacy law of my state of residence and your own privacy policy, I request that you delete the personal information you hold about me and opt me out of the sale of personal information, targeted advertising and profiling. Please confirm the action taken or state the specific reason any part of this request is declined."
        }
        "pipeda" => {
            "Under the Personal Information Protection and Electronic Documents Act (PIPEDA), I withdraw any consent to your collection, use and disclosure of my personal information (Schedule 1, Principle 4.3.8) and ask that it be destroyed, erased or made anonymous (Principle 4.5.3). Under Principle 4.9 I also ask you to confirm what personal information you hold about me and its source. Section 8 of PIPEDA requires a written response not later than thirty days after this request is received; a request that is not answered in that time is treated as refused."
        }
        "quebec" => {
            "Under section 28.1 of Quebec's Act respecting the protection of personal information in the private sector, I request that you cease disseminating my personal information and de-index any hyperlink attached to my name that gives access to it. Under sections 28 and 30, I also request correction or deletion of the information and a written response within 30 days."
        }
        "gdpr" => {
            "Under Article 17(1) of the General Data Protection Regulation, I request erasure of the personal data you hold about me, and under Article 21(1) and 21(2) I object to further processing, including for direct marketing. Article 12(3) requires a response without undue delay and in any event within one month; Article 17(2) requires you to inform other controllers to which you disclosed the data."
        }
        "uk_gdpr" => {
            "Under Article 17(1) of the UK General Data Protection Regulation and the Data Protection Act 2018, I request erasure of the personal data you hold about me, and under Article 21 I object to further processing, including for direct marketing. A response is required within one month of receipt."
        }
        "lgpd" => {
            "Under Article 18 of Brazil's General Data Protection Law (LGPD, Law No. 13,709/2018), I request the anonymization, blocking or elimination of my personal data that is unnecessary, excessive or processed in non-compliance with the Law (item IV), and the elimination of any personal data processed with my consent (item VI). I revoke any such consent (item IX). I also request information on the public and private entities with which you have shared my data (item VII). Under paragraph 2 of Article 18, I object to any processing carried out without my consent that does not comply with the Law. Under paragraph 4, if you cannot act on this at once, please reply stating that you are not the processing agent and naming that agent where possible, or giving the reasons of fact or law that prevent you."
        }
        _ => {
            "Under your privacy policy and any privacy law that applies where I live, I request that you delete the personal information you hold about me, stop publishing it, and confirm the action taken or the reason it is declined."
        }
    }
}

/// Where to complain when a broker refuses: (regulator name, how to file).
/// An empty name means no law backs the request and there is nobody to
/// complain to. Filing is always the Owner's act; tools only name the route.
#[must_use]
pub fn regulator(law: &str) -> (&'static str, &'static str) {
    match law {
        "ccpa" => (
            "the California Privacy Protection Agency",
            "File at https://cppa.ca.gov/webapplications/complaint (anyone may complain; you do not need to live in California). The Attorney General also takes complaints: https://oag.ca.gov/contact/consumer-complaint-against-business-or-company",
        ),
        "pipeda" => (
            "the Office of the Privacy Commissioner of Canada",
            "File at https://www.priv.gc.ca/en/report-a-concern/file-a-formal-privacy-complaint/file-a-complaint-about-a-business/ . They expect you to have tried the company first (you have). Complain within six months of the refusal.",
        ),
        "quebec" => (
            "the Commission d'acces a l'information du Quebec",
            "Fill in the form at https://www.cai.gouv.qc.ca/uploads/pdfs/CAI_FO_Plainte_Citoyen.pdf and email it to cai.communications@cai.gouv.qc.ca .",
        ),
        "uk_gdpr" => (
            "the Information Commissioner's Office",
            "File at https://ico.org.uk/make-a-complaint/data-protection-complaints/ . Complain within three months of the company's response and attach your original request.",
        ),
        "gdpr" => (
            "your national data protection authority",
            "GDPR Article 77 gives you the right to complain to the data protection authority of the country where you live or work. Every authority and its contact details are listed at https://www.edpb.europa.eu/about-edpb/about-edpb/members_en",
        ),
        "lgpd" => (
            "the Autoridade Nacional de Proteção de Dados (ANPD)",
            "Read https://www.gov.br/anpd/pt-br/canais_atendimento/cidadao-titular-de-dados/denuncia-peticao-de-titular-referente-lgpd . A petition has to name you and include proof that you asked the company first; your letter is that proof. It is filed with a gov.br login. The ANPD says it usually does not reply to each person.",
        ),
        "us_other" => (
            "your state attorney general",
            "Most US state privacy laws are enforced by the state attorney general. Search for your state attorney general's consumer complaint form.",
        ),
        _ => (
            "",
            "No privacy law backs this request, so there is no regulator to complain to. The broker was asked nicely and said no. Classy.",
        ),
    }
}

/// The note a Californian is shown about the state's own deletion service.
pub const DROP_TIP: &str = "You live in California, so use the state's own free service as well: DROP, at https://privacy.ca.gov/drop/ . One request there reaches every data broker registered in California, and they have to check it again at least every 45 days. It asks for your name, date of birth and ZIP code. This tool still covers brokers registered elsewhere, and it reads and answers what brokers write back.";

/// Free official steps beyond data brokers, per place: (place keys, text).
/// Each line was read on the official page it links to (upstream's record).
pub const MORE_STEPS: [(&[&str], &str); 9] = [
    (&["california"], DROP_TIP),
    (
        &["california"],
        "Turn on Global Privacy Control in your browser; Brave, DuckDuckGo and Firefox have it built in. California says covered businesses must honour it as your request not to sell or share your data. https://oag.ca.gov/privacy/ccpa/gpc",
    ),
    (
        &["california", "us_other"],
        "Stop sales calls: the National Do Not Call Registry is free and never expires. Register online, or by phone from the number you want listed. It does not stop scammers. https://consumer.ftc.gov/articles/national-do-not-call-registry-faqs",
    ),
    (
        &["california", "us_other"],
        "Freeze your credit: free at Equifax, Experian and TransUnion, each one separately. Nobody can open a new credit account in your name until you lift it. https://consumer.ftc.gov/articles/credit-freezes-and-fraud-alerts",
    ),
    (
        &["california", "us_other"],
        "Identity stolen? Report it to the FTC and get a free recovery plan with the letters already filled in. https://consumer.ftc.gov/articles/what-know-about-identity-theft",
    ),
    (
        &["quebec", "canada_other"],
        "Stop sales calls: the National Do Not Call List is free and your number stays on it permanently. Telemarketers get 31 days to comply; charities, political parties and pollsters are exempt. https://lnnte-dncl.gc.ca/en",
    ),
    (
        &["quebec", "canada_other"],
        "See what the credit bureaus hold on you: the report is free from both Equifax and TransUnion. https://www.canada.ca/en/financial-consumer-agency/services/credit-reports-score/order-credit-report.html",
    ),
    (
        &["uk"],
        "Stop sales calls: register your landline or mobile with the Telephone Preference Service, free of charge. https://ico.org.uk/for-the-public/nuisance-calls/",
    ),
    (
        &["uk"],
        "Stop addressed marketing mail: the Mailing Preference Service is free and takes up to three months to work fully. It does not cover mail to \"The Occupier\". https://www.mpsonline.org.uk/",
    ),
];

/// The extra step the EU gets (upstream's list has ten entries; the EU one is
/// kept apart here only because its text is long).
pub const MORE_STEP_EU: &str = "Any organisation, not only a broker, has one month to answer a deletion request (two more for a complex one) and cannot charge for an ordinary one. No answer? Complain to your data protection authority: https://www.edpb.europa.eu/about-edpb/about-edpb/members_en";

/// Every "more" step for a place, in upstream's order.
#[must_use]
pub fn more_steps_for(place: &str) -> Vec<&'static str> {
    let mut steps: Vec<&'static str> = MORE_STEPS
        .iter()
        .filter(|(places, _)| places.contains(&place))
        .map(|(_, text)| *text)
        .collect();
    if place == "eu" {
        steps.push(MORE_STEP_EU);
    }
    steps
}

/// Human words for a request state, for the status report.
#[must_use]
pub fn state_word(state: &str) -> Option<&'static str> {
    Some(match state {
        "id_wall" => "their only form demands ID",
        "form" => "they want their form filled in",
        "draft" => "letter written, not sent",
        "sent" => "sent, waiting",
        "acknowledged" => "they said \"received\"",
        "answered" => "you answered their excuse",
        "refused" => "refused twice",
        "bounced" => "their address is dead",
        "done" => "they say deleted",
        "no_record" => "they hold nothing",
        _ => return None,
    })
}
