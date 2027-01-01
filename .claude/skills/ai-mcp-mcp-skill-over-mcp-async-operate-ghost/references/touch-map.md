# Touch map — ai-mcp-mcp-skill-over-mcp-async-operate-ghost

What this skill touches across the estate, extracted from the
bundle's own text. Paths use $-variable form wherever a variable
form exists (path-variable convention, 2026-12-20) and are
machine-named (hatch / primo) where a concrete path remains.

mcp_servers:
  - ghost
mcp_tools:
  - autonomy_eligible
  - ghost_dovecot_expunge
  - ghost_mail_queue_delete
binaries:
  - ghostd
paths_read:
  - $HOME/.GH/Qompass/ghost/rust/crates/ (machine: hatch or primo (mirror trees exist on both))
  - $HOME/workspace/fleet-grill-evaluation-20261219/L17-disputed-set.md (machine: hatch or primo (mirror trees exist on both))
  - /opt/ghost/bin (machine: primo)
  - /opt/ghost/bin/ghostd (machine: primo)
  - /opt/ghost/specs/ (machine: primo)
  - /opt/ghost/specs/agent-card.json (machine: primo)
paths_written:
  - $HOME/.GH/Qompass/ghost (machine: hatch or primo (mirror trees exist on both))
  - $HOME/MEMORY.md (machine: per-machine binding)
  - $HOME/memory/** (machine: per-machine binding)
  - $HOME/memory/topics/estate-doctrines.md (machine: per-machine binding)
  - /opt/ghost (machine: primo)
  - /opt/ghost/bin/ (machine: primo)
processes_services:
  - none named in the bundle text
sibling_skills:
  - none named in the bundle text
external_services:
  - none named in the bundle text

provenance:
  generated_from: bundle text (text-extracted); skill was EXPLICIT tier in the 2026-12-20 census
  sources: SKILL.md, references/live-census-20261219.md, references/s4-doctrine-entry-DRAFT.md, skill-card.md
  date: 2026-12-20
  verification: distilled from the bundle's existing explicit reference enumeration; checked against it 2026-12-20

provisioning:
  generated: 2026-12-20, skill-flakes tranche, from this map's binaries field
  rows:
    - binary: ghostd
      provisioned_by: mcp-server
