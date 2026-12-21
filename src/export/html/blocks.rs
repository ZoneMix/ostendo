//! Text elements of an HTML slide: inline markup, lists, quotes, code, tables,
//! and the columns that hold them.

use std::fmt::Write as _;
use std::path::Path;

use crossterm::style::Color;
use unicode_width::UnicodeWidthStr;

use crate::code::highlight::Highlighter;
use crate::presentation::{
    BlockQuote, Bullet, Callout, CodeBlock, ColumnContent, ColumnItem, ColumnLayout, Table,
    TableAlign,
};
use crate::render::Palette;
use crate::theme::colors::color_to_hex;

use super::figures;

/// Columns a word in a table cell may take before it breaks.
const LONGEST_WORD: usize = 16;

pub(super) struct Ctx<'a> {
    pub pal: Palette,
    pub highlighter: &'a Highlighter,
}

pub(super) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `text`, already escaped, in `color`.
pub(super) fn colored(text: &str, color: Color) -> String {
    format!(
        "<span style=\"color:{}\">{text}</span>",
        color_to_hex(color)
    )
}

/// Inline markdown (bold, italic, code, strikethrough, links) as HTML.
pub(super) fn inline(text: &str) -> String {
    let marker = Color::AnsiValue(1);
    crate::markdown::parser::parse_inline_formatting(text, Color::Reset, marker)
        .iter()
        .map(|span| {
            let is_code = span.bg == Some(marker);
            // The terminal pads code spans with a space on each side.
            let text = match is_code {
                true => span
                    .text
                    .strip_prefix(' ')
                    .and_then(|t| t.strip_suffix(' '))
                    .unwrap_or(&span.text),
                false => &span.text,
            };
            let mut html = escape(text);
            for (on, tag) in [
                (is_code, "code"),
                (span.strikethrough, "del"),
                (span.italic, "em"),
                (span.bold, "strong"),
            ] {
                if on {
                    html = format!("<{tag}>{html}</{tag}>");
                }
            }
            // Only web and mail links: a `javascript:` target must not become live.
            match span.link.as_deref().filter(|url| {
                ["http://", "https://", "mailto:"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme))
            }) {
                Some(url) => format!("<a href=\"{}\">{html}</a>", escape(url)),
                None => html,
            }
        })
        .collect()
}

pub(super) fn paragraph(text: &str) -> String {
    format!("<p>{}</p>\n", inline(text))
}

pub(super) fn list(items: &[Bullet]) -> String {
    let mut out = String::from("<ul>\n");
    for b in items {
        let depth = b.depth.min(2);
        let (mark, text) = match (b.task(), b.text.split_once(' ')) {
            (Some((true, text)), _) => ("<b>✓</b>".to_string(), text),
            (Some((false, text)), _) => ("<b class=\"todo\">☐</b>".to_string(), text),
            (None, Some((number, text))) if b.is_ordered() => {
                (format!("<b>{}</b>", escape(number)), text.trim_start())
            }
            _ => (format!("<b>{}</b>", ["•", "◦", "▪"][depth]), &*b.text),
        };
        let _ = writeln!(
            out,
            "<li class=\"d{depth}\">{mark}<span>{}</span></li>",
            inline(text)
        );
    }
    out.push_str("</ul>\n");
    out
}

pub(super) fn quote(ctx: &Ctx, q: &BlockQuote) -> String {
    let (mut out, end) = match &q.callout {
        Some((kind, heading)) => (
            format!(
                "<div class=\"callout {}\" style=\"--tone:{}\">\n<p class=\"heading\">{} {}</p>\n",
                kind.name().to_lowercase(),
                color_to_hex(ctx.pal.callout(*kind)),
                match kind {
                    Callout::Note => "◉",
                    Callout::Tip => "✦",
                    Callout::Important => "◆",
                    Callout::Warning => "▲",
                    Callout::Caution => "⬣",
                },
                escape(heading)
            ),
            "</div>\n",
        ),
        None => ("<blockquote>\n".to_string(), "</blockquote>\n"),
    };
    for line in &q.lines {
        let attribution = q.callout.is_none()
            && ["— ", "-- "]
                .iter()
                .any(|dash| line.trim_start().starts_with(dash));
        if attribution {
            let _ = writeln!(out, "<p class=\"attribution\">{}</p>", inline(line));
        } else {
            out.push_str(&paragraph(line));
        }
    }
    out.push_str(end);
    out
}

