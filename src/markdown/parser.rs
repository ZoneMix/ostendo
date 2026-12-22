//! Markdown presentation parser: front matter, `---` slide separators, `<!-- name: value -->`
//! directives, and the markdown subset the renderer draws.

use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::presentation::{
    Block, BlockQuote, Bullet, Callout, Chart, CodeBlock, ColumnContent, ColumnImage, ColumnItem,
    ColumnLayout, DiagramBlock, DiagramStyle, ExecMode, FooterAlign, ImagePosition,
    ImageRenderMode, MermaidBlock, Poll, PresentationMeta, Slide, SlideAlignment, SlideImage, Step,
    Table, Warning,
};
use crate::render::animation::{
    parse_entrance, parse_loop_animation, parse_transition, LoopAnimation,
};

use super::comments::{comments, opens_comment};
use super::regex_patterns::*;
use super::split::{split_front_matter, split_slides, Fence};
use super::tables::{parse_table_alignments, parse_table_cells, TableParseState};

pub use super::inline::parse_inline_formatting;

/// Guards against runaway memory use on malformed or generated input.
const MAX_SLIDES: usize = 10_000;

/// Parses a whole deck. `base_dir` resolves relative image paths.
pub fn parse_presentation(
    source: &str,
    base_dir: Option<&Path>,
) -> Result<(PresentationMeta, Vec<Slide>)> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let lines: Vec<&str> = source.lines().collect();
    let (front_matter, body) = split_front_matter(&lines);
    let body_start = lines.len() - body.len();
    let mut meta = front_matter
        .map(|fm| parse_front_matter(fm, body_start - fm.len()))
        .unwrap_or_default();

    let mut slides: Vec<Slide> = Vec::new();
    let mut section = String::new();
    for range in split_slides(body) {
        let block = &body[range.clone()];
        if block.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        if slides.len() == MAX_SLIDES {
            anyhow::bail!("Presentation exceeds maximum of {} slides", MAX_SLIDES);
        }
        let builder = SlideBuilder::new(slides.len() + 1, base_dir, &meta.templates);
        let first_line = body_start + range.start + 1;
        let (mut slide, warnings) = parse_slide(builder, block, first_line, &section);
        slide.line = first_line;
        section.clone_from(&slide.section);
        slides.push(slide);
        meta.warnings.extend(warnings);
    }
    Ok((meta, slides))
}

/// `first_line` is the 1-based file line of `lines[0]`, for warnings.
fn parse_front_matter(lines: &[&str], first_line: usize) -> PresentationMeta {
    let mut meta = PresentationMeta::default();
    let mut warnings = Vec::new();
    // Inside `templates:`, an indented `name:` starts a template and deeper
    // `directive: value` lines fill it.
    let mut in_templates = false;
    let mut template: Option<(usize, String)> = None;
    for (i, line) in lines.iter().enumerate() {
        let Some(caps) = FRONT_MATTER_KV_RE.captures(line.trim()) else {
            continue;
        };
        let mut warn = |msg: String| {
            warnings.push(Warning {
                line: first_line + i,
                message: msg,
            })
        };
        let val = front_matter_value(&caps[2]).to_string();
        let indent = line.len() - line.trim_start().len();
        let indented = indent > 0;
        if indented && in_templates {
            match &template {
                Some((name_indent, name)) if indent > *name_indent => {
                    let entry = meta.templates.entry(name.clone()).or_default();
                    entry.push((caps[1].to_string(), (!val.is_empty()).then_some(val)));
                }
                _ => {
                    template = Some((indent, caps[1].to_string()));
                    meta.templates.entry(caps[1].to_string()).or_default();
                }
            }
            continue;
        }
        in_templates = !indented && &caps[1] == "templates";
        template = None;
        let valid = match &caps[1] {
            "title" => {
                meta.title = val;
                true
            }
            "author" => {
                meta.author = val;
                true
            }
            "date" => {
                meta.date = val;
                true
            }
            "accent" => {
                let valid = crate::theme::colors::hex_to_color(&val).is_some();
                meta.accent = val;
                valid
            }
            "transition" => {
                let valid = parse_transition(&val).is_some();
                meta.transition = val;
                valid
            }
            "theme" => {
                meta.theme = (!val.is_empty()).then_some(val);
                true
            }
            "align" | "alignment" => {
                meta.default_alignment = parse_alignment(&val);
                meta.default_alignment.is_some()
            }
            "duration" => {
                meta.duration = parse_duration(&val);
                meta.duration.is_some()
            }
            "templates" => true,
            key => {
                warn(unknown("front matter key", key, FRONT_MATTER_KEYS));
                continue;
            }
        };
        if !valid {
            warn(format!(
                "invalid value '{}' for '{}'",
                caps[2].trim(),
                &caps[1]
            ));
        }
    }
    meta.warnings = warnings;
    meta
}

/// A value without its quotes or a trailing ` # comment`.
fn front_matter_value(raw: &str) -> &str {
    let raw = raw.trim();
    let quoted = ['"', '\''].iter().find_map(|&quote| {
        let (inner, rest) = raw.strip_prefix(quote)?.split_once(quote)?;
        let rest = rest.trim();
        (rest.is_empty() || rest.starts_with('#')).then_some(inner)
    });
    quoted.unwrap_or_else(|| {
        // The spaces keep `#88c0d0` and `Rust #1` whole.
        let end = raw.find(" # ").unwrap_or(raw.len());
        raw[..end].trim_end()
    })
}

pub(super) const FRONT_MATTER_KEYS: &[&str] = &[
    "title",
    "author",
    "date",
    "accent",
    "transition",
    "theme",
    "align",
    "duration",
    "templates",
];

