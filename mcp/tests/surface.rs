//! The MCP surface, driven through `tools::dispatch` exactly as the
//! rmcp handler drives it — including the commission's two hard gates:
//!
//! - a fictional-profile dry-run through the whole surface with egress
//!   observed: the registry fetcher is the only network double touched,
//!   zero SMTP connections, zero sends;
//! - the planted negative control: `broker_send` without an operator
//!   approval is refused by the gate, and the refusal is in the op log.

mod common;

use common::{Counter, FakeImap, FakeSmtp, FixtureFetcher, TempDir, fixture_env};
use ghost_mcp::engine::Env;
use ghost_mcp::error::Error;
use ghost_mcp::gate;
use ghost_mcp::registry::Fetcher;
use ghost_mcp::store::Store;
use ghost_mcp::tools::{ToolCx, dispatch, tool_defs};
use serde_json::{Value, json};

struct Rig {
    _dir: TempDir,
    store: Store,
    env: Env,
    fetcher: FixtureFetcher,
    smtp: FakeSmtp,
    imap: FakeImap,
    password: Option<String>,
}

impl Rig {
    fn new(password: Option<&str>) -> Self {
        let dir = TempDir::new("surface");
        let store = dir.store();
        Self {
            _dir: dir,
            store,
            env: fixture_env(&Counter::default()),
            fetcher: FixtureFetcher::new(),
            smtp: FakeSmtp::default(),
            imap: FakeImap::default(),
            password: password.map(str::to_string),
        }
    }

    // The argument mirrors `dispatch`'s own shape; the rig owns the doubles.
    #[allow(clippy::needless_pass_by_value)]
    fn call(&mut self, name: &str, args: Value) -> Result<Value, Error> {
        let mut pace = || {};
        let mut cx = ToolCx {
            store: &self.store,
            env: &mut self.env,
            fetcher: &self.fetcher as &dyn Fetcher,
            smtp: &mut self.smtp,
            imap: &mut self.imap,
            smtp_password: self.password.clone(),
            pace: &mut pace,
        };
        dispatch(&mut cx, name, &args)
    }

    fn setup(&mut self, email: &str) {
        self.call(
            "broker_setup",
            json!({
                "name": "Avery Exampleton",
                "email": email,
                "city": "Sampleville",
                "region": "CA",
                "country": "USA",
                "place": "california",
            }),
        )
        .expect("setup works");
    }
}

#[test]
fn the_tool_list_is_the_commissioned_surface() {
    let names: Vec<&str> = tool_defs().iter().map(|def| def.name).collect();
    assert_eq!(
        names,
        [
            "broker_status",
            "broker_setup",
            "broker_import",
            "broker_add",
            "broker_find",
            "broker_skip",
            "broker_letters",
            "broker_forms",
            "broker_noid",
            "broker_send",
            "broker_mark_sent",
            "broker_read_reply",
            "broker_routine",
            "broker_teach",
            "broker_more",
            "broker_apps",
            "broker_chase",
            "ghost_status",
            "ghost_identities",
        ]
    );
    let send = tool_defs()
        .into_iter()
        .find(|def| def.name == "broker_send")
        .expect("send tool");
    assert!(send.description.contains("approve") || send.description.contains("approval"));
}

#[test]
fn an_agent_can_run_the_whole_thing_over_the_surface() {
    let mut rig = Rig::new(None);
    let err = rig
        .call("broker_letters", json!({}))
        .expect_err("letters before setup");
    assert!(err.to_string().contains("setup"), "{err}");
    rig.setup("avery@example.com");
    rig.call(
        "broker_add",
        json!({"name": "Example Broker", "email": "privacy@broker.example.com"}),
    )
    .expect("add works");
    let letters = rig
        .call("broker_letters", json!({}))
        .expect("letters written");
    assert_eq!(letters["written"], 1);
    assert!(std::path::Path::new(letters["send_page"].as_str().expect("page path")).exists());
    let refr = letters["letters"][0]["ref"]
        .as_str()
        .expect("ref")
        .to_string();
    let marked = rig
        .call("broker_mark_sent", json!({"refs": "all"}))
        .expect("mark sent");
    assert_eq!(marked["marked_sent"], json!([refr]));
    let reply = rig
        .call(
            "broker_read_reply",
            json!({"ref": refr, "text": "We are unable to process your request."}),
        )
        .expect("reply read");
    assert_eq!(reply["kind"], "refused");
    let status = rig.call("broker_status", json!({})).expect("status");
    assert_eq!(status["requests"], 1);
    assert!(
        rig.call("broker_read_reply", json!({"ref": "req-nope", "text": "x"}))
            .is_err()
    );
    assert!(rig.call("broker_nonsense", json!({})).is_err());
}

