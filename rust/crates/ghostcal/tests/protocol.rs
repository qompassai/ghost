//! Protocol battery for ghostcal: live-server tests over
//! raw HTTP on an ephemeral loopback port.
//!
//! Half validation (the verbs and queries behaving per
//! the RFCs), half adversarial (refusals: traversal,
//! cross-user, malformed input, oversize, bad preconditions).
//!
//! Sentinels:
//! - MUST-PASS: a recurring VEVENT with VALARM and a
//!   VTIMEZONE round-trips PUT -> REPORT -> GET
//!   byte-stable (`sentinel_recurrence_alarm_roundtrip`).
//! - MUST-FAIL: a traversal UID PUT must be refused and
//!   write nothing outside the calendar directory
//!   (`sentinel_traversal_uid_refused_and_contained`).

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ghost_audit::AuditLog;
use ghostcal::auth::verify_hash;
use ghostcal::dav::{AppState, handle};
use ghostcal::http::{is_private_bind, serve};
use ghostcal::store::Store;

// matt / hunter2-correct-horse (SHA512-CRYPT, fixed salt)
const MATT_HASH: &str = "$6$ghostcaltest$fDfNKqm96Wj0zEY.P.4Hri4h.7ailjDF3SycXWESEsD35fJPImkBPk/RsZMef3COTEvFpdoL7FTE.Hjui02t0/";
// katy / katy-password-99 (SHA256-CRYPT, fixed salt)
const KATY_HASH: &str = "$5$ghostcaltest$B6E1cJRCA9zc1QH61gDmc72fjEIgG2ZUj2UEPyUSEH7";
const MATT_AUTH: &str = "Basic bWF0dDpodW50ZXIyLWNvcnJlY3QtaG9yc2U=";
const KATY_AUTH: &str = "Basic a2F0eTprYXR5LXBhc3N3b3JkLTk5";
const WRONG_AUTH: &str = "Basic bWF0dDp3cm9uZy1wYXNzd29yZA==";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
    port: u16,
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("ghostcal-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp root");
        let passwd = root.join("passwd");
        std::fs::write(
            &passwd,
            format!("matt:{MATT_HASH}:1000:1000::/home/matt:/bin/sh\nkaty:{KATY_HASH}:1001:1001::/home/katy:/bin/sh\n"),
        )
        .expect("passwd");
        let store = Store::open(&root.join("vdir")).expect("store");
        let audit = AuditLog::open(&root.join("audit.log")).expect("audit");
        let state = Arc::new(AppState {
            store,
            passwd_path: passwd,
            audit: Mutex::new(audit),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let _ = serve(listener, move |req| handle(&state, req));
        });
        Fixture { root, port }
    }

    fn data_root(&self) -> PathBuf {
        self.root.join("vdir")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn request(port: u16, raw: &str) -> Resp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.write_all(raw.as_bytes()).expect("write");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read");
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("response shape");
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("status number");
    let headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    Resp {
        status,
        headers,
        body: body.to_string(),
    }
}

fn req(port: u16, method: &str, path: &str, auth: Option<&str>, body: &str) -> Resp {
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
    if let Some(a) = auth {
        raw += &format!("Authorization: {a}\r\n");
    }
    if !body.is_empty() {
        raw += &format!("Content-Length: {}\r\n", body.len());
    }
    raw += "\r\n";
    raw += body;
    request(port, &raw)
}

const SIMPLE_EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:evt-1@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261214T150000Z\r\nDTEND:20261214T160000Z\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

const WEEKLY_EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:DAYLIGHT\r\nDTSTART:19700329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nTZNAME:CEST\r\nEND:DAYLIGHT\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nTZNAME:CET\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:weekly-1@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART;TZID=Europe/Berlin:20261214T090000\r\nDTEND;TZID=Europe/Berlin:20261214T093000\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\nSUMMARY:Weekly sync\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

const TODO_1: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VTODO\r\nUID:todo-1@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261213T090000Z\r\nDUE:20261220T170000Z\r\nSUMMARY:Renew the thing\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

