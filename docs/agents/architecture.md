# Ostendo Module Map and Navigation (Agent Reference)

## Module Map (`src/`)

| Path | Responsibility |
| --- | --- |
| `main.rs` | CLI (`clap`), `--validate`, `--list-themes`, export, launching presenter |
| `markdown/split.rs`, `comments.rs`, `parser.rs`, `regex_patterns.rs`, `inline.rs`, `tables.rs` | Front matter, slide boundaries, HTML comments, regex patterns (`LazyLock`), inline styles, tables |
| `presentation/slide.rs`, `state.rs`, `rehearsal.rs` | `Slide`/`Block` model, saved presentation JSON state, timed `--report` |
| `render/engine/mod.rs`, `types.rs`, `input.rs`, `navigation.rs`, `state.rs` | `Presenter`, shared engine types (`PresenterConfig`, `Layout`, `SlideFrame`), event loop, keys, `:` commands, themes, toggles |
| `render/engine/actions.rs`, `frame.rs`, `blocks.rs`, `columns.rs`, `figures.rs` | Code exec, hot reload, remote, layout cache, elements, charts/QR |
| `render/engine/compose.rs`, `chrome.rs`, `display.rs`, `images.rs`, `palette.rs`, `ansi.rs`, `font.rs`, `terminal.rs`, `record.rs` | Screen composition, status/help/overview, row-diffing writer, image/GIF/Mermaid cache, SGR parsing, per-slide font, terminal lifecycle, asciicast |
| `render/engine/tests.rs` | Headless `Presenter` behavioral tests (`presenter()`, `screen()`); binary tests live in `tests/*.rs` |
| `render/animation/`, `render/layout.rs`, `render/text.rs` | Transitions/entrances/loops; `WindowSize` (cells/pixels); `StyledLine`/`StyledSpan` wrapping |
| `terminal/protocols.rs`, `ascii_art.rs` | Image/font protocol detection; half-block/ASCII fallback |
| `image_util/`, `diagram/`, `math.rs` | Image decoding/Kitty/Mermaid; diagram DSL; TeX-to-Unicode math |
| `code/` | Sandboxed code execution, PTY, syntax highlighting |
| `export/` | HTML (`html.rs`, `html/` with its page style and script), PDF, and PowerPoint (`pptx.rs`, `zip.rs`) export |
| `remote/` | WebSocket remote server/UI and audience poll voting (`audience.rs`, `vote.html`); `page_stub.js` runs their pages in tests |
| `theme/`, `watch.rs` | Theme registry (`themes/*.yaml` embedded by `build.rs`); file watcher |

## Where to Start by Task

| Task | Entry Path |
| --- | --- |
| New directive | `markdown/parser.rs` (`slide_directive`) -> `presentation/slide.rs` -> `docs/PRESENTATION_FORMAT.md` |
| New slide element | `presentation/slide.rs` (`Block`) -> `markdown/parser.rs` -> `render/engine/blocks.rs` or `figures.rs` -> `frame.rs` -> `export/html.rs` -> `navigation.rs` (`searchable`) |
| Build steps / pauses | `presentation/slide.rs` (`Step`) -> `frame.rs` (`conceal`) -> `navigation.rs` |
| New animation | `render/animation/` |
| Key binding | `render/engine/input.rs` (`normal_key`) -> `chrome.rs` help -> `README.md` |
| Status bar | `render/engine/chrome.rs` (`status_bar`) |
| Image protocol | `terminal/protocols.rs` -> `image_util/render.rs` -> `render/engine/display.rs` |
| New theme | `themes/*.yaml` (consult `theme-authoring` skill) |
| Export format | `export/` |
| Full feature check deck | `presentations/examples/test_presentation.md` (`FEATURE:` / `EXPECTED:` / `VERIFY:` speaker notes) |