/// Every `<!-- name -->` the parser acts on, for spelling suggestions.
const DIRECTIVES: &[&str] = &[
    "notes",
    "pause",
    "template",
    "preamble_start",
    "image_position",
    "image_render",
    "image_scale",
    "image_color",
    "column_layout",
    "column",
    "reset_layout",
    "column_separator",
    "column_text_scale",
    "section",
    "ascii_title",
    "font_size",
    "text_scale",
    "footer",
    "footer_align",
    "align",
    "title_decoration",
    "transition",
    "animation",
    "loop_animation",
    "fullscreen",
    "show_section",
    "auto_advance",
    "theme",
];

/// "unknown directive 'algn' (did you mean 'align'?)".
pub(crate) fn unknown(what: &str, name: &str, known: &[&str]) -> String {
    match closest(name, known) {
        Some(k) => format!("unknown {what} '{name}' (did you mean '{k}'?)"),
        None => format!("unknown {what} '{name}'"),
    }
}

/// The entry of `known` within two edits of `name`.
fn closest<'a>(name: &str, known: &[&'a str]) -> Option<&'a str> {
    known
        .iter()
        .map(|&k| (strsim::levenshtein(name, k), k))
        .min()
        .filter(|&(distance, _)| distance <= 2)
        .map(|(_, k)| k)
}

/// `20` (minutes), `45m`, `45min`, `1h`, `1h30m`.
fn parse_duration(value: &str) -> Option<std::time::Duration> {
    let v = value.to_lowercase().replace(' ', "");
    let (hours, rest) = match v.split_once('h') {
        Some((h, rest)) => (h.parse::<f64>().ok()?, rest),
        None => (0.0, v.as_str()),
    };
    let rest = rest.trim_end_matches("min").trim_end_matches('m');
    let minutes = if rest.is_empty() {
        0.0
    } else {
        rest.parse::<f64>().ok()?
    };
    let secs = (hours * 60.0 + minutes) * 60.0;
    std::time::Duration::try_from_secs_f64(secs)
        .ok()
        .filter(|d| !d.is_zero())
}

fn parse_alignment(value: &str) -> Option<SlideAlignment> {
    match value {
        "top" => Some(SlideAlignment::Top),
        "center" => Some(SlideAlignment::Center),
        "vcenter" => Some(SlideAlignment::VCenter),
        "hcenter" => Some(SlideAlignment::HCenter),
        _ => None,
    }
}

fn parse_clamped(value: &str, min: i64, max: i64) -> Option<i64> {
    value.parse::<i64>().ok().map(|n| n.clamp(min, max))
}

/// `sparkle` or `sparkle(figlet)`.
fn parse_loop_directive(value: &str) -> Option<(LoopAnimation, Option<String>)> {
    let (name, target) = match value.split_once('(') {
        Some((name, rest)) => {
            let target = rest.strip_suffix(')')?;
            if !matches!(target, "figlet" | "image") {
                return None;
            }
            (name, Some(target.to_string()))
        }
        None => (value, None),
    };
    Some((parse_loop_animation(name)?, target))
}

/// Directives that only set a `Slide` field. Returns `None` for an unknown
/// name and `Some(false)` for a value that was ignored.
fn slide_directive(s: &mut Slide, name: &str, value: Option<&str>) -> Option<bool> {
    let v = value.unwrap_or("");
    let text = || (!v.is_empty()).then(|| v.to_string());
    Some(match name {
        "section" => {
            if !v.is_empty() {
                s.section = v.to_string();
            }
            !v.is_empty()
        }
        "ascii_title" => {
            let on = value.map_or(Some(true), parse_bool);
            s.ascii_title = on.unwrap_or(s.ascii_title);
            on.is_some()
        }
        "font_size" => set(&mut s.font_size, parse_clamped(v, -20, 20).map(|n| n as i8)),
        "text_scale" => set(&mut s.text_scale, parse_clamped(v, 1, 7).map(|n| n as u8)),
        "footer" => {
            s.footer = Some(v.to_string());
            true
        }
        "footer_align" => {
            let align = match v {
                "left" => FooterAlign::Left,
                "center" => FooterAlign::Center,
                "right" => FooterAlign::Right,
                _ => return Some(false),
            };
            s.footer_align = align;
            true
        }
        "align" => set(&mut s.alignment, parse_alignment(v)),
        "title_decoration" => {
            let valid = matches!(v, "underline" | "box" | "banner" | "none");
            if valid {
                s.title_decoration = text();
            }
            valid
        }
        "transition" => set(&mut s.transition, parse_transition(v)),
        "animation" => set(&mut s.entrance_animation, parse_entrance(v)),
        "loop_animation" => {
            let animation = parse_loop_directive(v);
            let valid = animation.is_some();
            s.loop_animations.extend(animation);
            valid
        }
        "fullscreen" => set(&mut s.fullscreen, value.map_or(Some(true), parse_bool)),
        "show_section" => set(&mut s.show_section, parse_bool(v)),
        "auto_advance" => set(&mut s.auto_advance, parse_auto_advance(v)),
        "theme" => set(&mut s.theme_override, text()),
        _ => return None,
    })
}

/// Overwrites `field` only when the directive value parsed; returns whether it did.
fn set<T>(field: &mut Option<T>, value: Option<T>) -> bool {
    let parsed = value.is_some();
    if parsed {
        *field = value;
    }
    parsed
}

