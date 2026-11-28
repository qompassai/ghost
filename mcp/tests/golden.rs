//! Golden-output parity: replay the exact scenario `gen_golden.py` drove
//! through the pinned Python reference, and compare outputs — letters,
//! classifications, merges and pages byte-for-byte (via canonical JSON
//! for structured values, raw strings for letters and pages).
//!
//! If this fails, the port has drifted from upstream. Fix the port, not
//! the corpus; regenerate the corpus only against a new upstream pin.

mod common;

use std::collections::BTreeMap;

use common::{
    Counter, FixtureFetcher, NOW, OREGON, TEXAS, TempDir, fixture_env, fixture_files, normalize,
};
use ghost_mcp::classify;
use ghost_mcp::engine::{self, Env, PrepareOptions};
use ghost_mcp::model::{Broker, State};
use ghost_mcp::pages;
use ghost_mcp::registry;
use ghost_mcp::store::Store;
use serde_json::{Value, json};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden.json")).expect("golden corpus parses")
}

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
}

#[test]
fn gather_matches_the_reference_merge() {
    let golden = golden();
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    let (gathered, problems) = registry::gather(
        &json!({}),
        &fetcher,
        true,
        &fixture_files(),
        NOW,
        &env.seed,
        &env.sources,
    );
    assert_eq!(problems, Vec::<String>::new());
    let mine = registry::gathered_json(&gathered);
    assert_eq!(
        mine["brokers"], golden["gather"]["brokers"],
        "broker merge differs"
    );
    assert_eq!(
        mine["sources"], golden["gather"]["sources"],
        "source bookkeeping differs"
    );
    // The duplicates upstream found, by name: Oregon's Broker 7 is
    // California's, and Texas's Brand New is Oregon's.
    assert_eq!(
        gathered.brokers["or-data-00009"].same_as.as_deref(),
        Some("ca-7")
    );
    assert_eq!(
        gathered.brokers["tx-20240001"].same_as.as_deref(),
        Some("or-data-00010")
    );
    assert_eq!(registry::usable(&gathered.brokers).len(), 33);
}

#[test]
fn write_list_bytes_match_the_reference() {
    let golden = golden();
    let dir = TempDir::new("golden-list");
    let target = dir.path().join("list.json");
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let fetcher = FixtureFetcher::new();
    let mut files = BTreeMap::new();
    files.insert("or".to_string(), OREGON.to_string());

    let report1 = engine::write_list(&target, &env, &fetcher, &files).expect("first write");
    assert_eq!(report1, golden["list_report_1"]);
    let bytes1 = std::fs::read_to_string(&target).expect("list reads");
    assert_eq!(
        bytes1,
        golden["list_file_1"].as_str().expect("golden file text"),
        "list bytes differ"
    );

    let report2 =
        engine::write_list(&target, &env, &fetcher, &BTreeMap::new()).expect("second write");
    assert_eq!(report2, golden["list_report_2"]);
    let bytes2 = std::fs::read_to_string(&target).expect("list reads");
    assert_eq!(
        bytes2,
        golden["list_file_2"].as_str().expect("golden file text")
    );
    assert_eq!(
        bytes1, bytes2,
        "an unchanged registry leaves the file byte for byte the same"
    );

    let changed = OREGON.replace(
        "\"DATA-00010\",\"Brand New Broker LLC\"",
        "\"DATA-00012\",\"Newest Broker Inc\"",
    );
    files.insert("or".to_string(), changed);
    let report3 = engine::write_list(&target, &env, &fetcher, &files).expect("third write");
    assert_eq!(report3, golden["list_report_3"]);
    let bytes3 = std::fs::read_to_string(&target).expect("list reads");
    assert_eq!(
        bytes3,
        golden["list_file_3"].as_str().expect("golden file text")
    );
    assert!(!bytes3.contains("\r\n"), "no CRLF ever");
}

#[test]
fn classifier_matches_the_reference_corpus() {
    let golden = golden();
    let counter = Counter::default();
    let env = fixture_env(&counter);
    let state = State::default();
    let rules = env.learned_rules(&state);
    for pair in golden["classify"].as_array().expect("corpus is a list") {
        let text = pair[0].as_str().expect("corpus text");
        let kind = pair[1].as_str().expect("corpus kind");
        assert_eq!(
            classify::classify(text, &rules),
            kind,
            "misclassified: {text}"
        );
    }
}

