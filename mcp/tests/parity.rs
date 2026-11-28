//! Parity: the upstream test suite (1,036 lines) re-expressed area by
//! area against the Rust engine. Golden-byte equality lives in
//! `golden.rs`; this file carries the behavioural assertions — state
//! transitions, fail-soft registry handling, the send recording rules,
//! the mailbox discipline — with upstream's expected values.

mod common;

use std::collections::BTreeMap;

use common::{
    Counter, FakeImap, FakeSmtp, FixtureFetcher, NOW, OREGON, REGISTRY, TEXAS, TempDir,
    fixture_env, raw_html_message, raw_message,
};
use ghost_mcp::engine::{self, PrepareOptions};
use ghost_mcp::error::Error;
use ghost_mcp::mail::{self, FetchedMessage};
use ghost_mcp::model::{Profile, State};
use ghost_mcp::registry::{self, FetchOutcome, Fetcher, SeedData, Validators};
use ghost_mcp::{classify, pages};
use serde_json::json;

fn person(state: &mut State, place: &str) {
    engine::set_profile(
        state,
        "Avery Exampleton",
        "avery@example.com",
        "Sampleville",
        "CA",
        "USA",
        place,
        "",
    )
    .expect("profile sets");
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    engine::import_registry(state, &env, &fetcher, Some(REGISTRY)).expect("registry imports");
}

fn sent_request(place: &str) -> (TempDir, ghost_mcp::store::Store, engine::Env, State, String) {
    let dir = TempDir::new("parity-sent");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, place);
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 1,
            ..Default::default()
        },
    )
    .expect("letter written");
    let refr = made[0].ref_.clone();
    engine::mark_sent(&mut state, env.now, std::slice::from_ref(&refr));
    (dir, store, env, state, refr)
}

// ---------------------------------------------------------------- profile

#[test]
fn profile_rejects_nonsense_and_keeps_only_the_minimum() {
    let mut state = State::default();
    for (name, email, place) in [
        ("Avery", "avery@example.com", "california"),
        ("Avery Exampleton", "nope", "california"),
        ("Avery Exampleton", "avery@example.com", "mars"),
    ] {
        assert!(
            engine::set_profile(&mut state, name, email, "", "", "", place, "").is_err(),
            "{name} {email} {place}"
        );
    }
    let profile = engine::set_profile(
        &mut state,
        "  Avery   Exampleton ",
        "avery@example.com",
        "Sampleville",
        "CA",
        "USA",
        "california",
        "",
    )
    .expect("profile sets");
    assert_eq!(profile.name, "Avery Exampleton");
    let keys: Vec<String> = serde_json::to_value(&profile)
        .expect("profile serializes")
        .as_object()
        .expect("profile object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        keys,
        ["city", "country", "email", "name", "place", "region"],
        "no street, birthday or ID is ever stored"
    );
    assert!(
        engine::set_profile(
            &mut state,
            "Avery Exampleton",
            "avery@example.com",
            "",
            "",
            "",
            "california",
            "nope"
        )
        .is_err()
    );
    assert!(
        engine::set_profile(
            &mut state,
            "Avery Exampleton",
            "avery@example.com",
            "",
            "",
            "",
            "california",
            "avery@example.com"
        )
        .is_err(),
        "the second email must differ"
    );
    let both = engine::set_profile(
        &mut state,
        "Avery Exampleton",
        "avery@example.com",
        "Sampleville",
        "CA",
        "USA",
        "california",
        "avery.other@example.com",
    )
    .expect("two emails set");
    assert_eq!(both.email2.as_deref(), Some("avery.other@example.com"));
    assert!(
        ghost_mcp::letters::details(&both)
            .join("\n")
            .contains("Other email address: avery.other@example.com")
    );
    assert_eq!(
        both.own_emails(),
        ["avery@example.com", "avery.other@example.com"]
    );
}

// ---------------------------------------------------------------- registry

#[test]
fn registry_import_reads_real_columns_and_invents_nothing() {
    let mut state = State::default();
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    let counts =
        engine::import_registry(&mut state, &env, &fetcher, Some(REGISTRY)).expect("imports");
    assert_eq!(
        counts,
        json!({"in_registry": 30, "new": 30, "with_email": 30})
    );
    let broker = &state.brokers["ca-7"];
    assert_eq!(broker.name, "Example Broker 7");
    assert_eq!(broker.email, "privacy@broker7.example.com");
    assert_eq!(broker.rights_url, "https://broker7.example.com/privacy");
    let again =
        engine::import_registry(&mut state, &env, &fetcher, Some(REGISTRY)).expect("reimports");
    assert_eq!(again["new"], 0, "importing twice adds nothing");
    assert!(
        engine::import_registry(&mut state, &env, &fetcher, Some("Wrong,Columns\n1,2\n")).is_err()
    );
    let truncated = format!(
        "{}\n{}",
        REGISTRY.split('\n').next().expect("header"),
        REGISTRY
            .split('\n')
            .skip(1)
            .take(3)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        engine::import_registry(&mut state, &env, &fetcher, Some(&truncated)).is_err(),
        "almost nothing imports nothing"
    );
}