/// A highlighted code block. `emphasis` lists 1-based line ranges to stand
/// out; the other lines dim.
pub(super) fn code(ctx: &Ctx, cb: &CodeBlock, emphasis: Option<&Vec<(usize, usize)>>) -> String {
    let emphasis = emphasis.filter(|ranges| !ranges.is_empty());
    let mut body = String::new();
    let lines = ctx
        .highlighter
        .highlight(&cb.code, &cb.language, ctx.pal.is_dark());
    for (n, spans) in lines.iter().enumerate() {
        let line: String = spans
            .chunk_by(|a, b| a.fg == b.fg)
            .map(|run| {
                let text: String = run.iter().map(|s| escape(&s.text)).collect();
                colored(&text, run[0].fg)
            })
            .collect();
        let _ = match emphasis {
            Some(ranges) => {
                let on = ranges.iter().any(|&(a, b)| (a..=b).contains(&(n + 1)));
                let class = if on { "on" } else { "off" };
                write!(body, "<span class=\"{class}\">{line}\n</span>")
            }
            None => writeln!(body, "{line}"),
        };
    }
    let cols = lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.width()).sum())
        .max()
        .unwrap_or(0);
    let class = if emphasis.is_some() { "stepped" } else { "" };
    listing(&cb.label, &cb.language, class, cols, &body)
}

/// A panel of preformatted `body` (HTML, `cols` wide) under its label and
/// language.
pub(super) fn listing(label: &str, language: &str, class: &str, cols: usize, body: &str) -> String {
    format!(
        "<figure class=\"code\" style=\"--cols:{cols}\"><figcaption><b>{}</b><span>{}</span></figcaption><pre class=\"{class}\">{body}</pre></figure>\n",
        escape(label),
        escape(&language.to_lowercase()),
    )
}

pub(super) fn table(t: &Table) -> String {
    let cols = t
        .rows
        .iter()
        .map(Vec::len)
        .fold(t.headers.len(), usize::max);
    let row = |tag: &str, cells: &[String]| -> String {
        let cells: String = (0..cols)
            .map(|i| {
                let align = match t.alignments.get(i) {
                    Some(TableAlign::Center) => "center",
                    Some(TableAlign::Right) => "right",
                    Some(TableAlign::Left) | None => "left",
                };
                let text = cells.get(i).map(String::as_str).unwrap_or_default();
                // Without it a long column squeezes its neighbors to one letter.
                let word = text.split_whitespace().map(UnicodeWidthStr::width).max();
                format!(
                    "<{tag} style=\"text-align:{align};--word:{}\">{}</{tag}>",
                    word.unwrap_or(0).min(LONGEST_WORD),
                    inline(text)
                )
            })
            .collect();
        format!("<tr>{cells}</tr>\n")
    };
    let body: String = t.rows.iter().map(|cells| row("td", cells)).collect();
    format!(
        "<table>\n<thead>{}</thead>\n<tbody>\n{body}</tbody></table>\n",
        row("th", &t.headers)
    )
}

/// Side-by-side columns; `title` (HTML) goes at the top of the first one.
pub(super) fn columns(ctx: &Ctx, layout: &ColumnLayout, title: &str) -> String {
    let template: Vec<String> = layout
        .ratios
        .iter()
        .map(|r| format!("minmax(0,{}fr)", r.max(&1)))
        .collect();
    let mut out = format!(
        "<div class=\"columns{}\" style=\"grid-template-columns:{}\">\n",
        if layout.separator { " ruled" } else { "" },
        template.join(" ")
    );
    for (i, content) in layout.contents.iter().enumerate() {
        let scale = layout
            .text_scale
            .filter(|_| content.image.is_none())
            .map(|s| format!(" style=\"--scale:{s}\""))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "<div{scale}>{}{}</div>",
            if i == 0 { title } else { "" },
            column(ctx, content)
        );
    }
    out.push_str("</div>\n");
    out
}

fn column(ctx: &Ctx, content: &ColumnContent) -> String {
    let mut out = String::new();
    let mut items = content.items.iter().peekable();
    while let Some(item) = items.next() {
        out.push_str(&match *item {
            ColumnItem::Text(i) => paragraph(&content.text_lines[i]),
            ColumnItem::Bullet(first) => {
                let mut last = first;
                while let Some(ColumnItem::Bullet(next)) = items.peek() {
                    last = *next;
                    items.next();
                }
                list(&content.bullets[first..=last])
            }
            ColumnItem::Code(i) => {
                let cb = &content.code_blocks[i];
                // Columns have no build steps past the first highlight group.
                code(ctx, cb, cb.highlights.first())
            }
            ColumnItem::Table(i) => table(&content.tables[i]),
            ColumnItem::Quote(i) => quote(ctx, &content.quotes[i]),
            ColumnItem::Math(i) => figures::math(&content.math[i]),
            ColumnItem::Image => match &content.image {
                Some(img) => {
                    let scale = img.scale.unwrap_or(100).clamp(10, 100);
                    figures::image(Path::new(&img.path), "", "picture", scale)
                }
                None => String::new(),
            },
        });
    }
    out
}
