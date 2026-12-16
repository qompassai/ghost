# Ghost Rust — control-plane SPEC (stage 1)

Programme: replace the services of the Ghost host with clean-room
Tiger Style Rust, staged and parity-gated (Owner commission
2026-12-03; walk closed 18:42 PT). This document is the design of
record for stage 1, the control plane. Its companion census is
`CENSUS.md` in this tree.

## Revision history (rule 13)

- Stage 3 (2026-12-04): the dovecot tool set landed in the
  taxonomy (§4.2) — observe `ghost_dovecot_quota`,
  `ghost_dovecot_stats`; actions `ghost_dovecot_kick`,
  `ghost_dovecot_expunge`, `ghost_dovecot_index`,
  `ghost_dovecot_quota_recalc`, all bound to (dovecot,
  account_admin) per the CENSUS §1 control-plane list. §7's
  autonomy exclusion is extended to `ghost_dovecot_expunge`
  on the same reasoning as queue delete (irreversible
  destruction of stored mail); operator approval still
  permits it.
- v1 (18:43 PT draft shape): ~~the new stack is built in a separate
  cargo workspace repo beside `qompassai/ghost`; the Nix deployment
  module is absorbed into that workspace at a later takeover stage,
  gated on the stack being able to run the host, with the
  pre-replacement tree preserved under an archive tag/branch.~~
  **Struck 2026-12-03 18:45 PT** by Owner refinement: the stack is
  built *directly in* the ghost repo, on branch
  `pax/ghost-rust-20261203`, in the `rust/` tree (§10). There is no
  separate repo and no takeover operation. §10 is written in the
  refined shape; nothing else in the v1 design changed.

## 1. Ruled shape (recap)

1. Staged per-service replacement, parity-gated (§12).
2. Stage 1 is the **control plane**: an MCP + A2A management
   daemon (`ghostd`), on-host, Nix-declared, bound to the estate's
   post-quantum VPN (§9).
3. Authority: observe freely; consequential actions are
   operator-approved (agent proposes → deterministic guard decides
   permissibility → Owner approves), plus an Owner-flippable
   **autonomy mode** (§7).
4. Service order after stage 1: dovecot → rspamd → postfix
   (§13).
5. One cargo workspace, Apache-2.0, living in the `rust/` tree of
   the ghost repo (§10).
6. Clean-room (§2).

## 2. Clean-room rules

- Sources: RFCs, published protocol and interface documentation,
  and the Owner's own configuration (the census basis).
- Never a source: dovecot / postfix / rspamd / prosody / clamav
  source code, in whole or in part, at any stage.
- Behavioural facts about incumbents come from their documented
  interfaces and from differential observation (§12), never from
  reading their implementation.
- Every crate carries `#![forbid(unsafe_code)]`; the workspace
  pins its toolchain in `rust-toolchain.toml`; bounds are named
  constants with units (Tiger Style).

## 3. Daemon shape

`ghostd` is a single on-host daemon process, run as a dedicated
system user (`ghostd`), owning exactly:

- the MCP server (§4) and the A2A endpoint (§5), both bound to
  the PQ VPN interface only (§9);
- the guard (§4.3) — a pure, deterministic function in
  `ghost-guard`, no I/O, no wall clock (time is an input);
- the audit log (§8) — append-only, hash-chained, in
  `ghost-audit`;
- one **adapter** per managed service (§11), each running with
  the least privilege that reaches its service's documented
  management interface (e.g. group membership for a socket, never
  a root shell);
- the autonomy-switch reader (§7) — read-only; the daemon can
  never write switch state.

Bounds (v1 constants, named in code): at most 8 concurrent MCP
sessions, 4 concurrent A2A tasks, 64 KiB max request body,
30 s per-tool deadline, audit record max 8 KiB, adapter call
deadline 10 s. A full queue rejects with a typed error; nothing
waits unboundedly.

`ghostd` ships in this scaffold as a skeleton: `--describe`
prints the agent card + tool taxonomy as JSON; `--self-test`
runs the guard's planted-control battery (§4.4) through the real
`decide()` and writes audit records for each outcome. Transports
are stubbed and labelled (§4.5).

## 4. MCP surface

### 4.1 Basis

Built on **rmcp** (the fleet Rust MCP SDK), serving the **modern
era only (protocol version 2026-07-28)** per the fleet MCP
standard (D-113). Tool surface follows Tiger Style MCP: one
domain (Ghost host service management), ≤25 tools, every
`inputSchema` an object schema with an explicit `properties`
key, behaviour annotations from birth (`readOnlyHint`,
`destructiveHint`, `idempotentHint`), bounded results with
deterministic counts, execution failures returned as `isError`
tool results — never dressed as protocol errors.