#[test]
fn oregon_and_texas_readers_and_name_keys() {
    let oregon = registry::read_oregon(OREGON).expect("oregon reads");
    assert_eq!(oregon.len(), 3);
    let seven = &oregon["or-data-00009"];
    assert_eq!(seven.name, "Example Broker 7 LLC");
    assert_eq!(seven.email, "optout@broker7.example.com");
    assert_eq!(seven.website, "broker7.example.com");
    assert_eq!(seven.rights_url, "https://broker7.example.com/dont_sell");
    assert_eq!(seven.source, "oregon registry");
    assert_eq!(
        oregon["or-data-00011"].email, "",
        "a broker with no email is kept; its form page is its route"
    );
    let texas = registry::read_texas(TEXAS).expect("texas reads");
    assert_eq!(texas.len(), 2);
    assert_eq!(texas["tx-20240002"].name, "Texas Only Broker LLC");
    assert_eq!(texas["tx-20240002"].email, "privacy@texasonly.example.com");
    assert_eq!(
        texas["tx-20240002"].rights_url,
        "https://texasonly.example.com/optout"
    );
    assert!(registry::read_oregon("Wrong,Columns\n1,2\n").is_err());
    assert!(registry::read_texas("Wrong,Columns\n1,2\n").is_err());
    assert_eq!(
        registry::name_key("Example Broker 7, Inc. d/b/a Seven"),
        registry::name_key("EXAMPLE BROKER 7 LLC")
    );
    assert_ne!(
        registry::name_key("Example Broker 7"),
        registry::name_key("Example Broker 70")
    );
}

struct FailFetcher;
impl Fetcher for FailFetcher {
    fn fetch(
        &self,
        _url: &str,
        _known: Option<&Validators>,
    ) -> ghost_mcp::error::Result<FetchOutcome> {
        Err(Error::fault("connection refused"))
    }
}

struct TextFetcher(String);
impl Fetcher for TextFetcher {
    fn fetch(
        &self,
        _url: &str,
        _known: Option<&Validators>,
    ) -> ghost_mcp::error::Result<FetchOutcome> {
        Ok(FetchOutcome::Body(self.0.clone(), Validators::default()))
    }
}

struct NotModifiedFetcher;
impl Fetcher for NotModifiedFetcher {
    fn fetch(
        &self,
        _url: &str,
        _known: Option<&Validators>,
    ) -> ghost_mcp::error::Result<FetchOutcome> {
        Ok(FetchOutcome::NotModified)
    }
}

