//! Drawn elements of an HTML slide: images, Mermaid, diagrams, math, charts,
//! polls and QR codes.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::mpsc;

use base64::Engine;
use crossterm::style::Color;
use figlet_rs::FIGfont;
use unicode_width::UnicodeWidthStr;

use crate::image_util::mermaid::MermaidRenderer;
use crate::presentation::{Chart, DiagramBlock, Poll, Slide};
use crate::render::text::StyledLine;
use crate::render::Palette;
use crate::theme::colors::{contrast_ratio, interpolate_color};

use super::blocks::{colored, escape, inline, listing};

/// Columns a diagram may take before it falls back to a narrower style.
const DIAGRAM_COLS: usize = 100;

/// What `mmdc` draws lines and their labels in, on a transparent page.
const MERMAID_LINE: Color = Color::Rgb {
    r: 0x33,
    g: 0x33,
    b: 0x33,
};

/// An image file ready to embed.
pub(super) struct Picture {
    uri: String,
    width: u32,
    height: u32,
}

impl Picture {
    /// Reads `path`, unless it is not an image: markdown can point `![](…)` at
    /// any path, and embedding e.g. `~/.aws/credentials` would leak it into a
    /// file meant for sharing.
    fn load(path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        let is_svg = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        let (mime, (width, height)) = if is_svg {
            let options = resvg::usvg::Options::default();
            let size = resvg::usvg::Tree::from_data(&data, &options).ok()?.size();
            // gzipped SVG parses too, but browsers do not show it as a data URI.
            std::str::from_utf8(&data).ok()?;
            let size = (size.width().ceil() as u32, size.height().ceil() as u32);
            ("image/svg+xml", size)
        } else {
            let reader = image::ImageReader::new(std::io::Cursor::new(&data))
                .with_guessed_format()
                .ok()?;
            let mime = reader.format()?.to_mime_type();
            (mime, reader.into_dimensions().ok()?)
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
        Some(Self {
            uri: format!("data:{mime};base64,{encoded}"),
            width: width.max(1),
            height: height.max(1),
        })
    }

    pub(super) fn tag(&self, alt: &str, class: &str, scale: u8) -> String {
        let (w, h) = (self.width, self.height);
        // The size is stated so a slide can be measured before images decode.
        format!(
            "<img class=\"{class}\" src=\"{}\" alt=\"{}\" width=\"{w}\" height=\"{h}\" style=\"--scale:{};--ratio:{:.4}\">\n",
            self.uri,
            escape(alt),
            f64::from(scale) / 100.0,
            f64::from(h) / f64::from(w),
        )
    }
}

/// The image at `path`, `scale` percent as wide as it could be, or a note that
/// it is missing. The note leaves out the folder: exports are shared.
pub(super) fn image(path: &Path, alt: &str, class: &str, scale: u8) -> String {
    match Picture::load(path) {
        Some(picture) => picture.tag(alt, class, scale),
        None => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let note = format!("[image not found: {}]", escape(&name));
            format!("<p class=\"missing\">{note}</p>\n")
        }
    }
}

/// The deck's Mermaid diagrams by source. One that `mmdc` cannot render is
/// left out, with the reason on stderr.
pub(super) fn render_mermaid(slides: &[Slide]) -> HashMap<&str, Picture> {
    let sources: BTreeSet<&str> = slides
        .iter()
        .flat_map(|s| &s.mermaid_blocks)
        .map(|b| b.source.as_str())
        .collect();
    if sources.is_empty() {
        return HashMap::new();
    }
    let sources: Vec<&str> = sources.into_iter().collect();
    let mut problems = BTreeSet::new();
    let mut pictures = HashMap::new();
    match MermaidRenderer::new() {
        Ok(renderer) => {
            let (tx, rx) = mpsc::channel();
            for (i, source) in sources.iter().enumerate() {
                let tx = tx.clone();
                renderer.submit(source, i as u64, move |png| {
                    let picture = png.and_then(|path| {
                        Picture::load(&path).ok_or_else(|| anyhow::anyhow!("mmdc wrote no image"))
                    });
                    // The receiver outlives every job.
                    let _ = tx.send((i, picture));
                });
            }
            drop(tx);
            for (i, picture) in rx {
                match picture {
                    Ok(picture) => {
                        pictures.insert(sources[i], picture);
                    }
                    Err(e) => {
                        problems.insert(format!("{e:#}"));
                    }
                }
            }
        }
        Err(e) => {
            problems.insert(format!("{e:#}"));
        }
    }
    for problem in problems {
        // mmdc follows its message with a stack trace.
        let reason = problem.lines().next().unwrap_or_default();
        eprintln!("warning: Mermaid diagram exported as source: {reason}");
    }
    pictures
}

/// A Mermaid diagram as an image, or its source without one.
pub(super) fn mermaid(pal: &Palette, source: &str, picture: Option<&Picture>) -> String {
    let Some(picture) = picture else {
        let cols = source.lines().map(|l| l.width()).max().unwrap_or(0);
        return listing("", "mermaid", "", cols, &escape(source));
    };
    let shows = contrast_ratio(MERMAID_LINE, pal.bg) >= 3.0;
    picture.tag("", if shows { "picture" } else { "picture plate" }, 100)
}