fn parse_auto_advance(value: &str) -> Option<f64> {
    let v = value.trim().to_lowercase();
    if let Some(pos) = v.find('m') {
        let minutes: f64 = v[..pos].parse().ok()?;
        let rest = v[pos + 1..].trim_end_matches('s');
        let secs: f64 = if rest.is_empty() {
            0.0
        } else {
            rest.parse().ok()?
        };
        return Some(minutes * 60.0 + secs);
    }
    let rest = v.trim_end_matches('s');
    if rest.is_empty() {
        return None;
    }
    rest.parse::<f64>().ok().filter(|&n| n > 0.0)
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `# Title` plus `label: value` lines; the value is the leading number of
/// what follows the last colon that has one, so units and notes may follow it.
/// Also returns the indexes of the lines that are neither.
fn parse_chart(source: &str, columns: bool) -> (Chart, Vec<usize>) {
    let mut chart = Chart {
        title: None,
        bars: Vec::new(),
        columns,
    };
    let mut ignored = Vec::new();
    for (i, line) in source.lines().map(str::trim).enumerate() {
        let bar = line.rmatch_indices(':').find_map(|(colon, _)| {
            let shown = line[colon + 1..].trim();
            let number: String = shown
                .chars()
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
                .filter(|&c| c != ',')
                .collect();
            let value = number.parse::<f64>().ok()?;
            Some((line[..colon].trim().to_string(), value, shown.to_string()))
        });
        if let Some(title) = line.strip_prefix("# ") {
            chart.title = Some(title.trim().to_string());
        } else if let Some(bar) = bar {
            chart.bars.push(bar);
        } else if !line.is_empty() {
            ignored.push(i);
        }
    }
    (chart, ignored)
}

/// `# question`, then an option per line; list markers are optional.
fn parse_poll(source: &str) -> Poll {
    let mut poll = Poll {
        question: String::new(),
        options: Vec::new(),
    };
    for line in source.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match line.strip_prefix("# ") {
            Some(question) => poll.question = question.trim().to_string(),
            None => {
                let option = LIST_ITEM_RE
                    .captures(line)
                    .and_then(|c| c.get(3))
                    .map_or(line, |m| m.as_str().trim());
                poll.options.push(option.to_string());
            }
        }
    }
    poll
}

/// Directive sets available to every deck; a deck's own template of the same
/// name wins.
fn builtin_template(name: &str) -> Option<&'static [(&'static str, Option<&'static str>)]> {
    Some(match name {
        "title" => &[("align", Some("center")), ("ascii_title", None)],
        "section" => &[
            ("align", Some("center")),
            ("title_decoration", Some("banner")),
        ],
        "closing" => &[
            ("align", Some("center")),
            ("ascii_title", None),
            ("loop_animation", Some("sparkle(figlet)")),
        ],
        _ => return None,
    })
}

/// `[!TIP]` or `[!tip] Custom heading` opening a quote.
fn callout_marker(line: &str) -> Option<(Callout, String)> {
    let rest = line.trim().strip_prefix("[!")?;
    let (kind, heading) = rest.split_once(']')?;
    let kind = match kind.to_ascii_lowercase().as_str() {
        "note" => Callout::Note,
        "tip" => Callout::Tip,
        "important" => Callout::Important,
        "warning" => Callout::Warning,
        "caution" => Callout::Caution,
        _ => return None,
    };
    let heading = heading.trim();
    let heading = if heading.is_empty() {
        kind.name()
    } else {
        heading
    };
    Some((kind, heading.to_string()))
}

/// The text after `$$` when `line` starts display math: `$$` alone, `$$ tex`,
/// or `$$ tex $$`. A `$$` further in leaves the line to inline math, and
/// `$$$` is text.
fn opens_math(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("$$")?;
    let inner = rest.strip_suffix("$$").unwrap_or(rest);
    (!rest.starts_with('$') && !inner.contains("$$")).then_some(rest)
}

/// `Path::join` keeps absolute paths as they are.
fn resolve_path(base_dir: Option<&Path>, path: &str) -> PathBuf {
    base_dir.map_or_else(|| PathBuf::from(path), |base| base.join(path))
}

/// Info string: first word is the language (`diagram` selects the diagram engine), plus
/// optional `+exec`/`+pty`, `style=<name>`, `{label: "..."}` and `{1,3-5|all}` highlights,
/// in any order. Also returns the parts that look like one of these but are not.
fn fence_kind(info: &str) -> (FenceKind, Vec<String>) {
    let label = FENCE_LABEL_RE
        .captures(info)
        .map_or(String::new(), |c| c[1].to_string());
    let info = FENCE_LABEL_RE.replace(info, " ");
    let mut highlights = Vec::new();
    let mut ignored = Vec::new();
    let mut words = Vec::new();
    let mut rest = info.as_ref();
    while let Some((before, after)) = rest.split_once('{') {
        words.extend(before.split_whitespace());
        let (group, tail) = after.split_once('}').unwrap_or((after, ""));
        match parse_highlights(group) {
            Some(groups) => highlights = groups,
            None => ignored.push(format!("{{{group}}}")),
        }
        rest = tail;
    }
    words.extend(rest.split_whitespace());

    let is_flag = |w: &&str| w.starts_with('+') || w.starts_with("style=");
    let language = words.iter().find(|w| !is_flag(w)).copied().unwrap_or("");
    let mut exec_mode = None;
    let mut style = DiagramStyle::Box;
    let mut columns = false;
    for word in words.into_iter().filter(is_flag) {
        match (language, word) {
            ("diagram", "style=box") => style = DiagramStyle::Box,
            ("diagram", "style=bracket") => style = DiagramStyle::Bracket,
            ("diagram", "style=vertical") => style = DiagramStyle::Vertical,
            ("chart", "style=columns") => columns = true,
            (_, "+exec") => exec_mode = Some(ExecMode::Exec),
            (_, "+pty") => exec_mode = Some(ExecMode::Pty),
            _ => ignored.push(word.to_string()),
        }
    }
    let kind = match language {
        "diagram" => FenceKind::Diagram(style),
        "chart" => FenceKind::Chart { columns },
        "qr" => FenceKind::Qr,
        "poll" => FenceKind::Poll,
        _ => FenceKind::Code {
            language: language.to_string(),
            label,
            exec_mode,
            highlights,
        },
    };
    (kind, ignored)
}