fn gathered_once() -> (registry::Gathered, engine::Env) {
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    let (gathered, problems) = registry::gather(
        &json!({}),
        &fetcher,
        true,
        &common::fixture_files(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(problems.len(), 0, "{problems:?}");
    (gathered, env)
}

#[test]
fn a_registry_that_is_down_or_nearly_empty_keeps_what_it_had() {
    let (good, mut env) = gathered_once();
    let old = registry::gathered_json(&good);
    // Down: one problem naming California, nothing lost.
    let (down, problems) = registry::gather(
        &old,
        &FailFetcher,
        true,
        &BTreeMap::new(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("California"), "{problems:?}");
    assert_eq!(down.brokers, good.brokers, "nothing was lost");
    // Shrunk to one broker, with least=3: not believed.
    for source in &mut env.sources {
        source.least = 3;
    }
    let one = "Broker ID,Data broker name:,\"Doing Business As (DBA)\n if applicable:\",Data broker primary website:,Data broker primary contact email address:,Data broker country:,Data broker's primary website that contains details on how consumers can exercise their CA Consumer Privacy rights:\n1,Only One,,https://one.example.com,p@one.example.com,US,https://one.example.com/p\n";
    let (shrunk, problems) = registry::gather(
        &old,
        &TextFetcher(one.to_string()),
        true,
        &BTreeMap::new(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert!(problems[0].contains("only 1 brokers"), "{problems:?}");
    assert_eq!(shrunk.brokers, good.brokers);
    // A hand-supplied file that is nearly empty is not believed either.
    let mut env2 = fixture_env(&Counter::default());
    for source in &mut env2.sources {
        source.least = 2;
    }
    let header_only = format!("{}\n", OREGON.split('\n').next().expect("header"));
    let mut files = BTreeMap::new();
    files.insert("or".to_string(), header_only);
    let fetcher = FixtureFetcher::new();
    let (thin, problems) =
        registry::gather(&old, &fetcher, true, &files, NOW, &env2.seed, &env2.sources);
    assert!(
        problems.iter().any(|problem| problem.contains("Oregon")),
        "{problems:?}"
    );
    assert_eq!(thin.brokers, good.brokers);
    // Unchanged: conditional fetch offers the stored validators, brokers stay.
    let fetcher = FixtureFetcher::new();
    let (same, problems) = registry::gather(
        &old,
        &NotModifiedFetcher,
        true,
        &BTreeMap::new(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(problems.len(), 0, "{problems:?}");
    assert_eq!(same.brokers, good.brokers);
    let _ = fetcher;
    assert_eq!(
        same.sources["or"]["captured"],
        good.sources["or"]["captured"]
    );
}

#[test]
fn only_a_registry_whose_website_allows_it_is_fetched() {
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    registry::gather(
        &json!({}),
        &fetcher,
        true,
        &common::fixture_files(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(
        fetcher.offered.borrow().len(),
        1,
        "Oregon and Texas are never fetched by the program"
    );
}

#[test]
fn a_reported_broker_needs_a_name_a_way_to_reach_it_and_evidence() {
    let mut seed = SeedData {
        bundled: json!({}),
        more: json!({"brokers": [
            {"name": "Reported Broker Ltd", "email": "privacy@reported.example.com", "website": "reported.example.com", "evidence": "https://news.example.org/reported-sells-data"},
            {"name": "No Evidence Inc", "email": "privacy@noevidence.example.com"},
            {"name": "No Contact Inc", "evidence": "https://news.example.org/x"},
            {"name": "Example Broker 7", "email": "privacy@other.example.com", "evidence": "https://news.example.org/y"}
        ]}),
        apps: json!({}),
        learned: json!([]),
    };
    let found = registry::read_more(&seed);
    let mut keys: Vec<&String> = found.keys().collect();
    keys.sort();
    assert_eq!(keys, ["more-example-broker-7", "more-reported-broker"]);
    seed.bundled = json!({});
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    env.seed = seed;
    let fetcher = FixtureFetcher::new();
    let (gathered, _) = registry::gather(
        &json!({}),
        &fetcher,
        true,
        &BTreeMap::new(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(
        gathered.brokers["more-reported-broker"].source,
        "reported, with evidence"
    );
    assert_eq!(
        gathered.brokers["more-example-broker-7"].same_as.as_deref(),
        Some("ca-7"),
        "a report never overrides an official registry"
    );
}

#[test]
fn without_a_connection_the_shipped_list_is_used() {
    let mut state = State::default();
    let env = Env::production();
    let counts =
        engine::load_brokers(&mut state, &env, &FailFetcher).expect("shipped list stands in");
    assert_eq!(counts["from"], "the list shipped with this tool");
    assert!(state.brokers.len() > 100);
}

/// Production-shaped env (real seed, real sources) for the shipped-list
/// test: the fixture env empties the seed, which is exactly what this
/// test must not do.
struct Env;

impl Env {
    fn production() -> engine::Env {
        engine::Env::new(NOW, Counter::default().hex8())
    }
}

// ---------------------------------------------------------------- letters & skip

#[test]
fn letters_are_written_once_per_broker_and_respect_the_limit() {
    let dir = TempDir::new("parity-letters");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    assert_eq!(
        engine::prepare(
            &mut state,
            &store,
            &mut env,
            &PrepareOptions {
                limit: 5,
                ..Default::default()
            }
        )
        .expect("five")
        .len(),
        5
    );
    assert_eq!(
        engine::prepare(
            &mut state,
            &store,
            &mut env,
            &PrepareOptions {
                limit: 100,
                ..Default::default()
            }
        )
        .expect("rest")
        .len(),
        25
    );
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 100,
            ..Default::default()
        },
    )
    .expect("none");
    assert_eq!(made.len(), 0);
    let refs: Vec<String> = state
        .requests
        .iter()
        .map(|request| request.ref_.clone())
        .collect();
    assert_eq!(engine::mark_sent(&mut state, env.now, &refs).len(), 30);
    assert!(
        engine::mark_sent(&mut state, env.now, &refs).is_empty(),
        "sent once"
    );
    let first = &state.requests[0];
    assert_eq!(first.due_at - first.sent_at, 45 * ghost_mcp::law::DAY);
}

#[test]
fn you_choose_who_gets_a_letter() {
    let dir = TempDir::new("parity-skip");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    let found = engine::find_brokers(&state, "broker 1", 50);
    assert_eq!(found["matching"], 11, "Example Broker 1 and 10 to 19");
    assert!(
        found["brokers"]
            .as_array()
            .expect("list")
            .iter()
            .all(|broker| broker["status"] == "not asked yet")
    );
    assert_eq!(engine::find_brokers(&state, "", 50)["matching"], 30);
    let only = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 100,
            match_: "BROKER 2".to_string(),
            ..Default::default()
        },
    )
    .expect("matched");
    assert_eq!(only.len(), 11);
    assert!(only.iter().all(|request| {
        state.brokers[&request.broker]
            .name
            .contains("Example Broker 2")
    }));
    let skipped = engine::skip_brokers(&mut state, "broker 2", false).expect("skip");
    assert_eq!(skipped["brokers"].as_array().expect("names").len(), 11);
    assert_eq!(state.requests.len(), 0, "the unsent letters are gone");
    let rest = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 100,
            ..Default::default()
        },
    )
    .expect("rest");
    assert_eq!(rest.len(), 19);
    assert_eq!(
        engine::find_brokers(&state, "broker 20", 50)["brokers"][0]["status"],
        "skipped by you"
    );
    let sent_ref = rest[0].ref_.clone();
    engine::mark_sent(&mut state, env.now, std::slice::from_ref(&sent_ref));
    let sent_broker_name = state.brokers[&state.request(&sent_ref).expect("request").broker]
        .name
        .clone();
    engine::skip_brokers(&mut state, &sent_broker_name, false).expect("skip sent broker");
    assert!(
        state.request(&sent_ref).is_some(),
        "a letter already sent is never thrown away"
    );
    engine::skip_brokers(&mut state, "broker 2", true).expect("undo");
    assert_eq!(
        engine::prepare(
            &mut state,
            &store,
            &mut env,
            &PrepareOptions {
                limit: 100,
                ..Default::default()
            }
        )
        .expect("again")
        .len(),
        11,
        "put back, they get letters again"
    );
    assert!(engine::skip_brokers(&mut state, "  ", false).is_err());
}

// ---------------------------------------------------------------- replies

#[test]
fn a_bounce_a_moved_address_and_a_broker_that_said_done_long_ago() {
    let (_dir, store, mut env, mut state, refr) = sent_request("california");
    let broker_key = state.request(&refr).expect("request").broker.clone();
    let domain = state.brokers[&broker_key]
        .email
        .rsplit('@')
        .next()
        .expect("domain")
        .to_string();
    let elsewhere = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "This mailbox is no longer monitored. Please write to privacy@somewhere-else.example instead.",
    )
    .expect("elsewhere read");
    assert_eq!(elsewhere["kind"], "moved");
    assert_eq!(state.request(&refr).expect("request").state, "sent");
    assert_eq!(
        state.brokers[&broker_key]
            .email
            .rsplit('@')
            .next()
            .expect("domain"),
        domain
    );
    let moved = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        &format!("Please send your request to dsar@{domain} instead. Thank you."),
    )
    .expect("moved read");
    assert_eq!(moved["kind"], "moved");
    assert_eq!(state.request(&refr).expect("request").state, "draft");
    assert_eq!(state.brokers[&broker_key].email, format!("dsar@{domain}"));
    assert!(engine::unsent(&state).iter().any(|item| item.ref_ == refr));
    engine::mark_sent(&mut state, env.now, std::slice::from_ref(&refr));
    let subject = state.request(&refr).expect("request").subject.clone();
    let bounce = format!(
        "Delivery Status Notification (Failure). Address not found. Your message was not delivered. Subject: {subject}"
    );
    assert_eq!(classify::classify(&bounce, &[]), "bounced");
    let bounced = engine::read_reply(&mut state, &store, &env, "", &bounce).expect("bounce read");
    assert_eq!(bounced["kind"], "bounced");
    assert!(["bounced", "form"].contains(&state.request(&refr).expect("request").state.as_str()));
    let chased = engine::chase(&mut state, &store, &env).expect("chase");
    assert_eq!(chased["reminders"].as_array().expect("list").len(), 0);
    // Said "done" long ago: asked again after AGAIN_DAYS, with a new letter.
    state.request_mut(&refr).expect("request").state = "done".to_string();
    assert!(
        !engine::prepare(
            &mut state,
            &store,
            &mut env,
            &PrepareOptions {
                limit: 999,
                ..Default::default()
            }
        )
        .expect("none yet")
        .iter()
        .any(|request| request.broker == broker_key)
    );
    state.request_mut(&refr).expect("request").sent_at =
        env.now - (ghost_mcp::law::AGAIN_DAYS + 1) * ghost_mcp::law::DAY;
    let again: Vec<_> = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 999,
            ..Default::default()
        },
    )
    .expect("again")
    .into_iter()
    .filter(|request| request.broker == broker_key)
    .collect();
    assert_eq!(again.len(), 1);
    assert_ne!(again[0].ref_, refr);
}

#[test]
fn an_id_demand_is_answered_once_then_a_final_notice_then_the_regulator() {
    let (_dir, store, mut env, mut state, refr) = sent_request("california");
    let first = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Please send a copy of your driver's license.",
    )
    .expect("first");
    assert_eq!(first["kind"], "wants_id");
    assert!(
        first["answer"]["body"]
            .as_str()
            .expect("body")
            .contains("I do not agree to send one")
    );
    assert!(
        first["answer"]["body"]
            .as_str()
            .expect("body")
            .contains("11 CCR section 7026")
    );
    assert_eq!(first["answer"]["to"], "privacy@broker1.example.com");
    let second = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "We still require your photo ID.",
    )
    .expect("second");
    assert_eq!(second["answer"]["kind"], "final_notice");
    assert!(second["answer"]["body"].as_str().expect("body").contains(
        "I will file a complaint about this refusal with the California Privacy Protection Agency"
    ));
    let third = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "We still require your photo ID.",
    )
    .expect("third");
    assert!(third["answer"].is_null(), "the notice is never repeated");
    let chased = engine::chase(&mut state, &store, &env).expect("chase");
    assert_eq!(chased["complaints"].as_array().expect("list").len(), 0);
    state.request_mut(&refr).expect("request").notice_due = Some(env.now - 1);
    let chased = engine::chase(&mut state, &store, &env).expect("chase late");
    let complaint = &chased["complaints"][0];
    assert_eq!(
        complaint["regulator"],
        "the California Privacy Protection Agency"
    );
    assert!(
        complaint["how"]
            .as_str()
            .expect("how")
            .contains("https://cppa.ca.gov/webapplications/complaint")
    );
    env.now += 0;
}

