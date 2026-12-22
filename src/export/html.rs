//! Self-contained HTML export.
//!
//! Produces one HTML file with inline CSS, JavaScript and base64 images that
//! opens in any browser without a server. Each slide is a section with its own
//! theme as CSS variables around a 16:9 stage; `deck.css` lays the stage out,
//! and also prints it one slide per page, which is how the PDF export works.
//! `deck.js` navigates and shrinks slides that are too tall.

mod blocks;
mod figures;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result};
use unicode_width::UnicodeWidthStr;

use crate::code::highlight::Highlighter;
use crate::presentation::{
    Block, FooterAlign, ImagePosition, PresentationMeta, Slide, SlideAlignment,
};
use crate::render::Palette;
use crate::theme::colors::color_to_hex;
use crate::theme::{Theme, ThemeRegistry};

use blocks::{escape, inline, Ctx};
use figures::Picture;

/// Columns a FIGlet title may take before its words wrap.
const FIGLET_COLS: usize = 90;

/// What the slides of one export share.
struct Deck<'a> {
    theme: &'a Theme,
    alignment: Option<SlideAlignment>,
    registry: ThemeRegistry,
    highlighter: Highlighter,
    figfont: Option<figlet_rs::FIGfont>,
    /// Rendered Mermaid diagrams by source.
    diagrams: HashMap<&'a str, Picture>,
}

/// Write `slides` styled with `theme` to `output_path` as a single HTML file
/// titled `title`.
pub fn export_html(
    slides: &[Slide],
    meta: &PresentationMeta,
    theme: &Theme,
    title: &str,
    output_path: &Path,
    custom_css: Option<&str>,
) -> Result<()> {
    let deck = Deck {
        theme,
        alignment: meta.default_alignment,
        registry: ThemeRegistry::load(),
        highlighter: Highlighter::new(),
        figfont: figlet_rs::FIGfont::from_content(include_str!("../../fonts/slant.flf")).ok(),
        diagrams: figures::render_mermaid(slides),
    };
    let mut html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
         <title>{}</title>\n<style>\n{}",
        escape(title),
        include_str!("html/deck.css")
    );
    if let Some(css) = custom_css {
        let _ = write!(html, "/* Custom CSS */\n{css}\n");
    }
    html.push_str("</style>\n</head>\n<body>\n");
    for slide in slides {
        html.push_str(&deck.section(slide));
    }
    let _ = write!(
        html,
        "<div id=\"position\"><div id=\"progress\"></div><div id=\"counter\"></div></div>\n\
         <script>\n{}</script>\n</body>\n</html>\n",
        include_str!("html/deck.js")
    );
    std::fs::write(output_path, html)
        .with_context(|| format!("cannot write {}", output_path.display()))
}

