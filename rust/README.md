# Ghost Rust stack

Clean-room Tiger Style Rust replacements for the Ghost host's
services, built staged and parity-gated inside this repo
(programme branch `pax/ghost-rust-20261203`). Apache-2.0.

- `CENSUS.md` — the incumbent services' management and config
  surfaces, as configured in this repo.
- `SPEC.md` — the stage-1 control-plane design of record.
- `crates/ghostd` — the control-plane daemon (skeleton at
  scaffold stage; transports are stubs, labelled as such).
- `crates/ghost-guard` — the deterministic permission guard:
  observe freely, actions operator-approved or inside an
  Owner-flipped autonomy window, fail-closed.
- `crates/ghost-audit` — the append-only, hash-chained audit
  log; this crate is the format's reference implementation.
- `crates/ghost-api` — the MCP tool taxonomy and A2A agent
  card as data, shared by both protocol faces so they cannot
  drift.

Stage order: control plane, then dovecot, rspamd, postfix
(SPEC §13). `main` stays the deployable config of record
until a stage is proven and the Owner rules the flip.
