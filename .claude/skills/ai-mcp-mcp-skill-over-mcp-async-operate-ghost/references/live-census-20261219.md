# Ghost — live census of record, 2026-12-19 (GQ-15 first skill)

## Artefacts read

1. **Live probe: primo `/opt/ghost/bin/ghostd
   --describe`** (2026-12-19) — the full JSON surface:
   agent_card (name ghostd, version 0.1.0, the three
   card skill groups mail/filter/host operations),
   transports ("rmcp 3.8.0, modern era only, stdio
   local channel; network bind pending SPEC OD-1";
   A2A "json-rpc line channel (local)"), and all 21
   tools with class (observe/action), annotation
   hints, per-action service/class, and summaries —
   quoted in SKILL.md's surface section, including the
   two "Never autonomy-eligible in v1" notes
   (ghost_dovecot_expunge, ghost_mail_queue_delete).
2. **primo `/opt/ghost/specs/agent-card.json` +
   `server.json`** — version 0.1.0, identity
   `ai.qompass/ghost`, cargo package `ghostd`, stdio;
   card skill entries (mail/filter/host operations +
   the ghost surface entry listing all 21 tools).
3. **primo `/opt/ghost/bin/`** — `ghostd` + `ghostctl`
   installed (+ `ghostd.bak-20261215-xdg`).
4. **primo mirror `~/.GH/Qompass/ghost/rust/crates/
   ghost-guard/src/*.rs`** — the guard contract:
   approval bound to the canonical action digest,
   issued out-of-band (SPEC §6); approval max lifetime
   900 s; autonomy window max 86,400 s, scoped by
   (service, action class); `autonomy_eligible` per
   request; unverifiable switch state refuses every
   action; no switch file = autonomy off.
5. **primo mirror git** — branch
   `pax/ghost-rust-20261203`, HEAD `b62c44cc`
   2026-12-13; crates ghostd / ghost-guard /
   ghost-audit / ghost-api under `rust/crates/`.
6. **Lane record** hatch
   `~/workspace/fleet-grill-evaluation-20261219/L17-disputed-set.md`
   — ghost as a real standalone 21-tool system (probed
   via --describe in the lane), no registry skill, no
   S4 entry, dirty programme branch, and the
   ghost≠ghostpop name-collision ruling.

## Not done in this census

- No live MCP session was opened; no action tool was
  called; no approval or autonomy state was changed.
- The legacy top-level host config (PHP/Nix) was not
  censused — it is the host's record, not this stack's
  surface.
- No primo file was written; no service was started.