#[test]
fn every_place_gets_the_references_letter() {
    let golden = golden();
    for (place, expected) in golden["letters_by_place"].as_object().expect("places") {
        let counter = Counter::default();
        let mut env = fixture_env(&counter);
        let dir = TempDir::new("golden-letter");
        let store = dir.store();
        let mut state = State::default();
        person(&mut state, place);
        engine::add_broker(
            &mut state,
            &mut env,
            "Example Broker",
            "privacy@broker.example.com",
            "",
        )
        .expect("broker adds");
        counter.reset(); // Python's add_broker spends no reference; prepare's is req-00000001.
        let made = engine::prepare(
            &mut state,
            &store,
            &mut env,
            &PrepareOptions {
                limit: 20,
                ..PrepareOptions::default()
            },
        )
        .expect("letter written");
        assert_eq!(made.len(), 1, "{place}");
        assert_eq!(
            made[0].ref_,
            expected["ref"].as_str().expect("ref"),
            "{place}"
        );
        assert_eq!(
            made[0].subject,
            expected["subject"].as_str().expect("subject"),
            "{place}"
        );
        assert_eq!(
            made[0].body,
            expected["body"].as_str().expect("body"),
            "{place}"
        );
    }
}

/// The campaign rig after import and three letters, marked sent: the
/// shared starting point the golden campaign flow walks from.
fn campaign_rig() -> (TempDir, Store, Env, State, Vec<String>) {
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let dir = TempDir::new("golden-campaign");
    let store = dir.store();
    let fetcher = FixtureFetcher::new();
    let mut state = State::default();
    person(&mut state, "california");
    let counts = engine::import_registry(&mut state, &env, &fetcher, Some(common::REGISTRY))
        .expect("registry imports");
    let golden = golden();
    assert_eq!(counts, golden["campaign"]["import_counts"]);
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 3,
            ..PrepareOptions::default()
        },
    )
    .expect("letters written");
    let letters: Vec<Value> = made
        .iter()
        .map(|request| {
            json!({
                "ref": request.ref_,
                "to": state.brokers[&request.broker].email,
                "subject": request.subject,
                "body": request.body,
            })
        })
        .collect();
    assert_eq!(Value::Array(letters), golden["campaign"]["letters"]);
    let refs: Vec<String> = made.iter().map(|request| request.ref_.clone()).collect();
    engine::mark_sent(&mut state, env.now, &refs);
    (dir, store, env, state, refs)
}

#[test]
fn the_campaign_flow_matches_step_for_step() {
    let golden = golden();
    let expect = &golden["campaign"];
    let (dir, store, mut env, mut state, refs) = campaign_rig();
    let (first_ref, second_ref, third_ref) = (refs[0].clone(), refs[1].clone(), refs[2].clone());

    let reply1 = engine::read_reply(
        &mut state,
        &store,
        &env,
        &first_ref,
        "Please send a copy of your driver's license.",
    )
    .expect("first reply read");
    assert_eq!(normalize(&reply1, dir.path()), expect["reply_id_1"]);
    let reply2 = engine::read_reply(
        &mut state,
        &store,
        &env,
        &first_ref,
        "We still require your photo ID.",
    )
    .expect("second reply read");
    assert_eq!(normalize(&reply2, dir.path()), expect["reply_id_2"]);

    let early = engine::chase(&mut state, &store, &env).expect("early chase");
    assert_eq!(normalize(&early, dir.path()), expect["chase_early"]);
    env.now += 8 * ghost_mcp::law::DAY;
    let late = engine::chase(&mut state, &store, &env).expect("late chase");
    assert_eq!(normalize(&late, dir.path()), expect["chase_late"]);

    let done = engine::read_reply(
        &mut state,
        &store,
        &env,
        &second_ref,
        "Your information has been deleted.",
    )
    .expect("done reply read");
    assert_eq!(normalize(&done, dir.path()), expect["reply_done"]);
    let form = engine::read_reply(
        &mut state,
        &store,
        &env,
        &third_ref,
        "Please submit your request through our privacy portal.",
    )
    .expect("form reply read");
    assert_eq!(normalize(&form, dir.path()), expect["reply_form"]);

    assert_eq!(engine::status(&state, env.now), expect["status"]);
    assert_eq!(engine::find_brokers(&state, "broker 1", 50), expect["find"]);
    assert_eq!(
        engine::skip_brokers(&mut state, "broker 2", false).expect("skip works"),
        expect["skip"]
    );
    assert_eq!(
        engine::more_steps(&state).expect("more steps"),
        expect["more"]
            .as_array()
            .expect("steps list")
            .iter()
            .map(|step| step.as_str().expect("step text"))
            .collect::<Vec<_>>()
    );

    let extra = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 1,
            ..PrepareOptions::default()
        },
    )
    .expect("one more letter");
    engine::mark_sent(&mut state, env.now, &[extra[0].ref_.clone()]);
    let extra_ref = extra[0].ref_.clone();
    {
        let request = state.request_mut(&extra_ref).expect("extra request");
        request.sent_at = env.now - 50 * ghost_mcp::law::DAY;
        request.due_at = env.now - 1;
    }
    let chased = engine::chase(&mut state, &store, &env).expect("reminder chase");
    let reminders = chased["reminders"].as_array().expect("reminders list");
    assert_eq!(reminders.len(), 1);
    assert_eq!(normalize(&reminders[0], dir.path()), expect["reminder"]);
}