fn mkcal(fx: &Fixture, name: &str) -> Resp {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<C:mkcalendar xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:set><D:prop><D:displayname>{name}</D:displayname></D:prop></D:set></C:mkcalendar>"
    );
    req(
        fx.port,
        "MKCALENDAR",
        &format!("/cal/matt/{name}/"),
        Some(MATT_AUTH),
        &body,
    )
}

fn query_body(kind: &str, start: &str, end: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<C:calendar-query xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:prop><D:getetag/><C:calendar-data/></D:prop><C:filter><C:comp-filter name=\"VCALENDAR\"><C:comp-filter name=\"{kind}\"><C:time-range start=\"{start}\" end=\"{end}\"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"
    )
}

fn expand_body(kind: &str, start: &str, end: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<C:calendar-query xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:prop><D:getetag/><C:calendar-data><C:expand start=\"{start}\" end=\"{end}\"/></C:calendar-data></D:prop><C:filter><C:comp-filter name=\"VCALENDAR\"><C:comp-filter name=\"{kind}\"/></C:comp-filter></C:filter></C:calendar-query>"
    )
}

// ------------------------------------------------------------------
// Validation
// ------------------------------------------------------------------

#[test]
fn crud_roundtrip_byte_stable() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "work").status, 201);
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/work/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    assert_eq!(put.status, 201, "PUT: {}", put.body);
    let etag = put.header("etag").expect("etag on PUT").to_string();
    let get = req(
        fx.port,
        "GET",
        "/cal/matt/work/evt-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(get.status, 200);
    assert_eq!(get.body, SIMPLE_EVENT, "GET must be byte-stable");
    assert_eq!(get.header("etag"), Some(etag.as_str()));
    let head = req(
        fx.port,
        "HEAD",
        "/cal/matt/work/evt-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    let del = req(
        fx.port,
        "DELETE",
        "/cal/matt/work/evt-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(del.status, 204);
    let gone = req(
        fx.port,
        "GET",
        "/cal/matt/work/evt-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(gone.status, 404);
}

#[test]
fn sentinel_recurrence_alarm_roundtrip() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "team").status, 201);
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/team/weekly-1@ghost.ics",
        Some(MATT_AUTH),
        WEEKLY_EVENT,
    );
    assert_eq!(put.status, 201, "PUT: {}", put.body);
    // REPORT time-range covering all four occurrences.
    let report = req(
        fx.port,
        "REPORT",
        "/cal/matt/team/",
        Some(MATT_AUTH),
        &query_body("VEVENT", "20261201T000000Z", "20270131T000000Z"),
    );
    assert_eq!(report.status, 207, "REPORT: {}", report.body);
    assert!(report.body.contains("weekly-1@ghost"), "object in report");
    assert!(
        report.body.contains("RRULE:FREQ=WEEKLY;COUNT=4"),
        "master served whole"
    );
    // GET byte-stable.
    let get = req(
        fx.port,
        "GET",
        "/cal/matt/team/weekly-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(get.body, WEEKLY_EVENT);
    // Expand: four instances, each with RECURRENCE-ID.
    let expanded = req(
        fx.port,
        "REPORT",
        "/cal/matt/team/",
        Some(MATT_AUTH),
        &expand_body("VEVENT", "20261201T000000Z", "20270131T000000Z"),
    );
    assert_eq!(expanded.status, 207, "expand body: {}", expanded.body);
    assert_eq!(
        expanded.body.matches("BEGIN:VEVENT").count(),
        4,
        "expanded: {}",
        expanded.body
    );
    assert_eq!(expanded.body.matches("RECURRENCE-ID").count(), 4);
    assert!(expanded.body.contains("20261214T090000"));
    assert!(expanded.body.contains("20270104T090000"));
}

