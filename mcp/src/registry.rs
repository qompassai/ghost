//! The broker list: official public registries, read the same way upstream
//! reads them.
//!
//! A company is on this list because a government record says it is a data
//! broker, never because a program guessed. Each registry gets one reader
//! built from the same `reader` shape: a row without a proper number and a
//! name is skipped, and nothing is invented. Sources that fail, or come back
//! nearly empty, keep what they had — one broken registry never empties the
//! list.

use std::collections::BTreeMap;
use std::io::Read as _;

use regex::Regex;
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::model::Broker;
use crate::text::{collapse_ws, trunc_chars};

/// The California registry CSV, the one list a program may fetch directly.
pub const REGISTRY_URL: &str = "https://cppa.ca.gov/data_broker_registry/registry.csv";

/// The credit line for the broker list: the list is a state public record,
/// not covered by the code's MIT licence.
#[must_use]
pub fn registry_credit() -> String {
    let names: Vec<&str> = SOURCES.iter().map(|source| source.name).collect();
    format!("Broker list: {}.", names.join("; "))
}

/// Validators from a registry response, for conditional refetching.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    /// The response's `ETag`, if it sent one.
    pub etag: String,
    /// The response's Last-Modified, if it sent one.
    pub last_modified: String,
}

/// What a fetch can come back with.
pub enum FetchOutcome {
    /// The file has not changed (HTTP 304); keep what we have.
    NotModified,
    /// The file's text and its new validators.
    Body(String, Validators),
}

/// Downloads one registry file. Implementations must be polite: name the
/// caller, and send the validators so an unchanged file costs the server
/// nothing. Errors are the caller's to record, never fatal to the list.
pub trait Fetcher {
    /// Fetch `url`, offering `known` validators when there are any.
    ///
    /// # Errors
    /// Whatever the download failed with; callers record it and keep
    /// the list they already have.
    fn fetch(&self, url: &str, known: Option<&Validators>) -> Result<FetchOutcome>;
}

/// The production fetcher: HTTP via reqwest, 60-second deadline, and the
/// upstream 16 MiB cap on what a registry may send.
pub struct HttpFetcher {
    user_agent: String,
}

impl HttpFetcher {
    /// A fetcher identifying itself the way upstream does.
    #[must_use]
    pub fn new(version: &str) -> Self {
        HttpFetcher {
            user_agent: format!("fuck_data_brokers/{version} (public registry list updater)"),
        }
    }
}

impl Fetcher for HttpFetcher {
    fn fetch(&self, url: &str, known: Option<&Validators>) -> Result<FetchOutcome> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(Error::fault)?;
        let mut request = client
            .get(url)
            .header("Accept", "text/csv,*/*")
            .header("User-Agent", &self.user_agent);
        if let Some(known) = known {
            if !known.etag.is_empty() {
                request = request.header("If-None-Match", &known.etag);
            }
            if !known.last_modified.is_empty() {
                request = request.header("If-Modified-Since", &known.last_modified);
            }
        }
        let mut response = request.send().map_err(Error::fault)?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(FetchOutcome::NotModified);
        }
        if !response.status().is_success() {
            return Err(Error::fault(format!(
                "registry answered HTTP {}",
                response.status().as_u16()
            )));
        }
        let validators = Validators {
            etag: header(&response, "etag"),
            last_modified: header(&response, "last-modified"),
        };
        let mut bytes = Vec::new();
        response
            .by_ref()
            .take(16 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(Error::fault)?;
        Ok(FetchOutcome::Body(
            String::from_utf8_lossy(&bytes).into_owned(),
            validators,
        ))
    }
}

fn header(response: &reqwest::blocking::Response, name: &str) -> String {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// The first email-shaped token in a value, lowercased (upstream
/// `clean_email`); brokers register addresses in messy shapes.
/// # Panics
/// Only if a static regex in this function fails to compile — a build
/// defect, never a runtime condition.
pub fn clean_email(value: &str) -> String {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("static pattern")
    });
    pattern
        .find(value)
        .map_or_else(String::new, |found| found.as_str().to_lowercase())
}

