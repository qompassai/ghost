# Ghost MCP + anti-data-broker tooling landed (branch only)

2026-11-27, on branch `pax/ghost-mcp-broker-20261127` (local commits,
not pushed — per the standing no-push rule and the commission's scope):

- `mcp/` — new Rust crate `ghost-mcp`: an rmcp MCP server (modern era
  2026-07-28 only, per fleet standard D-113) with a minimal read-only
  `ghost_*` foundation (status + vaccounts/valias identities from an
  exported account configuration) and the `broker_*` anti-data-broker
  toolset ported from the MIT-licensed upstream `fuck_data_brokers`
  (registry merge, letters, reply classifier, escalation), gated by a
  per-batch operator approval for every send.
- `ghost/mcp.nix` — NixOS module under `ghost.mcp` (this tree's option
  namespace): enable flag, campaign mailbox bound to a
  `ghost.loginAccounts` identity, socket-activated hardened unit,
  credential via an environment file outside the Nix store.
- `flake.nix` — `packages.ghost-mcp` (rustPlatform) and an `mcp` entry
  in the VM test names; `tests/mcp.nix` is the matching VM test.

Also noted: `.ai/memory/current.md` describes a language/framework
mirror repository, which does not match this tree (the Ghost mail
server). Flagged as stale per the index's freshness rule; not rewritten
here (curated files need explicit promotion).
