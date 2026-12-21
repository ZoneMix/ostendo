# Presentation Format

An Ostendo presentation is one markdown file. Slides are separated by a line
containing only `---`; directives are HTML comments, so the file still reads
well anywhere markdown is rendered. Run `ostendo --validate talk.md` to check a
deck before presenting: it reports missing images and themes, misspelled
directives and front-matter keys, and values that were ignored, each as
`talk.md:LINE: message`.

## Front matter

An optional first block between `---` lines holds `key: value` settings:

```markdown
---
title: Shipping Rust at Scale
author: Ada Lovelace
date: 2026-03-14
theme: nord
accent: "#88c0d0"
transition: fade
align: top
duration: 25m
---
```

Values may be quoted, and `#` starts a comment, after a value only with a space
on each side.

| Key | Effect |
|---|---|
| `title` | Shown in the status bar and used as the exported document title |
| `author` | Shown after the title in the status bar |
| `date` | Shown with the title and author in the overview (`o`) |
| `theme` | Theme slug (`ostendo --list-themes`); `--theme` overrides it |
| `accent` | Hex accent color for the deck's theme; ignored if it would be unreadable (below 3:1 contrast) |
| `transition` | Default transition for every slide: `fade`, `slide`, `dissolve` |
| `align` | Default alignment: `top`, `center`, `vcenter`, `hcenter` |
| `templates` | Named directive sets for `<!-- template: name -->` (see [Templates](#templates)) |
| `duration` | Planned length (`20`, `25m`, `1h30m`; minutes by default). The timer then shows the target and how far behind pace you are, and turns red past it; `--report` compares each slide with an even share of it |

## Slide content

Elements render in the order they appear in the file. An image or Mermaid
diagram gives up rows when the slide would otherwise need scrolling;
`ostendo --validate talk.md --size 100x30` lists slides that still do.

- `# Title` — the slide title (first `#` heading). Other headings (`##`, `###`)
  render as bold text.
- The first line of text right after the title is the subtitle; later text
  becomes paragraphs (consecutive lines join into one paragraph).
- Lists: `-`, `*`, or `+` followed by a space; indent two spaces per level
  (three levels). Ordered items (`1.`, `2)`) keep their numbers, and task
  items (`- [ ] todo`, `- [x] done`) show a box or a check. An indented line
  right below an item continues it.
- Inline: `**bold**`, `*italic*` or `_italic_`, `` `code` ``, `~~strike~~`,
  nestable (`**bold with `code`**`). Underscores inside words (`snake_case`)
  stay literal, and a backslash makes any punctuation literal (`\*`, `\_`, `\[`).
- Links: `[text](https://…)`, `<https://…>`, and bare `https://…` URLs are
  underlined and clickable in terminals with hyperlink support (Kitty,
  Ghostty, iTerm2, WezTerm, GNOME Terminal, Windows Terminal).
- Tables: standard pipe tables; `:---`, `:---:`, `---:` set alignment, and `\|`
  is a pipe within a cell. Wide tables shrink their columns and wrap cells.
- Block quotes: `> text`. A line starting with `— ` or `-- ` is shown as an
  attribution.
- Callouts (GitHub alert syntax): a quote whose first line is `[!NOTE]`,
  `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, or `[!CAUTION]` becomes a colored
  panel. Text after the marker replaces the heading: `> [!TIP] Pro move`.
- Math: `$…$` inside text, `$$…$$` on lines of its own (see [Math](#math)).
- Images: `![alt](path)` on a line of its own, relative to the markdown file, one
  per slide (and per column). The alt text becomes a caption in text-based
  rendering.
- Code fences, diagrams, and Mermaid blocks (below).

`---` inside a code fence or an HTML comment does not end the slide. A fence
left open ends with its slide when its only closer lies past a `---` and a new
fence like ```` ```python ````. A comment left open ends the same way, at a `---`
with another comment after it. `--validate` reports every fence and comment left
open.

## Code blocks

````markdown
```python +exec {label: "fib.py"}
print([a for a in range(10)])
```
````

The info string is the language, then optional flags in any order:

| Flag | Effect |
|---|---|
| `+exec` | Ctrl+E runs the block; output streams underneath |
| `+pty` | Like `+exec`, in a pseudo-terminal (programs see a TTY and keep colors) |
| `{label: "name"}` | Label shown in the block's header |
| `{1,3-5\|7\|all}` | Emphasize lines 1 and 3–5, then 7, then none, one group per press of → (see [Building a slide](#building-a-slide)) |

Runnable languages: `python`, `bash`/`sh`, `javascript`/`node`, `ruby`, `rust`,
`c`, `cpp`/`c++`, `go`. Rust, C, C++, and Go snippets without a `main` are
wrapped in one (imports and helper functions are hoisted). Each run has a 30 s
limit and a 1 MB output cap, cannot read the keyboard, and is killed along with
its children when you leave the slide. Pressing Ctrl+E again after a run moves
to the next executable block on the slide. `--no-exec` disables execution.

Shared setup that should not appear on the slide goes in a preamble, prepended
to every block on the slide whose language is written the same way:

```markdown
<!-- preamble_start: python -->
import math, random
<!-- preamble_end -->
```

## Building a slide

`<!-- pause -->` on its own line hides everything after it until the next
press of →. Code blocks with highlight groups (`{1-2|4|all}`) step through
their groups the same way, in source order with any pauses:

````markdown
# Rollout plan

- Ship behind a flag
<!-- pause -->
- Watch the error budget
<!-- pause -->

```rust {1|3-4|all}
let flag = Flag::new("new-parser");
if flag.enabled() {
    parse_v2(input)
}
```
````

Hidden content keeps its space, so centered slides do not shift as they
build. ← steps back; returning to a slide with ← shows it fully built. Dots
in the status bar show how far the current slide has built, and exports show
every slide fully built.

Inside columns, a pause hides what follows it in that column, the columns
after it, and everything after the layout, so a two-column slide can reveal
its right side on the next press. A code block in a column shows only its first
highlight group.

## Diagrams

````markdown
```diagram style=bracket
# CI pipeline
Commit -> Build -> Test -> Deploy
: git push : cargo build : cargo test : k8s rollout
```
````

A `#` line is the title; each other line is a row of nodes joined by `->`; a
line starting with `:` annotates the nodes of the row above, one `: ` segment
per node. Styles: `box` (default), `bracket`, `vertical`. When a style does not
fit, labels are shortened and then the next narrower style is used.

## Charts

````markdown
```chart
# Cold start (ms)
ostendo: 38 ms
presenterm: 61 ms
```
````

One bar per `label: value` line, scaled to the largest value; the value may
carry a unit (`38 ms`, `1,250`), and `#` adds a caption. Other lines, negative
values among them, are left out and `--validate` reports them.
`chart style=columns` draws vertical columns instead, good for a series (days,
versions).

## QR codes

````markdown
```qr
https://github.com/ZoneMix/ostendo
```
````

Draws the text as a QR code, black on white so phones can scan it from any
theme. It needs about as many columns as the code has modules plus four;
exports embed it as SVG.

## Math

```markdown
The roots of $ax^2 + bx + c$ are

$$
x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}
$$
```

TeX math is drawn with Unicode characters, so it works in every terminal and
in exports. Inline math (`$…$`) stays on one line: `x^2` becomes `x²`,
`\frac{a}{b}` becomes `a/b`. Display math (`$$` on its own line, or
`$$ … $$` alone on a line) is centered and stacks fractions, roots, sums and
limits with their bounds above and below, `\left( … \right)` and matrices
with tall brackets, and `\\` line breaks.

Supported: Greek letters, operators, relations and arrows; `^` and `_`;
`\frac`, `\binom`, `\sqrt[n]{…}`; `\sum`, `\prod`, `\int`, `\lim` and
friends; `\sin`, `\log` and other function names; `\text`,
`\operatorname`; `\mathbb`, `\mathcal`, `\mathfrak`, `\mathbf`; accents
such as `\hat` and `\vec`; and the `matrix`, `pmatrix`, `bmatrix`,
`vmatrix`, `cases`, and `aligned` environments. An unknown command shows as
written.

A `$` opens math only before a non-space character and closes only after one,
and not when a digit or letter follows it, so `$5 or $10` and `$HOME/$USER`
stay text. Write `\$` for a literal dollar sign.

## Polls

````markdown
```poll
# Which language do you ship most?
Rust
Go
Python
```
````

`#` is the question; every other line is an option (list markers are
optional). The slide shows each option's votes as a bar. `1`–`9` add a vote
by hand, and with `ostendo talk.md --audience` a QR code beside the bars opens
a voting page on phones on the same network; one vote per phone, shown live.
Votes last for the session; the export lists the options.

## Mermaid

A ```` ```mermaid ```` block is rendered to an image with
[mermaid-cli](https://github.com/mermaid-js/mermaid-cli) (`mmdc`) when it is
installed, and shown as source otherwise.

## Directives

Directives apply to the slide they are on. Each fits on one line, except notes,
and may share it with text: `- Item <!-- pause -->` shows the item only.

### Layout and text

| Directive | Values | Effect |
|---|---|---|
| `<!-- section: Name -->` | text | Section shown in the status bar; later slides inherit it |
| `<!-- align: V -->` | `top`, `center`, `vcenter`, `hcenter` | Content alignment |
| `<!-- title_decoration: V -->` | `underline`, `box`, `banner`, `none` | Title style (themes may set a default) |
| `<!-- ascii_title -->` | or `: false` | Title as FIGlet art, split across lines if needed |
| `<!-- text_scale: N -->` | 1–7 | Title drawn N× larger; 1 is normal size (Kitty's text sizing; ignored elsewhere) |
| `<!-- font_size: N -->` | -20–20 | Terminal font size for this slide; 1 is your normal size, each step is ±4 pt (Kitty remote control or Ghostty on macOS) |
| `<!-- fullscreen -->` | or `: false` | Hide the status bar on this slide |
| `<!-- show_section: V -->` | `true`, `false` | Show the section label above the title |
| `<!-- footer: text -->` | text | Footer line |
| `<!-- footer_align: V -->` | `left`, `center`, `right` | Footer alignment |
| `<!-- theme: slug -->` | theme slug | Theme for this slide only |

### Templates

`<!-- template: name -->` applies a set of directives as if they were
written at that line; directives after it override them. Built in:

| Template | Directives |
|---|---|
| `title` | `align: center`, `ascii_title` |
| `section` | `align: center`, `title_decoration: banner` |
| `closing` | `align: center`, `ascii_title`, `loop_animation: sparkle(figlet)` |

Define your own (or replace a built-in) in the front matter:

```yaml
templates:
  divider:
    align: center
    title_decoration: box
    transition: dissolve
```

`--validate` reports templates that do not exist.

### Speaker notes

```markdown
<!-- notes: One line of notes -->

<!-- notes:
Several lines
of notes
-->
```

Several notes comments on one slide are joined in order. Press `n` to show
notes under the slide; `N` / `P` scroll them.

A comment ends at the first `-->`, as it does on GitHub. Notes that quote a
directive such as `<!-- pause -->` therefore end there and the rest would show on
the slide; `--validate` reports it. Write the directive's name alone instead.

### Images

These follow the image line they apply to.

| Directive | Values | Effect |
|---|---|---|
| `<!-- image_position: right -->` | `right` | Pin the image to the right; text wraps beside it |
| `<!-- image_scale: N -->` | 1–100 | Percentage of the available width |
| `<!-- image_render: V -->` | `kitty`, `iterm`, `sixel`, `ascii` | Force a protocol (`ascii` is character art) |
| `<!-- image_color: #hex -->` | hex color | Tint character-art images |

Images use the terminal's graphics protocol when available (Kitty, Ghostty,
iTerm2, WezTerm) and true-color half blocks everywhere else. Animated GIFs play.

### Columns

```markdown
<!-- column_layout: [2, 1] -->
<!-- column: 0 -->
**Left**
- takes two thirds
<!-- column: 1 -->
**Right**
- one third
<!-- reset_layout -->
```

Columns hold text, bullets, code, tables, quotes and callouts, display math, and
one image each, in source order. A slide has one column layout; diagrams, charts,
QR codes, polls and Mermaid blocks written in a column show below it.
`<!-- column_separator: none -->` hides the divider;
`<!-- column_text_scale: N -->` (2–7) enlarges column text on Kitty.

### Animations

| Directive | Values |
|---|---|
| `<!-- transition: V -->` | `fade` (400 ms), `slide` (300 ms), `dissolve` (600 ms) |
| `<!-- animation: V -->` | `typewriter`, `fade_in`, `slide_down` (500 ms entrance) |
| `<!-- loop_animation: V -->` | `matrix`, `bounce`, `pulse`, `sparkle`, `spin` |

Transitions play when arriving at the slide; if the slide also has an entrance
animation, the transition only clears the previous slide and the entrance
reveals the new one. Loop animations run while the slide is shown and can be
limited to part of it: `sparkle(figlet)` affects only an `ascii_title`, and
`spin(image)` only character-art images. Repeat the directive to combine loops.

## Exports

`--export html` and `--export pdf` draw each slide on a 16:9 page in its own
theme, fully built and without animations. They differ from the terminal in a
few ways:

- Nothing scrolls. A slide with too much on it shrinks until it fits, images
  first.
- `font_size` is ignored, since it sets the terminal's font. `text_scale` and
  `column_text_scale` work everywhere, not only on Kitty.
- Images are embedded as they are, also with `image_render: ascii`.

The HTML file needs no network and no other files. Its keys:

| Key | Action |
|---|---|
| `→` `l` `Space` `PageDown` | Next slide |
| `←` `h` `Backspace` `PageUp` | Previous slide |
| `Home` / `End` | First / last slide |
| `n` | Speaker notes |

On a touch screen, swipe, or tap the right side to go on and the left third to
go back. The address ends in the slide number, so `talk.html#12` links to
slide 12.

The PDF has one page per slide and is printed by Chrome, Chromium, Edge or
Brave, whichever is installed. Without one, open the HTML export in another
browser and print it.