/// A plain web address, or nothing. Brokers often register theirs as
/// "www.example.com" with no scheme in front.
/// # Panics
/// Only if a static regex in this function fails to compile — a build
/// defect, never a runtime condition.
pub fn web_address(value: &str) -> String {
    static FULL: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static BARE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let full =
        FULL.get_or_init(|| Regex::new(r#"^(?i)https?://[^\s"<>]+$"#).expect("static pattern"));
    let bare = BARE.get_or_init(|| {
        Regex::new(r#"^[A-Za-z0-9][A-Za-z0-9.-]*\.[A-Za-z]{2,}(?:[/?#][^\s"<>]*)?$"#)
            .expect("static pattern")
    });
    let mut url = value.trim().trim_end_matches([';', ',', '.']).to_string();
    if !url.is_empty()
        && !url.to_lowercase().starts_with("http://")
        && !url.to_lowercase().starts_with("https://")
        && bare.is_match(&url)
    {
        url = format!("https://{url}");
    }
    if full.is_match(&url) {
        url
    } else {
        String::new()
    }
}

/// Where a broker takes privacy requests: its registered privacy page, or
/// failing that its website.
#[must_use]
pub fn form_url(broker: &Broker) -> String {
    let rights = web_address(&broker.rights_url);
    if !rights.is_empty() {
        return rights;
    }
    web_address(&broker.website)
}

/// A company name boiled down, so "Acme Data, Inc." and "ACME DATA LLC" are
/// seen as the same company.
/// # Panics
/// Only if a static regex in this function fails to compile — a build
/// defect, never a runtime condition.
pub fn name_key(name: &str) -> String {
    static DBA: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static NON_WORD: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static SUFFIX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let dba = DBA.get_or_init(|| Regex::new(r"\bd/?b/?a\b.*$").expect("static pattern"));
    let non_word = NON_WORD.get_or_init(|| Regex::new(r"[^a-z0-9 ]").expect("static pattern"));
    let suffix = SUFFIX.get_or_init(|| {
        Regex::new(r"\b(?:inc|incorporated|llc|corp|corporation|co|company|ltd|limited|lp|llp|plc|gmbh|bv|the)\b")
            .expect("static pattern")
    });
    let text = name.to_lowercase();
    let text = dba.replace_all(&text, "");
    let text = non_word.replace_all(&text, " ");
    let text = suffix.replace_all(&text, " ");
    collapse_ws(&text)
}

// ---------------------------------------------------------------- readers

type ColumnTest = fn(&str) -> bool;

/// Split a registry CSV into its data rows and a column finder by heading.
fn rows_of(text: &str) -> Result<(Vec<Vec<String>>, Vec<String>)> {
    let text = text.trim_start_matches('\u{feff}');
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut rows: Vec<Vec<String>> = Vec::new();
    for record in reader.records() {
        let record = record.map_err(Error::fault)?;
        rows.push(record.iter().map(str::to_string).collect());
    }
    if rows.is_empty() {
        return Err(Error::fault("The registry file is empty."));
    }
    let header: Vec<String> = rows
        .remove(0)
        .iter()
        .map(|h| collapse_ws(&h.to_lowercase()))
        .collect();
    Ok((rows, header))
}

fn column(header: &[String], test: ColumnTest) -> Result<usize> {
    header
        .iter()
        .position(|title| test(title))
        .ok_or_else(|| Error::fault("The registry changed its columns. Nothing was imported."))
}

fn cell(row: &[String], index: usize) -> String {
    row.get(index)
        .map_or_else(String::new, |value| value.trim().to_string())
}

/// One reader for every registry, parameterized the way upstream's `reader`
/// is: which columns hold number/name/email/website/rights, what makes a
/// number proper, and how the rights link is derived.
struct ReaderSpec {
    prefix: &'static str,
    source: &'static str,
    number_ok: fn(&str) -> bool,
    columns: [ColumnTest; 5],
    rights_of: fn(&str, &str) -> String,
}

fn page_or_site(rights: &str, site: &str) -> String {
    let rights = trunc_chars(rights, 300);
    if web_address(&rights).is_empty() {
        site.to_string()
    } else {
        rights
    }
}

fn ca_rights(rights: &str, _site: &str) -> String {
    if rights.is_empty() {
        String::new()
    } else {
        trunc_chars(rights.split_whitespace().next().unwrap_or(""), 300)
    }
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.chars().all(char::is_numeric)
}

fn oregon_number_ok(value: &str) -> bool {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(r"^[A-Za-z]+-\d+$").expect("static pattern"));
    pattern.is_match(value)
}

const CA_SPEC: ReaderSpec = ReaderSpec {
    prefix: "ca-",
    source: "california registry",
    number_ok: is_digits,
    columns: [
        |h| h.starts_with("broker id"),
        |h| h.starts_with("data broker name"),
        |h| h.contains("primary contact email"),
        |h| h.starts_with("data broker primary website") && !h.contains("exercise"),
        |h| h.contains("how consumers can exercise"),
    ],
    rights_of: ca_rights,
};

const OR_SPEC: ReaderSpec = ReaderSpec {
    prefix: "or-",
    source: "oregon registry",
    number_ok: oregon_number_ok,
    columns: [
        |h| h == "license no.",
        |h| h == "facility name",
        |h| h == "opt out email",
        |h| h == "opt out website",
        |h| h == "opt out other methods",
    ],
    rights_of: page_or_site,
};

const TX_SPEC: ReaderSpec = ReaderSpec {
    prefix: "tx-",
    source: "texas registry",
    number_ok: is_digits,
    columns: [
        |h| h == "registration number",
        |h| h == "full legal name",
        |h| h == "data broker email address",
        |h| h == "website",
        |h| h == "consumer rights link",
    ],
    rights_of: page_or_site,
};

fn read_with(spec: &ReaderSpec, text: &str) -> Result<BTreeMap<String, Broker>> {
    let (rows, header) = rows_of(text)?;
    let mut at = [0usize; 5];
    for (slot, test) in at.iter_mut().zip(spec.columns.iter()) {
        *slot = column(&header, *test)?;
    }
    let mut brokers = BTreeMap::new();
    for row in &rows {
        let number = cell(row, at[0]);
        let name = cell(row, at[1]);
        let mail = cell(row, at[2]);
        let site = cell(row, at[3]);
        let rights = cell(row, at[4]);
        if (spec.number_ok)(&number) && !name.is_empty() {
            let key = format!("{}{}", spec.prefix, number.to_lowercase());
            brokers.insert(
                key,
                Broker {
                    name: trunc_chars(&collapse_ws(&name), 200),
                    email: clean_email(&mail),
                    website: trunc_chars(&site, 300),
                    rights_url: (spec.rights_of)(&rights, &trunc_chars(&site, 300)),
                    source: spec.source.to_string(),
                    ..Broker::default()
                },
            );
        }
    }
    Ok(brokers)
}

/// Read the California registry CSV.
///
/// # Errors
/// `Fault` when the file is empty or its columns have changed shape.
pub fn read_registry(text: &str) -> Result<BTreeMap<String, Broker>> {
    read_with(&CA_SPEC, text)
}

/// Read the Oregon registry CSV (downloaded by hand; Oregon asks programs
/// not to fetch from its site).
///
/// # Errors
/// `Fault` when the file is empty or its columns have changed shape.
pub fn read_oregon(text: &str) -> Result<BTreeMap<String, Broker>> {
    read_with(&OR_SPEC, text)
}

/// Read the Texas registry CSV (downloaded by hand; Texas offers no file).
///
/// # Errors
/// `Fault` when the file is empty or its columns have changed shape.
pub fn read_texas(text: &str) -> Result<BTreeMap<String, Broker>> {
    read_with(&TX_SPEC, text)
}

// ---------------------------------------------------------------- sources

/// One place the list comes from: an official public registry.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    /// Short key: `ca`, `or`, `tx`.
    pub key: &'static str,
    /// The registry's own name, for the credit line and problem reports.
    pub name: &'static str,
    /// The registry's public page.
    pub page: &'static str,
    /// The file to fetch, where the registry's site allows programs to fetch
    /// it; empty where a person downloads the file by hand.
    pub url: &'static str,
    /// The reader for this registry's file shape.
    pub read: fn(&str) -> Result<BTreeMap<String, Broker>>,
    /// The smallest plausible broker count; fewer means the file is wrong.
    pub least: usize,
}

/// Every source, in the order that decides which listing wins when the same
/// company is registered in more than one place.
pub const SOURCES: [Source; 3] = [
    Source {
        key: "ca",
        name: "California Privacy Protection Agency data broker registry",
        page: "https://cppa.ca.gov/data_broker_registry/",
        url: REGISTRY_URL,
        read: read_registry,
        least: 100,
    },
    Source {
        key: "or",
        name: "Oregon Division of Financial Regulation data broker registry",
        page: "https://dfr.oregon.gov/business/licensing/data-broker-registry",
        url: "",
        read: read_oregon,
        least: 50,
    },
    Source {
        key: "tx",
        name: "Texas Secretary of State data broker registry",
        page: "https://www.sos.state.tx.us/statdoc/data-brokers.shtml",
        url: "",
        read: read_texas,
        least: 50,
    },
];

/// The bundled seed data, embedded at build time from `data/`.
pub struct SeedData {
    /// The shipped broker list file's parsed contents.
    pub bundled: Value,
    /// The reported-brokers file (`more_brokers.json`).
    pub more: Value,
    /// The platforms file (`platforms.json`).
    pub apps: Value,
    /// Community reply-classification phrases (`learned.json`).
    pub learned: Value,
}

/// Load the embedded seed data. Parsing is infallible by construction (the
/// files ship in the repo and are parsed by the test suite), so a failure
/// here is a build defect, asserted loudly.
///
/// # Panics
/// If a bundled data file does not parse — a build defect, caught by
/// the test suite before it can ship.
#[must_use]
pub fn seed_data() -> SeedData {
    SeedData {
        bundled: serde_json::from_str(include_str!("../data/brokers.json"))
            .expect("bundled brokers.json parses"),
        more: serde_json::from_str(include_str!("../data/more_brokers.json"))
            .expect("more_brokers.json parses"),
        apps: serde_json::from_str(include_str!("../data/platforms.json"))
            .expect("platforms.json parses"),
        learned: serde_json::from_str(include_str!("../data/learned.json"))
            .expect("learned.json parses"),
    }
}

/// Companies on no registry, from the shipped `more` and `apps` lists. A
/// reported broker needs a name, a way to reach it, and evidence. A platform
/// (key prefix `app-`) is a company the person may hold an account with.
pub fn read_more(seed: &SeedData) -> BTreeMap<String, Broker> {
    let mut brokers = BTreeMap::new();
    for (file, group, prefix, source) in [
        (&seed.more, "brokers", "more-", "reported, with evidence"),
        (
            &seed.apps,
            "platforms",
            "app-",
            "platform, read on its own pages",
        ),
    ] {
        let entries = file
            .get(group)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for entry in &entries {
            let get = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("");
            let name = collapse_ws(get("name"));
            let email = clean_email(get("email"));
            let key_name = name_key(&name);
            let reachable = !email.is_empty()
                || !web_address(get("rights_url")).is_empty()
                || !web_address(get("website")).is_empty();
            if key_name.is_empty() || !reachable || web_address(get("evidence")).is_empty() {
                continue;
            }
            let mut broker = Broker {
                name: trunc_chars(&name, 200),
                email,
                website: trunc_chars(get("website"), 300),
                rights_url: trunc_chars(get("rights_url"), 300),
                source: source.to_string(),
                ..Broker::default()
            };
            for (field, slot) in [
                ("delete_url", &mut broker.delete_url),
                ("export_url", &mut broker.export_url),
            ] {
                let valid = web_address(get(field));
                if !valid.is_empty() {
                    *slot = Some(valid);
                }
            }
            brokers.insert(format!("{prefix}{}", key_name.replace(' ', "-")), broker);
        }
    }
    brokers
}

/// The gathered list: brokers by key plus per-source bookkeeping, in the
/// JSON shape the bundled list file uses.
pub struct Gathered {
    /// All brokers, including duplicates (which carry `same_as`).
    pub brokers: BTreeMap<String, Broker>,
    /// Per-source metadata: name, page, url, count, validators, capture date.
    pub sources: Map<String, Value>,
}

/// The previous list, unpacked: its brokers and its per-source records.
fn unpack_old(old: &Value) -> (BTreeMap<String, Broker>, Map<String, Value>) {
    let brokers: BTreeMap<String, Broker> = old
        .get("brokers")
        .and_then(|b| serde_json::from_value(b.clone()).ok())
        .unwrap_or_default();
    let sources = old
        .get("sources")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    (brokers, sources)
}

/// What one source carried into a merge: its kept brokers, its stored
/// record, the validators that record held, and its captured date.
fn source_context(
    old_brokers: &BTreeMap<String, Broker>,
    old_sources: &Map<String, Value>,
    key: &str,
) -> (BTreeMap<String, Broker>, Value, Validators, String) {
    let prefix = format!("{key}-");
    let kept: BTreeMap<String, Broker> = old_brokers
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let known = old_sources.get(key).cloned().unwrap_or(Value::Null);
    let field = |name: &str| {
        known
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let validators = Validators {
        etag: field("etag"),
        last_modified: field("last_modified"),
    };
    let captured = field("captured");
    (kept, known, validators, captured)
}

/// Build the list from every source. A source that fails, or comes back
/// nearly empty, keeps what it had last time. `files` gives a downloaded
/// file's text for a source that is refreshed by hand. Returns the list and
/// what went wrong, in upstream's shape.
pub fn gather(
    old: &Value,
    fetcher: &dyn Fetcher,
    conditional: bool,
    files: &BTreeMap<String, String>,
    now: i64,
    seed: &SeedData,
    sources: &[Source],
) -> (Gathered, Vec<String>) {
    let (old_brokers, old_sources) = unpack_old(old);
    let mut brokers: BTreeMap<String, Broker> = BTreeMap::new();
    let mut source_meta = Map::new();
    let mut problems = Vec::new();
    for source in sources {
        let key = source.key;
        let (kept, known, known_validators, captured_start) =
            source_context(&old_brokers, &old_sources, key);
        let mut captured = captured_start;
        let mut validators_now = known_validators.clone();
        let attempt = attempt_source(
            source,
            files,
            fetcher,
            conditional,
            &kept,
            &known_validators,
            now,
        );
        if let Some(day) = attempt.captured {
            captured = day;
        }
        if let Some(validators) = attempt.validators {
            validators_now = validators;
        }
        let found = match attempt.result {
            Ok((found, fresh)) if !fresh || found.len() >= source.least => found,
            Ok((found, _)) => {
                problems.push(format!(
                    "{}: it returned only {} brokers",
                    source.name,
                    found.len()
                ));
                validators_now = known_validators.clone();
                captured = known
                    .get("captured")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                kept
            }
            Err(problem) => {
                problems.push(format!(
                    "{}: {}",
                    source.name,
                    trunc_chars(&problem.to_string(), 160)
                ));
                validators_now = known_validators;
                captured = known
                    .get("captured")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                kept
            }
        };
        let count = found.len();
        brokers.extend(found);
        source_meta.insert(
            key.to_string(),
            serde_json::json!({
                "name": source.name,
                "page": source.page,
                "url": source.url,
                "brokers": count,
                "etag": validators_now.etag,
                "last_modified": validators_now.last_modified,
                "captured": captured,
            }),
        );
    }
    brokers.extend(read_more(seed));
    mark_duplicates(&mut brokers, sources);
    (
        Gathered {
            brokers,
            sources: source_meta,
        },
        problems,
    )
}

/// One source's read attempt, kept apart from the merge so the merge stays
/// readable. `fresh` in the result tracks upstream's identity check: a list
/// that *is* the kept list (unchanged registry, hand-refreshed source) is
/// never rejected for being small; a freshly read one is.
struct Attempt {
    result: Result<(BTreeMap<String, Broker>, bool)>,
    captured: Option<String>,
    validators: Option<Validators>,
}

fn attempt_source(
    source: &Source,
    files: &BTreeMap<String, String>,
    fetcher: &dyn Fetcher,
    conditional: bool,
    kept: &BTreeMap<String, Broker>,
    known_validators: &Validators,
    now: i64,
) -> Attempt {
    if let Some(text) = files.get(source.key) {
        return Attempt {
            result: (source.read)(text).map(|brokers| (brokers, true)),
            captured: Some(crate::text::day_str(now)),
            validators: None,
        };
    }
    if source.url.is_empty() {
        return Attempt {
            result: Ok((kept.clone(), false)),
            captured: None,
            validators: None,
        };
    }
    let offer = if conditional && !kept.is_empty() {
        Some(known_validators)
    } else {
        None
    };
    match fetcher.fetch(source.url, offer) {
        Err(problem) => Attempt {
            result: Err(problem),
            captured: None,
            validators: None,
        },
        Ok(FetchOutcome::NotModified) => Attempt {
            result: Ok((kept.clone(), false)),
            captured: None,
            validators: None,
        },
        Ok(FetchOutcome::Body(text, validators)) => Attempt {
            result: (source.read)(&text).map(|brokers| (brokers, true)),
            captured: None,
            validators: Some(validators),
        },
    }
}

/// The same company registered in two places is written to once: the first
/// source to list it keeps it, the rest point at it with `same_as`.
fn mark_duplicates(brokers: &mut BTreeMap<String, Broker>, sources: &[Source]) {
    let order: Vec<&str> = sources
        .iter()
        .map(|source| source.key)
        .chain(["more"])
        .collect();
    let mut keys: Vec<String> = brokers.keys().cloned().collect();
    keys.sort_by_key(|key| {
        let head = key.split('-').next().unwrap_or("");
        let rank = order
            .iter()
            .position(|item| *item == head)
            .unwrap_or(order.len());
        (rank, key.clone())
    });
    let mut first: BTreeMap<String, String> = BTreeMap::new();
    for key in keys {
        let broker = brokers.get_mut(&key).expect("key from map");
        broker.same_as = None;
        let name = name_key(&broker.name);
        let anchor = if name.is_empty() { key.clone() } else { name };
        match first.get(&anchor) {
            Some(existing) if *existing != key => {
                let existing = existing.clone();
                brokers.get_mut(&key).expect("key from map").same_as = Some(existing);
            }
            _ => {
                first.insert(anchor, key);
            }
        }
    }
}

/// The list with duplicates removed: what a campaign actually writes to.
#[must_use]
pub fn usable(brokers: &BTreeMap<String, Broker>) -> BTreeMap<String, Broker> {
    brokers
        .iter()
        .filter(|(_, broker)| broker.same_as.is_none())
        .map(|(key, broker)| (key.clone(), broker.clone()))
        .collect()
}

/// The gathered list as the bundled file's JSON value (for `write_list`).
#[must_use]
pub fn gathered_json(gathered: &Gathered) -> Value {
    let mut brokers = Map::new();
    for (key, broker) in &gathered.brokers {
        brokers.insert(key.clone(), broker_json(broker));
    }
    let mut root = Map::new();
    root.insert("brokers".to_string(), Value::Object(brokers));
    root.insert(
        "sources".to_string(),
        Value::Object(gathered.sources.clone()),
    );
    Value::Object(root)
}

/// One broker as the list file stores it (the five base fields, plus the
/// optional ones when present).
#[must_use]
pub fn broker_json(broker: &Broker) -> Value {
    let mut map = Map::new();
    map.insert("email".to_string(), Value::String(broker.email.clone()));
    map.insert("name".to_string(), Value::String(broker.name.clone()));
    map.insert(
        "rights_url".to_string(),
        Value::String(broker.rights_url.clone()),
    );
    map.insert("source".to_string(), Value::String(broker.source.clone()));
    map.insert("website".to_string(), Value::String(broker.website.clone()));
    if let Some(same_as) = &broker.same_as {
        map.insert("same_as".to_string(), Value::String(same_as.clone()));
    }
    if let Some(delete_url) = &broker.delete_url {
        map.insert("delete_url".to_string(), Value::String(delete_url.clone()));
    }
    if let Some(export_url) = &broker.export_url {
        map.insert("export_url".to_string(), Value::String(export_url.clone()));
    }
    Value::Object(map)
}