#[test]
fn calendar_query_time_range_selects() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "q").status, 201);
    req(
        fx.port,
        "PUT",
        "/cal/matt/q/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    let hit = req(
        fx.port,
        "REPORT",
        "/cal/matt/q/",
        Some(MATT_AUTH),
        &query_body("VEVENT", "20261214T000000Z", "20261215T000000Z"),
    );
    assert_eq!(hit.status, 207);
    assert!(hit.body.contains("evt-1@ghost"));
    let miss = req(
        fx.port,
        "REPORT",
        "/cal/matt/q/",
        Some(MATT_AUTH),
        &query_body("VEVENT", "20270101T000000Z", "20270201T000000Z"),
    );
    assert_eq!(miss.status, 207);
    assert!(!miss.body.contains("evt-1@ghost"), "out-of-range excluded");
    let wrong_kind = req(
        fx.port,
        "REPORT",
        "/cal/matt/q/",
        Some(MATT_AUTH),
        &query_body("VTODO", "20261214T000000Z", "20261215T000000Z"),
    );
    assert!(
        !wrong_kind.body.contains("evt-1@ghost"),
        "kind filter applies"
    );
}

#[test]
fn calendar_multiget_found_and_missing() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "mg").status, 201);
    req(
        fx.port,
        "PUT",
        "/cal/matt/mg/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    let body = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<C:calendar-multiget xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:prop><D:getetag/><C:calendar-data/></D:prop><D:href>/cal/matt/mg/evt-1@ghost.ics</D:href><D:href>/cal/matt/mg/nope@ghost.ics</D:href></C:calendar-multiget>";
    let resp = req(fx.port, "REPORT", "/cal/matt/mg/", Some(MATT_AUTH), body);
    assert_eq!(resp.status, 207);
    assert!(resp.body.contains("evt-1@ghost"));
    assert!(
        resp.body.contains("404"),
        "missing href gets a 404 block: {}",
        resp.body
    );
}

#[test]
fn vtodo_lifecycle() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "tasks").status, 201);
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/tasks/todo-1@ghost.ics",
        Some(MATT_AUTH),
        TODO_1,
    );
    assert_eq!(put.status, 201, "PUT todo: {}", put.body);
    let query = req(
        fx.port,
        "REPORT",
        "/cal/matt/tasks/",
        Some(MATT_AUTH),
        &query_body("VTODO", "20261201T000000Z", "20270131T000000Z"),
    );
    assert!(query.body.contains("todo-1@ghost"));
    let done = TODO_1.replace(
        "STATUS:NEEDS-ACTION",
        "STATUS:COMPLETED\r\nCOMPLETED:20261215T100000Z\r\nPERCENT-COMPLETE:100",
    );
    let put2 = req(
        fx.port,
        "PUT",
        "/cal/matt/tasks/todo-1@ghost.ics",
        Some(MATT_AUTH),
        &done,
    );
    assert_eq!(put2.status, 204, "update is 204: {}", put2.body);
    let get = req(
        fx.port,
        "GET",
        "/cal/matt/tasks/todo-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert!(get.body.contains("STATUS:COMPLETED"));
}

#[test]
fn etag_preconditions() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "et").status, 201);
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/et/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    let etag = put.header("etag").expect("etag").to_string();
    // If-None-Match: * on an existing object -> 412.
    let raw = format!(
        "PUT /cal/matt/et/evt-1@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nIf-None-Match: *\r\nContent-Length: {}\r\n\r\n{SIMPLE_EVENT}",
        SIMPLE_EVENT.len()
    );
    assert_eq!(request(fx.port, &raw).status, 412);
    // If-Match with a wrong etag -> 412.
    let raw = format!(
        "PUT /cal/matt/et/evt-1@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nIf-Match: \"deadbeef\"\r\nContent-Length: {}\r\n\r\n{SIMPLE_EVENT}",
        SIMPLE_EVENT.len()
    );
    assert_eq!(request(fx.port, &raw).status, 412);
    // If-Match with the real etag -> 204 (updated).
    let raw = format!(
        "PUT /cal/matt/et/evt-1@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nIf-Match: {etag}\r\nContent-Length: {}\r\n\r\n{SIMPLE_EVENT}",
        SIMPLE_EVENT.len()
    );
    assert_eq!(request(fx.port, &raw).status, 204);
    // DELETE with a wrong If-Match -> 412.
    let raw = format!(
        "DELETE /cal/matt/et/evt-1@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nIf-Match: \"deadbeef\"\r\n\r\n"
    );
    assert_eq!(request(fx.port, &raw).status, 412);
}

