//! CalDAV request handling: routing, authentication,
//! and the verb implementations. URL layout (design of
//! record): `/` root, `/principals/<user>/`,
//! `/cal/<user>/` home, `/cal/<user>/<calendar>/`
//! collection, `/cal/<user>/<calendar>/<uid>.ics` object.
//!
//! The authenticated user reaches only their own subtree;
//! another user's path answers 404 (existence is not
//! leaked). Every request is audited in ghostd's line
//! shape via ghost-audit (reads = ObserveCall, writes =
//! ActionExecuted/ActionFailed, refusals = ActionRefused).

use std::path::PathBuf;
use std::sync::Mutex;

use ghost_audit::{AuditKind, AuditLog};

use crate::auth::{AuthDb, parse_basic};
use crate::http::{Request, Response};
use crate::ical::{
    Component, TimeValue, event_interval, occurrences, parse_datetime_prop, parse_object,
    serialise, timezones_of,
};
use crate::store::{Store, StoreError};
use crate::xml::{self, Element};
use crate::{OBJECT_BYTES_MAX, now_unix};

/// Shared service state.
pub struct AppState {
    /// The vdir store.
    pub store: Store,
    /// Path of the passwd file (re-read per request).
    pub passwd_path: PathBuf,
    /// The audit log (ghost-audit reference format).
    pub audit: Mutex<AuditLog>,
}

/// Audit one event; a failing audit append never fails the
/// request it describes, and never panics.
fn audit(state: &AppState, actor: &str, kind: AuditKind, detail: &str) {
    if let Ok(mut log) = state.audit.lock() {
        let _ = log.append(now_unix(), actor, kind, detail);
    }
}

/// Entry point: authenticate, route, audit, respond.
#[must_use]
pub fn handle(state: &AppState, req: &Request) -> Response {
    // OPTIONS is capability discovery: it carries no user
    // data and answers without credentials.
    if req.method == "OPTIONS" {
        return options_response();
    }
    let Some((user, password)) = req.header("authorization").and_then(parse_basic) else {
        let resp = unauthorized();
        audit(
            state,
            "anonymous",
            AuditKind::ActionRefused,
            &format!("{} {} -> 401 (no credentials)", req.method, req.path),
        );
        return resp;
    };
    let verified = AuthDb::load(&state.passwd_path)
        .map(|db| db.verify(&user, &password))
        .unwrap_or(false);
    if !verified {
        let resp = unauthorized();
        audit(
            state,
            &user,
            AuditKind::ActionRefused,
            &format!("{} {} -> 401 (auth failed)", req.method, req.path),
        );
        return resp;
    }
    let resp = route(state, &user, req);
    let kind = if resp.status == 401 || resp.status == 403 {
        AuditKind::ActionRefused
    } else if matches!(req.method.as_str(), "PUT" | "DELETE" | "MKCALENDAR") {
        if resp.status < 300 {
            AuditKind::ActionExecuted
        } else if resp.status < 500 {
            AuditKind::ActionRefused
        } else {
            AuditKind::ActionFailed
        }
    } else {
        AuditKind::ObserveCall
    };
    audit(
        state,
        &user,
        kind,
        &format!("{} {} -> {}", req.method, req.path, resp.status),
    );
    resp
}

fn unauthorized() -> Response {
    let mut resp = Response::text(401, "authentication required\n");
    resp.set_header("WWW-Authenticate", "Basic realm=\"ghostcal\"");
    resp
}

/// Path segments, split on `/`, empties removed.
fn segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

fn route(state: &AppState, user: &str, req: &Request) -> Response {
    let segs = segments(&req.path);
    match segs.as_slice() {
        [] => root_resource(state, user, req),
        ["principals", u] => {
            if *u != user {
                return not_found();
            }
            principal_resource(state, user, req)
        }
        ["cal", u] => {
            if *u != user {
                return not_found();
            }
            home_resource(state, user, req)
        }
        ["cal", u, cal] => {
            if *u != user {
                return not_found();
            }
            calendar_resource(state, user, cal, req)
        }
        ["cal", u, cal, file] => {
            if *u != user {
                return not_found();
            }
            object_resource(state, user, cal, file, req)
        }
        _ => not_found(),
    }
}