/// Rows of characters (HTML, `cols` wide) that keep their columns.
fn art(class: &str, cols: usize, rows: &str) -> String {
    let cols = cols.max(1);
    format!("<pre class=\"art {class}\" style=\"--cols:{cols}\">{rows}</pre>\n")
}

/// Display math as the terminal draws it.
pub(super) fn math(tex: &str) -> String {
    let rows = crate::math::display(tex);
    let cols = rows.iter().map(|r| r.width()).max().unwrap_or(0);
    art("math", cols, &escape(&rows.join("\n")))
}

pub(super) fn diagram(pal: &Palette, d: &DiagramBlock) -> String {
    let graph = crate::diagram::parser::parse(&d.source);
    let dim = interpolate_color(pal.text, pal.bg, 0.5);
    let lines = crate::diagram::render_adaptive(
        &graph,
        d.style,
        DIAGRAM_COLS,
        pal.accent,
        pal.text,
        dim,
        "",
    );
    let cols = lines.iter().map(StyledLine::width).max().unwrap_or(0);
    let rows: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|s| {
                    let text = match s.bold {
                        true => format!("<strong>{}</strong>", escape(&s.text)),
                        false => escape(&s.text),
                    };
                    s.fg.map_or(text.clone(), |fg| colored(&text, fg))
                })
                .collect()
        })
        .collect();
    art("diagram", cols, &rows.join("\n"))
}

/// `text` as FIGlet letters: the rows, and how many columns they take. Words
/// that would pass `cols` start a new row of letters. `None` when the font
/// lacks a character; it would silently drop it.
pub(super) fn figlet(font: &FIGfont, text: &str, cols: usize) -> Option<(String, usize)> {
    let drawable = |c: char| c.is_whitespace() || font.fonts.contains_key(&u32::from(c));
    if !text.chars().all(drawable) {
        return None;
    }
    let draw = |words: &str| -> Option<Vec<String>> {
        let art = font.convert(words)?.to_string();
        let rows = art.lines().map(|row| row.trim_end().to_string());
        Some(rows.filter(|row| !row.is_empty()).collect())
    };
    let width = |rows: &[String]| rows.iter().map(|r| r.width()).max().unwrap_or(0);
    let mut done: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut art = Vec::new();
    for word in text.split_whitespace() {
        let longer = format!("{line} {word}");
        let drawn = draw(longer.trim_start())?;
        if line.is_empty() || width(&drawn) <= cols {
            (line, art) = (longer, drawn);
        } else {
            done.append(&mut art);
            (line, art) = (word.to_string(), draw(word)?);
        }
    }
    done.append(&mut art);
    (!done.is_empty()).then(|| (done.join("\n"), width(&done)))
}

pub(super) fn chart(chart: &Chart) -> String {
    let max = chart.bars.iter().map(|b| b.1).fold(0.0, f64::max);
    let last = chart.bars.len().max(2) - 1;
    let mut out = format!(
        "<figure class=\"chart{}\">\n",
        if chart.columns { " upright" } else { "" }
    );
    if let Some(title) = &chart.title {
        let _ = writeln!(out, "<figcaption>{}</figcaption>", escape(title));
    }
    out.push_str("<div class=\"bars\">\n");
    for (i, (label, value, shown)) in chart.bars.iter().enumerate() {
        let share = if max > 0.0 {
            (value / max * 100.0).max(0.0)
        } else {
            0.0
        };
        // Bars fade from the accent toward the text color down the list.
        let fade = 35.0 * i as f64 / last as f64;
        let bar = format!("<i style=\"--share:{share:.1}%;--fade:{fade:.0}%\"></i>");
        let label = format!("<span>{}</span>", escape(label));
        let (first, second) = if chart.columns {
            (bar, label)
        } else {
            (label, bar)
        };
        let _ = writeln!(out, "{first}{second}<b>{}</b>", escape(shown));
    }
    out.push_str("</div></figure>\n");
    out
}

pub(super) fn poll(p: &Poll) -> String {
    let mut out = format!(
        "<figure class=\"poll\"><figcaption>{}</figcaption>\n<ol>\n",
        inline(&p.question)
    );
    for (i, option) in p.options.iter().enumerate() {
        let _ = writeln!(
            out,
            "<li><b>{}</b><span>{}</span></li>",
            i + 1,
            inline(option)
        );
    }
    out.push_str("</ol></figure>\n");
    out
}

/// The QR code as an inline SVG, one square per dark module.
pub(super) fn qr(data: &str) -> String {
    let Ok(code) = qrcode::QrCode::new(data.as_bytes()) else {
        return format!("<p>{}</p>\n", escape(data));
    };
    let n = code.width();
    let mut path = String::new();
    for y in 0..n {
        for x in 0..n {
            if code[(x, y)] == qrcode::Color::Dark {
                let _ = write!(path, "M{} {}h1v1h-1z", x + 4, y + 4);
            }
        }
    }
    let size = n + 8;
    format!(
        "<svg class=\"picture qr\" style=\"--ratio:1\" viewBox=\"0 0 {size} {size}\" role=\"img\" aria-label=\"{}\"><rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>\n",
        escape(data)
    )
}
