---
name: ai-mcp-mcp-skill-over-mcp-async-operate-ghost
description: >-
  Ghost — the control plane for the Ghost mail host
  (dovecot / postfix / rspamd): 21 ghost_* tools at
  version 0.1.0, registry identity ai.qompass/ghost,
  served by ghostd over MCP stdio (modern era only,
  2026-07-28). Observe freely, act under the guard:
  observe-class tools are read-only; every action-class
  tool runs only behind a valid operator approval bound
  to the action's digest, or an in-scope Owner-flipped
  autonomy window — some actions are never
  autonomy-eligible in v1. Use when ghost is named, when
  mail, filter or host state on the Ghost host must be
  read, or when a guarded mail/host action is proposed.
  Trigger keywords: ghost, ghostd, ghost_status,
  ghost_mail_queue, ghost_dovecot_who, ghost_rspamd_stat,
  ghost_service_restart, ai.qompass/ghost. Not ghostpop
  (the frame-check instruments) — a name collision only.
compatibility: Requires ghostd 0.1.0 (registry identity ai.qompass/ghost) on the Ghost mail host, MCP over stdio, modern era only.
metadata:
  origin_lane: qompass
  content_label: sfw
---

# Ghost — observe freely, act under the guard

## What ghost is (live evidence, 2026-12-19)

- Purpose (primo `/opt/ghost/specs/agent-card.json` +
  live `ghostd --describe`, read/probed 2026-12-19):
  "Control plane for the Ghost host: observe freely,
  act under the guard." Ghost is the estate's
  clean-room Rust replacement stack for the Ghost mail
  host (dovecot / rspamd / postfix), living as the
  `rust/` subtree (crates `ghostd`, `ghost-guard`,
  `ghost-audit`, `ghost-api`) inside a repo whose top
  level is the legacy PHP/Nix/SquirrelMail host config.
- Version: **0.1.0** (card, server.json, --describe all
  agree). Registry identity: **`ai.qompass/ghost`**.