### 4.2 Tool taxonomy

OBSERVE class (`readOnlyHint = true`, guard-permitted without
approval):

| Tool | Adapter | Census basis |
|---|---|---|
| `ghost_status` | host | unit states, cert expiry summary |
| `ghost_service_status` | host/systemd | per-unit state + journal tail (bounded) |
| `ghost_service_config` | per-service | config read-back, secret keys redacted by construction |
| `ghost_mail_queue` | postfix | showq/postqueue class listing, paged |
| `ghost_dovecot_who` | dovecot | doveadm-who class session listing |
| `ghost_dovecot_quota` | dovecot | doveadm-quota-get class per-user quota usage |
| `ghost_dovecot_stats` | dovecot | doveadm-stats class service counters |
| `ghost_rspamd_stat` | rspamd | controller `/stat` counters |
| `ghost_cert_status` | host | per-scheme cert expiry + ACME state |
| `ghost_audit_read` | ghostd | audit tail, chain-verified on read |
| `ghost_autonomy_status` | ghostd | switch state as the daemon sees it (never the switch itself) |

ACTION class (guard-gated, §4.3; annotations set from birth):

| Tool | Class | Hints | Notes |
|---|---|---|---|
| `ghost_service_restart` | ServiceLifecycle | destructive, not idempotent | one named unit per call |
| `ghost_service_reload` | ConfigChange | idempotent | config test runs first where the service supports it |
| `ghost_mail_queue_flush` | QueueAdmin | idempotent | whole-queue or one queue id |
| `ghost_mail_queue_delete` | QueueAdmin | destructive, not idempotent | **never autonomy-eligible in v1** (§7) |
| `ghost_rspamd_learn` | LearningAdmin | not idempotent | one message per call, spam or ham |
| `ghost_dkim_keygen` | ConfigChange | destructive, not idempotent | per domain; refuses to overwrite an existing key |
| `ghost_dovecot_kick` | AccountAdmin | destructive, not idempotent | one user per call; disconnects live sessions |
| `ghost_dovecot_expunge` | AccountAdmin | destructive, not idempotent | one user + mailbox + age bound (days) per call; the search horizon is adapter-built from the bound integer, never caller text. **Never autonomy-eligible in v1** (§7) |
| `ghost_dovecot_index` | AccountAdmin | idempotent | one user + mailbox per call; search-index rebuild |
| `ghost_dovecot_quota_recalc` | AccountAdmin | idempotent | one user per call; quota recalculation from the mail store |

The scaffold's `ghost-api` crate carries these 15 descriptors as
data (name, class, action binding, hints, schema) and asserts
the taxonomy invariants in tests; handlers land with the build
lane.

### 4.3 The guard — `decide()` contract

```
decide(class, request, approval, switch_state, now) -> Decision
```

Pure function (`ghost-guard`); `now` is caller-supplied unix
seconds; the daemon calls it exactly once per tool call and
audits the outcome either way.

Decision table (ACTION class):

| # | Condition | Result |
|---|---|---|
| 1 | switch state unverifiable | REFUSE `SwitchUnverifiable` (fail-closed; precedes all else) |
| 2 | approval present, digest ≠ request digest | REFUSE `ApprovalMismatch` |
| 3 | approval present, `now < issued` | REFUSE `ApprovalNotYetValid` |
| 4 | approval present, `now ≥ expires` | REFUSE `ApprovalExpired` |
| 5 | approval present and valid | PERMIT (basis: OperatorApproval) |
| 6 | no approval; autonomy ON, `now < window.not_before` | REFUSE `AutonomyNotYetValid` |
| 7 | no approval; autonomy ON, `now ≥ window.expires` | REFUSE `AutonomyExpired` |
| 8 | no approval; autonomy ON, (service, class) ∉ window scope | REFUSE `AutonomyScopeMismatch` |
| 9 | no approval; autonomy ON, in scope and in window | PERMIT (basis: AutonomyWindow) |
| 10 | no approval; autonomy OFF | REFUSE `ApprovalMissing` |