#[test]
fn a_request_with_no_law_behind_it_never_threatens_a_complaint() {
    let (_dir, store, env, mut state, refr) = sent_request("other");
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Your request has been denied.",
    )
    .expect("first");
    let again = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Your request has been denied.",
    )
    .expect("second");
    assert!(again["answer"].is_null());
    assert!(
        again["meaning"]
            .as_str()
            .expect("meaning")
            .contains("No law backs this request")
    );
}

#[test]
fn a_broker_that_insists_on_its_form_goes_to_the_forms_page() {
    let (_dir, store, env, mut state, refr) = sent_request("california");
    let result = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Please submit your request through our privacy portal.",
    )
    .expect("portal reply");
    assert_eq!(result["form"], "https://broker1.example.com/privacy");
    assert!(result["answer"].is_null());
    assert_eq!(state.request(&refr).expect("request").state, "form");
    let page_path = pages::write_forms_page(&state, &store).expect("forms page");
    let page = std::fs::read_to_string(&page_path).expect("page reads");
    assert!(page.contains("href=\"https://broker1.example.com/privacy\""));
    assert!(page.contains("data-copy=\"Avery Exampleton\""));
    assert!(page.contains("do their CAPTCHA"));
    assert_eq!(
        engine::mark_sent(&mut state, env.now, std::slice::from_ref(&refr)),
        std::slice::from_ref(&refr)
    );
    assert_eq!(state.request(&refr).expect("request").state, "sent");
}

