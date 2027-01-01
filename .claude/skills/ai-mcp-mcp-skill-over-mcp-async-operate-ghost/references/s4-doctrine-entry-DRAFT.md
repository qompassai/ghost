# DRAFT — Ghost S4 doctrine entry — NOT YET IN FORCE

**Status:** DRAFT, drafted 2026-12-20 under the M-9 commission (Owner ruling 2026-12-20 05:22 PT). This file is a drafting artefact in the ghost skill bundle only. It is **not** the estate record of authority and does not amend it.

**Pending application:** the proposed entry below is pending application to hatch `~/memory/topics/estate-doctrines.md` by the parent agent. Memory files (`~/MEMORY.md` and `~/memory/**`) are outside this lane's write authority, so this lane has drafted the entry here and has not edited, and must not edit, that file.

**Source of facts:** the verified facts in the ghost skill SK-0632 (`SKILL.md` in this bundle), resting on primo `/opt/ghost/specs/agent-card.json`, live `ghostd --describe`, and the `ghost-guard` source, all read/probed 2026-12-19. No new facts are introduced here.

---

## Proposed entry for `~/memory/topics/estate-doctrines.md`

## Ghost (drafted 2026-12-20, M-9)
**Ghost** — the estate's guarded mail/host system (SFW, Qompass): clean-room Rust replacement stack for the Ghost mail host (dovecot / postfix / rspamd), installed of record at primo `/opt/ghost` (`ghostd`, `ghostctl`), registry identity `ai.qompass/ghost`, version 0.1.0. Its surface is 21 `ghost_*` tools in two classes — observe (11, read-only, unguarded) and action (10, guarded) — served by `ghostd` over MCP stdio (modern era only, 2026-07-28), with an A2A local line channel and `ghostd --describe` as the machine-readable surface of record. The guard is the `ghost-guard` contract: an action executes only under a valid operator approval bound to the action's canonical digest (maximum lifetime 15 minutes; a mismatched, not-yet-valid, or expired approval refuses), or under an Owner-flipped autonomy window read from the Owner's switch file, scoped by (service, action class) pairs, maximum length 24 hours, and only for `autonomy_eligible` actions. `ghost_dovecot_expunge` and `ghost_mail_queue_delete` are never autonomy-eligible in v1 — they require a digest-bound approval every time. The guard fails closed: an unverifiable autonomy-switch state refuses every action, no switch file means autonomy off, and every decision lands in the audit chain. Ghost is **not ghostpop** — the ghost/pop frame-check instruments are a different artefact with a name collision only. Standing state, named not papered over: the Rust stack's mirror (primo `~/.GH/Qompass/ghost`, `rust/` subtree) sits on the unlanded programme branch `pax/ghost-rust-20261203`, not main, so ghost state is quoted from `/opt` and `--describe`, not from the mirror checkout; and the network bind is pending SPEC OD-1 — MCP is stdio-local and A2A is a local line channel until that lands, so ghost is not described as network-reachable.