OBSERVE class: PERMIT (basis: ObserveClass) in all switch
states — observation is read-only by construction (Rule: an
observe tool's adapter path has no write capability, enforced
by adapter construction, not by the guard's trust).

An **approval** binds: SHA-256 digest of the canonical action
(service, action class, tool name, canonical parameters),
issuer identity, `issued`, `expires` (max TTL 15 min).
Approvals are single-use: the daemon records the digest in the
audit log at execution; a replayed digest is refused as
`ApprovalMismatch` against the spent set (bounded: spent set
kept for the approval TTL horizon).

### 4.4 Verifier controls (planted)

The guard's test battery must trip on: action without approval;
action under an expired autonomy window; action with
unverifiable switch state; approval with a mismatched digest;
expired approval. It must permit: observe without approval (in
every switch state); action with a valid approval; action in
autonomy scope inside its window. A clean run without these
controls in the same session is UNVERIFIED, not PASS.

### 4.5 Transports at scaffold stage

The scaffold defines the taxonomy and the A2A card as data and
provides **stub transports, labelled as such** in code and in
`--describe` output. The rmcp binding (pinned to the fleet's
rmcp version of record) lands in the first build lane; the
guard, audit, and taxonomy do not depend on it.

## 5. A2A surface

- **Agent card**: served at the A2A well-known path on the PQ
  VPN bind only; contents = the `ghost-api` card (name,
  description, version, capabilities, one skill per adapter
  domain: `mail-operations`, `filter-operations`,
  `host-operations`), generated from the same data as the MCP
  taxonomy so the two surfaces cannot drift.
- **Task lifecycle**: `submitted → working → completed |
  failed | canceled`, with `input-required` entered exactly
  when an ACTION awaits operator approval — the A2A face of
  the §6 flow. Task state is bounded (max 4 concurrent, max
  256 retained terminal tasks) and every transition is
  audited.
- **Authorisation**: A2A callers get no authority the MCP
  surface does not have; every action task passes the same
  `decide()`. The protocols are two faces of one guard.

## 6. Operator-approval flow

1. An agent calls an ACTION tool (or submits an A2A action
   task). The daemon computes the action digest and asks the
   guard; with no approval and autonomy off, the call is
   refused `ApprovalMissing` and the *proposed action* (tool,
   canonical parameters, digest, requested-by) is recorded in
   the audit log and surfaced as a pending approval.
2. The Owner approves **out-of-band** — never through an MCP
   or A2A call. The approval artefact (digest, expiry,
   approver) reaches the daemon through the host-local
   approval channel (a root-owned drop directory the daemon
   polls, written by a local `ghostctl approve` run by the
   Owner on the host; the exact UX is a build-lane decision
   inside this contract).
3. The agent re-issues the call referencing the approval; the
   guard verifies digest + window (table §4.3); on permit, the
   adapter executes, the result and the spent digest are
   audited.
4. Denial is also out-of-band and final for that digest: a
   denied proposal cannot be re-proposed unchanged within
   its TTL (the audit log is the evidence).

## 7. Autonomy switch — spec (as ruled)

- The switch is an **Owner-only, out-of-band** artefact: a
  switch file at a root-owned path (design:
  `/etc/ghostd/autonomy.json`, mode 0600, root-owned) written
  only by a local Owner-run tool. **No MCP tool, A2A task, or
  daemon code path can create, modify, or delete it.** The
  daemon opens it read-only on each `decide()` that needs it.
- Contents: `scopes` — a bounded list (max 32) of
  (service, action class) pairs; `not_before`, `expires`
  (max window 24 h — longer requests are invalid at write
  time); a monotonically increasing `generation` counter.
- **Time-boxed with auto-revert**: at `expires` the window is
  dead by the decision table, with no daemon action required;
  revert cannot fail because expiry is evaluated, not enacted.
- **Fail-closed**: missing file = OFF. Unparsable file,
  failed signature/ownership check, or any read error =
  `Unverifiable` → all actions refused (table row 1). The
  daemon never caches switch state across a `decide()`.
- **Exclusions**: `ghost_mail_queue_delete` is not
  autonomy-eligible in v1 regardless of scope entries; a
  scope entry naming it is invalid at switch-write time.
  Stage 3 extends the same exclusion to
  `ghost_dovecot_expunge`: expunging stored mail is
  irreversible destruction of content, the same class of
  act as deleting queued mail, so no autonomy window may
  permit it; an operator approval still can.
- Every flip (file appearance/change/removal as observed),
  every autonomous permit, and every autonomous refusal is
  audit-logged with the window's generation.

## 8. Audit log format

Append-only JSON Lines, one record per line, max 8 KiB per
record, in `ghost-audit`:

```
{ "seq": u64, "ts_unix": u64, "actor": string,
  "kind": enum, "detail": string (bounded, secret-free),
  "prev_hash": hex(sha256), "hash": hex(sha256) }
```

`hash = SHA-256(seq ‖ ts_unix ‖ actor ‖ kind ‖ detail ‖
prev_hash)` over the canonical byte layout defined in
`ghost-audit` (the crate is the format's reference
implementation; FIPS 180-4 vectors pin the hash). Genesis
record: `seq = 0`, `prev_hash = 0x00…00`, kind
`DaemonStart`. Kinds: `DaemonStart`, `ObserveCall`,
`ActionProposed`, `ActionPermitted`, `ActionRefused`,
`ActionExecuted`, `ActionFailed`, `ApprovalSpent`,
`AutonomyObserved` (flip/window state as observed),
`ChainVerified`. Opening an existing log re-verifies the
whole chain (bounded scan) before appending; a broken chain
is a typed error and the daemon refuses to start — a log it
cannot verify is evidence it must not extend. Details never
carry secrets: adapters redact by construction (config reads
mask secret keys, §4.2) and parameter digests stand in for
parameter values in action records.

## 9. Transport binding — PQ VPN OPEN DEPENDENCY

Ruled: the daemon binds to the estate's **post-quantum VPN**,
not the incumbent WireGuard. The design needs the following
interface facts before the build lane can fix the bind code;
each is stated as a question the Owner (or the VPN's own docs)
must answer — **OD-1**:

1. Does the PQ VPN present an **addressable network
   interface** on the host (a tun-style device with an
   address the daemon can `bind()` to), or is it an
   **embeddable transport** (a library/protocol the daemon
   must speak, e.g. a QUIC-like endpoint with PQ handshake)?
2. If an interface: its name/address family on the Ghost
   host, whether the address is stable across restarts, and
   the peer addressing for the Owner's clients.
3. If a transport: the implementation of record (repo +
   version), its Rust API surface, and how peer identity is
   authenticated (the daemon's caller-auth design depends on
   it).
4. Either way: MTU/overhead constraints relevant to the
   64 KiB request bound, and whether the VPN itself provides
   caller authentication the daemon may rely on or must
   duplicate.

Until OD-1 is answered, the scaffold binds nothing: stub
transports only (§4.5). This is a named dependency, not a
blocker for stages that do not touch the network.

## 10. Deployment — the stack lives in the ghost repo

Per the Owner refinement of 2026-12-03 18:45 PT (see revision
history), the workspace lives **in `qompassai/ghost` itself**:

- Branch of record for the programme:
  `pax/ghost-rust-20261203`, grown from `main`. The cargo
  workspace lives under the top-level **`rust/`** tree:
  `rust/Cargo.toml`, `rust/crates/{ghostd,ghost-guard,
  ghost-audit,ghost-api}`, `rust/CENSUS.md`, `rust/SPEC.md`,
  `rust/flake.nix` (devshell), `rust/LICENSE` (Apache-2.0).
- `main` remains the deployable config of record throughout:
  **nothing on `main` changes until a stage is proven and the
  Owner rules the flip.** Each stage lands on the programme
  branch first, is parity-gated there (§12), and reaches
  `main` only by an Owner-ruled merge for that stage.
- The Nix deployment module for the Rust stack is designed
  as a new module in this repo's own module set —
  `ghost/ghostd.nix`, added to the `default.nix` imports on
  the programme branch — following the existing modules'
  conventions (options under `ghost.*`, hardened systemd
  service, certificate-scheme awareness). Sketch (design
  only; this lane modifies nothing on `main`):

  ```nix
  # ghost/ghostd.nix — sketch, programme branch only
  { config, lib, pkgs, ... }:
  let cfg = config.ghost.ghostd; in {
    options.ghost.ghostd = {
      enable = lib.mkEnableOption "Ghost Rust control plane";
      package = lib.mkOption { /* the rust/ workspace build */ };
      vpnBindAddress = lib.mkOption { /* OD-1 */ };
      auditLogPath = lib.mkOption { default = "/var/lib/ghostd/audit.jsonl"; };
      autonomySwitchPath = lib.mkOption { default = "/etc/ghostd/autonomy.json"; };
    };
    config = lib.mkIf cfg.enable {
      users.users.ghostd = { isSystemUser = true; group = "ghostd"; };
      systemd.services.ghostd = {
        wantedBy = [ "multi-user.target" ];
        after = [ "network-online.target" "dovecot2.service"
                  "postfix.service" "rspamd.service" ];
        serviceConfig = {
          ExecStart = "${cfg.package}/bin/ghostd --audit-log ${cfg.auditLogPath}";
          User = "ghostd"; Group = "ghostd";
          NoNewPrivileges = true; PrivateTmp = true;
          ProtectSystem = "strict";
          ReadWritePaths = [ "/var/lib/ghostd" ];
          ReadOnlyPaths = [ cfg.autonomySwitchPath ];
        };
      };
    };
  }
  ```

- End state: the `rust/` tree is a permanent part of the
  ghost repo; the repo's Nix modules progressively point at
  Rust services as stages flip, and the incumbent-service
  modules are retired stage by stage — each retirement its
  own Owner-ruled merge.

## 11. Per-service adapter contract

Every managed service gets exactly one adapter implementing
a common contract (Rust trait in `ghost-api`, refined in the
build lane):

- **Identity**: service id (closed enum), adapter version.
- **Capabilities**: the observe reads and action operations
  it exposes, each pre-classified OBSERVE/ACTION with its
  action class — classification is declared in the adapter
  and mirrored in the §4.2 taxonomy; a mismatch fails the
  daemon's startup self-check.
- **Observe path is read-only by construction**: the
  adapter's observe handle holds no credential or socket
  mode that can write (e.g. rspamd observe uses the
  controller's read endpoints only; the census finding that
  generation N's controller socket is mode 0666 with no
  password is recorded — the Rust rspamd will not inherit
  that posture).
- **Execution**: subprocess calls use argv arrays (never a
  shell), bounded stdout/stderr capture, a 10 s deadline,
  and reaped children; socket calls use bounded reads.
- **Errors**: typed error enum distinguishing `Unavailable`
  (service down — an observe fact, not a daemon fault),
  `Refused` (service rejected the operation), `Timeout`,
  `Protocol` (malformed response), `Internal`. MCP mapping:
  all are `isError` tool results (SPEC §4.1).
- **No secrets in, no secrets out**: adapters never log or
  return secret values; config read-back masks the keys the
  census flagged.

## 12. Parity-gate doctrine (service stages)

Each service replacement (stages 2–4) is gated, on the
programme branch, before any flip to `main`:

1. **Differential wire-behaviour testing**: the Rust service
   and the incumbent are driven with the same recorded
   request corpus against **copied** data (a snapshot of the
   mail store / DB / config — never production data in
   place); responses are compared at the protocol level
   (reply codes, header sets, state transitions), with
   divergences enumerated and dispositioned one by one.
2. **Planted controls**: the corpus includes known-bad
   inputs the incumbent rejects (malformed envelopes,
   over-quota deliveries, banned senders) — the replacement
   must reject them too; a gate that cannot show its
   controls tripping is UNVERIFIED.
3. **Twin determinism** where the service is deterministic
   by design (same input corpus → byte-identical decision
   log across two runs).
4. **Rollback is one config edit**: the Nix module keeps the
   incumbent service selectable (`ghost.<service>.backend =
   "incumbent" | "rust"`) until the Owner retires it; the
   flip and the rollback are the same edit in opposite
   directions, rehearsed in the gate.
5. **Evidence**: the gate record (corpus hash, divergence
   list, control results, twin-run hashes) lands in the
   repo with the stage, following the estate's record
   conventions.

## 13. Stage map

| Stage | Content | Gate |
|---|---|---|
| 1 | Control plane (`ghostd`, guard, audit, taxonomy) managing the *incumbent* stack via adapters | this SPEC + scaffold gates; then build lane |
| 2 | Dovecot replacement (IMAP/POP3/LMTP/Sieve) — includes the auth foundation decision (§14) and prosody's IMAP-auth dependency | §12 parity gate |
| 3 | Rspamd replacement (milter, controller, learn, DKIM) | §12 parity gate |
| 4 | Postfix replacement (SMTP, submission, queue, maps) | §12 parity gate |
| 5+ | Prosody, nginx edge, MariaDB data plane, kresd, clamav — walked and ruled as each approaches | per stage |

## 14. Open dependencies and deferred decisions

- **OD-1** — PQ VPN interface facts (§9). Blocks: network
  bind code only.
- **OD-2** — Repo-internal naming: crate prefix `ghost-` and
  the daemon name `ghostd` are this SPEC's working names;
  the Owner may rename before the first flip at no cost.
- **OD-3** — Auth foundation (deferred to stage 2 by the
  commission): passwd-file vs SQL vs LDAP as the Rust
  stack's account store of record; generation N and D
  disagree (CENSUS §0), and prosody's IMAP-auth rides on
  the outcome.
- **OD-4** — Which configuration generation is live on the
  host (CENSUS §0). Determined by a read-only host check in
  the build lane; adapters treat endpoint facts as
  configuration until then.
- **OD-5** — The two live DB passwords in
  `etc/dovecot/*.conf.ext` (CENSUS §12): rotation and
  migration to the passwordFile pattern are recommended;
  an Owner act on the host, outside this programme's lanes.
- **OD-6** — Approval-channel UX (§6 step 2): the contract
  is fixed here; the concrete `ghostctl` shape is a build-
  lane decision reported back before stage 1 is called
  landed.