#[test]
fn form_url_accepts_only_plain_web_addresses() {
    let broker = |rights: &str, site: &str| ghost_mcp::model::Broker {
        rights_url: rights.to_string(),
        website: site.to_string(),
        ..Default::default()
    };
    assert_eq!(registry::form_url(&broker("javascript:alert(1)", "")), "");
    assert_eq!(
        registry::form_url(&broker("https://x.example.com/a b", "")),
        ""
    );
    assert_eq!(
        registry::form_url(&broker("www.example.com", "")),
        "https://www.example.com"
    );
    assert_eq!(
        registry::form_url(&broker("example.com/privacy;", "")),
        "https://example.com/privacy"
    );
    assert_eq!(
        registry::form_url(&broker("call us", "https://example.com")),
        "https://example.com"
    );
    assert_eq!(registry::form_url(&broker("call us on the phone", "")), "");
}

#[test]
fn done_and_no_record_close_and_quiet_brokers_get_one_reminder() {
    let dir = TempDir::new("parity-chase");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 3,
            ..Default::default()
        },
    )
    .expect("three");
    let refs: Vec<String> = made.iter().map(|request| request.ref_.clone()).collect();
    engine::mark_sent(&mut state, env.now, &refs);
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &refs[0],
        "Your information has been deleted.",
    )
    .expect("done");
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &refs[1],
        "We could not find any records matching your details.",
    )
    .expect("none");
    assert_eq!(state.request(&refs[0]).expect("a").state, "done");
    assert_eq!(state.request(&refs[1]).expect("b").state, "no_record");
    let chased = engine::chase(&mut state, &store, &env).expect("chase");
    assert_eq!(chased["reminders"].as_array().expect("list").len(), 0);
    state.request_mut(&refs[2]).expect("c").due_at = env.now - 1;
    let chased = engine::chase(&mut state, &store, &env).expect("chase");
    let reminders = chased["reminders"].as_array().expect("reminders");
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[0]["ref"], refs[2]);
    let body = reminders[0]["body"].as_str().expect("body");
    assert!(body.contains(" days ago and I have no answer"), "{body}");
    assert!(
        engine::chase(&mut state, &store, &env).expect("chase again")["reminders"]
            .as_array()
            .expect("list")
            .is_empty(),
        "one reminder, not a campaign"
    );
}

#[test]
fn a_reply_finds_its_own_request_and_an_empty_paste_is_refused() {
    let dir = TempDir::new("parity-findref");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 2,
            ..Default::default()
        },
    )
    .expect("two");
    let (first, other) = (made[0].ref_.clone(), made[1].ref_.clone());
    engine::mark_sent(&mut state, env.now, &[first.clone(), other.clone()]);
    let subject = state.request(&first).expect("request").subject.clone();
    let text = format!(
        "Subject: RE: {}\n\nYour information has been deleted.",
        subject.to_uppercase()
    );
    let result =
        engine::read_reply(&mut state, &store, &env, "", &text).expect("found its request");
    assert_eq!(result["ref"], first);
    assert_eq!(result["kind"], "done");
    assert_eq!(
        state.request(&other).expect("other").state,
        "sent",
        "the other request is untouched"
    );
    let err = engine::read_reply(
        &mut state,
        &store,
        &env,
        "",
        "Your information has been deleted.",
    )
    .expect_err("no ref");
    assert!(err.to_string().contains("which request"), "{err}");
    assert!(engine::read_reply(&mut state, &store, &env, &other, "   \n").is_err());
}

#[test]
fn a_link_to_click_is_explained_and_never_followed_or_answered() {
    let (_dir, store, env, mut state, refr) = sent_request("california");
    let result = engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Please click the link below to verify your email address.",
    )
    .expect("click reply");
    assert_eq!(result["kind"], "click_link");
    assert!(result["answer"].is_null());
    assert!(
        result["meaning"]
            .as_str()
            .expect("meaning")
            .contains("never clicks links")
    );
    assert_eq!(
        state.request(&refr).expect("request").state,
        "sent",
        "the request stays open"
    );
}

// ---------------------------------------------------------------- sending

fn gmail_person(state: &mut State) {
    engine::set_profile(
        state,
        "Avery Exampleton",
        "avery@gmail.com",
        "Sampleville",
        "CA",
        "USA",
        "california",
        "",
    )
    .expect("profile");
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    engine::import_registry(state, &env, &fetcher, Some(REGISTRY)).expect("import");
}

#[test]
fn free_mailboxes_are_recognised_and_an_unknown_server_explains_itself() {
    let gmail = Profile {
        name: "A".to_string(),
        email: "someone@gmail.com".to_string(),
        email2: None,
        city: String::new(),
        region: String::new(),
        country: String::new(),
        place: "other".to_string(),
    };
    assert_eq!(mail::smtp_host(&gmail), "smtp.gmail.com");
    let unknown = Profile {
        email: "someone@unknown.example.org".to_string(),
        ..gmail.clone()
    };
    assert_eq!(mail::smtp_host(&unknown), "");
    let dir = TempDir::new("parity-smtphost");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 1,
            ..Default::default()
        },
    )
    .expect("letter");
    let mut smtp = FakeSmtp::default();
    let mut pace = || {};
    let err = engine::send_all(
        &mut state,
        &store,
        &env,
        &mut smtp,
        Some("x"),
        20,
        &mut pace,
    )
    .expect_err("no server known");
    assert!(err.to_string().contains("app password"), "{err}");
    assert_eq!(smtp.accepted.len(), 0, "{:?}", smtp.accepted);
}