/// `1,3-5|7|all`: groups separated by `|`, each `all` or comma-separated lines
/// and ranges. Anything else (such as `label: ...`) is not a highlight spec.
fn parse_highlights(spec: &str) -> Option<Vec<Vec<(usize, usize)>>> {
    spec.split('|')
        .map(|group| {
            let group = group.trim();
            if group == "all" {
                return Some(Vec::new());
            }
            group
                .split(',')
                .map(|item| {
                    let (a, b) = item.split_once('-').unwrap_or((item, item));
                    let (a, b) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
                    (1 <= a && a <= b).then_some((a, b))
                })
                .collect()
        })
        .collect()
}

fn parse_slide(
    mut builder: SlideBuilder,
    lines: &[&str],
    first_line: usize,
    inherited_section: &str,
) -> (Slide, Vec<Warning>) {
    // A `$$` with no closing line is text, so it cannot swallow the slide.
    let last_math_close = lines.iter().rposition(|l| l.trim_end().ends_with("$$"));
    for (i, line) in lines.iter().enumerate() {
        builder.at = first_line + i;
        builder.math_closes_below = last_math_close.is_some_and(|end| end > i);
        builder.comment_opens = opens_comment(&lines[i..]);
        builder.table_starts =
            line.contains('|') && lines.get(i + 1).is_some_and(|l| TABLE_SEP_RE.is_match(l));
        builder.line(line);
    }
    let unclosed = match &builder.open {
        Some(OpenBlock::Fence { at, .. }) => Some((*at, "code block has no closing fence")),
        Some(OpenBlock::Comment { at, .. }) => Some((
            *at,
            "comment has no closing `-->`, so the rest of the slide is hidden",
        )),
        Some(OpenBlock::Preamble { at, .. }) => Some((
            *at,
            "preamble has no `preamble_end`, so the rest of the slide is hidden",
        )),
        Some(OpenBlock::Math(_)) | None => None,
    };
    if let Some((at, message)) = unclosed {
        builder.at = at;
        builder.warn(message.to_string());
    }
    builder.close_open_block();
    let warnings = std::mem::take(&mut builder.warnings);
    let mut slide = builder.finish();
    if slide.section.is_empty() {
        slide.section = inherited_section.to_string();
    }
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(lines, &mut hasher);
    slide.fingerprint = std::hash::Hasher::finish(&hasher);
    (slide, warnings)
}

/// Multi-line constructs that consume lines until their closing marker. One left open at the
/// end of the slide is closed there.
enum OpenBlock {
    Comment {
        at: usize,
        /// Whether it holds speaker notes; its first line of text decides.
        notes: Option<bool>,
        /// A `<!--` was seen inside.
        nested: bool,
    },
    Fence {
        fence: Fence,
        /// Line of the opener, for the warning if it is never closed.
        at: usize,
        kind: FenceKind,
        lines: Vec<String>,
    },
    Preamble {
        at: usize,
        lang: String,
        lines: Vec<String>,
    },
    /// Display math from a line starting `$$` to one ending `$$`.
    Math(Vec<String>),
}

enum FenceKind {
    Code {
        language: String,
        label: String,
        exec_mode: Option<ExecMode>,
        highlights: Vec<Vec<(usize, usize)>>,
    },
    Diagram(DiagramStyle),
    Chart {
        columns: bool,
    },
    Qr,
    Poll,
}

const STRAY_END: &str =
    "`-->` outside a comment: the comment before it ended at an earlier `-->`, so text between them may show on the slide";

/// What the previous line leaves open for a text line to continue.
#[derive(Clone, Copy, PartialEq)]
enum Flow {
    Nothing,
    Paragraph,
    ListItem,
}

struct SlideBuilder<'a> {
    slide: Slide,
    base_dir: Option<&'a Path>,
    templates: &'a HashMap<String, Vec<(String, Option<String>)>>,
    open: Option<OpenBlock>,
    title_found: bool,
    flow: Flow,
    /// Image directives may precede the `![]()` line; kept only once a path is set.
    image: SlideImage,
    /// Column directives may precede `column_layout`; kept only once ratios are set.
    columns: ColumnLayout,
    column: Option<usize>,
    notes: Vec<String>,
    quote: Vec<String>,
    table: Option<TableParseState>,
    /// Indents of the open list items, outermost first; top level is 0.
    list_indents: Vec<usize>,
    /// A later line of the slide ends with `$$`.
    math_closes_below: bool,
    /// The next line is a table's `| --- |` line, so this one is its header.
    table_starts: bool,
    /// Where on this line a comment starts that goes on below it.
    comment_opens: Option<usize>,
    /// File line being parsed, for warnings.
    at: usize,
    warnings: Vec<Warning>,
}

impl<'a> SlideBuilder<'a> {
    fn new(
        number: usize,
        base_dir: Option<&'a Path>,
        templates: &'a HashMap<String, Vec<(String, Option<String>)>>,
    ) -> Self {
        Self {
            slide: Slide {
                number,
                ..Slide::default()
            },
            base_dir,
            templates,
            open: None,
            title_found: false,
            flow: Flow::Nothing,
            image: SlideImage {
                path: PathBuf::new(),
                alt_text: String::new(),
                position: ImagePosition::Below,
                render_mode: ImageRenderMode::Auto,
                scale: 100,
                color_override: String::new(),
            },
            columns: ColumnLayout {
                ratios: Vec::new(),
                contents: Vec::new(),
                separator: true,
                text_scale: None,
            },
            column: None,
            notes: Vec::new(),
            quote: Vec::new(),
            table: None,
            list_indents: vec![0],
            math_closes_below: false,
            table_starts: false,
            comment_opens: None,
            at: 0,
            warnings: Vec::new(),
        }
    }

    fn warn(&mut self, message: String) {
        self.warnings.push(Warning {
            line: self.at,
            message,
        });
    }