impl Deck<'_> {
    fn section(&self, slide: &Slide) -> String {
        // An override naming the deck's own theme keeps the front-matter accent.
        let theme = slide
            .theme_override
            .as_deref()
            .filter(|slug| *slug != self.theme.slug)
            .and_then(|slug| self.registry.get(slug));
        let theme = theme.as_ref().unwrap_or(self.theme);
        let ctx = Ctx {
            pal: Palette::new(theme, None),
            highlighter: &self.highlighter,
        };

        let mut out = format!(
            "<section class=\"slide\" style=\"{}\">\n<div class=\"stage{}\">\n<div class=\"flow\">\n",
            variables(&ctx.pal),
            match slide.alignment.or(self.alignment).unwrap_or_default() {
                SlideAlignment::Top => "",
                SlideAlignment::Center => " vcenter hcenter",
                SlideAlignment::VCenter => " vcenter",
                SlideAlignment::HCenter => " hcenter",
            }
        );
        out.push_str(&self.flow(slide, theme, &ctx));
        out.push_str("</div>\n");
        if let Some(img) = &slide.image {
            if img.position == ImagePosition::Right {
                let picture = figures::image(&img.path, &img.alt_text, "pinned", img.scale);
                out.push_str(&picture);
            }
        }
        if let Some(footer) = &slide.footer {
            let align = match slide.footer_align {
                FooterAlign::Left => "left",
                FooterAlign::Center => "center",
                FooterAlign::Right => "right",
            };
            let footer = escape(footer);
            let _ = writeln!(
                out,
                "<footer style=\"text-align:{align}\">{footer}</footer>"
            );
        }
        out.push_str("</div>\n");
        if !slide.notes.is_empty() {
            let _ = writeln!(
                out,
                "<aside class=\"notes\">{}</aside>",
                escape(&slide.notes)
            );
        }
        out.push_str("</section>\n");
        out
    }

    /// The slide's content in source order, with every build step shown.
    fn flow(&self, slide: &Slide, theme: &Theme, ctx: &Ctx) -> String {
        let mut out = String::new();
        if slide.show_section == Some(true) && !slide.section.is_empty() {
            let section = escape(&slide.section.to_uppercase());
            let _ = writeln!(out, "<p class=\"section\">{section}</p>");
        }
        if !(slide.ascii_title && slide.columns.is_some()) {
            out.push_str(&self.title(slide, theme, FIGLET_COLS));
        }
        if !slide.subtitle.is_empty() {
            let _ = writeln!(out, "<p class=\"subtitle\">{}</p>", inline(&slide.subtitle));
        }
        let mut blocks = slide.blocks.iter().peekable();
        while let Some(block) = blocks.next() {
            out.push_str(&match *block {
                Block::Paragraph(i) => blocks::paragraph(&slide.paragraphs[i]),
                Block::Bullets(i) => {
                    let mut items = slide.bullet_groups[i].clone();
                    // A list split by `<!-- pause -->` is one list again.
                    while let Some(Block::Bullets(next)) = blocks.peek() {
                        items.end = slide.bullet_groups[*next].end;
                        blocks.next();
                    }
                    blocks::list(&slide.bullets[items])
                }
                Block::Code(i) => {
                    let cb = &slide.code_blocks[i];
                    blocks::code(ctx, cb, cb.highlights.last())
                }
                Block::Table(i) => blocks::table(&slide.tables[i]),
                Block::Quote(i) => blocks::quote(ctx, &slide.block_quotes[i]),
                Block::Diagram(i) => figures::diagram(&ctx.pal, &slide.diagram_blocks[i]),
                Block::Mermaid(i) => {
                    let source = &slide.mermaid_blocks[i].source;
                    figures::mermaid(&ctx.pal, source, self.diagrams.get(source.as_str()))
                }
                Block::Chart(i) => figures::chart(&slide.charts[i]),
                Block::Qr(i) => figures::qr(&slide.qr_codes[i]),
                Block::Math(i) => figures::math(&slide.math[i]),
                Block::Poll(i) => figures::poll(&slide.polls[i]),
                Block::Image => match &slide.image {
                    Some(img) if img.position != ImagePosition::Right => {
                        figures::image(&img.path, &img.alt_text, "picture", img.scale)
                    }
                    _ => String::new(),
                },
                Block::Columns => self.columns(slide, theme, ctx),
            });
        }
        out
    }

    fn columns(&self, slide: &Slide, theme: &Theme, ctx: &Ctx) -> String {
        let Some(layout) = &slide.columns else {
            return String::new();
        };
        // Beside columns, a FIGlet title belongs to the first one.
        let title = if slide.ascii_title {
            let total: usize = layout.ratios.iter().map(|&r| usize::from(r)).sum();
            let first = layout.ratios.first().map_or(1, |&r| usize::from(r));
            self.title(slide, theme, FIGLET_COLS * first / total.max(1))
        } else {
            String::new()
        };
        blocks::columns(ctx, layout, &title)
    }

    /// The title as FIGlet letters of at most `cols` columns if the slide asks
    /// for them, else as a heading with its decoration and scale.
    fn title(&self, slide: &Slide, theme: &Theme, cols: usize) -> String {
        if slide.title.is_empty() {
            return String::new();
        }
        let art = (self.figfont.as_ref())
            .filter(|_| slide.ascii_title)
            .and_then(|font| figures::figlet(font, &slide.title, cols));
        if let Some((rows, cols)) = art {
            return format!(
                "<h1 class=\"art\" aria-label=\"{}\" style=\"--cols:{cols}\">{}</h1>\n",
                escape(&slide.title),
                escape(&rows)
            );
        }
        let decoration = slide
            .title_decoration
            .as_deref()
            .or(theme.title_decoration.as_deref());
        // A deck can name anything; only these are styles.
        let class = decoration
            .filter(|name| ["underline", "box", "banner"].contains(name))
            .unwrap_or_default();
        let title = escape(&slide.title);
        match slide.text_scale {
            Some(scale) => format!(
                "<h1 class=\"scaled {class}\" style=\"--scale:{scale};--cols:{}\">{title}</h1>\n",
                slide.title.width().max(1)
            ),
            None => format!("<h1 class=\"{class}\">{title}</h1>\n"),
        }
    }
}

