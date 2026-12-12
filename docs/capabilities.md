# Capability doc — ghost

- **Server:** ghost 0.1.0 (`ai.qompass/ghost`)
  - The brief and census carried 0.7.0 and a 15-tool card list; neither matches the live server — see §6 gap 3.
  - The live `server/discover` and the workspace `Cargo.toml` (`rust/Cargo.toml`, `version = "0.1.0"`) both say 0.1.0, and that is the version of record here.
- **Implementation:** rmcp
- **Protocol era:** 2026-07-28
- **Transport:** stdio
- **Surface of record:**
  - The installed server at `/opt/ghost/bin/ghostd` (invocation `/opt/ghost/bin/ghostd --serve`, from `/opt/ghost/specs/agent-card.json`)
  - This repo's source under `rust/crates/` (`ghostd`, `ghost-api`, `ghost-guard`, `ghost-audit`)
- **Evidence rule:** every claim below traces to a live probe of the installed server (2026-12-11) or to source in this tree — file named where it matters.
  - Probe posture: list/discover only, plus one pure read call (`ghost_status`) to verify the structured-output behaviour. No action or enrolment-class verb was called — ghost has no enrolment tools on its live surface at all (see §6 gap 3).
- **Scope:** this doc is descriptive and prescriptive only; it changes no code.

---

## Format spec — the fixed section set for every fleet capability doc

