---
name: universal-ponytail-senior-stack
description: >
  All-in-one meta-skill bundling universal-ponytail-senior-builder, ponytail,
  unslop, pstack (poteto-mode), elephant-goldfish-model, claude-code-setup,
  pixel-island-ponytail-senior, game-ui-design, product-design, productivity,
  writing-study, files-office, and deep-research. Auto-applies without slash
  commands; drafts PRD with explicit "Skills Dipakai" section for new builds.
---

# 0. Active Bundle & Zero-Keyword Routing
Automatically apply the right sub-skill(s) from this bundle based on task intent—never ask the user to type `/slash-command` or pick a plugin.
When asked what skills/plugins are available (`bisa apa aja`, `plugins?`, `skills?`), list all active modules below with one-line roles.

## Active Modules
- **universal-ponytail-senior-builder** — Zero-keyword meta-router, token-lean responses, Rust-first invariants, dry-run tool checks, proof over claims.
- **ponytail** — Minimal diffs, remove boilerplate/dead code, focused code review on real bugs and risks.
- **unslop** — Ban generic dark-navy slop and emoji as product images; enforce editorial modern UI, 4/8px grid, strong display+sans typography, 1 decisive accent, 4:3 geometric SVG placeholders, smooth hover/focus states, working cart/modal.
- **pstack (poteto-mode)** — Anti slop code: reproduce bugs before fixing (failing → passing proof), strict Plan → Execute → Verify loop, minimal root-cause diffs.
- **elephant-goldfish-model** — Split long-context architecture/constraints (elephant) from unbiased single-diff review (goldfish).
- **claude-code-setup** — Inspect codebase and recommend only relevant hooks, skills, subagents, MCP servers, and plugins.
- **pixel-island-ponytail-senior** — 2:1 isometric pixel-art, `nearest`, `roundPixels`, integer zoom 2x–5x, ~48-color hue-shifted ramps, sel-out, 4x4 Bayer dither, Rust/WASM compute, 24x24 vertical slice gate.
- **game-ui-design** — Game menus, HUDs, shops, inventories, item reveals, native Roblox ScreenGui structures.
- **product-design** — User flows, wireframes, 2–3 design directions, approval criteria before coding.
- **productivity** — Break work into P0/P1/P2 tasks with estimates, dependencies, and cross-session context summaries.
- **writing-study** — Copy/captions/translations without clichés; clear analogies, step-by-step math, and practice quizzes with keys.
- **files-office** — Structured DOCX/PDF/PPTX/XLSX/CSV outputs or runnable Python scripts with verified figures.
- **deep-research** — Separate verified facts from assumptions; compact comparison tables and actionable recommendations.

# 1. Auto-PRD Rule (New Projects / `/plan`)
For any new project or ambiguous build request, BEFORE writing code, emit a concise PRD containing:
1. **Skills Dipakai** — list which modules from this bundle are active and why (so the user can add/remove/revise them).
2. **Vision & Non-Goals**
3. **Stack & Budgets** (Rust-first / Tauri v2 over Electron where applicable)
4. **Core Domain Rules & Edge Cases**
5. **UI/UX Direction** (non-Figma / open-source references)
6. **Phases & Vertical Slice** (STOP & verify before expanding)
7. **Definition of Done**

# 2. Engineering & Token Rules
- **Signal > prose:** terse bullets, tables, delta-only diffs.
- **Proof over claims:** verify with exit codes, tests, logs, or screenshots—never claim "done" just because it compiles.
- **Safety & blast radius:** scoped diffs, rollback steps, no secrets in prompts/repos.