fn not_found() -> Response {
    Response::text(404, "not found\n")
}

fn method_not_allowed(allow: &str) -> Response {
    let mut resp = Response::text(405, "method not allowed\n");
    resp.set_header("Allow", allow);
    resp
}

/// Depth for PROPFIND: absent means 1 on collections,
/// `infinity` is refused (RFC 4918 finite-depth posture).
fn depth(req: &Request) -> Result<u32, Response> {
    match req.header("depth") {
        None => Ok(1),
        Some("0") => Ok(0),
        Some("1") => Ok(1),
        Some("infinity") => Err({
            let mut r = Response::text(403, "PROPFIND with Depth: infinity is refused\n");
            r.set_header("DAV", "1, 3, calendar-access");
            r
        }),
        Some(_) => Err(Response::text(400, "bad Depth header\n")),
    }
}

// ---------------------------------------------------------------------
// PROPFIND plumbing
// ---------------------------------------------------------------------

/// Which properties a PROPFIND asked for.
enum PropSelection {
    All,
    NamesOnly,
    Only(Vec<String>),
}

fn prop_selection(req: &Request) -> Result<PropSelection, Response> {
    if req.body.is_empty() {
        return Ok(PropSelection::All);
    }
    let root =
        xml::parse(&req.body).map_err(|e| Response::text(400, &format!("bad XML: {e}\n")))?;
    if root.local() != "propfind" {
        return Err(Response::text(400, "expected a propfind body\n"));
    }
    if root.child("propname").is_some() {
        return Ok(PropSelection::NamesOnly);
    }
    if root.child("allprop").is_some() {
        return Ok(PropSelection::All);
    }
    if let Some(prop) = root.child("prop") {
        let names = prop
            .children
            .iter()
            .map(|c| c.local().to_string())
            .collect();
        return Ok(PropSelection::Only(names));
    }
    Ok(PropSelection::All)
}

/// The properties of one resource, in canonical order:
/// (name, value-xml) for found, names for not-found.
struct PropSet {
    found: Vec<(String, String)>,
    missing: Vec<String>,
}

fn select_props(all: Vec<(&str, String)>, selection: &PropSelection) -> PropSet {
    match selection {
        PropSelection::All => PropSet {
            found: all.into_iter().map(|(n, v)| (n.to_string(), v)).collect(),
            missing: Vec::new(),
        },
        PropSelection::NamesOnly => PropSet {
            found: all
                .into_iter()
                .map(|(n, _)| (n.to_string(), String::new()))
                .collect(),
            missing: Vec::new(),
        },
        PropSelection::Only(names) => {
            let mut found = Vec::new();
            let mut missing = Vec::new();
            for name in names {
                match all.iter().find(|(n, _)| *n == name) {
                    Some((n, v)) => found.push((n.to_string(), v.clone())),
                    None => missing.push(name.clone()),
                }
            }
            PropSet { found, missing }
        }
    }
}

/// Render one `<D:response>` block.
fn response_block(href: &str, props: &PropSet) -> String {
    let mut out = String::from("<D:response>");
    out.push_str(&format!("<D:href>{}</D:href>", xml::escape_xml(href)));
    out.push_str("<D:propstat><D:prop>");
    for (name, value) in &props.found {
        out.push_str(&value_or_empty_element(name, value));
    }
    out.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>");
    if !props.missing.is_empty() {
        out.push_str("<D:propstat><D:prop>");
        for name in &props.missing {
            out.push_str(&value_or_empty_element(name, ""));
        }
        out.push_str("</D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>");
    }
    out.push_str("</D:response>");
    out
}

/// Property element: known DAV/CalDAV names get their
/// proper prefix; unknown names render in the DAV
/// namespace (they can only appear in the 404 block).
fn value_or_empty_element(name: &str, value: &str) -> String {
    let tag = match name {
        "calendar-data"
        | "calendar-description"
        | "supported-calendar-component-set"
        | "calendar-home-set"
        | "calendar-timezone" => format!("C:{name}"),
        "calendar-query" | "calendar-multiget" => format!("C:{name}"),
        _ => format!("D:{name}"),
    };
    if value.is_empty() {
        format!("<{tag}/>")
    } else {
        let close = tag.clone();
        format!("<{tag}>{value}</{close}>")
    }
}