#[test]
fn sending_records_each_letter_and_never_sends_twice() {
    let dir = TempDir::new("parity-send");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    gmail_person(&mut state);
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 3,
            ..Default::default()
        },
    )
    .expect("letters");
    let mut smtp = FakeSmtp::default();
    let mut pace = || {};
    let done = engine::send_all(
        &mut state,
        &store,
        &env,
        &mut smtp,
        Some("app-password-for-test"),
        20,
        &mut pace,
    )
    .expect("sent");
    assert_eq!(smtp.logins[0].0, "smtp.gmail.com");
    assert_eq!(smtp.logins[0].1, "avery@gmail.com");
    assert_eq!(smtp.logins[0].2, "app-password-for-test");
    assert_eq!(smtp.accepted.len(), 3);
    assert_eq!(smtp.accepted[0].to, "privacy@broker1.example.com");
    assert!(smtp.accepted[0].body.contains("1798.105"));
    assert_eq!(done.len(), 3);
    assert!(state.requests.iter().all(|request| request.state == "sent"));
    store.save_state(&state).expect("save");
    let on_disk = std::fs::read_to_string(dir.path().join("state.json")).expect("state file");
    assert!(
        !on_disk.contains("app-password-for-test"),
        "the password is never saved"
    );
    let mut second_smtp = FakeSmtp::default();
    let done2 = engine::send_all(
        &mut state,
        &store,
        &env,
        &mut second_smtp,
        Some("app-password-for-test"),
        20,
        &mut pace,
    )
    .expect("nothing left");
    assert!(done2.is_empty(), "nothing is sent twice");
    assert_eq!(second_smtp.accepted.len(), 0);
}

#[test]
fn a_connection_lost_half_way_never_causes_a_second_copy() {
    let dir = TempDir::new("parity-halfway");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    engine::set_profile(
        &mut state,
        "Avery Exampleton",
        "avery@gmail.com",
        "",
        "",
        "",
        "other",
        "",
    )
    .expect("profile");
    let fetcher = FixtureFetcher::new();
    engine::import_registry(&mut state, &env, &fetcher, Some(REGISTRY)).expect("import");
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 5,
            ..Default::default()
        },
    )
    .expect("letters");
    let mut smtp = FakeSmtp {
        fail_after: Some(2),
        ..Default::default()
    };
    let mut pace = || {};
    let err = engine::send_all(
        &mut state,
        &store,
        &env,
        &mut smtp,
        Some("x"),
        20,
        &mut pace,
    )
    .expect_err("stops half way");
    assert!(err.to_string().contains("2 sent and recorded"), "{err}");
    let reloaded = store.load_state().expect("state saved per letter");
    let mut states: Vec<&str> = reloaded
        .requests
        .iter()
        .map(|request| request.state.as_str())
        .collect();
    states.sort_unstable();
    assert_eq!(states, ["draft", "draft", "draft", "sent", "sent"]);
    let first_tos: Vec<String> = smtp.accepted.iter().map(|item| item.to.clone()).collect();
    let mut reloaded_state = reloaded;
    let mut smtp2 = FakeSmtp::default();
    engine::send_all(
        &mut reloaded_state,
        &store,
        &env,
        &mut smtp2,
        Some("x"),
        20,
        &mut pace,
    )
    .expect("the rest go");
    assert_eq!(
        smtp2.accepted.len(),
        3,
        "only the three that never went are sent"
    );
    assert!(
        smtp2
            .accepted
            .iter()
            .all(|item| !first_tos.contains(&item.to))
    );
}

#[test]
fn follow_ups_go_first_and_marking_sent_clears_them() {
    let (_dir, store, env, mut state, refr) = sent_request("california");
    // Re-point the profile at a known free mailbox for the send.
    state.profile.as_mut().expect("profile").email = "avery@gmail.com".to_string();
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "Please send a copy of your passport.",
    )
    .expect("passport");
    assert_eq!(state.mail.len(), 1);
    assert_eq!(state.mail[0].label, "answer-wants_id");
    let page_path = pages::write_send_page(&state, &store).expect("send page");
    let page = std::fs::read_to_string(&page_path).expect("page reads");
    assert!(page.contains("answer wants id"), "{page}");
    assert!(page.contains("I do not agree to send one"));
    let mut smtp = FakeSmtp::default();
    let mut sleeper = || {};
    let done = engine::send_all(
        &mut state,
        &store,
        &env,
        &mut smtp,
        Some("x"),
        20,
        &mut sleeper,
    )
    .expect("follow-up sent");
    assert_eq!(done, [format!("{refr} (answer-wants_id)")]);
    assert_eq!(state.mail.len(), 0, "{:?}", state.mail);
    assert!(smtp.accepted[0].subject.starts_with("Re: "));
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &refr,
        "We still need your passport.",
    )
    .expect("again");
    assert_eq!(state.mail.len(), 1);
    assert_eq!(state.mail[0].label, "final-notice");
    engine::mark_sent(&mut state, env.now, std::slice::from_ref(&refr));
    assert!(
        state.mail.is_empty(),
        "marking a request as sent by hand clears its follow-ups too"
    );
}

// ---------------------------------------------------------------- inbox