#[test]
fn discovery_propfind_shapes() {
    let fx = Fixture::new();
    let root = req(fx.port, "PROPFIND", "/", Some(MATT_AUTH), "");
    assert_eq!(root.status, 207);
    assert!(
        root.body.contains("current-user-principal"),
        "root: {}",
        root.body
    );
    assert!(root.body.contains("/principals/matt/"));
    let principal = req(
        fx.port,
        "PROPFIND",
        "/principals/matt/",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(principal.status, 207);
    assert!(principal.body.contains("calendar-home-set"));
    assert!(principal.body.contains("/cal/matt/"));
    assert_eq!(mkcal(&fx, "home1").status, 201);
    let home = req(fx.port, "PROPFIND", "/cal/matt/", Some(MATT_AUTH), "");
    assert_eq!(home.status, 207);
    let cal = req(fx.port, "PROPFIND", "/cal/matt/home1/", Some(MATT_AUTH), "");
    assert_eq!(cal.status, 207);
    assert!(
        cal.body.contains("<D:displayname>home1</D:displayname>"),
        "cal: {}",
        cal.body
    );
    assert!(
        cal.body.contains("calendar-timezone")
            || cal.body.contains("supported-calendar-component-set")
    );
    let options = req(fx.port, "OPTIONS", "/cal/matt/home1/", None, "");
    assert_eq!(options.status, 200);
    assert!(
        options
            .header("dav")
            .is_some_and(|d| d.contains("calendar-access"))
    );
    assert!(
        options
            .header("allow")
            .is_some_and(|a| a.contains("REPORT"))
    );
}

#[test]
fn bcrypt_and_scheme_tag_auth() {
    // bcrypt hash verifies through the same entry point.
    let hash = bcrypt::hash("s3cret-phrase", 4).expect("bcrypt hash");
    assert!(verify_hash("s3cret-phrase", &hash));
    assert!(!verify_hash("wrong", &hash));
    // {SCHEME} tags must agree with the hash prefix.
    assert!(verify_hash(
        "hunter2-correct-horse",
        &format!("{{SHA512-CRYPT}}{MATT_HASH}")
    ));
    assert!(!verify_hash(
        "hunter2-correct-horse",
        &format!("{{SHA256-CRYPT}}{MATT_HASH}")
    ));
    assert!(verify_hash("katy-password-99", KATY_HASH));
    assert!(!verify_hash("katy-password-99", MATT_HASH));
    // Unknown scheme fails closed.
    assert!(!verify_hash(
        "hunter2-correct-horse",
        "$1$md5crypt$whatever"
    ));
    assert!(!verify_hash("hunter2-correct-horse", "plaintext"));
}

#[test]
fn private_bind_policy() {
    let cases: &[(&str, bool)] = &[
        ("127.0.0.1", true),
        ("::1", true),
        ("10.1.2.3", true),
        ("172.16.0.9", true),
        ("172.31.255.1", true),
        ("192.168.1.20", true),
        ("169.254.1.1", true),
        ("fe80::1", true),
        ("fd00::5", true),
        ("8.8.8.8", false),
        ("172.32.0.1", false),
        ("2001:db8::1", false),
        ("0.0.0.0", false),
    ];
    for (raw, want) in cases {
        let ip: IpAddr = raw.parse().expect("ip");
        assert_eq!(is_private_bind(&ip), *want, "{raw}");
    }
}

// ------------------------------------------------------------------
// Adversarial
// ------------------------------------------------------------------

#[test]
fn sentinel_traversal_uid_refused_and_contained() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "safe").status, 201);
    // UID in the body tries to escape the calendar directory.
    let evil = SIMPLE_EVENT.replace("evt-1@ghost", "../../evil");
    let resp = req(
        fx.port,
        "PUT",
        "/cal/matt/safe/..%2F..%2Fevil.ics",
        Some(MATT_AUTH),
        &evil,
    );
    assert!(
        resp.status == 400 || resp.status == 404,
        "traversal refused, got {}",
        resp.status
    );
    // UID grammar itself: slashes and leading dots refused
    // at validation even on a clean path.
    let evil2 = SIMPLE_EVENT.replace("evt-1@ghost", "../evil2@ghost");
    let resp2 = req(
        fx.port,
        "PUT",
        "/cal/matt/safe/evil2@ghost.ics",
        Some(MATT_AUTH),
        &evil2,
    );
    assert_eq!(resp2.status, 400, "slash UID refused: {}", resp2.body);
    // Nothing exists outside the calendar directory: walk
    // the whole data root; the only .ics files allowed are
    // inside matt/safe/.
    let mut ics_files = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read_dir").flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "ics") {
                out.push(p);
            }
        }
    }
    walk(&fx.data_root(), &mut ics_files);
    assert!(
        ics_files.is_empty(),
        "no object may be written: {ics_files:?}"
    );
    assert!(!fx.root.join("evil.ics").exists());
    assert!(!fx.data_root().join("evil.ics").exists());
    // Store-level: the grammar is enforced below HTTP too.
    let store = Store::open(&fx.root.join("vdir2")).expect("store2");
    assert!(store.create_calendar("matt", "..", None).is_err());
    assert!(store.put_object("matt", "safe", "../evil", b"x").is_err());
    assert!(store.put_object("matt", "..", "evt", b"x").is_err());
}