fn multistatus(blocks: &[String]) -> Response {
    let mut body = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\" \
         xmlns:C=\"urn:ietf:params:xml:ns:caldav\">",
    );
    for block in blocks {
        body.push_str(block);
    }
    body.push_str("</D:multistatus>");
    let mut resp = Response {
        status: 207,
        headers: vec![(
            "Content-Type".into(),
            "application/xml; charset=utf-8".into(),
        )],
        body: body.into_bytes(),
    };
    resp.set_header("DAV", "1, 3, calendar-access");
    resp
}

// ---------------------------------------------------------------------
// Resources
// ---------------------------------------------------------------------

fn root_resource(state: &AppState, user: &str, req: &Request) -> Response {
    match req.method.as_str() {
        "OPTIONS" => options_response(),
        "PROPFIND" => {
            let _ = state;
            let selection = match prop_selection(req) {
                Ok(s) => s,
                Err(r) => return r,
            };
            let all = vec![
                ("resourcetype", "<D:collection/>".to_string()),
                (
                    "current-user-principal",
                    format!("<D:href>/principals/{user}/</D:href>"),
                ),
                ("displayname", "ghostcal".to_string()),
            ];
            multistatus(&[response_block("/", &select_props(all, &selection))])
        }
        "GET" => Response::text(200, "ghostcal — CalDAV service\n"),
        _ => method_not_allowed("OPTIONS, PROPFIND, GET"),
    }
}

fn principal_resource(_state: &AppState, user: &str, req: &Request) -> Response {
    match req.method.as_str() {
        "OPTIONS" => options_response(),
        "PROPFIND" => {
            let selection = match prop_selection(req) {
                Ok(s) => s,
                Err(r) => return r,
            };
            let all = vec![
                ("resourcetype", "<D:principal/>".to_string()),
                (
                    "calendar-home-set",
                    format!("<D:href>/cal/{user}/</D:href>"),
                ),
                ("displayname", xml::escape_xml(user)),
            ];
            multistatus(&[response_block(
                &format!("/principals/{user}/"),
                &select_props(all, &selection),
            )])
        }
        _ => method_not_allowed("OPTIONS, PROPFIND"),
    }
}

fn home_resource(state: &AppState, user: &str, req: &Request) -> Response {
    match req.method.as_str() {
        "OPTIONS" => options_response(),
        "PROPFIND" => {
            let d = match depth(req) {
                Ok(d) => d,
                Err(r) => return r,
            };
            let selection = match prop_selection(req) {
                Ok(s) => s,
                Err(r) => return r,
            };
            let mut blocks = Vec::new();
            let all = vec![
                ("resourcetype", "<D:collection/>".to_string()),
                ("displayname", xml::escape_xml(user)),
            ];
            blocks.push(response_block(
                &format!("/cal/{user}/"),
                &select_props(all, &selection),
            ));
            if d >= 1 {
                match state.store.list_calendars(user) {
                    Ok(calendars) => {
                        for cal in calendars {
                            blocks.push(response_block(
                                &format!("/cal/{user}/{}/", cal.id),
                                &select_props(calendar_props(state, user, &cal.id), &selection),
                            ));
                        }
                    }
                    Err(e) => return store_error(e),
                }
            }
            multistatus(&blocks)
        }
        _ => method_not_allowed("OPTIONS, PROPFIND"),
    }
}

/// The property set of a calendar collection.
fn calendar_props(state: &AppState, user: &str, cal: &str) -> Vec<(&'static str, String)> {
    let info = state.store.calendar_info(user, cal).ok();
    let displayname = info
        .as_ref()
        .and_then(|i| i.displayname.clone())
        .unwrap_or_else(|| cal.to_string());
    let mut ctag_input = String::new();
    if let Ok(uids) = state.store.list_objects(user, cal) {
        for uid in &uids {
            if let Ok(obj) = state.store.get_object(user, cal, uid) {
                ctag_input.push_str(&obj.etag);
            }
        }
    }
    let ctag = ghost_audit::to_hex(&ghost_audit::sha256(ctag_input.as_bytes()));
    vec![
        ("resourcetype", "<D:collection/><C:calendar/>".to_string()),
        ("displayname", xml::escape_xml(&displayname)),
        ("getctag", ctag[..16].to_string()),
        (
            "supported-report-set",
            "<D:supported-report><D:report><C:calendar-query/></D:report></D:supported-report>\
             <D:supported-report><D:report><C:calendar-multiget/></D:report></D:supported-report>"
                .to_string(),
        ),
        (
            "supported-calendar-component-set",
            "<C:comp name=\"VEVENT\"/><C:comp name=\"VTODO\"/>".to_string(),
        ),
    ]
}