/// The palette as the CSS variables `deck.css` reads.
fn variables(pal: &Palette) -> String {
    let page = match pal.gradient {
        Some((from, to)) => format!(
            "linear-gradient({},{})",
            color_to_hex(from),
            color_to_hex(to)
        ),
        None => color_to_hex(pal.bg),
    };
    [
        ("text", pal.text),
        ("bg", pal.bg),
        ("accent", pal.accent),
        ("code-bg", pal.code_bg),
        ("muted", pal.muted),
        ("surface", pal.surface),
    ]
    .iter()
    .map(|(name, color)| format!("--{name}:{};", color_to_hex(*color)))
    .chain([format!("--page:{page}")])
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page for `markdown`, whose images are in `dir`, in the theme `slug`.
    fn export(markdown: &str, dir: &Path, slug: &str) -> String {
        let (meta, slides) = crate::markdown::parse_presentation(markdown, Some(dir)).unwrap();
        let theme = ThemeRegistry::load().get(slug).unwrap();
        let out = tempfile::tempdir().unwrap();
        let path = out.path().join("deck.html");
        export_html(&slides, &meta, &theme, "A <Deck>", &path, None).unwrap();
        std::fs::read_to_string(&path).unwrap()
    }

    fn export_text(markdown: &str) -> String {
        export(markdown, Path::new("."), "terminal_green")
    }

    #[test]
    fn directives_and_blocks_reach_the_page() {
        let code = "```rust {label: \"main.rs\"}\nfn main() {}\n```";
        let stepped = "```rust {1|2}\nlet a = 1;\nlet b = 2;\n```";
        let cases: [(&str, &[&str]); 14] = [
            (
                "---\nalign: center\n---\n# T",
                &["class=\"stage vcenter hcenter\""],
            ),
            ("# T\n<!-- align: vcenter -->", &["class=\"stage vcenter\""]),
            (
                "# T\n<!-- footer: Q&A -->\n<!-- footer_align: right -->",
                &["<footer style=\"text-align:right\">Q&amp;A</footer>"],
            ),
            (
                "# T\n\n| a | b |\n|---|--:|\n| 1 | 2 |",
                &[
                    "<td style=\"text-align:left",
                    "<td style=\"text-align:right",
                ],
            ),
            (
                "# T\n<!-- title_decoration: banner -->",
                &["<h1 class=\"banner\">T</h1>"],
            ),
            (
                "# Hi\n<!-- ascii_title -->",
                &["<h1 class=\"art\" aria-label=\"Hi\"", "/_/ /_/"],
            ),
            ("# T\n<!-- text_scale: 3 -->", &["--scale:3;"]),
            (
                "# T\n<!-- section: Intro -->\n<!-- show_section: true -->",
                &["<p class=\"section\">INTRO</p>"],
            ),
            // The gradient of the theme named, not the deck's plain page.
            (
                "# T\n<!-- theme: aurora -->",
                &["--page:linear-gradient(#0a2418,#040e0a)"],
            ),
            (code, &["<b>main.rs</b><span>rust</span>", ">fn</span>"]),
            // Every build step shown: the last highlight group, one list.
            (stepped, &["<span class=\"off\">", "<span class=\"on\">"]),
            (
                "# T\n\n- a\n<!-- pause -->\n- b",
                &["<span>a</span></li>\n<li class=\"d0\"><b>•</b><span>b</span>"],
            ),
            (
                "# T\n\n```chart style=columns\na: 1\nb: 4\n```",
                &["class=\"chart upright\"", "--share:25.0%"],
            ),
            (
                "# T\n\n1. one\n   - [x] done",
                &["<b>1.</b><span>one</span>", "<b>✓</b><span>done</span>"],
            ),
        ];
        for (markdown, wanted) in cases {
            let html = export_text(markdown);
            for text in wanted {
                assert!(html.contains(text), "{markdown}\nmisses {text}");
            }
        }
    }

    #[test]
    fn callouts_take_the_tone_of_the_page() {
        for (slug, tone) in [("terminal_green", "#d29922"), ("paper", "#9a6700")] {
            let html = export("> [!WARNING]\n> Careful", Path::new("."), slug);
            assert!(html.contains(&format!("--tone:{tone}")), "{slug}");
        }
    }

    #[test]
    fn bodies_follow_source_order_with_inline_markup() {
        let html = export_text(concat!(
            "# T <script>alert(1)</script>\n\n",
            "Intro **bold** and `code`, [docs](https://x.dev), [x](javascript:alert(1))\n\n",
            "> quote\n\n- item ~~old~~\n",
        ));
        let at = |needle: &str| {
            html.find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<title>A &lt;Deck&gt;</title>"));
        assert!(at("&lt;script&gt;alert(1)&lt;/script&gt;") < at("<strong>bold</strong>"));
        assert!(!html.contains("<script>alert(1)"));
        assert!(at("<strong>bold</strong>") < at("<blockquote>"));
        assert!(at("<blockquote>") < at("<del>old</del>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<a href=\"https://x.dev\">docs</a>"));
        assert!(
            !html.contains("javascript:alert(1)\""),
            "script link made live"
        );
    }

    #[test]
    fn embeds_images_but_not_arbitrary_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        image::RgbaImage::new(4, 2).save(file("pixel.png")).unwrap();
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"4\"/>";
        std::fs::write(file("logo.svg"), svg).unwrap();
        for name in ["credentials", "credentials.svg"] {
            std::fs::write(file(name), "aws_secret_access_key=hunter2").unwrap();
        }
        let html = export(
            concat!(
                "![](pixel.png)\n<!-- image_scale: 30 -->\n\n---\n\n",
                "![](logo.svg)\n<!-- image_position: right -->\n\n---\n\n",
                "![](credentials)\n\n---\n\n![](credentials.svg)\n",
            ),
            dir.path(),
            "terminal_green",
        );
        assert_eq!(html.matches("<img ").count(), 2);
        assert!(html.contains("<img class=\"picture\" src=\"data:image/png;base64,"));
        assert!(html.contains("style=\"--scale:0.3;--ratio:0.5000\""));
        assert!(html.contains("<img class=\"pinned\" src=\"data:image/svg+xml;base64,"));
        // Named without the folder, which is nobody else's business.
        assert!(html.contains("[image not found: credentials.svg]"));
        assert!(!html.contains(&*dir.path().to_string_lossy()));
    }
}
