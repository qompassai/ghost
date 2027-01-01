# Agent configuration for ghost

<!-- Licence: see the repository LICENSE file. -->

Skills live in `.claude/skills/` (Claude Code) and `.agents/skills/`
(cross-tool path read by OpenCode, Codex, Cursor, Copilot, Gemini
CLI). OpenCode also reads `.claude/skills/` directly.

This repo carries no `.claude/settings.json`: repo `.claude/` holds
the README and the skills slot only; machine settings stay in the
operator's home configuration.

This slot is `.agents/skills/`; its sibling slot is `.claude/skills/`.

Canonical home (Owner ruling, 2027-01-01): this slot is the
single hand-edited home for this repo's skills — author and
edit skills here. `.claude/skills/` is a generated copy of
this tree, kept byte-exact by gunsmith's `slotsync`.