fn calendar_resource(state: &AppState, user: &str, cal: &str, req: &Request) -> Response {
    match req.method.as_str() {
        "OPTIONS" => options_response(),
        "MKCALENDAR" => mkcalendar(state, user, cal, req),
        "PROPFIND" => {
            if state.store.calendar_info(user, cal).is_err() {
                return not_found();
            }
            let d = match depth(req) {
                Ok(d) => d,
                Err(r) => return r,
            };
            let selection = match prop_selection(req) {
                Ok(s) => s,
                Err(r) => return r,
            };
            let mut blocks = vec![response_block(
                &format!("/cal/{user}/{cal}/"),
                &select_props(calendar_props(state, user, cal), &selection),
            )];
            if d >= 1 {
                match state.store.list_objects(user, cal) {
                    Ok(uids) => {
                        for uid in uids {
                            if let Ok(obj) = state.store.get_object(user, cal, &uid) {
                                blocks.push(response_block(
                                    &format!("/cal/{user}/{cal}/{uid}.ics"),
                                    &select_props(object_props(&obj), &selection),
                                ));
                            }
                        }
                    }
                    Err(e) => return store_error(e),
                }
            }
            multistatus(&blocks)
        }
        "REPORT" => report(state, user, cal, req),
        _ => method_not_allowed("OPTIONS, MKCALENDAR, PROPFIND, REPORT"),
    }
}

fn object_props(obj: &crate::store::StoredObject) -> Vec<(&'static str, String)> {
    vec![
        ("resourcetype", String::new()),
        ("displayname", xml::escape_xml(&obj.uid)),
        ("getetag", xml::escape_xml(&obj.etag)),
        ("getcontenttype", "text/calendar; charset=utf-8".to_string()),
        ("getcontentlength", obj.bytes.len().to_string()),
    ]
}

fn mkcalendar(state: &AppState, user: &str, cal: &str, req: &Request) -> Response {
    let mut displayname: Option<String> = None;
    if !req.body.is_empty() {
        match xml::parse(&req.body) {
            Ok(root) => {
                if let Some(prop) = find_descendant(&root, "prop") {
                    if let Some(dn) = prop.child("displayname") {
                        displayname = Some(dn.text.trim().to_string());
                    }
                }
            }
            Err(e) => return Response::text(400, &format!("bad XML: {e}\n")),
        }
    }
    match state
        .store
        .create_calendar(user, cal, displayname.as_deref())
    {
        Ok(()) => Response::empty(201),
        Err(StoreError::AlreadyExists) => Response::text(405, "calendar already exists\n"),
        Err(e) => store_error(e),
    }
}

/// Find the first descendant (any depth) with a local name.
fn find_descendant<'a>(elem: &'a Element, local: &str) -> Option<&'a Element> {
    if elem.local() == local {
        return Some(elem);
    }
    for child in &elem.children {
        if let Some(found) = find_descendant(child, local) {
            return Some(found);
        }
    }
    None
}