#[test]
fn a_californian_is_told_about_the_states_own_service() {
    let mut rig = Rig::new(None);
    let out = rig
        .call(
            "broker_setup",
            json!({"name": "Avery Exampleton", "email": "avery@example.com", "place": "california"}),
        )
        .expect("setup");
    assert!(
        out["tell_the_person"]
            .as_str()
            .expect("tip")
            .contains("privacy.ca.gov/drop")
    );
}

#[test]
fn the_ghost_foundation_answers_plainly_when_ghost_is_absent() {
    let mut rig = Rig::new(None);
    let status = rig.call("ghost_status", json!({})).expect("ghost status");
    assert_eq!(status["ghost"], "not present on this host");
    let identities = rig
        .call("ghost_identities", json!({}))
        .expect("ghost identities");
    assert_eq!(identities["ghost"], "not present on this host");
}

/// Verification gate 3: a fictional profile runs the whole campaign
/// shape through the MCP surface. Egress observed: the registry fetcher
/// is touched; SMTP and IMAP doubles record zero contact; no send events
/// reach the op log.
#[test]
fn dry_run_through_the_surface_touches_no_mail_server() {
    let mut rig = Rig::new(Some("app-password-for-test"));
    rig.setup("avery@campaign.example.com");
    // People-search-first shape: named people-search brokers added by hand.
    rig.call(
        "broker_add",
        json!({"name": "People Search One", "email": "privacy@peoplesearch-one.example.com"}),
    )
    .expect("add one");
    rig.call(
        "broker_add",
        json!({"name": "People Search Two", "email": "optout@peoplesearch-two.example.com"}),
    )
    .expect("add two");
    let imported = rig.call("broker_import", json!({})).expect("import");
    assert!(
        imported["credit"]
            .as_str()
            .expect("credit")
            .contains("California Privacy Protection Agency")
    );
    let found = rig
        .call("broker_find", json!({"text": "People Search"}))
        .expect("find");
    assert_eq!(found["matching"], 2);
    let letters = rig
        .call("broker_letters", json!({"limit": 5}))
        .expect("letters");
    assert_eq!(letters["written"], 5);
    rig.call("broker_forms", json!({})).expect("forms");
    rig.call("broker_chase", json!({}))
        .expect("chase drafts only");
    let routine = rig
        .call("broker_routine", json!({"limit": 5}))
        .expect("routine");
    assert_eq!(routine["sent"], json!([]), "the routine never sends");
    // Egress: the fetcher ran (registry), mail doubles were never touched.
    assert!(
        !rig.fetcher.offered.borrow().is_empty(),
        "registry fetch happened"
    );
    assert!(rig.smtp.accepted.is_empty(), "zero messages sent");
    assert!(rig.smtp.logins.is_empty(), "zero SMTP connections");
    assert!(rig.imap.searched.is_empty(), "zero mailbox contact");
    let log = rig.store.read_oplog().expect("op log reads");
    assert!(
        log.iter()
            .all(|entry| entry["event"] != "send_approved" && entry["event"] != "send_completed"),
        "no send events in the op log: {log:?}"
    );
    let state = rig.store.load_state().expect("state saved");
    assert_eq!(
        state
            .requests
            .iter()
            .filter(|request| request.state == "draft")
            .count(),
        10
    );
}

