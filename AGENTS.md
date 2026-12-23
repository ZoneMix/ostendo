# Ostendo Agent Guide

Terminal presentation tool: markdown in, slides out. Rust, GPL-3.0-only (`ZoneMix/ostendo`).

## Context Pointers

- **Module map and task-to-file index**: read `docs/agents/architecture.md`.
- **Slide syntax, directives, and themes**: read `docs/PRESENTATION_FORMAT.md` and `docs/THEME_GUIDE.md`.
- **Threat model and execution sandbox**: read `SECURITY.md`.
- **Human docs index**: `README.md` and `docs/README.md`.
- **Issue tracking**: `docs/agents/issue-tracker.md`.
- **Repo skills** (`.claude/skills/`): `lean-audit`, `presentation-format`, `theme-authoring`, `demo-scripts`.

## Lean Code Gate (Mandatory)

Apply `.claude/skills/lean-audit/SKILL.md` before writing, modifying, or reviewing code, tests, comments, or docs:

- **Code**: Keep only what a current caller or user-visible behavior needs; reuse existing helpers; avoid `#[allow(dead_code)]`, speculative variants, or test-only `pub(crate)`.
- **Tests**: Test through public contracts (`parse_presentation()`, render/export functions, headless `Presenter` in `render/engine/tests.rs`, or CLI) rather than private helpers. Every bug fix gets one regression test that fails before the fix.
- **Comments and docs**: Explain why, never what; avoid hardcoded counts (lines, tests, files); keep one source per fact.

## Rendering Pipeline

```
markdown -> markdown::parse_presentation() -> Presenter::run()
         -> Presenter::slide_frame() [cached by FrameKey]
         -> compose() -> Screen -> Display::present() [row-diffed synchronized update]
```

Help and overview screens build via `chrome.rs` and flow through the same `Display`.

## Hard Invariants

- Write to the terminal strictly inside `Presenter::render` and `TerminalGuard` enter/restore in `terminal.rs` (`--validate --size` uses a headless `Presenter` and prints only its report).
- Include every layout input in `FrameKey` or call `invalidate()` to bump `generation`.
- Keep animation functions pure (`&[StyledLine]` -> new buffer) and preserve `line.content_type` during alignment.
- Place images in `Screen` (never write directly); `Display` owns Kitty placements.
- Measure text by display width (`unicode-width`); byte-slice user text only at indices from `find`, regex matches, `char_indices`, or `truncate_to_width`.
- Treat program output as untrusted (`ansi.rs` keeps SGR and strips other escapes). Code execution enforces its own process group (Unix only), 30s timeout, 64 KB input, 1 MB output, no stdin (`--no-exec` disables, `--remote-exec` gates WebSocket).
- Use `anyhow::Result` for fallible paths; avoid `.unwrap()` on user markdown, terminal, filesystem, or network data. Prefer `pub(crate)`.
- Built-in themes must pass WCAG 2.0 contrast (`text:bg >= 4.5`, `accent:bg >= 3.0`).
- `font_size` directive spans `-20..=20` (`1` = terminal default, 4 pt/step); `]`/`[` saves per presentation.
- `.claude/settings.json` enforces deny rules and pre-push/turn-end verification hooks (requires `jq`). Work on feature branches and open a PR into `main` for feature work.

## Verification

All four checks plus example validation must pass before committing (CI runs them with `RUSTFLAGS=-D warnings`):

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
scripts/suppression-ratchet.sh
for deck in presentations/examples/*.md; do cargo run -q -- --validate "$deck"; done
```

`scripts/suppression-ratchet.sh` caps lint suppression markers per file (Rust allow attributes included) against `.suppression-baseline`; fix the lint instead of adding one.