    fn line(&mut self, line: &str) {
        let flow = std::mem::replace(&mut self.flow, Flow::Nothing);
        if self.open.is_some() {
            self.continue_open_block(line);
        } else if let Some((fence, info)) = Fence::parse(line) {
            self.flush_quote();
            self.flush_table();
            let (kind, ignored) = fence_kind(info);
            for part in ignored {
                self.warn(format!("ignored '{part}' on a code fence"));
            }
            let lines = Vec::new();
            self.open = Some(OpenBlock::Fence {
                fence,
                at: self.at,
                kind,
                lines,
            });
        } else if let Some(first) = opens_math(line)
            .filter(|rest| rest.trim_end().ends_with("$$") || self.math_closes_below)
        {
            self.open = Some(OpenBlock::Math(Vec::new()));
            self.continue_open_block(first);
        } else {
            self.content_with_comments(line, flow);
        }
    }

    /// Shows what a line holds besides its comments, which act in source order around it.
    fn content_with_comments(&mut self, line: &str, flow: Flow) {
        let mut text = String::new();
        let mut after = Vec::new();
        let mut from = 0;
        let mut leading = false;
        let mut found = comments(line).into_iter().peekable();
        while let Some((start, end)) = found.next() {
            let Some(end) = end.or(self.comment_opens.map(|_| line.len())) else {
                break;
            };
            text.push_str(&line[from..start]);
            from = end;
            let comment = &line[start..end];
            if text.trim().is_empty() {
                leading = true;
                self.comment(comment);
            } else {
                after.push(comment);
            }
            let nested = comment.ends_with("-->") && comment[4..].contains("<!--");
            let stray = found.peek().is_none() && line[end..].trim_end().ends_with("-->");
            if nested {
                self.warn_nested(self.at);
            } else if stray {
                self.warn(STRAY_END.to_string());
            }
            if nested || stray {
                // The rest is most likely more of the comment.
                from = line.len();
                break;
            }
        }
        text.push_str(&line[from..]);
        let text = if leading { text.trim() } else { &text };
        if from == 0 || !text.is_empty() {
            if text.trim_end().ends_with("-->") {
                self.warn(STRAY_END.to_string());
            }
            self.content(text, flow);
        }
        for comment in after {
            self.comment(comment);
        }
    }

    /// A comment on one line, or the first line of a longer one.
    fn comment(&mut self, comment: &str) {
        if !comment.ends_with("-->") {
            self.open = Some(OpenBlock::Comment {
                at: self.at,
                notes: None,
                nested: false,
            });
            self.continue_comment(&comment[4..]);
        } else if let Some(caps) = DIRECTIVE_RE.captures(comment) {
            self.directive(&caps[1], caps.get(2).map(|m| m.as_str()));
        }
    }

    fn warn_nested(&mut self, opened: usize) {
        self.warn(format!(
            "`<!--` inside the comment from line {opened}: that comment ends at the next `-->` and what follows shows on the slide"
        ));
    }

    /// Notes are kept and any other comment is hidden, up to `-->`.
    fn continue_comment(&mut self, line: &str) {
        let Some(OpenBlock::Comment { at, notes, nested }) = &mut self.open else {
            return;
        };
        let end = line.find("-->");
        let mut text = end.map_or(line, |i| line[..i].trim_end());
        let holds_opener = text.contains("<!--");
        *nested |= holds_opener;
        let first = notes.is_none() && !text.trim().is_empty();
        let mut ignored = None;
        if first {
            let name = DIRECTIVE_NAME_RE.captures(text);
            let starts_notes = name
                .as_ref()
                .is_some_and(|c| &c[1] == "notes" && &c[2] == ":");
            *notes = Some(starts_notes);
            if starts_notes {
                text = text.split_once(':').map_or("", |(_, t)| t.trim());
            } else {
                ignored = name;
            }
        }
        if *notes == Some(true) && !(text.trim().is_empty() && (first || end.is_some())) {
            self.notes.push(text.to_string());
        }
        let (at, nested) = (*at, *nested);
        if let Some(name) = ignored {
            self.ignored_directive(&name[1], &name[2] == ":");
        }
        if holds_opener {
            self.warn_nested(at);
        }
        if let Some(end) = end {
            self.open = None;
            // Text here is more likely what the author still took for the comment than content.
            if !line[end + 3..].trim().is_empty() && !nested {
                self.warn("text after the `-->` of a longer comment is hidden".to_string());
            }
        }
    }

    fn continue_open_block(&mut self, line: &str) {
        let closed = match &mut self.open {
            Some(OpenBlock::Comment { .. }) => {
                self.continue_comment(line);
                false
            }
            Some(OpenBlock::Fence { fence, lines, .. }) => {
                let closed = fence.is_closed_by(line);
                if !closed {
                    lines.push(fence.dedent(line).to_string());
                }
                closed
            }
            Some(OpenBlock::Math(lines)) => {
                let body = line.trim_end().strip_suffix("$$");
                lines.push(body.unwrap_or(line).to_string());
                body.is_some()
            }
            Some(OpenBlock::Preamble { lines, .. }) => {
                let closed = DIRECTIVE_RE
                    .captures(line)
                    .is_some_and(|c| &c[1] == "preamble_end");
                if !closed {
                    lines.push(line.to_string());
                }
                closed
            }
            None => false,
        };
        if closed {
            self.close_open_block();
        }
    }