#[test]
fn replies_are_read_from_the_mailbox_without_changing_it() {
    let (dir, store, env, mut state, refr) = sent_request("california");
    let broker_key = state.request(&refr).expect("request").broker.clone();
    let domain = state.brokers[&broker_key]
        .email
        .rsplit('@')
        .next()
        .expect("domain")
        .to_string();
    let subject = state.request(&refr).expect("request").subject.clone();
    // Unknown provider: said so, not guessed — the mailbox is never touched.
    let mut imap = FakeImap::default();
    assert!(
        engine::inbox(
            &mut state,
            &store,
            &env,
            &mut imap,
            Some("app-password-for-test")
        )
        .is_err()
    );
    assert_eq!(imap.searched.len(), 0, "{:?}", imap.searched);
    // SAFETY: this is the only test in the suite that touches this
    // variable, and nothing else in the process reads it concurrently
    // with the write in a way that could observe a torn value (it is set
    // before any reader runs and removed after).
    unsafe { std::env::set_var("GHOST_MCP_IMAP_HOST", "imap.example.com") };
    // Wrong password: the mailbox's refusal, in upstream's words.
    let mut refusing = FakeImap {
        refuse: true,
        ..Default::default()
    };
    let err =
        engine::inbox(&mut state, &store, &env, &mut refusing, Some("wrong")).expect_err("refused");
    assert!(err.to_string().contains("Your mailbox said no"), "{err}");
    // The real run: the broker's own domain is acted on, a stranger is not,
    // and the person's own mail is skipped.
    let mut imap = FakeImap {
        messages: vec![
            FetchedMessage {
                ref_: refr.clone(),
                bytes: raw_html_message(
                    &format!("Privacy Team <noreply@{domain}>"),
                    &format!("Re: {subject}"),
                    "<one@example.com>",
                    "<p>Your information <b>has&nbsp;been deleted</b>. We&#39;re done.</p>",
                ),
            },
            FetchedMessage {
                ref_: refr.clone(),
                bytes: raw_message(
                    "helper@somewhere-else.example",
                    &format!("Re: {subject}"),
                    "<two@example.com>",
                    "Please send a copy of your passport.",
                ),
            },
            FetchedMessage {
                ref_: refr.clone(),
                bytes: raw_message(
                    "avery@example.com",
                    &subject,
                    "<three@example.com>",
                    "my own letter",
                ),
            },
        ],
        ..Default::default()
    };
    let found = engine::inbox(
        &mut state,
        &store,
        &env,
        &mut imap,
        Some("app-password-for-test"),
    )
    .expect("inbox reads");
    let kinds: Vec<&str> = found
        .iter()
        .map(|item| item["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(kinds, ["done", "stranger"]);
    assert_eq!(state.request(&refr).expect("request").state, "done");
    assert!(
        found[1]["meaning"]
            .as_str()
            .expect("meaning")
            .contains("somewhere-else.example")
    );
    assert_eq!(
        imap.searched,
        std::slice::from_ref(&refr),
        "only sent requests are searched for"
    );
    let again = engine::inbox(
        &mut state,
        &store,
        &env,
        &mut imap,
        Some("app-password-for-test"),
    )
    .expect("second look");
    assert!(again.is_empty(), "a second look reads nothing twice");
    store.save_state(&state).expect("save");
    let on_disk = std::fs::read_to_string(dir.path().join("state.json")).expect("state file");
    assert!(!on_disk.contains("app-password-for-test"));
    // SAFETY: paired with the set_var above; same reasoning.
    unsafe { std::env::remove_var("GHOST_MCP_IMAP_HOST") };
}

// ---------------------------------------------------------------- pages, platforms, misc

#[test]
fn the_send_page_needs_no_password_and_escapes_broker_names() {
    let dir = TempDir::new("parity-page");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    engine::set_profile(
        &mut state,
        "Avery Exampleton",
        "avery@example.com",
        "",
        "",
        "",
        "uk",
        "",
    )
    .expect("profile");
    engine::add_broker(
        &mut state,
        &mut env,
        "Bad <script>alert(1)</script> Broker",
        "privacy@broker.example.com",
        "",
    )
    .expect("broker");
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 20,
            ..Default::default()
        },
    )
    .expect("letter");
    let page_path = pages::write_send_page(&state, &store).expect("page");
    let page = std::fs::read_to_string(&page_path).expect("page reads");
    assert!(!page.contains("<script>alert(1)"));
    assert!(page.contains("href=\"mailto:privacy%40broker.example.com?subject="));
    assert!(page.contains("https://mail.google.com/mail/?view=cm"));
    assert!(page.contains("Copy letter"));
    assert!(
        page.contains("background:#fff;color:#000"),
        "readable in a dark-themed browser too"
    );
}

#[test]
fn a_long_letter_never_rides_in_a_link_mail_programs_cut_short() {
    let dir = TempDir::new("parity-long");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    engine::set_profile(
        &mut state,
        "Alexandria Montgomery-Fitzgerald",
        "alexandria.montgomery@example.com",
        "Sault Ste. Marie",
        "Ontario",
        "Canada",
        "canada_other",
        "",
    )
    .expect("profile");
    engine::add_broker(
        &mut state,
        &mut env,
        "Example Data Broker Holdings International LLC",
        "privacy@broker.example.com",
        "",
    )
    .expect("broker");
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 20,
            ..Default::default()
        },
    )
    .expect("letter");
    let page_path = pages::write_send_page(&state, &store).expect("page");
    let page = std::fs::read_to_string(&page_path).expect("page reads");
    assert!(page.contains("too long for some mail apps"), "{page}");
}