- Faces: MCP over stdio via `ghostd --serve` (rmcp
  3.8.0, modern era only 2026-07-28; "network bind
  pending SPEC OD-1"), an A2A json-rpc line channel
  (local; HTTP bind likewise pending), `ghostd
  --describe` (the machine-readable surface of record —
  the probe this skill's census rests on), and the
  `ghostctl` binary beside `ghostd` in `/opt/ghost/bin`.
- **Not ghostpop.** The ghost/pop frame-check
  instruments are a different artefact with a name
  collision only; they have no skill and no fold into
  this one.

## Surface — 21 tools, two classes

Every tool is classed in the `--describe` output as
**observe** (read-only, idempotent) or **action**
(guarded; see below). Observe first; the overview is
`ghost_status`.

Observe (11): `ghost_status` (host overview: unit
states, queue depth, certificate summary),
`ghost_autonomy_status`, `ghost_audit_read` (audit log
tail; the chain is verified on read),
`ghost_cert_status`, `ghost_service_status`,
`ghost_service_config` (secret keys masked),
`ghost_dovecot_who`, `ghost_dovecot_stats`,
`ghost_dovecot_quota`, `ghost_mail_queue` (paged and
counted by the server), `ghost_rspamd_stat`.

Action (10), by service/class in the describe output:
`ghost_dovecot_expunge` (dovecot/account_admin,
destructive), `ghost_dovecot_kick`
(dovecot/account_admin, destructive),
`ghost_dovecot_index` (dovecot/account_admin),
`ghost_dovecot_quota_recalc` (dovecot/account_admin),
`ghost_mail_queue_delete` (postfix/queue_admin,
destructive), `ghost_mail_queue_flush`
(postfix/queue_admin), `ghost_rspamd_learn`
(rspamd/learning_admin), `ghost_dkim_keygen`
(rspamd/config_change, destructive; refuses to
overwrite an existing key), `ghost_service_reload`
(host/config_change; a config test runs first where
supported), `ghost_service_restart`
(host/service_lifecycle, destructive).

## The guard — how actions are authorised

From `crates/ghost-guard` (read 2026-12-19). An action
executes only under one of:

1. **A valid operator approval** — issued out-of-band
   (SPEC §6), bound to the action's **canonical digest**:
   an approval whose digest does not match the request
   refuses; an approval not yet valid or expired
   (max lifetime 15 minutes) refuses.
2. **An autonomy window** — Owner-flipped, out-of-band,
   read from the Owner's switch file; scoped by
   (service, action class) pairs; max length 24 hours.
   Only `autonomy_eligible` actions may ride it:
   `ghost_dovecot_expunge` and `ghost_mail_queue_delete`
   are **never autonomy-eligible in v1** — they always
   need a digest-bound approval.

And the fail-closed rules: an unverifiable
autonomy-switch state refuses **every** action; no
switch file means autonomy off; no approval + autonomy
off means refusal. `ghost_autonomy_status` reports the
switch state as the daemon sees it — read it before
proposing any action's route. Every decision lands in
the audit chain (`ghost-audit`; `ghost_audit_read`
verifies the chain on read).

Operating discipline:

- Propose actions by naming the exact tool, target and
  digest-bound approval route — never ask for a blanket
  "go ahead" and never treat an approval for one action
  as covering another (the digest binds it).
- Observe-class answers need no approval; do not gate
  reads behind the guard, and do not use an action tool
  to do an observe tool's job.
- Expunge and queue-delete are the two sharpest tools
  on the surface: destructive, non-idempotent, and
  never autonomy-eligible. They are Owner-approval acts
  every single time.

## Repo and state

- Mirror of record: primo `~/.GH/Qompass/ghost`; the
  Rust stack is the `rust/` subtree. The mirror sits on
  branch `pax/ghost-rust-20261203` (HEAD `b62c44cc`,
  2026-12-13) with dirty state named in the grill lane
  record — not a landed main. Quote ghost state from
  /opt and `--describe`, not from the mirror checkout.
- Install of record: primo `/opt/ghost/bin/{ghostd,
  ghostctl}` (predecessor `ghostd.bak-20261215-xdg`).
  Specs pair: primo `/opt/ghost/specs/`.

## Known residuals — do not paper over

1. **No S4 doctrine entry — draft prepared, application
   pending**: ghost has no doctrine entry in the estate
   record (the grill's finding). This skill is the
   operator record. The S4 entry has been drafted as a
   separate named act (M-9, Owner ruling 2026-12-20
   05:22 PT) at `references/s4-doctrine-entry-DRAFT.md`
   in this bundle; its application to hatch
   `~/memory/topics/estate-doctrines.md` by the parent
   agent is pending — the draft is not in force until
   that application lands.
2. **Programme branch unlanded**: the Rust stack's
   mirror state is a dirty programme branch, not main
   (see Repo and state). Landing or explicitly holding
   it is a named act.
3. **Network bind pending**: MCP is stdio-local and
   A2A is a local line channel until SPEC OD-1 lands;
   do not describe ghost as network-reachable.
4. **Served vs described surface**: this census rests
   on `--describe` (the daemon's own surface record),
   the /opt specs pair, and the ghost-guard source —
   no live MCP session was opened and no action tool
   was called.

## Bloch

Content label: SFW. Ghost operates the estate's own
mail host under the Owner's guard; no NTRanch-lane
material is carried here.

## Guardrails

- Preconditions: for observe-class reads, ghostd is the surface of record for the host the task names; for any action-class tool, a valid operator approval bound to the action's canonical digest, or an in-scope Owner-flipped autonomy window, is in hand before the call.
- Forbidden: executing an action whose approval digest does not match the request, or under an expired or not-yet-valid approval (max lifetime 15 minutes); running a never-autonomy-eligible action under an autonomy window; reading ghost state through any surface other than ghostd's own (this skill is not ghostpop, the frame-check instruments — a name collision only).
- Stop conditions: the approval is absent, mismatched, or expired, or the action is outside the autonomy window's scope — stop and name the refusal; the guard's refusal is the contract, not an obstacle.
- Owner-escalation acts: flipping an autonomy window, issuing operator approvals, and any never-autonomy-eligible action are Owner/operator acts, never lane acts.

## Outputs

- Artefacts: the ghost readings and acts of record — observe-class readings (host status, autonomy and audit reads with the chain verified on read, certificate and service state, dovecot and queue and rspamd readings), and, behind the guard, action results each bound to the approval digest or window that authorized them.
- Homes: the calling lane's record home; host state itself lives only on the Ghost host.
- Formats: the ghostd tools' own result shapes, quoted exactly as returned; secret keys masked as the server masks them.
- Verification: an action is carried only with the digest or window it ran under; the audit read-back verifies the chain before any act is reported as landed.
- Failure output: the guard's refusal verbatim, naming the action and the digest or window state it failed on.
