# Agent configuration for ghost

<!-- Licence: see the repository LICENSE file. -->

Skills live in `.claude/skills/` (Claude Code) and `.agents/skills/`
(cross-tool path read by OpenCode, Codex, Cursor, Copilot, Gemini
CLI). OpenCode also reads `.claude/skills/` directly.

This repo carries no `.claude/settings.json`: repo `.claude/` holds
the README and the skills slot only; machine settings stay in the
operator's home configuration.

This slot is `.claude/skills/`; its sibling slot is `.agents/skills/`.

Generated copy (Owner ruling, 2027-01-01): this tree is
generated from `.agents/skills/` by gunsmith's `slotsync`
and is hash-gated — do not hand-edit it. Edit
`.agents/skills/` and re-run `slotsync sync`; `slotsync
check` fails on any divergence.