- Every fleet MCP server carries one capability doc in its repo's docs, following this exact section set, in this order:
  - **0. Header**
    - Server name, version, registry name, implementation, protocol era, transport
    - The surface of record (installed binary / card / specs) and the date of the probe the doc rests on
    - Example:
    ```markdown
    # Capability doc — ghost

    - **Server:** ghost 0.1.0 (`ai.qompass/ghost`)
    - **Implementation:** rmcp
    - **Protocol era:** 2026-07-28
    - **Transport:** stdio
    - **Surface of record:** the installed server at `/opt/ghost/bin/ghostd` (probe date 2026-12-11)
    ```
  - **1. Instructions**
    - The server's `instructions` string, drafted to the surveyed pattern (see the fleet instructions survey)
    - First line ≤ 250 chars carrying the key rule (some clients show only the first 250 chars of a deferred server's first line)
    - Call rules paired with skip rules
    - Failure behaviour stated
    - Total ≤ 2,048 chars (the known client truncation ceiling)
    - The doc prints the string verbatim and its two counts
    - Example (excerpt — the string as entered, first and last lines shown):
    ```json
    "instructions": "Observe freely on the Ghost mail host, but never act without a gate: every action tool needs an out-of-band operator approval_digest or an open Owner autonomy window — no digest, no action.\n…\nUser, service, and queue ids are exact strings from the observe tools. If an id does not resolve, observe again; never invent or approximate an id."
    ```
  - **2. Capability declarations**
    - Field by field, alphabetical (completions, experimental, extensions, logging, prompts, resources, tools)
    - Current declaration (from a live discover/probe or the code)
    - Recommended declaration
    - The behaviour that backs it — or why it stays undeclared
    - No recommended declaration without the behaviour that backs it
    - Example (one field, entered as ghost enters it):
    ```json
    "resources": {}
    ```
    - Example (the field's doc entry):
    ```markdown
    - **Current:** declared `{}`
    - **Recommended:** keep `{}`
    - **Why:** `resources/list` returns exactly one resource (the host status board) and `read_resource` renders it from live observe state; no `subscribe` and no `listChanged` (the list is static per build).
    ```
  - **3. Per-tool annotations**
    - A table over *every* tool from a live `tools/list`
    - The four hints (readOnly, destructive, idempotent, openWorld)
    - Current value (or "unset → spec default") and recommended value
    - Each justified by what the tool does in code
    - The meaning of each hint, with its spec citation
    - Example (one tool's row, and the profile it comes from):
    ```markdown
    | ghost_status | T | F | T | F | Host overview: unit states, queue depth, certificate summary. |
    ```
    ```json
    "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
    ```
  - **4. Completions candidates**
    - Which prompt arguments / resource-template variables should complete, and from which server-held set
    - If no surface exists where completions apply, the doc says so plainly, with the evidence
    - Example (the exchange a candidate would serve):
    ```json
    → { "method": "completion/complete",
        "params": {
          "ref": { "type": "ref/prompt", "name": "host-tour" },
          "argument": { "name": "service", "value": "dov" } } }

    ← { "result": { "completion": {
          "values": ["dovecot"],
          "total": 1, "hasMore": false } } }
    ```
    - Example (the no-surface verdict, as ghost's doc states it):
    ```markdown
    - **Verdict: none.** Live probes return `prompts: []` and `resourceTemplates: []`, and the single resource is a fixed URI with no template variables — there is no argument surface a `completion/complete` handler could serve.
    ```
  - **5. Structured-output candidates**
    - Which tools should declare `outputSchema` and return `structuredContent` (schema shape sketched for the top candidates)
    - Which stay text, and why
    - Example (one candidate's declaration):
    ```json
    "outputSchema": { "type": "object", "properties": { "certificates": { "type": "object" }, "mail_queue_depth": { "type": ["integer", "null"] }, "units": { "type": "array" } }, "required": ["certificates", "units"] }
    ```
  - **6. Gaps summary**
    - The delta between current and recommended, ordered by value
    - The implementation backlog this doc creates
    - Example (one gap entry):
    ```markdown
    - **1. `instructions` carries no call/skip rules or failure behaviour.**
      - The current string is one 119-char line stating only the approval rule.
      - Fix: set the §1 replacement string in `get_info`. One string, no surface change.
    ```

---

## 1. Instructions

- **Current state: present, but a one-line rule with no operating detail.**
  - A live `server/discover` against the installed server returns an `instructions` string of 119 chars on one line:
    - "Ghost host control plane: observe freely; actions require an out-of-band operator approval or an Owner autonomy window."
  - In source, `get_info` (`rust/crates/ghostd/src/handler.rs`, `impl ServerHandler for GhostHandler`) sets exactly this string via `.with_instructions(...)`.
  - What it does not carry:
    - No call rules (which observe tool first, which tool for which question)
    - No skip rule (when not to call ghost at all)
    - No failure behaviour (refusals are protocol errors from the guard; the string never says to read them and stop)
    - No naming of the two never-autonomy-eligible tools (`ghost_dovecot_expunge`, `ghost_mail_queue_delete` — `autonomy_eligible` in `rust/crates/ghostd/src/dispatch.rs`)
- **Counts:** 1,600 chars total; first line 189 chars.
- **Cite:** [MCP schema — `instructions` on the discover/initialize result](https://modelcontextprotocol.io/specification/2026-07-28/schema)
- **What you enter:**

```json
"instructions": "Observe freely on the Ghost mail host, but never act without a gate: every action tool needs an out-of-band operator approval_digest or an open Owner autonomy window — no digest, no action.\nGhost is the fleet-mail host control plane: dovecot (mailboxes, quota, sessions), the postfix queue, rspamd filtering, certificates, and the host's mail services, all behind the guard in ghost-guard.\nStart with the observe tools: ghost_status for the host overview, then ghost_service_status, ghost_mail_queue, ghost_dovecot_quota, ghost_dovecot_stats, ghost_dovecot_who, ghost_cert_status, ghost_autonomy_status, and ghost_audit_read as the question narrows.\nAction tools — ghost_dkim_keygen, ghost_dovecot_expunge, ghost_dovecot_index, ghost_dovecot_kick, ghost_dovecot_quota_recalc, ghost_mail_queue_delete, ghost_mail_queue_flush, ghost_rspamd_learn, ghost_service_reload, ghost_service_restart — run only with the approval_digest exactly as the operator issued it for that action; never invent, guess, or reuse a digest.\nghost_dovecot_expunge and ghost_mail_queue_delete are never autonomy-eligible: they always need an operator approval, window or no window.\nIf the question is not about this host's mail, filtering, certificates, or services, do not call ghost at all.\nRead every refusal by its code and message and stop: a refusal is the guard working, not an error to route around, and retrying an action with altered arguments does not change the gate.\nUser, service, and queue ids are exact strings from the observe tools. If an id does not resolve, observe again; never invent or approximate an id."
```

- **Drafting notes** — each forced by the live surface or the dispatch code:
  - The draft names all ten action tools explicitly, because the approval gate is per-action (`call_action` in `rust/crates/ghostd/src/dispatch.rs` runs the presented `approval_digest` through the approval store and `decide()` before any adapter runs).
  - The never-autonomy-eligible pair is named from `autonomy_eligible()` in `dispatch.rs` and the two tools' own live descriptions ("Never autonomy-eligible", "Never autonomy-eligible in v1").
  - Refusals surface as JSON-RPC protocol errors (`CallOutcome::Refusal` → `ErrorData` in `handler.rs`), not as `isError` tool results — the failure line is worded for that shape.
- **DRAFT ONLY:** the string above is a draft for the Owner's adoption; no code was changed by this doc.

## 2. Capability declarations

- **Source:** the live `server/discover` result (installed server, 2026-12-11).
- **Current declarations, as returned:**

```json
"capabilities": {
  "extensions": { "io.modelcontextprotocol/ui": { "mimeTypes": ["text/html;profile=mcp-app"] } },
  "resources": {},
  "tools": {}
}
```

- **Net:**
  - The declared set is honest against the live surface.
  - The divergence is not in this object — it is that `main`'s `get_info` enables tools only (see §6 gap 3): the `resources` declaration and the UI extension exist only on the apps lineage the installed binary was built from.

### completions

- **Current:** undeclared
- **Recommended:** stay undeclared
- **Why:**
  - No surface exists for completions to attach to: live `prompts/list` returns `[]` and `resources/templates/list` returns `[]` (see §4).
  - Declaring it would promise a handler with nothing to complete.
- **Cite:** [MCP — Completion](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/completion)
- **What you enter** (only if a surface existed — ghost enters nothing):

```json
"completions": {}
```

### experimental

- **Current:** undeclared
- **Recommended:** stay undeclared
- **Why:**
  - The server offers no experimental, non-standard capability.
  - Everything it does is in the era's core surface or the one declared extension.
- **Cite:** [MCP schema — `experimental` capability map](https://modelcontextprotocol.io/specification/2026-07-28/schema)
- **What you enter** (ghost enters nothing):

```json
"experimental": {}
```

### extensions

- **Current:** `io.modelcontextprotocol/ui` with `mimeTypes: ["text/html;profile=mcp-app"]`
- **Recommended:** keep, unchanged
- **Why:**
  - Backed in code on the apps lineage: `src/app.rs` (branch `pax/ghost-apps-20261209`) serves the host status board as the `ui://ghost/host-status-board` resource, and `ghost_status`'s tool definition carries the `_meta.ui.resourceUri` link.
  - Verified live: the resource is in `resources/list` with the App mime type, and the link is on the tool in `tools/list`.
  - Caveat: the backing code is not on `main` — see §6 gap 3.
- **Cite:** [MCP — Extensions overview](https://modelcontextprotocol.io/extensions/overview)
- **What you enter:**

```json
"extensions": { "io.modelcontextprotocol/ui": { "mimeTypes": ["text/html;profile=mcp-app"] } }
```

### logging

- **Current:** undeclared
- **Recommended:** stay undeclared
- **Why:**
  - The server emits no `notifications/message` on the probed surface.
  - Logging is also deprecated in the 2026-07-28 era.
  - Nothing to declare.
- **Cite:** [MCP — Logging](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/logging)
- **What you enter** (ghost enters nothing):

```json
"logging": {}
```

### prompts

- **Current:** undeclared
- **Recommended:** stay undeclared
- **Why:**
  - The server defines no prompts (live `prompts/list` → `[]`, a proper empty list, not an error).
  - Its guidance to callers belongs in `instructions` (§1), not in prompt templates it does not have.
- **Cite:** [MCP — Prompts](https://modelcontextprotocol.io/specification/2026-07-28/server/prompts)
- **What you enter** (ghost enters nothing):

```json
"prompts": { "listChanged": false }
```

### resources

- **Current:** declared `{}`
- **Recommended:** keep `{}`
- **Why:**
  - Backed on the apps lineage: `list_resources` returns exactly one resource (the host status board, `ui://ghost/host-status-board`) and `read_resource` renders it from the daemon's live observe state; any other URI is a typed refusal.
  - No `subscribe` — no resource-update notifications exist.
  - No `listChanged` — the list is one static entry per build; both flags correctly absent.
  - Caveat: the backing code is not on `main` — see §6 gap 3.
- **Cite:** [MCP — Resources](https://modelcontextprotocol.io/specification/2026-07-28/server/resources)
- **What you enter:**

```json
"resources": {}
```

### tools

- **Current:** declared `{}`
- **Recommended:** keep `{}`
- **Why:**
  - Backed: 21 tools served from the compiled-in `TOOLS` taxonomy in `rust/crates/ghost-api/src/lib.rs`, rendered to the wire by `rmcp_tools()` in `handler.rs` so the wire surface cannot drift from the taxonomy.
  - No `listChanged` — the tool list cannot change within a build, so the flag's absence is accurate.
- **Cite:** [MCP — Tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
- **What you enter:**

```json
"tools": {}
```

## 3. Per-tool annotations

- **Source:** live `tools/list` against the installed server — **21 tools**, and every one carries all four hints explicitly.
- **In source:** the hints live per-tool in the `TOOLS` taxonomy (`rust/crates/ghost-api/src/lib.rs`, `ToolDescriptor`); `rmcp_tools()` in `handler.rs` maps them onto the wire and hard-codes `open_world(false)`.
- **Defaults:** "spec default" never applies, because nothing is unset.
- **Cite:** [MCP — Tools (annotations)](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
- **What you enter — the read profile:**

```json
"annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
```

- **What you enter — the additive/idempotent write profile:**

```json
"annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
```

- **What you enter — the destructive write profile:**

```json
"annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false }
```

- **What each hint means** (spec wording, [MCP schema — `ToolAnnotations`](https://modelcontextprotocol.io/specification/2026-07-28/schema)):
  - **`readOnlyHint`** — if true, the tool does not modify its environment.
    - Default when omitted: **false**.
    - Cite: [MCP schema — `ToolAnnotations`](https://modelcontextprotocol.io/specification/2026-07-28/schema)
  - **`destructiveHint`** — if true, the tool may perform destructive updates to its environment; if false, the tool performs only additive updates.
    - Meaningful only when `readOnlyHint` is false.
    - Default when omitted: **true**.
    - Cite: [MCP schema — `ToolAnnotations`](https://modelcontextprotocol.io/specification/2026-07-28/schema)
  - **`idempotentHint`** — if true, calling the tool repeatedly with the same arguments will have no additional effect on its environment.
    - Meaningful only when `readOnlyHint` is false.
    - Default when omitted: **false**.
    - Cite: [MCP schema — `ToolAnnotations`](https://modelcontextprotocol.io/specification/2026-07-28/schema)
  - **`openWorldHint`** — if true, the tool may interact with an "open world" of external entities; if false, the tool's domain of interaction is closed.
    - The schema's own example: the world of a web search tool is open, whereas that of a memory tool is not.
    - Default when omitted: **true**.
    - Cite: [MCP schema — `ToolAnnotations`](https://modelcontextprotocol.io/specification/2026-07-28/schema)
  - **Standing caveat (the schema's own note):** all annotation properties are *hints* — they are not guaranteed to faithfully describe tool behaviour, and clients should never make tool-use decisions based on annotations received from untrusted servers.
    - Cite: [MCP — Tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)

### Reads (observe class)

- **Verdict:** the current profile (T / F / T / F) is correct for all eleven; no change recommended.
- **Why:** each is a pure read over host state routed as `ToolClass::Observe` in `dispatch.rs` — no approval gate, no side effects — so readOnly T, destructive F, idempotent T, openWorld F is exact.

| Tool | readOnly | destructive | idempotent | openWorld | Justification (from the live tool definitions) |
|---|---|---|---|---|---|
| ghost_audit_read | T | F | T | F | Read the audit log tail; the chain is verified on read. |
| ghost_autonomy_status | T | F | T | F | Report the autonomy switch state as the daemon sees it. |
| ghost_cert_status | T | F | T | F | Certificate expiry and ACME renewal state per scheme. |
| ghost_dovecot_quota | T | F | T | F | Read one user's quota usage (doveadm-quota-get class). |
| ghost_dovecot_stats | T | F | T | F | Dovecot service counters (doveadm-stats class): auth, LMTP, session totals. |
| ghost_dovecot_who | T | F | T | F | List current dovecot sessions (doveadm-who class). |
| ghost_mail_queue | T | F | T | F | List queued mail (showq class), paged and counted by the server. |
| ghost_rspamd_stat | T | F | T | F | Rspamd controller counters (stat class). |
| ghost_service_config | T | F | T | F | Read back one service's effective configuration; secret keys are masked. |
| ghost_service_status | T | F | T | F | Unit state and a bounded journal tail for one service. |
| ghost_status | T | F | T | F | Host overview: unit states, queue depth, certificate summary; also the board's backing tool (the `_meta.ui` link is not an annotation concern). |

### Writes (action class — approval-gated in `dispatch.rs`)

- **Verdict:** nine of the ten are correct as declared.
- **The exception** is the bolded row: an additive-only creation annotated destructive.

| Tool | readOnly | destructive | idempotent | openWorld | Justification |
|---|---|---|---|---|---|
| ghost_dkim_keygen | F | **T → F** | F | F | Generates a DKIM keypair for one domain and *refuses to overwrite an existing key* — creation of a new artefact only, which is the spec's additive case, not a destructive update. Idempotent stays F: a repeat with a fresh selector creates a second keypair, and a repeat with the same selector refuses — neither is a silent convergence. |
| ghost_dovecot_expunge | F | T | F | F | Expunges (deletes) one user's messages older than a bound in one mailbox. Never autonomy-eligible. Keep current. |
| ghost_dovecot_index | F | F | T | F | Rebuilds the search index for one user's mailbox; rebuilding converges to the same index. Keep current. |
| ghost_dovecot_kick | F | T | F | F | Disconnects one user's live dovecot sessions — a destructive interruption of live state, with no convergence on repeat (a repeat finds no sessions or new ones). Keep current. |
| ghost_dovecot_quota_recalc | F | F | T | F | Recalculates one user's quota from the mail store; the recalculation converges to the store's own numbers. Keep current. |
| ghost_mail_queue_delete | F | T | F | F | Deletes one queued message by queue id. Never autonomy-eligible in v1. Keep current. |
| ghost_mail_queue_flush | F | F | T | F | Flushes the mail queue, or one queue id if given; a repeat flush of an empty queue has no additional effect. Keep current. |
| ghost_rspamd_learn | F | F | F | F | Learns one referenced message as spam or ham — updates the filter's learned state, and repeated learning is additional training signal, not a no-op. Keep current. |
| ghost_service_reload | F | F | T | F | Reloads one service; a config test runs first where supported, and a repeat reload converges. Keep current. |
| ghost_service_restart | F | T | F | F | Restarts one named service unit — a destructive interruption of the running service. Keep current. |

- **openWorld F is correct for all 21:** every tool's domain is this one host's mail stack — a closed set of services and stores, never an external or open set of entities. The hard-coded `open_world(false)` in `rmcp_tools()` is accurate, though it means a future genuinely open-world tool could not be expressed without touching that constructor (§6 gap 4's structural note).

## 4. Completions candidates

- **Verdict: none — plainly, with the evidence.**
- **Why:**
  - Completions attach to prompt arguments and resource-template variables.
  - Live probes of the installed server return `prompts: []` and `resourceTemplates: []` — both as proper empty lists, not errors.
  - The single resource is a fixed URI (`ui://ghost/host-status-board`) with no template variables.
  - There is no argument surface a `completion/complete` handler could serve, so the `completions` capability stays undeclared (§2).
- **The near-misses worth recording:**
  - The `service` argument of `ghost_service_status` / `ghost_service_config` / `ghost_service_reload` / `ghost_service_restart` is chosen from a server-held set (the host's mail services), and the `user` argument of the dovecot tools from the host's mailbox users — both *look* like completions candidates.
  - But completions do not apply to tool arguments — only to prompt arguments and resource-template variables.
  - If ghost ever grows prompts (e.g. a "host-tour" prompt taking a service argument), that argument becomes the first real candidate, completing from the service set.
  - Until then: nothing to build.
- **Cite:** [MCP — Completion](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/completion)
- **What you enter** (the exchange shape, for when a surface exists — ghost serves none today):

```json
→ { "method": "completion/complete",
    "params": {
      "ref": { "type": "ref/prompt", "name": "host-tour" },
      "argument": { "name": "service", "value": "dov" } } }

← { "result": { "completion": {
      "values": ["dovecot"],
      "total": 1, "hasMore": false } } }
```

## 5. Structured-output candidates

- **The finding inverts the usual gap:**
  - Every tool whose payload parses as JSON already returns `structuredContent` on success — verified live on `ghost_status`, whose result carries the full host payload under `structuredContent` alongside the text form.
  - None of the 21 tools declares an `outputSchema`.
- **In source:** `call_tool` (`rust/crates/ghostd/src/handler.rs`) parses the daemon's payload string as JSON and sets `result.structured_content` when the parse succeeds, alongside the pretty text content.
  - Refusals never reach this path: a guard refusal is a JSON-RPC protocol error (`ErrorData`), not a tool result — by design, and correctly so.
- **Recommendation:** declare `outputSchema` — the emission already exists; the declaration is what lets clients validate and consume the payload as data.
- **Cite:** [MCP — Tools (`outputSchema` / `structuredContent`)](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)

- **Candidate 1 — ghost_status** (the overview every caller reads first; shape observed live, verbatim field names)
  - **What you enter:**

```json
"outputSchema": { "type": "object", "properties": { "certificates": { "type": "object", "properties": { "count": { "type": "integer" }, "earliest_not_after": { "type": ["integer", "null"] } } }, "mail_queue_depth": { "type": ["integer", "null"] }, "units": { "type": "array", "items": { "type": "object", "properties": { "service": { "type": "string" }, "unit": { "type": ["string", "null"] }, "active_state": { "type": "string" } } } } }, "required": ["certificates", "units"] }
```

- **Candidate 2 — ghost_mail_queue** (paged, counted listing; the natural client-consumed shape)
  - Field set to be pinned from the handler's return value at implementation time.
  - **What you enter:**

```json
"outputSchema": { "type": "object", "properties": { "entries": { "type": "array", "items": { "type": "object", "properties": { "queue_id": { "type": "string" }, "sender": { "type": "string" }, "recipients": { "type": "array", "items": { "type": "string" } } } } }, "total": { "type": "integer" } } }
```

- **Candidate 3 — ghost_autonomy_status / ghost_cert_status** (small, stable status objects; the board and any dashboard client consume these as data)
  - **What you enter** (autonomy form):

```json
"outputSchema": { "type": "object", "properties": { "state": { "type": "string" }, "window": { "type": ["object", "null"] } }, "required": ["state"] }
```

- **Candidate 4 — ghost_audit_read** (the audit tail is evidence; a schema lets a verifier consume it without text scraping)
  - **What you enter:**

```json
"outputSchema": { "type": "object", "properties": { "records": { "type": "array", "items": { "type": "object" } }, "chain_verified": { "type": "boolean" } }, "required": ["records"] }
```

- **The remaining observe tools** (ghost_dovecot_quota, ghost_dovecot_stats, ghost_dovecot_who, ghost_rspamd_stat, ghost_service_config, ghost_service_status):
  - Follow the same pattern at lower urgency — declare once the shape is pinned.
- **The action receipts** (the ten action tools):
  - Lower value still: their callers are operators who already hold the inputs, and the audit log — not the receipt — is the record of the action.
- **What stays text: refusals, deliberately — and they are not even text results.**
  - A refusal is a protocol error carrying the guard's code and message.
  - Forcing it into a result schema would misrepresent the failure shape the guard deliberately chose.
  - The error code already carries the machine-readable part.

## 6. Gaps summary — the backlog this doc creates, ordered by value

- **1. `instructions` carries no call/skip rules or failure behaviour.**
  - The current string is one 119-char line stating only the approval rule — on the one fleet server where acting without understanding the gate touches a live mail host.
  - The non-obvious rules (observe-first ordering, the never-autonomy-eligible pair, digest handling, refusal semantics) are exactly what the field exists to carry.
  - Fix: set the §1 replacement string (1,600 chars, first line 189) in `get_info`. One string, no surface change.
- **2. `outputSchema` declared on 0 of 21 tools while all 21 already return `structuredContent`.**
  - The payload discipline exists; the declaration doesn't.
  - Fix: pin each tool's return shape and declare it, `ghost_status` and the observe set first (§5).
  - Pure declaration work against an existing behaviour.
- **3. DIVERGENCE — the installed surface is not reproducible from `main`, and the census of record does not describe it.**
  - The installed 0.1.0 serves the MCP Apps surface (board resource, UI extension, `ghost_status`'s `_meta.ui` link) whose backing code (`src/app.rs`, the resources-enabled `get_info`) exists only on `pax/ghost-apps-20261209` @ cc8d773; `main` (4de2d29) enables tools only — a rebuild from `main` silently drops the resource and the extension while the card keeps advertising them.
  - `/opt/ghost/specs/server.json` stamps `sourceCommit` b0bedbc, which is not an ancestor of `main`.
  - The rollout brief's census (version 0.7.0; 15 tools including `ghost_mailboxes`, `ghost_mailbox_audit`, `ghost_reputation`, `ghost_dns_*`, `ghost_log_tail`, `ghost_watch_history`, and enrolment verbs) matches nothing live: the live surface is 21 tools under different names, there are no DNS, reputation, mailbox-listing, or enrolment tools on it, and the version is 0.1.0 in both the live discover and the workspace manifest.
  - Fix: an Owner act — land the apps lineage (or re-derive the surface), then regenerate the specs/card from the landed tree. This doc describes the live surface throughout.
- **4. One additive write is annotated destructive.**
  - `ghost_dkim_keygen` carries destructiveHint T although it refuses to overwrite an existing key — creation only.
  - Fix: the one-cell correction in §3 (T → F) in the `ghost-api` taxonomy.
  - Structural note: `openWorldHint` is hard-coded false in `rmcp_tools()` rather than carried per-tool in the taxonomy, so a future open-world tool cannot be annotated honestly without changing that constructor.
- **Everything else probed needs no work:**
  - The capability declarations (all honest, the extensions declaration verified live)
  - The remaining 20 tools' annotations
  - The proper empty `prompts/list` and `resources/templates/list` answers (no -32601 defect here)
  - The absence of completions