#[test]
fn platform_letters_match_both_shapes() {
    let golden = golden();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let dir = TempDir::new("golden-apps");
    let store = dir.store();
    let mut state = State::default();
    person(&mut state, "eu");
    state.brokers.insert(
        "app-test".to_string(),
        Broker {
            name: "Test Platform".to_string(),
            email: "privacy@testplatform.example.com".to_string(),
            website: "testplatform.example.com".to_string(),
            rights_url: "https://testplatform.example.com/privacy".to_string(),
            source: "platform, read on its own pages".to_string(),
            ..Broker::default()
        },
    );
    let keep = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 5,
            match_: "Test Platform".to_string(),
            ..PrepareOptions::default()
        },
    )
    .expect("keep letter");
    assert_eq!(keep.len(), 1);
    assert_eq!(
        keep[0].subject,
        golden["app_letters"]["keep"]["subject"]
            .as_str()
            .expect("subject")
    );
    assert_eq!(
        keep[0].body,
        golden["app_letters"]["keep"]["body"]
            .as_str()
            .expect("body")
    );
    let keep_ref = keep[0].ref_.clone();
    state.requests.retain(|request| request.ref_ != keep_ref);
    counter.reset();
    let all = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 5,
            match_: "Test Platform".to_string(),
            everything: true,
            ..PrepareOptions::default()
        },
    )
    .expect("all letter");
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0].subject,
        golden["app_letters"]["all"]["subject"]
            .as_str()
            .expect("subject")
    );
    assert_eq!(
        all[0].body,
        golden["app_letters"]["all"]["body"].as_str().expect("body")
    );
}

#[test]
fn the_teach_flow_matches() {
    let golden = golden();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let dir = TempDir::new("golden-teach");
    let store = dir.store();
    let fetcher = FixtureFetcher::new();
    let mut state = State::default();
    person(&mut state, "california");
    engine::import_registry(&mut state, &env, &fetcher, Some(common::REGISTRY)).expect("import");
    let made = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 1,
            ..PrepareOptions::default()
        },
    )
    .expect("letter");
    engine::mark_sent(&mut state, env.now, &[made[0].ref_.clone()]);
    let odd = "Your file is now in the purge queue with our vendor.";
    let first =
        engine::read_reply(&mut state, &store, &env, &made[0].ref_, odd).expect("first read");
    assert_eq!(normalize(&first, dir.path()), golden["teach_flow"]["first"]);
    let taught = classify::teach(&mut state, "received", "  In the PURGE queue ").expect("teach");
    assert_eq!(taught, golden["teach_flow"]["taught"]);
    let second =
        engine::read_reply(&mut state, &store, &env, &made[0].ref_, odd).expect("second read");
    assert_eq!(
        normalize(&second, dir.path()),
        golden["teach_flow"]["second"]
    );
}

#[test]
fn the_pages_match_byte_for_byte() {
    let golden = golden();
    let counter = Counter::default();
    let mut env = fixture_env(&counter);
    let dir = TempDir::new("golden-pages");
    let store = dir.store();
    let fetcher = FixtureFetcher::new();
    let mut state = State::default();
    person(&mut state, "california");
    engine::import_registry(&mut state, &env, &fetcher, Some(common::REGISTRY)).expect("import");
    engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 2,
            ..PrepareOptions::default()
        },
    )
    .expect("letters");
    let form_made = engine::prepare_forms(&mut state, &store, &mut env, 1).expect("forms pass");
    assert!(form_made.is_empty(), "registry brokers all have email");
    state.brokers.insert(
        "me-form".to_string(),
        Broker {
            name: "Form Only Broker".to_string(),
            email: String::new(),
            website: "formonly.example.com".to_string(),
            rights_url: String::new(),
            source: "added by you".to_string(),
            ..Broker::default()
        },
    );
    engine::prepare_forms(&mut state, &store, &mut env, 1).expect("form written");
    let sent = engine::prepare(
        &mut state,
        &store,
        &mut env,
        &PrepareOptions {
            limit: 1,
            ..PrepareOptions::default()
        },
    )
    .expect("one more letter");
    engine::mark_sent(&mut state, env.now, &[sent[0].ref_.clone()]);
    engine::read_reply(
        &mut state,
        &store,
        &env,
        &sent[0].ref_,
        "Please send a copy of your passport.",
    )
    .expect("passport reply");
    let send_path = pages::write_send_page(&state, &store).expect("send page");
    let send_text = std::fs::read_to_string(&send_path).expect("send page reads");
    assert_eq!(
        send_text,
        golden["pages"]["send"].as_str().expect("golden send page")
    );
    let forms_path = pages::write_forms_page(&state, &store).expect("forms page");
    let forms_text = std::fs::read_to_string(&forms_path).expect("forms page reads");
    assert_eq!(
        forms_text,
        golden["pages"]["forms"]
            .as_str()
            .expect("golden forms page")
    );
    let _ = TEXAS; // fixture set completeness is gather's test, above
}