#[test]
fn platforms_are_never_written_to_unless_named() {
    let dir = TempDir::new("parity-apps");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "eu");
    let seed_env = engine::Env::new(NOW, Counter::default().hex8());
    let apps = registry::read_more(&seed_env.seed);
    assert_eq!(
        apps.values()
            .filter(|broker| broker.source == "platform, read on its own pages")
            .count(),
        43
    );
    engine::take(&mut state, &apps);
    let everyone = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 9999,
            ..Default::default()
        },
    )
    .expect("letters");
    let forms = engine::prepare_forms(&mut state, &store, &mut env, 9999).expect("forms");
    assert!(
        !everyone
            .iter()
            .chain(forms.iter())
            .any(|request| request.broker.starts_with("app-"))
    );
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 9999,
            ..Default::default()
        },
    )
    .expect("second pass");
    assert_eq!(made.len(), 0);
    let named = apps
        .values()
        .find(|broker| !broker.email.is_empty())
        .expect("a platform with email");
    let kept = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 5,
            match_: named.name.clone(),
            ..Default::default()
        },
    )
    .expect("named letter");
    assert_eq!(kept.len(), 1);
    assert!(kept[0].body.contains("I am not asking you to close it"));
    assert!(kept[0].body.contains("Article 17"));
}

#[test]
fn silence_after_a_reminder_can_be_reported_too() {
    let (_dir, store, mut env, mut state, refr) = sent_request("canada_other");
    state.request_mut(&refr).expect("request").due_at = env.now - 1;
    let chased = engine::chase(&mut state, &store, &env).expect("chase");
    assert_eq!(chased["reminders"].as_array().expect("reminders").len(), 1);
    assert_eq!(state.mail[0].label, "reminder");
    assert!(
        chased["complaints"]
            .as_array()
            .expect("complaints")
            .is_empty(),
        "not straight after the reminder"
    );
    state.request_mut(&refr).expect("request").reminded = Some(env.now - 15 * ghost_mcp::law::DAY);
    let chased = engine::chase(&mut state, &store, &env).expect("chase later");
    let complaint = &chased["complaints"][0];
    assert_eq!(complaint["why"], "never answered, even after a reminder");
    assert_eq!(
        complaint["regulator"],
        "the Office of the Privacy Commissioner of Canada"
    );
    env.now += 0;
}

#[test]
fn state_survives_a_restart_and_status_counts_by_word() {
    let (dir, store, _env, state, _refr) = sent_request("california");
    store.save_state(&state).expect("save");
    let again = store.load_state().expect("load");
    assert_eq!(again, state);
    assert_eq!(
        engine::status(&again, NOW)["by_state"],
        json!({"sent, waiting": 1})
    );
    let files: Vec<String> = std::fs::read_dir(dir.path())
        .expect("dir")
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(files.contains(&"state.json".to_string()));
}

#[test]
fn routine_does_the_whole_round_and_can_run_again_and_again() {
    let dir = TempDir::new("parity-routine");
    let store = dir.store();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let mut state = State::default();
    person(&mut state, "california");
    let fetcher = FixtureFetcher::new();
    let first = engine::routine(&mut state, &store, &mut env, &fetcher, 5).expect("routine");
    assert_eq!(first["letters_written"], 5);
    assert_eq!(first["waiting_to_send"], 5);
    assert_eq!(first["sent"], json!([]));
    let again = engine::routine(&mut state, &store, &mut env, &fetcher, 5).expect("routine again");
    assert_eq!(
        again["letters_written"], 5,
        "the next five brokers, never the same ones"
    );
    let brokers: std::collections::HashSet<&String> = state
        .requests
        .iter()
        .map(|request| &request.broker)
        .collect();
    assert_eq!(brokers.len(), 10);
    let refr = state.requests[0].ref_.clone();
    engine::mark_sent(&mut state, env.now, std::slice::from_ref(&refr));
    state.request_mut(&refr).expect("request").due_at = env.now - 1;
    assert_eq!(
        engine::routine(&mut state, &store, &mut env, &fetcher, 0).expect("routine")["reminders_written"],
        1
    );
    assert_eq!(
        engine::routine(&mut state, &store, &mut env, &fetcher, 0).expect("routine")["reminders_written"],
        0
    );
    // A registry that cannot be refreshed does not stop the run.
    let failing = FailFetcher;
    let noted =
        engine::routine(&mut state, &store, &mut env, &failing, 0).expect("routine offline");
    assert!(
        noted["notes"][0]
            .as_str()
            .expect("note")
            .contains("not refreshed"),
        "{noted}"
    );
}

#[test]
fn teach_guards_and_learned_rules_win() {
    let mut state = State::default();
    for (kind, phrase) in [
        ("nonsense", "purge queue"),
        ("unclear", "purge queue"),
        ("received", "queue"),
        ("received", "ticket 4471 purge queue"),
        ("received", "write to sample@example.com please"),
        ("received", "see example.com/optout page"),
    ] {
        assert!(
            classify::teach(&mut state, kind, phrase).is_err(),
            "{kind} {phrase}"
        );
    }
    let taught = classify::teach(&mut state, "received", "  In the PURGE queue ").expect("teach");
    assert_eq!(taught["share"], json!(["received: in the purge queue"]));
    classify::teach(&mut state, "done", "in the purge queue").expect("reteach");
    assert_eq!(
        classify::share(&state),
        ["done: in the purge queue"],
        "teaching the same words again changes the rule"
    );
    assert_eq!(
        classify::classify(
            "We have received your request.",
            &[("refused".to_string(), "received your request".to_string())]
        ),
        "refused",
        "what a person teaches is checked before the built-in rules"
    );
}