    fn close_open_block(&mut self) {
        match self.open.take() {
            Some(OpenBlock::Fence {
                kind, lines, at, ..
            }) => {
                let source = lines.join("\n");
                let figure = match &kind {
                    FenceKind::Diagram(_) => "diagram",
                    FenceKind::Chart { .. } => "chart",
                    FenceKind::Qr => "QR code",
                    FenceKind::Poll => "poll",
                    FenceKind::Code { language, .. } if language == "mermaid" => "Mermaid diagram",
                    FenceKind::Code { .. } => "",
                };
                if !figure.is_empty() && self.column_mut().is_some() {
                    self.warnings.push(Warning {
                        line: at,
                        message: format!("a {figure} cannot go in a column: it shows below them"),
                    });
                }
                match kind {
                    FenceKind::Diagram(style) => {
                        self.push_block(Block::Diagram(self.slide.diagram_blocks.len()));
                        self.slide
                            .diagram_blocks
                            .push(DiagramBlock { source, style });
                    }
                    FenceKind::Chart { columns } => {
                        self.push_block(Block::Chart(self.slide.charts.len()));
                        let (chart, ignored) = parse_chart(&source, columns);
                        self.slide.charts.push(chart);
                        self.warnings.extend(ignored.into_iter().map(|i| Warning {
                            line: at + 1 + i,
                            message: "chart line without a `label: value` pair (values are positive numbers)".to_string(),
                        }));
                    }
                    FenceKind::Poll => {
                        self.push_block(Block::Poll(self.slide.polls.len()));
                        self.slide.polls.push(parse_poll(&source));
                    }
                    FenceKind::Qr => {
                        self.push_block(Block::Qr(self.slide.qr_codes.len()));
                        self.slide.qr_codes.push(source.trim().to_string());
                    }
                    FenceKind::Code { language, .. } if language == "mermaid" => {
                        self.push_block(Block::Mermaid(self.slide.mermaid_blocks.len()));
                        self.slide.mermaid_blocks.push(MermaidBlock { source });
                    }
                    FenceKind::Code {
                        language,
                        label,
                        exec_mode,
                        highlights,
                    } => {
                        let block = CodeBlock {
                            language,
                            code: source,
                            label,
                            exec_mode,
                            highlights,
                        };
                        match self.column_mut() {
                            Some(col) => {
                                col.items.push(ColumnItem::Code(col.code_blocks.len()));
                                col.code_blocks.push(block);
                            }
                            None => {
                                let code = self.slide.code_blocks.len();
                                self.push_block(Block::Code(code));
                                let groups = 1..block.highlights.len();
                                self.slide.code_blocks.push(block);
                                self.slide
                                    .steps
                                    .extend(groups.map(|group| Step::Highlight { code, group }));
                            }
                        }
                    }
                }
            }
            Some(OpenBlock::Preamble { lang, lines, .. }) => {
                let preamble = self.slide.code_preambles.entry(lang).or_default();
                if !preamble.is_empty() {
                    preamble.push('\n');
                }
                preamble.push_str(&lines.join("\n"));
            }
            Some(OpenBlock::Math(lines)) => {
                let tex = lines.join("\n").trim().to_string();
                match self.column_mut() {
                    Some(col) => {
                        col.items.push(ColumnItem::Math(col.math.len()));
                        col.math.push(tex);
                    }
                    None => {
                        self.push_block(Block::Math(self.slide.math.len()));
                        self.slide.math.push(tex);
                    }
                }
            }
            Some(OpenBlock::Comment { .. }) | None => {}
        }
    }

    fn directive(&mut self, name: &str, value: Option<&str>) {
        let v = value.unwrap_or("");
        let valid = match name {
            "notes" => {
                self.notes.push(v.to_string());
                true
            }
            "preamble_start" => {
                if !v.is_empty() {
                    let lang = v.to_string();
                    self.open = Some(OpenBlock::Preamble {
                        at: self.at,
                        lang,
                        lines: Vec::new(),
                    });
                }
                !v.is_empty()
            }
            "image_position" => {
                self.image.position = match v {
                    "right" => ImagePosition::Right,
                    _ => return self.invalid(name, v),
                };
                true
            }
            "image_render" | "image_scale" | "image_color" => {
                !v.is_empty() && self.image_directive(name, v)
            }
            // A quote or table ends where the column it is in does.
            "column_layout" | "column" | "reset_layout" => {
                self.flush_quote();
                self.flush_table();
                self.flow = Flow::Nothing;
                self.column_directive(name, v)
            }
            "column_separator" => {
                if v.eq_ignore_ascii_case("none") {
                    self.columns.separator = false;
                }
                v.eq_ignore_ascii_case("none")
            }
            "column_text_scale" => {
                let scale = v.parse().ok().filter(|n| (2..=7).contains(n));
                set(&mut self.columns.text_scale, scale)
            }
            "template" => {
                self.template(v);
                true
            }
            "pause" => {
                // A quote or table continues after the pause as a separate one.
                self.flush_quote();
                self.flush_table();
                self.flow = Flow::Nothing;
                self.sync_column_pauses();
                self.slide.steps.push(Step::Pause(self.slide.blocks.len()));
                true
            }
            _ => match slide_directive(&mut self.slide, name, value) {
                Some(valid) => valid,
                // A one-word comment such as `<!-- TODO -->` is not a typo.
                None if value.is_some() || closest(name, DIRECTIVES).is_some() => {
                    self.warn(unknown("directive", name, DIRECTIVES));
                    return;
                }
                None => return,
            },
        };
        if !valid {
            self.invalid(name, v);
        }
    }

    /// A comment over several lines that looks like a directive other than notes.
    fn ignored_directive(&mut self, name: &str, colon: bool) {
        if name == "notes" {
            self.warn("notes need a colon: `<!-- notes: ... -->`".to_string());
        } else if DIRECTIVES.contains(&name) {
            self.warn(format!("directive '{name}' must be on one line"));
        } else if colon && closest(name, DIRECTIVES).is_some() {
            self.warn(unknown("directive", name, DIRECTIVES));
        }
    }

    fn invalid(&mut self, name: &str, value: &str) {
        self.warn(format!("invalid value '{value}' for '{name}'"));
    }