#[test]
fn unauthenticated_and_wrong_password_401() {
    let fx = Fixture::new();
    let no_auth = req(fx.port, "PROPFIND", "/cal/matt/", None, "");
    assert_eq!(no_auth.status, 401);
    assert!(
        no_auth
            .header("www-authenticate")
            .is_some_and(|v| v.contains("Basic"))
    );
    let wrong = req(fx.port, "PROPFIND", "/cal/matt/", Some(WRONG_AUTH), "");
    assert_eq!(wrong.status, 401);
    let unknown_user = req(
        fx.port,
        "PROPFIND",
        "/cal/matt/",
        Some("Basic bm9ib2R5Ong="),
        "",
    );
    assert_eq!(unknown_user.status, 401, "unknown user is the same 401");
    // OPTIONS is the only unauthenticated verb.
    let options = req(fx.port, "OPTIONS", "/", None, "");
    assert_eq!(options.status, 200);
}

#[test]
fn cross_user_is_404_no_existence_leak() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "priv").status, 201);
    req(
        fx.port,
        "PUT",
        "/cal/matt/priv/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    // Katy asking for Matt's object, calendar, and home:
    // all 404, indistinguishable from nonexistence.
    let obj = req(
        fx.port,
        "GET",
        "/cal/matt/priv/evt-1@ghost.ics",
        Some(KATY_AUTH),
        "",
    );
    assert_eq!(obj.status, 404);
    let cal = req(fx.port, "PROPFIND", "/cal/matt/priv/", Some(KATY_AUTH), "");
    assert_eq!(cal.status, 404);
    let home = req(fx.port, "PROPFIND", "/cal/matt/", Some(KATY_AUTH), "");
    assert_eq!(home.status, 404);
    let del = req(
        fx.port,
        "DELETE",
        "/cal/matt/priv/evt-1@ghost.ics",
        Some(KATY_AUTH),
        "",
    );
    assert_eq!(del.status, 404);
    // And it is still there for its owner.
    let still = req(
        fx.port,
        "GET",
        "/cal/matt/priv/evt-1@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(still.status, 200);
    // Katy's own home works.
    let own = req(fx.port, "PROPFIND", "/cal/katy/", Some(KATY_AUTH), "");
    assert_eq!(own.status, 207);
}

#[test]
fn malformed_ical_refused() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "bad").status, 201);
    let cases: &[(&str, &str)] = &[
        (
            "unbalanced",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:x@ghost\r\n",
        ),
        ("uid mismatch", SIMPLE_EVENT),
        (
            "no dtstamp",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:nodts@ghost\r\nDTSTART:20261214T150000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        ),
        (
            "unknown component",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VJUNK\r\nUID:j@ghost\r\nEND:VJUNK\r\nEND:VCALENDAR\r\n",
        ),
        (
            "undefined tzid",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:tz@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART;TZID=Mars/Olympus:20261214T090000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        ),
        (
            "two primaries",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:two@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261214T150000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:two@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261215T150000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        ),
    ];
    for (name, body) in cases {
        // "uid mismatch" uses SIMPLE_EVENT against a path
        // whose stem differs from its UID.
        let path = if *name == "uid mismatch" {
            "/cal/matt/bad/other@ghost.ics"
        } else {
            "/cal/matt/bad/x@ghost.ics"
        };
        let resp = req(fx.port, "PUT", path, Some(MATT_AUTH), body);
        assert_eq!(resp.status, 400, "{name}: {}", resp.body);
    }
    // NUL byte in the body.
    let mut nul = SIMPLE_EVENT
        .replace("evt-1@ghost", "nul@ghost")
        .into_bytes();
    nul.insert(40, 0);
    let raw = format!(
        "PUT /cal/matt/bad/nul@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nContent-Length: {}\r\n\r\n",
        nul.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", fx.port)).expect("connect");
    stream.write_all(raw.as_bytes()).expect("write head");
    stream.write_all(&nul).expect("write body");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read");
    let text = String::from_utf8_lossy(&buf).into_owned();
    assert!(
        text.starts_with("HTTP/1.1 400"),
        "NUL refused: {}",
        &text[..40.min(text.len())]
    );
    // Invalid UTF-8.
    let bad_utf8: Vec<u8> = SIMPLE_EVENT
        .replace("evt-1@ghost", "u8@ghost")
        .bytes()
        .chain([0xFF, 0xFE])
        .collect();
    let raw = format!(
        "PUT /cal/matt/bad/u8@ghost.ics HTTP/1.1\r\nHost: x\r\nAuthorization: {MATT_AUTH}\r\nContent-Length: {}\r\n\r\n",
        bad_utf8.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", fx.port)).expect("connect");
    stream.write_all(raw.as_bytes()).expect("write head");
    stream.write_all(&bad_utf8).expect("write body");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read");
    let text = String::from_utf8_lossy(&buf).into_owned();
    assert!(text.starts_with("HTTP/1.1 400"), "bad UTF-8 refused");
}

#[test]
fn oversized_object_and_line_refused() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "big").status, 201);
    // Object over OBJECT_BYTES_MAX -> 413.
    let mut big = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:big@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261214T150000Z\r\nDESCRIPTION:",
    );
    while big.len() < ghostcal::OBJECT_BYTES_MAX + 100 {
        big.push_str("aaaaaaaa\r\n aaaaaaaa");
    }
    big.push_str("\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    let resp = req(
        fx.port,
        "PUT",
        "/cal/matt/big/big@ghost.ics",
        Some(MATT_AUTH),
        &big,
    );
    assert_eq!(resp.status, 413, "oversized object: {}", resp.status);
    // One physical line over LINE_OCTETS_MAX -> 400.
    let long_line = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ghost//ghostcal 0.1//EN\r\nBEGIN:VEVENT\r\nUID:ll@ghost\r\nDTSTAMP:20261212T120000Z\r\nDTSTART:20261214T150000Z\r\nDESCRIPTION:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "x".repeat(1500)
    );
    let resp = req(
        fx.port,
        "PUT",
        "/cal/matt/big/ll@ghost.ics",
        Some(MATT_AUTH),
        &long_line,
    );
    assert_eq!(resp.status, 400, "over-long line refused");
}