/// Verification gate 4 (the planted negative control): an unapproved
/// send is refused by the gate and the refusal is on record; approvals
/// that do not cover the batch refuse too; a covering approval sends
/// exactly the approved batch, once.
#[test]
fn an_unapproved_send_is_refused_and_logged() {
    let mut rig = Rig::new(Some("app-password-for-test"));
    rig.setup("avery@gmail.com");
    rig.call("broker_import", json!({})).expect("import");
    rig.call("broker_letters", json!({"limit": 3}))
        .expect("letters");

    // No approval on file: refused, logged, nothing sent.
    let err = rig.call("broker_send", json!({})).expect_err("must refuse");
    assert!(matches!(err, Error::GateRefused(_)), "{err}");
    assert_eq!(rig.smtp.accepted, [] as [ghost_mcp::mail::Outgoing; 0]);
    let log = rig.store.read_oplog().expect("op log");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["event"], "send_refused");
    assert_eq!(log[0]["count"], 3);
    assert_eq!(log[0]["mailbox"], "avery@gmail.com");

    // An approval naming other brokers does not cover this batch.
    gate::create_approval(
        &rig.store,
        rig.env.now,
        "approval-other".to_string(),
        vec!["ca-999".to_string()],
        10,
        "avery@gmail.com".to_string(),
        3600,
    )
    .expect("approval created");
    let err = rig
        .call("broker_send", json!({}))
        .expect_err("still refused");
    assert!(matches!(err, Error::GateRefused(_)));
    assert_eq!(rig.smtp.accepted, [] as [ghost_mcp::mail::Outgoing; 0]);

    // An approval for the wrong mailbox does not cover it either.
    let state = rig.store.load_state().expect("state");
    let batch_brokers: Vec<String> = {
        let mut keys: Vec<String> = state
            .requests
            .iter()
            .filter(|request| request.state == "draft")
            .map(|request| request.broker.clone())
            .collect();
        keys.sort();
        keys.dedup();
        keys
    };
    gate::create_approval(
        &rig.store,
        rig.env.now,
        "approval-wrong-mailbox".to_string(),
        batch_brokers.clone(),
        10,
        "someone-else@example.com".to_string(),
        3600,
    )
    .expect("approval created");
    assert!(matches!(
        rig.call("broker_send", json!({})),
        Err(Error::GateRefused(_))
    ));

    // A covering approval sends exactly the batch, and is consumed.
    gate::create_approval(
        &rig.store,
        rig.env.now,
        "approval-real".to_string(),
        batch_brokers,
        3,
        "avery@gmail.com".to_string(),
        3600,
    )
    .expect("approval created");
    let sent = rig.call("broker_send", json!({})).expect("approved send");
    assert_eq!(sent["sent"].as_array().expect("sent list").len(), 3);
    assert_eq!(rig.smtp.accepted.len(), 3);
    let log = rig.store.read_oplog().expect("op log");
    let events: Vec<&str> = log
        .iter()
        .map(|entry| entry["event"].as_str().expect("event"))
        .collect();
    assert!(events.contains(&"send_approved"), "{events:?}");
    assert!(events.contains(&"send_completed"), "{events:?}");

    // The approval was single-use: the next batch refuses without a new one.
    rig.call("broker_letters", json!({"limit": 2}))
        .expect("more letters");
    let err = rig
        .call("broker_send", json!({}))
        .expect_err("consumed approval does not stretch");
    assert!(matches!(err, Error::GateRefused(_)));
    assert_eq!(rig.smtp.accepted.len(), 3, "nothing more was sent");
}

#[test]
fn send_without_the_credential_names_the_variable_and_sends_nothing() {
    let mut rig = Rig::new(None);
    rig.setup("avery@gmail.com");
    rig.call(
        "broker_add",
        json!({"name": "Example Broker", "email": "privacy@broker.example.com"}),
    )
    .expect("add");
    rig.call("broker_letters", json!({})).expect("letters");
    let err = rig
        .call("broker_send", json!({}))
        .expect_err("no credential");
    let text = err.to_string();
    assert!(text.contains("GHOST_MCP_SMTP_PASS"), "{text}");
    assert!(text.contains("send page"), "{text}");
    assert_eq!(rig.smtp.accepted, [] as [ghost_mcp::mail::Outgoing; 0]);
    assert_eq!(
        rig.smtp.logins,
        [] as [(
            std::string::String,
            std::string::String,
            std::string::String
        ); 0]
    );
}

#[test]
fn chase_drafts_go_out_only_through_the_gated_send() {
    let mut rig = Rig::new(Some("app-password-for-test"));
    rig.setup("avery@gmail.com");
    rig.call(
        "broker_add",
        json!({"name": "Example Broker", "email": "privacy@broker.example.com"}),
    )
    .expect("add");
    let letters = rig.call("broker_letters", json!({})).expect("letters");
    let refr = letters["letters"][0]["ref"]
        .as_str()
        .expect("ref")
        .to_string();
    rig.call("broker_mark_sent", json!({"refs": refr}))
        .expect("marked");
    // Make the request overdue by rewriting its due date in the store.
    let mut state = rig.store.load_state().expect("state");
    state.request_mut(&refr).expect("request").due_at = rig.env.now - 1;
    rig.store.save_state(&state).expect("saved");
    let chased = rig.call("broker_chase", json!({})).expect("chase");
    assert_eq!(chased["reminders"].as_array().expect("reminders").len(), 1);
    assert!(rig.smtp.accepted.is_empty(), "chase itself sent nothing");
    // The reminder is a follow-up: the gate judges it like any send.
    let err = rig
        .call("broker_send", json!({}))
        .expect_err("reminder send is gated");
    assert!(matches!(err, Error::GateRefused(_)));
    let broker_key = state.request(&refr).expect("request").broker.clone();
    gate::create_approval(
        &rig.store,
        rig.env.now,
        "approval-reminder".to_string(),
        vec![broker_key],
        1,
        "avery@gmail.com".to_string(),
        3600,
    )
    .expect("approval created");
    let sent = rig
        .call("broker_send", json!({}))
        .expect("reminder sends under approval");
    assert_eq!(sent["sent"], json!([format!("{refr} (reminder)")]));
    assert_eq!(rig.smtp.accepted.len(), 1);
}