    /// Image directives after a column image apply to that image.
    fn image_directive(&mut self, name: &str, v: &str) -> bool {
        let scale = parse_clamped(v, 1, 100).map(|n| n as u8);
        if name == "image_color" && crate::theme::colors::hex_to_color(v).is_none() {
            return false;
        }
        if let Some(img) = self.column_mut().and_then(|c| c.image.as_mut()) {
            return match name {
                "image_scale" => set(&mut img.scale, scale),
                "image_color" => {
                    img.color = Some(v.to_string());
                    true
                }
                // Column images always render as ASCII.
                _ => true,
            };
        }
        match name {
            "image_render" => {
                self.image.render_mode = match v {
                    "ascii" => ImageRenderMode::Ascii,
                    "kitty" => ImageRenderMode::Kitty,
                    "iterm" | "iterm2" => ImageRenderMode::Iterm,
                    "sixel" => ImageRenderMode::Sixel,
                    _ => return false,
                };
            }
            "image_scale" => match scale {
                Some(scale) => self.image.scale = scale,
                None => return false,
            },
            _ => self.image.color_override = v.to_string(),
        }
        true
    }

    fn column_directive(&mut self, name: &str, v: &str) -> bool {
        match name {
            "column_layout" => self.column_layout(v),
            "column" => {
                // Past the layout, content falls back to the slide; say so.
                let count = self.columns.contents.len();
                let index = v.parse().ok();
                let fits = index.is_some_and(|i| count == 0 || i < count);
                set(&mut self.column, index) && fits
            }
            _ => {
                self.column = None;
                true
            }
        }
    }

    fn column_layout(&mut self, v: &str) -> bool {
        let ratios: Option<Vec<u8>> = v
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
            .map(|r| r.trim().parse().ok())
            .collect();
        let Some(ratios) = ratios else { return false };
        if !self.slide.blocks.contains(&Block::Columns) {
            self.push_block(Block::Columns);
        }
        let columns = &mut self.columns;
        if columns.contents.iter().all(|c| c.items.is_empty()) {
            columns.ratios = ratios;
        } else {
            columns
                .ratios
                .extend(ratios.iter().skip(columns.contents.len()));
            self.warnings.push(Warning {
                line: self.at,
                message: "a slide has one column layout: these columns continue the first one"
                    .to_string(),
            });
        }
        columns
            .contents
            .resize(columns.ratios.len(), ColumnContent::default());
        true
    }

    /// The selected column; `None` (slide level) also covers indexes past the layout.
    fn column_mut(&mut self) -> Option<&mut ColumnContent> {
        self.columns.contents.get_mut(self.column?)
    }

    fn content(&mut self, line: &str, flow: Flow) {
        // An odd number of backticks before it means it is quoted as code.
        let shows_as_link = !IMAGE_RE.is_match(line)
            && INLINE_IMAGE_RE
                .find_iter(line)
                .any(|m| line[..m.start()].matches('`').count().is_multiple_of(2));
        if shows_as_link {
            self.warn("an image must be alone on its line to show".to_string());
        }
        if let Some(caps) = BLOCKQUOTE_RE.captures(line) {
            self.quote.push(caps[1].to_string());
            return;
        }
        self.flush_quote();
        let continues_table = self.table.as_ref().is_some_and(|t| {
            let bare = !t.source.starts_with('|');
            line.trim_start().starts_with('|')
                || (bare && line.contains('|') && !LIST_ITEM_RE.is_match(line))
        });
        if self.table_starts || continues_table || TABLE_ROW_RE.is_match(line) {
            self.table_row(line);
            return;
        }
        self.flush_table();
        if THEMATIC_BREAK_RE.is_match(line) {
            return;
        }

        if let Some(caps) = HEADING_RE.captures(line) {
            if &caps[1] == "#" && !self.title_found {
                self.slide.title = super::inline::plain_text(&caps[2]);
                self.title_found = true;
            } else {
                // Other headings stand alone: shown without markers, never merged with text.
                // The heading's own `**bold**` or `*italic*` nests only in the other marker.
                let bold = if caps[2].contains('*') { "__" } else { "**" };
                self.text(&format!("{bold}{}{bold}", &caps[2]), Flow::Nothing);
                self.flow = Flow::Nothing;
            }
        } else if let Some(caps) = IMAGE_RE.captures(line) {
            self.image_line(&caps[1], &caps[2]);
        } else if let Some(caps) = LIST_ITEM_RE.captures(line) {
            let rest = caps.get(3).map_or("", |m| m.as_str().trim());
            if !rest.is_empty() {
                let marker = &caps[2];
                let ordered = marker.ends_with(['.', ')']);
                let text = if ordered {
                    format!("{marker} {rest}")
                } else {
                    rest.to_string()
                };
                let indent = caps[1].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
                self.bullet(indent, text);
            }
        } else if flow == Flow::ListItem && !line.starts_with(char::is_whitespace) {
            self.text(line.trim(), Flow::Nothing);
        } else {
            self.text(line.trim(), flow);
        }
    }

    fn image_line(&mut self, alt: &str, path: &str) {
        let path = resolve_path(self.base_dir, path);
        let replaces = match self.column_mut() {
            Some(col) => {
                let replaces = col.image.is_some();
                if !replaces {
                    col.items.push(ColumnItem::Image);
                }
                col.image = Some(ColumnImage {
                    path: path.to_string_lossy().into_owned(),
                    scale: None,
                    color: None,
                });
                replaces
            }
            None => {
                let replaces = self.slide.blocks.contains(&Block::Image);
                if !replaces {
                    self.push_block(Block::Image);
                }
                self.image.alt_text = alt.to_string();
                self.image.path = path;
                replaces
            }
        };
        if replaces {
            self.warn("a slide or column shows one image: this one replaces the last".to_string());
        }
    }

