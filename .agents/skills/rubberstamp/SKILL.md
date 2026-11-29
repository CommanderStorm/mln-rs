---
name: rubberstamp
description:
  Write and tune Rubberstamp CI rules and Jev prompts in
  `.config/rubberstamp.yml`. Use when adding or modifying CI coverage units,
  path rules, or `ask` questions in `.config/rubberstamp.yml`.
---

# Rubberstamp prompting

Rubberstamp uses TypeSafe's Jev model to decide which CI units a pull request
needs. Before adding or tuning `ask` rules or unit prompts, read the upstream
guidance:

- **Jev prompting skill:**
  https://github.com/typesafe-ai/skills/blob/main/skills/typesafe-ai/SKILL.md
- **Rubberstamp config & rule model:** https://github.com/sargunv/rubberstamp

## Core rules

- **Deterministic `files:` first.** Put exact path triggers in `files:` globs so
  Jev is never asked what the diff's file list already answers.
- **Factual `covers:`, shared policy once.** Rubberstamp sends each unit's
  `covers:` as what that unit builds and tests. Keep `covers:` factual and put
  cross-unit policy (what `lint` already covers, `linux-x64` as the default
  check) once in `ci.context` without repeating a unit-by-unit summary.
- **Atomic yes/no `ask:` questions.** Each `ask` question should ask for one
  clean judgment, not a compound "A or B or C" clause and never a long inventory
  of subsystems or directories that will drift.
- **Compose decisions in rules, not prose.** Combine separate `ask` questions
  with `if`, `unless`, `otherwise: skip`, and per-question `threshold` values
  instead of cramming caveats into one prompt.

## Keeping mln-rs CI in sync

- `.config/rubberstamp.yml`: unit definitions, `files:` globs, and `ask:` rules.
- `tools/ci/jobs.json`: maps each unit name to the CI jobs it enables.
- `.github/workflows/ci.yml`: runs the selected jobs; keep what `ci.context` and
  `covers:` claim aligned with what the workflow actually runs.
- Verify unit wiring with `mise run ci:test-scripts` and formatting with
  `mise exec -- hk check .config/rubberstamp.yml`.