#[test]
fn unsupported_report_and_method_refused() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "u").status, 201);
    let sync = "<?xml version=\"1.0\"?>\n<D:sync-collection xmlns:D=\"DAV:\"><D:sync-token/></D:sync-collection>";
    let resp = req(fx.port, "REPORT", "/cal/matt/u/", Some(MATT_AUTH), sync);
    assert_eq!(
        resp.status, 400,
        "sync-collection is a stated cut, refused: {}",
        resp.status
    );
    let patch = req(fx.port, "PATCH", "/cal/matt/u/", Some(MATT_AUTH), "");
    assert_eq!(patch.status, 405);
    let post = req(fx.port, "POST", "/cal/matt/u/", Some(MATT_AUTH), "");
    assert_eq!(post.status, 405);
}

#[test]
fn xml_dtd_and_bomb_refused() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "x").status, 201);
    let dtd = "<?xml version=\"1.0\"?>\n<!DOCTYPE D:propfind [<!ENTITY x \"y\">]>\n<D:propfind xmlns:D=\"DAV:\"><D:prop><D:displayname/></D:prop></D:propfind>";
    let resp = req(fx.port, "PROPFIND", "/cal/matt/x/", Some(MATT_AUTH), dtd);
    assert_eq!(resp.status, 400, "DTD refused");
    // Deeply nested XML over XML_DEPTH_MAX.
    let mut deep = String::from("<D:propfind xmlns:D=\"DAV:\">");
    for _ in 0..100 {
        deep.push_str("<a>");
    }
    for _ in 0..100 {
        deep.push_str("</a>");
    }
    deep.push_str("</D:propfind>");
    let resp = req(fx.port, "PROPFIND", "/cal/matt/x/", Some(MATT_AUTH), &deep);
    assert_eq!(resp.status, 400, "deep nesting refused");
    // Mismatched tags.
    let resp = req(
        fx.port,
        "PROPFIND",
        "/cal/matt/x/",
        Some(MATT_AUTH),
        "<D:propfind><D:prop></D:propfind>",
    );
    assert_eq!(resp.status, 400, "mismatched tags refused");
}