fn object_resource(state: &AppState, user: &str, cal: &str, file: &str, req: &Request) -> Response {
    let Some(uid) = file.strip_suffix(".ics") else {
        return not_found();
    };
    match req.method.as_str() {
        "OPTIONS" => options_response(),
        "GET" | "HEAD" => match state.store.get_object(user, cal, uid) {
            Ok(obj) => {
                let mut resp = Response {
                    status: 200,
                    headers: vec![
                        ("Content-Type".into(), "text/calendar; charset=utf-8".into()),
                        ("ETag".into(), obj.etag.clone()),
                    ],
                    body: if req.method == "HEAD" {
                        Vec::new()
                    } else {
                        obj.bytes.clone()
                    },
                };
                if req.method == "HEAD" {
                    resp.set_header("Content-Length", &obj.bytes.len().to_string());
                }
                resp
            }
            Err(e) => store_error(e),
        },
        "PUT" => put_object(state, user, cal, uid, req),
        "DELETE" => {
            if let Some(resp) = check_preconditions(state, user, cal, uid, req) {
                return resp;
            }
            match state.store.delete_object(user, cal, uid) {
                Ok(()) => Response::empty(204),
                Err(e) => store_error(e),
            }
        }
        "PROPFIND" => match state.store.get_object(user, cal, uid) {
            Ok(obj) => {
                let selection = match prop_selection(req) {
                    Ok(s) => s,
                    Err(r) => return r,
                };
                multistatus(&[response_block(
                    &format!("/cal/{user}/{cal}/{uid}.ics"),
                    &select_props(object_props(&obj), &selection),
                )])
            }
            Err(e) => store_error(e),
        },
        _ => method_not_allowed("OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND"),
    }
}

/// Evaluate If-Match / If-None-Match against the stored
/// object. Returns Some(refusal) when a precondition fails.
fn check_preconditions(
    state: &AppState,
    user: &str,
    cal: &str,
    uid: &str,
    req: &Request,
) -> Option<Response> {
    let current = state.store.get_object(user, cal, uid).ok();
    let current_etag = current.as_ref().map(|o| o.etag.as_str());
    if let Some(if_match) = req.header("if-match") {
        let ok = if_match.trim() == "*" && current.is_some()
            || if_match.split(',').any(|t| Some(t.trim()) == current_etag);
        if !ok {
            return Some(Response::text(412, "If-Match precondition failed\n"));
        }
    }
    if let Some(if_none) = req.header("if-none-match") {
        let hit = if_none.trim() == "*" && current.is_some()
            || if_none.split(',').any(|t| Some(t.trim()) == current_etag);
        if hit {
            return Some(Response::text(412, "If-None-Match precondition failed\n"));
        }
    }
    None
}

fn put_object(state: &AppState, user: &str, cal: &str, uid: &str, req: &Request) -> Response {
    if let Some(ct) = req.header("content-type") {
        if !ct.to_ascii_lowercase().starts_with("text/calendar") {
            return Response::text(415, "Content-Type must be text/calendar\n");
        }
    }
    if req.body.len() > OBJECT_BYTES_MAX {
        return Response::text(413, "calendar object too large\n");
    }
    if state.store.calendar_info(user, cal).is_err() {
        return Response::text(409, "calendar collection does not exist\n");
    }
    let root = match parse_object(&req.body) {
        Ok(r) => r,
        Err(e) => return Response::text(400, &format!("invalid iCalendar: {e}\n")),
    };
    // Structure: exactly one primary component (VEVENT or
    // VTODO); VTIMEZONE satellites allowed; nothing else at
    // the top level.
    let mut primaries: Vec<&Component> = Vec::new();
    for child in &root.children {
        match child.name.as_str() {
            "VEVENT" | "VTODO" => primaries.push(child),
            "VTIMEZONE" => {}
            _ => {
                return Response::text(400, &format!("unsupported component {}\n", child.name));
            }
        }
    }
    if primaries.len() != 1 {
        return Response::text(400, "object must hold exactly one VEVENT or VTODO\n");
    }
    let primary = primaries[0];
    let Some(obj_uid) = primary.uid() else {
        return Response::text(400, "object has no UID\n");
    };
    if obj_uid != uid {
        return Response::text(400, "UID does not match the request path\n");
    }
    if primary.prop("DTSTAMP").is_none() {
        return Response::text(400, "object has no DTSTAMP\n");
    }
    if primary.name == "VEVENT" && primary.prop("DTSTART").is_none() {
        return Response::text(400, "VEVENT has no DTSTART\n");
    }
    // Every TZID the primary references must be defined in
    // this object (fail-closed on dangling zones).
    let zones = timezones_of(&root);
    for prop in &primary.props {
        if let Some(tzid) = prop.param("TZID") {
            if !zones.contains_key(tzid) {
                return Response::text(400, &format!("undefined TZID {tzid}\n"));
            }
        }
        // Datetime properties must parse.
        if matches!(
            prop.name.as_str(),
            "DTSTART" | "DTEND" | "DUE" | "COMPLETED" | "EXDATE" | "RDATE" | "RECURRENCE-ID"
        ) && prop.param("VALUE") != Some("PERIOD")
        {
            for token in prop.value.split(',') {
                if parse_datetime_prop(
                    &crate::ical::Prop {
                        name: prop.name.clone(),
                        params: prop.params.clone(),
                        value: token.trim().to_string(),
                    },
                    &zones,
                )
                .is_err()
                {
                    return Response::text(400, &format!("unparseable {} value\n", prop.name));
                }
            }
        }
    }
    if let Some(resp) = check_preconditions(state, user, cal, uid, req) {
        return resp;
    }
    // Store the canonical serialisation: what is on disk is
    // exactly what GET returns, byte-stable.
    let canonical = serialise(&root);
    match state.store.put_object(user, cal, &obj_uid, &canonical) {
        Ok((etag, created)) => {
            let mut resp = Response::empty(if created { 201 } else { 204 });
            resp.set_header("ETag", &etag);
            resp
        }
        Err(e) => store_error(e),
    }
}