    fn bullet(&mut self, indent: usize, text: String) {
        // An item is one level deeper than the nearest shallower item above
        // it, so 2-space, 4-space and tab indents all nest the same way.
        while self.list_indents.last().is_some_and(|&i| i > indent) {
            self.list_indents.pop();
        }
        if self.list_indents.last() != Some(&indent) {
            self.list_indents.push(indent);
        }
        let depth = (self.list_indents.len() - 1).min(2);
        let bullet = Bullet { text, depth };
        self.flow = Flow::ListItem;
        if let Some(col) = self.column_mut() {
            col.items.push(ColumnItem::Bullet(col.bullets.len()));
            col.bullets.push(bullet);
            return;
        }
        let s = &mut self.slide;
        let paused_here = s.steps.contains(&Step::Pause(s.blocks.len()));
        match (s.blocks.last(), s.bullet_groups.last_mut()) {
            (Some(Block::Bullets(_)), Some(group)) if !paused_here => group.end += 1,
            _ => {
                let start = s.bullets.len();
                s.blocks.push(Block::Bullets(s.bullet_groups.len()));
                s.bullet_groups.push(start..start + 1);
            }
        }
        s.bullets.push(bullet);
    }

    fn text(&mut self, text: &str, flow: Flow) {
        if text.is_empty() {
            return;
        }
        if flow == Flow::ListItem {
            let bullets = match self.column_mut() {
                Some(col) => &mut col.bullets,
                None => &mut self.slide.bullets,
            };
            if let Some(item) = bullets.last_mut() {
                item.text.push(' ');
                item.text.push_str(text);
            }
            self.flow = flow;
            return;
        }
        if let Some(col) = self.column_mut() {
            col.items.push(ColumnItem::Text(col.text_lines.len()));
            col.text_lines.push(text.to_string());
            return;
        }
        let s = &mut self.slide;
        if flow == Flow::Paragraph {
            if let Some(paragraph) = s.paragraphs.last_mut() {
                paragraph.push(' ');
                paragraph.push_str(text);
            }
        } else if self.title_found
            && s.subtitle.is_empty()
            && s.blocks.is_empty()
            && s.steps.is_empty()
        {
            s.subtitle = text.to_string();
            return;
        } else {
            s.blocks.push(Block::Paragraph(s.paragraphs.len()));
            s.paragraphs.push(text.to_string());
        }
        self.flow = Flow::Paragraph;
    }

    fn table_row(&mut self, line: &str) {
        let is_separator = TABLE_SEP_RE.is_match(line);
        match &mut self.table {
            Some(table) if table.has_separator => {
                let cells = parse_table_cells(line);
                let extra = cells.len() > table.headers.len();
                table.rows.push(cells);
                if extra {
                    self.warn(
                        "table row has more cells than the header (write `\\|` for a pipe in a cell)"
                            .to_string(),
                    );
                }
            }
            Some(table) if is_separator => {
                table.alignments = parse_table_alignments(line);
                table.has_separator = true;
            }
            // A rule without a header draws nothing.
            None if is_separator && !self.table_starts => {}
            _ => {
                self.flush_table();
                self.table = Some(TableParseState {
                    source: line.trim().to_string(),
                    headers: parse_table_cells(line),
                    alignments: Vec::new(),
                    rows: Vec::new(),
                    has_separator: false,
                });
            }
        }
    }

    fn flush_quote(&mut self) {
        if !self.quote.is_empty() {
            let mut lines = std::mem::take(&mut self.quote);
            let callout = callout_marker(&lines[0]);
            if callout.is_some() {
                lines.remove(0);
            }
            let quote = BlockQuote { lines, callout };
            if let Some(col) = self.column_mut() {
                col.items.push(ColumnItem::Quote(col.quotes.len()));
                col.quotes.push(quote);
                return;
            }
            let s = &mut self.slide;
            s.blocks.push(Block::Quote(s.block_quotes.len()));
            s.block_quotes.push(quote);
        }
    }

    fn flush_table(&mut self) {
        if let Some(t) = self.table.take() {
            if !t.has_separator {
                self.text(&t.source, Flow::Nothing);
                self.flow = Flow::Nothing;
                return;
            }
            let table = Table {
                headers: t.headers,
                alignments: t.alignments,
                rows: t.rows,
            };
            if let Some(col) = self.column_mut() {
                col.items.push(ColumnItem::Table(col.tables.len()));
                col.tables.push(table);
                return;
            }
            let s = &mut self.slide;
            s.blocks.push(Block::Table(s.tables.len()));
            s.tables.push(table);
        }
    }

    /// Quotes and tables end at the next block, so they are recorded first.
    fn push_block(&mut self, block: Block) {
        self.flush_quote();
        self.flush_table();
        self.slide.blocks.push(block);
    }

    /// Applies a deck template, or else a built-in one, as if its directives
    /// were written here.
    fn template(&mut self, name: &str) {
        let directives: Vec<(String, Option<String>)> = match self.templates.get(name) {
            Some(own) => own.clone(),
            None => match builtin_template(name) {
                Some(builtin) => builtin
                    .iter()
                    .map(|&(k, v)| (k.to_string(), v.map(str::to_string)))
                    .collect(),
                None => {
                    self.warn(format!("unknown template '{name}'"));
                    return;
                }
            },
        };
        for (directive, value) in directives.iter().filter(|(d, _)| d != "template") {
            self.directive(directive, value.as_deref());
        }
    }

    /// Tags column items added since the last pause with the pause count.
    fn sync_column_pauses(&mut self) {
        let pauses = self
            .slide
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Pause(_)))
            .count();
        for col in &mut self.columns.contents {
            col.pauses_before.resize(col.items.len(), pauses);
        }
    }

    fn finish(mut self) -> Slide {
        self.flush_quote();
        self.flush_table();
        self.sync_column_pauses();
        self.slide.notes = self.notes.join("\n").trim().to_string();
        if !self.image.path.as_os_str().is_empty() {
            self.slide.image = Some(self.image);
        }
        if !self.columns.ratios.is_empty() {
            self.slide.columns = Some(self.columns);
        }
        self.slide
    }
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