#[test]
fn opaque_rrule_outside_subset_not_corrupted() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "op").status, 201);
    let hourly = SIMPLE_EVENT.replace("evt-1@ghost", "hourly@ghost").replace(
        "SUMMARY:Standup",
        "RRULE:FREQ=HOURLY;COUNT=10\r\nSUMMARY:Standup",
    );
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/op/hourly@ghost.ics",
        Some(MATT_AUTH),
        &hourly,
    );
    assert_eq!(put.status, 201, "stored whole: {}", put.body);
    let get = req(
        fx.port,
        "GET",
        "/cal/matt/op/hourly@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(get.body, hourly, "opaque rule survives byte-stable");
    // Expansion answers with the master occurrence only —
    // never a fabricated series.
    let expanded = req(
        fx.port,
        "REPORT",
        "/cal/matt/op/",
        Some(MATT_AUTH),
        &expand_body("VEVENT", "20261201T000000Z", "20270131T000000Z"),
    );
    assert_eq!(expanded.status, 207, "expand body: {}", expanded.body);
    assert_eq!(
        expanded.body.matches("BEGIN:VEVENT").count(),
        1,
        "master only: {}",
        expanded.body
    );
}

#[test]
fn duplicate_calendar_and_missing_parents() {
    let fx = Fixture::new();
    assert_eq!(mkcal(&fx, "dup").status, 201);
    assert_eq!(mkcal(&fx, "dup").status, 405, "second MKCALENDAR refused");
    let put = req(
        fx.port,
        "PUT",
        "/cal/matt/ghost-cal/evt-1@ghost.ics",
        Some(MATT_AUTH),
        SIMPLE_EVENT,
    );
    assert_eq!(
        put.status, 409,
        "PUT into a missing calendar is 409 (RFC 4918 parent-missing)"
    );
    let del = req(
        fx.port,
        "DELETE",
        "/cal/matt/dup/nope@ghost.ics",
        Some(MATT_AUTH),
        "",
    );
    assert_eq!(del.status, 404);
    let bad_name = req(
        fx.port,
        "MKCALENDAR",
        "/cal/matt/bad%20name/",
        Some(MATT_AUTH),
        "<C:mkcalendar xmlns:C=\"urn:ietf:params:xml:ns:caldav\"/>",
    );
    assert_eq!(bad_name.status, 400, "space in calendar name refused");
}