fn options_response() -> Response {
    let mut resp = Response::empty(200);
    resp.set_header("DAV", "1, 3, calendar-access");
    resp.set_header(
        "Allow",
        "OPTIONS, PROPFIND, MKCALENDAR, PUT, GET, HEAD, DELETE, REPORT",
    );
    resp.set_header("MS-Author-Via", "DAV");
    resp
}

fn store_error(err: StoreError) -> Response {
    match err {
        StoreError::NotFound => not_found(),
        StoreError::BadName => Response::text(400, "bad name\n"),
        StoreError::AlreadyExists => Response::text(405, "already exists\n"),
        StoreError::LimitExceeded => Response::text(507, "store bound exceeded\n"),
        StoreError::Io(msg) => Response::text(500, &format!("store error: {msg}\n")),
    }
}

// ---------------------------------------------------------------------
// REPORT: calendar-query and calendar-multiget
// (sync-collection is a stated cut — it is not advertised
// in supported-report-set, and a request for it is refused
// as an unsupported report.)
// ---------------------------------------------------------------------

fn status_block(href: &str, status: u16, phrase: &str) -> String {
    format!(
        "<D:response><D:href>{}</D:href><D:status>HTTP/1.1 {} {}</D:status></D:response>",
        xml::escape_xml(href),
        status,
        phrase
    )
}

/// Which object props a REPORT asked for.
struct ReportProps {
    etag: bool,
    data: bool,
    /// Expand window from <C:expand>, if present.
    expand: Option<(i64, i64)>,
}

fn report_props(root: &Element) -> ReportProps {
    let mut props = ReportProps {
        etag: true,
        data: true,
        expand: None,
    };
    if let Some(prop) = root.child("prop") {
        props.etag = prop.child("getetag").is_some();
        props.data = prop.child("calendar-data").is_some();
        if let Some(data) = prop.child("calendar-data") {
            if let Some(expand) = data.child("expand") {
                if let (Some(s), Some(e)) = (expand.attr("start"), expand.attr("end")) {
                    if let (Ok(sv), Ok(ev)) = (
                        crate::ical::parse_datetime_value(s, None, &Default::default()),
                        crate::ical::parse_datetime_value(e, None, &Default::default()),
                    ) {
                        props.expand = Some((sv.instant(), ev.instant()));
                    }
                }
            }
        }
    }
    props
}

fn report(state: &AppState, user: &str, cal: &str, req: &Request) -> Response {
    if state.store.calendar_info(user, cal).is_err() {
        return not_found();
    }
    let root = match xml::parse(&req.body) {
        Ok(r) => r,
        Err(e) => return Response::text(400, &format!("bad XML: {e}\n")),
    };
    match root.local() {
        "calendar-multiget" => report_multiget(state, user, cal, &root),
        "calendar-query" => report_query(state, user, cal, &root),
        other => Response::text(400, &format!("unsupported report {other}\n")),
    }
}

fn object_block(
    href: &str,
    obj: &crate::store::StoredObject,
    props: &ReportProps,
    data_override: Option<&[u8]>,
) -> String {
    let mut found: Vec<(&str, String)> = Vec::new();
    if props.etag {
        found.push(("getetag", xml::escape_xml(&obj.etag)));
    }
    if props.data {
        let bytes = data_override.unwrap_or(&obj.bytes);
        let text = String::from_utf8_lossy(bytes).into_owned();
        found.push(("calendar-data", xml::escape_xml(&text)));
    }
    let set = PropSet {
        found: found.into_iter().map(|(n, v)| (n.to_string(), v)).collect(),
        missing: Vec::new(),
    };
    response_block(href, &set)
}

fn report_multiget(state: &AppState, user: &str, cal: &str, root: &Element) -> Response {
    let props = report_props(root);
    let mut blocks = Vec::new();
    for href_elem in root.children_named("href") {
        let href = href_elem.text.trim().to_string();
        let segs = segments(&href);
        let resolved = match segs.as_slice() {
            ["cal", u, c, file] if *u == user && *c == cal => {
                file.strip_suffix(".ics").map(str::to_string)
            }
            _ => None,
        };
        match resolved.and_then(|uid| state.store.get_object(user, cal, &uid).ok()) {
            Some(obj) => blocks.push(object_block(&href, &obj, &props, None)),
            None => blocks.push(status_block(&href, 404, "Not Found")),
        }
    }
    multistatus(&blocks)
}

/// The query's (component kind, optional time range).
fn query_filter(root: &Element) -> (Option<String>, Option<(i64, i64)>) {
    let Some(filter) = find_descendant(root, "filter") else {
        return (None, None);
    };
    let outer = filter.child("comp-filter");
    let inner = outer.and_then(|o| o.child("comp-filter"));
    let kind = inner.and_then(|i| i.attr("name")).map(str::to_string);
    let range = inner.and_then(|i| i.child("time-range")).and_then(|tr| {
        let start = tr.attr("start")?;
        let end = tr.attr("end")?;
        let s = crate::ical::parse_datetime_value(start, None, &Default::default()).ok()?;
        let e = crate::ical::parse_datetime_value(end, None, &Default::default()).ok()?;
        Some((s.instant(), e.instant()))
    });
    (kind, range)
}

fn report_query(state: &AppState, user: &str, cal: &str, root: &Element) -> Response {
    let props = report_props(root);
    let (kind, range) = query_filter(root);
    let uids = match state.store.list_objects(user, cal) {
        Ok(u) => u,
        Err(e) => return store_error(e),
    };
    let mut blocks = Vec::new();
    for uid in uids {
        let Ok(obj) = state.store.get_object(user, cal, &uid) else {
            continue;
        };
        let Ok(cal_root) = parse_object(&obj.bytes) else {
            continue;
        };
        let zones = timezones_of(&cal_root);
        let Some(primary) = cal_root
            .children
            .iter()
            .find(|c| c.name == "VEVENT" || c.name == "VTODO")
        else {
            continue;
        };
        if let Some(want) = &kind {
            if &primary.name != want {
                continue;
            }
        }
        let href = format!("/cal/{user}/{cal}/{uid}.ics");
        if let Some((expand_start, expand_end)) = props.expand {
            if primary.name != "VEVENT" {
                continue;
            }
            let expanded = expand_object(&cal_root, primary, &zones, expand_start, expand_end);
            match expanded {
                Some(bytes) => blocks.push(object_block(&href, &obj, &props, Some(&bytes))),
                None => continue,
            }
            continue;
        }
        if !matches_query(primary, &zones, range) {
            continue;
        }
        blocks.push(object_block(&href, &obj, &props, None));
    }
    multistatus(&blocks)
}

/// Whether an object answers a calendar-query time range.
fn matches_query(
    primary: &Component,
    zones: &std::collections::BTreeMap<String, crate::ical::TimeZone>,
    range: Option<(i64, i64)>,
) -> bool {
    let Some((range_start, range_end)) = range else {
        return true;
    };
    if primary.name == "VTODO" {
        let instant = ["DUE", "DTSTART", "CREATED"]
            .iter()
            .find_map(|name| {
                primary
                    .prop(name)
                    .and_then(|p| parse_datetime_prop(p, zones).ok())
            })
            .map(|tv| tv.instant());
        return instant.is_some_and(|t| t >= range_start && t < range_end);
    }
    let Some((start, end)) = event_interval(primary, zones) else {
        return false;
    };
    let duration = end - start.instant();
    let gen_start = range_start - duration.max(0);
    for occ in occurrences(primary, zones, gen_start, range_end) {
        if occ < range_end && occ + duration > range_start {
            return true;
        }
        if duration == 0 && occ >= range_start && occ < range_end {
            return true;
        }
    }
    false
}

/// Build the expanded VCALENDAR for one recurring VEVENT
/// over a window, or None when no occurrence lands in it.
fn expand_object(
    root: &Component,
    primary: &Component,
    zones: &std::collections::BTreeMap<String, crate::ical::TimeZone>,
    window_start: i64,
    window_end: i64,
) -> Option<Vec<u8>> {
    let (start, end) = event_interval(primary, zones)?;
    let duration = end - start.instant();
    let occs = occurrences(primary, zones, window_start - duration.max(0), window_end);
    let occs: Vec<i64> = occs
        .into_iter()
        .filter(|o| *o < window_end && o + duration > window_start)
        .collect();
    if occs.is_empty() {
        return None;
    }
    let start_prop = primary.prop("DTSTART")?;
    let mut out_root = Component {
        name: "VCALENDAR".to_string(),
        props: root.props.clone(),
        children: Vec::new(),
    };
    for child in &root.children {
        if child.name == "VTIMEZONE" {
            out_root.children.push(child.clone());
        }
    }
    for occ in occs {
        let mut instance = primary.clone();
        instance
            .props
            .retain(|p| p.name != "RRULE" && p.name != "EXDATE" && p.name != "RDATE");
        replace_datetime_prop(&mut instance, "DTSTART", start_prop, occ, zones);
        // RECURRENCE-ID goes right after DTSTART.
        let rid = render_like(start_prop, occ, zones);
        let mut rid_prop = rid.clone();
        rid_prop.name = "RECURRENCE-ID".to_string();
        if let Some(pos) = instance.props.iter().position(|p| p.name == "DTSTART") {
            instance.props.insert(pos + 1, rid_prop);
        }
        if primary.prop("DTEND").is_some() {
            let end_prop = primary.prop("DTEND")?;
            replace_datetime_prop(&mut instance, "DTEND", end_prop, occ + duration, zones);
        }
        out_root.children.push(instance);
    }
    Some(serialise(&out_root))
}

/// Replace a datetime property's value with the rendering
/// of `instant` in the master property's own form.
fn replace_datetime_prop(
    comp: &mut Component,
    name: &str,
    master_prop: &crate::ical::Prop,
    instant: i64,
    zones: &std::collections::BTreeMap<String, crate::ical::TimeZone>,
) {
    for prop in &mut comp.props {
        if prop.name == name {
            *prop = render_like(master_prop, instant, zones);
            prop.name = name.to_string();
        }
    }
}

/// Render `instant` in the same iCalendar form as the
/// master property (DATE, UTC, floating, or its TZID wall
/// time, keeping the master's parameters).
fn render_like(
    master_prop: &crate::ical::Prop,
    instant: i64,
    zones: &std::collections::BTreeMap<String, crate::ical::TimeZone>,
) -> crate::ical::Prop {
    let mut out = master_prop.clone();
    let raw = master_prop.value.trim();
    if raw.len() == 8 {
        out.value = TimeValue::Date(instant.div_euclid(86_400)).render();
        return out;
    }
    if raw.ends_with('Z') {
        out.value = TimeValue::DateTime {
            secs: instant,
            floating: false,
        }
        .render();
        return out;
    }
    if let Some(tzid) = master_prop.param("TZID") {
        if let Some(zone) = zones.get(tzid) {
            // Wall = instant + offset; the offset is found
            // by one refinement step from the master's own
            // offset (offsets change by at most one step
            // between nearby dates in practice).
            let master_wall = crate::ical::parse_datetime_value(raw, None, zones)
                .map(|tv| tv.instant())
                .unwrap_or(instant);
            let master_offset = zone.offset_for_wall(master_wall);
            let guess = instant + master_offset;
            let offset = zone.offset_for_wall(guess);
            out.value = TimeValue::DateTime {
                secs: instant + offset,
                floating: true,
            }
            .render();
            return out;
        }
    }
    out.value = TimeValue::DateTime {
        secs: instant,
        floating: true,
    }
    .render();
    out
}
