use super::*;
use crate::presentation::{Callout, FooterAlign, Step, TableAlign};
use crate::render::animation::{EntranceAnimation, LoopAnimation, TransitionType};

fn parse(src: &str) -> Vec<Slide> {
    parse_presentation(src, None).unwrap().1
}

fn titles(slides: &[Slide]) -> Vec<&str> {
    slides.iter().map(|s| s.title.as_str()).collect()
}

#[test]
fn slides_split_on_separator_lines() {
    let slides = parse("# Slide 1\n---\n\n---\n# Slide 2\n---  \n# Slide 3");
    assert_eq!(titles(&slides), ["Slide 1", "Slide 2", "Slide 3"]);
    let numbers: Vec<usize> = slides.iter().map(|s| s.number).collect();
    assert_eq!(numbers, [1, 2, 3]);
    let lines: Vec<usize> = slides.iter().map(|s| s.line).collect();
    assert_eq!(lines, [1, 5, 7], "source line where each slide starts");
    let after_front_matter = parse("---\ntitle: T\n---\n# One\n---\n# Two");
    let lines: Vec<usize> = after_front_matter.iter().map(|s| s.line).collect();
    assert_eq!(lines, [4, 6]);
}

#[test]
fn separator_inside_fence_or_comment_stays_in_slide() {
    for (body, code) in [
        ("```\na\n---\nb\n```", "a\n---\nb"),
        ("~~~ yaml\na\n---\n~~~", "a\n---"),
        ("````md\n```\n---\n```\n````", "```\n---\n```"),
    ] {
        let slides = parse(&format!("# T\n{body}\n---\n# Next"));
        assert_eq!(slides.len(), 2, "{body}");
        assert_eq!(slides[0].code_blocks[0].code, code, "{body}");
    }
    let slides =
        parse("# T\n<!-- notes:\nbefore\n---\nafter\n-->\n<!--\nTODO\n---\n-->\n---\n# Next");
    assert_eq!(slides.len(), 2);
    assert_eq!(slides[0].notes, "before\n---\nafter");
}

#[test]
fn a_fence_indented_under_a_list_item_is_a_code_block() {
    let src = concat!(
        "# T\n1. Install\n\n   ```bash\n   # comment\n   if x; then\n     y\n   ---\n",
        "      ```\n  z\n   ```\n2. Next\n---\n# U\n\t~~~\n\ta\n\t~~~",
    );
    let slides = parse(src);
    assert_eq!(titles(&slides), ["T", "U"]);
    assert_eq!(
        slides[0].code_blocks[0].code,
        "# comment\nif x; then\n  y\n---\n   ```\nz"
    );
    assert_eq!(
        slides[0].blocks,
        [Block::Bullets(0), Block::Code(0), Block::Bullets(1)]
    );
    assert_eq!(slides[1].code_blocks[0].code, "a");
    let unclosed = "# A\n```\na\n  ```\n---\n# B";
    assert_eq!(titles(&parse(unclosed)), ["A", "B"]);
}

#[test]
fn unclosed_blocks_keep_content_and_end_with_the_slide() {
    let slides = parse(
        "# A\n```python\nprint(1)\n---\n# B\n```diagram\nX -> Y\n---\n# C\n<!-- preamble_start: python -->\nimport os",
    );
    assert_eq!(titles(&slides), ["A", "B", "C"]);
    assert_eq!(slides[0].code_blocks[0].code, "print(1)");
    assert_eq!(slides[1].diagram_blocks[0].source, "X -> Y");
    assert_eq!(slides[2].code_preambles["python"], "import os");
}

#[test]
fn front_matter_only_for_leading_key_value_block() {
    let cases: [(&str, &[&str], &str); 8] = [
        ("---\ntitle: Deck\n---\n# One", &["One"], "Deck"),
        ("\u{feff}---\ntitle: Deck\n---\n# One", &["One"], "Deck"),
        ("---\n# One\n---\n# Two", &["One", "Two"], ""),
        ("---\n---\n# One", &["One"], ""),
        (
            "---\n# settings\ntitle: Deck\ntags:\n- a\n---\n# One",
            &["One"],
            "Deck",
        ),
        (
            "---\n# Agenda\nWhen: 10am\n---\n# Two",
            &["Agenda", "Two"],
            "",
        ),
        (
            "---\n# My Talk\nauthor: Jane\n---\n# Two",
            &["My Talk", "Two"],
            "",
        ),
        (
            "---\ntitle: Not settings\n- point\n---\n# Two",
            &["", "Two"],
            "",
        ),
    ];
    for (src, expected, deck_title) in cases {
        let (meta, slides) = parse_presentation(src, None).unwrap();
        assert_eq!(titles(&slides), expected, "{src:?}");
        assert_eq!(meta.title, deck_title, "{src:?}");
    }
}

#[test]
fn front_matter_fields() {
    let src = "---\ntitle: My Deck\nauthor: Alice\ndate: 2026-03-09\naccent: \"#FF5500\"\nalign: center\ntransition: fade\ntheme: nord\n---\n# First Slide";
    let (meta, slides) = parse_presentation(src, None).unwrap();
    assert_eq!(meta.title, "My Deck");
    assert_eq!(meta.author, "Alice");
    assert_eq!(meta.date, "2026-03-09");
    assert_eq!(meta.accent, "#FF5500");
    assert_eq!(meta.default_alignment, Some(SlideAlignment::Center));
    assert_eq!(meta.transition, "fade");
    assert_eq!(meta.theme.as_deref(), Some("nord"));
    assert_eq!(titles(&slides), ["First Slide"]);

    for (value, title) in [
        ("'Single: quoted'", "Single: quoted"),
        ("\"Rust: a # b\" # why", "Rust: a # b"),
        ("Rust #1 # why", "Rust #1"),
        ("\"Fast\" and 'safe'", "\"Fast\" and 'safe'"),
        ("It's", "It's"),
    ] {
        let src = format!("---\r\ntitle: {value}\r\n---\r\n# One");
        assert_eq!(parse_presentation(&src, None).unwrap().0.title, title);
    }
}

#[test]
fn slide_directives() {
    type Check = fn(&Slide) -> bool;
    let cases: &[(&str, Check)] = &[
        ("<!-- section: Code Execution -->", |s| {
            s.section == "Code Execution"
        }),
        ("<!-- ascii_title -->", |s| s.ascii_title),
        ("<!-- ascii_title -->\n<!-- ascii_title: false -->", |s| {
            !s.ascii_title
        }),
        ("<!-- font_size: -3 -->", |s| s.font_size == Some(-3)),
        ("<!-- font_size: 99 -->", |s| s.font_size == Some(20)),
        ("<!-- text_scale: 3 -->", |s| s.text_scale == Some(3)),
        ("<!-- text_scale: 99 -->", |s| s.text_scale == Some(7)),
        ("<!-- footer: Custom Footer -->", |s| {
            s.footer.as_deref() == Some("Custom Footer")
        }),
        ("<!-- footer_align: right -->", |s| {
            s.footer_align == FooterAlign::Right
        }),
        ("<!-- align: vcenter -->", |s| {
            s.alignment == Some(SlideAlignment::VCenter)
        }),
        ("<!-- title_decoration: box -->", |s| {
            s.title_decoration.as_deref() == Some("box")
        }),
        ("<!-- transition: dissolve -->", |s| {
            s.transition == Some(TransitionType::Dissolve)
        }),
        ("<!-- animation: typewriter -->", |s| {
            s.entrance_animation == Some(EntranceAnimation::Typewriter)
        }),
        ("<!-- loop_animation: sparkle(figlet) -->", |s| {
            s.loop_animations == [(LoopAnimation::Sparkle, Some("figlet".to_string()))]
        }),
        ("<!-- fullscreen -->", |s| s.fullscreen == Some(true)),
        ("<!-- fullscreen: false -->", |s| {
            s.fullscreen == Some(false)
        }),
        ("<!-- show_section: false -->", |s| {
            s.show_section == Some(false)
        }),
        ("<!-- theme: cyber_red -->", |s| {
            s.theme_override.as_deref() == Some("cyber_red")
        }),
        ("<!-- notes: Remember this -->", |s| {
            s.notes == "Remember this"
        }),
    ];
    for (directive, check) in cases {
        let slide = &parse(&format!("{directive}\n# Title"))[0];
        assert!(check(slide), "{directive}: {slide:?}");
        assert_eq!(slide.title, "Title", "{directive}");
    }
}

#[test]
fn sections_carry_over_to_later_slides() {
    let slides = parse("<!-- section: intro -->\n# A\n---\n# B\n---\n<!-- section: next -->\n# C");
    let sections: Vec<&str> = slides.iter().map(|s| s.section.as_str()).collect();
    assert_eq!(sections, ["intro", "intro", "next"]);
}

#[test]
fn comments_and_legacy_directives_are_hidden() {
    let slides = parse(
        "# T\n<!-- some random comment -->\n<!-- timing: 2.0 -->\n<!-- title_scale: 3 -->\n<!-- font_transition: none -->\n<!--\nTODO\n-->\n<!-- notes: first\nsecond\n-->\n- bullet\n<!-- notes: third -->",
    );
    let s = &slides[0];
    assert!(s.subtitle.is_empty());
    assert!(s.paragraphs.is_empty());
    assert_eq!(s.bullets.len(), 1);
    assert_eq!(s.notes, "first\nsecond\nthird", "notes add up");
}

#[test]
fn list_items_need_a_marker_and_whitespace() {
    let cases = [
        ("- dash", Some(("dash", 0))),
        ("* star", Some(("star", 0))),
        ("+ plus", Some(("plus", 0))),
        ("  - nested", Some(("nested", 1))),
        ("    - deep", Some(("deep", 1))),
        ("1. first", Some(("1. first", 0))),
        ("   12) twelfth", Some(("12) twelfth", 1))),
        ("**Bold** text", None),
        ("*Note:* x", None),
        ("-5 degrees", None),
    ];
    for (line, bullet) in cases {
        let slide = &parse(&format!("# T\n{line}"))[0];
        let got: Vec<(&str, usize)> = slide
            .bullets
            .iter()
            .map(|b| (b.text.as_str(), b.depth))
            .collect();
        match bullet {
            Some(item) => assert_eq!(got, [item], "{line}"),
            None => {
                assert!(got.is_empty(), "{line}");
                assert_eq!(slide.subtitle, line);
            }
        }
    }
}

#[test]
fn list_depth_follows_the_parent_item_whatever_the_indent_width() {
    let slide = &parse("# T\n- a\n    - b\n        - c\n\t- d\n- e\n  - f")[0];
    let depths: Vec<usize> = slide.bullets.iter().map(|b| b.depth).collect();
    assert_eq!(depths, [0, 1, 2, 1, 0, 1]);
}

#[test]
fn an_indented_line_continues_the_item_above_it() {
    let s =
        &parse("# T\n- a\n  more\n  still\n- b\n\n  apart\n- c\ntext\n- d <!-- pause -->\n  e")[0];
    let texts: Vec<&str> = s.bullets.iter().map(|b| b.text.trim()).collect();
    assert_eq!(texts, ["a more still", "b", "c", "d"]);
    assert_eq!(s.paragraphs, ["apart", "text", "e"]);
    let s = &parse("# T\n<!-- column_layout: [1] -->\n<!-- column: 0 -->\n1. a\n   more")[0];
    let column = &s.columns.as_ref().unwrap().contents[0];
    assert_eq!(column.bullets[0].text, "1. a more");
    assert_eq!(column.items, [ColumnItem::Bullet(0)]);
}

#[test]
fn headings_and_rules() {
    let slide = &parse("# T\n## Sub heading\ntext\n### Third\n***\n* * *\n___\n# Second")[0];
    assert_eq!(slide.title, "T");
    assert_eq!(slide.subtitle, "**Sub heading**");
    assert_eq!(slide.paragraphs, ["text", "**Third**", "**Second**"]);
    assert!(slide.bullets.is_empty());
    let slide = &parse("# C# ##\nsub\n ## In #\n### F#\n## **Bold** part\n### *All*\n > quote")[0];
    assert_eq!(slide.title, "C#");
    assert_eq!(
        slide.paragraphs,
        ["**In**", "**F#**", "__**Bold** part__", "__*All*__"]
    );
    assert_eq!(slide.block_quotes[0].lines, ["quote"]);
}

#[test]
fn blocks_record_source_order() {
    let slides = parse(
        "# T\nSubtitle\n\nIntro line one\nline two\n- a\n- b\n```sh\nls\n```\n> quote\n> more\n\n| h |\n|---|\n| r |\n\n- c",
    );
    let s = &slides[0];
    assert_eq!(s.subtitle, "Subtitle");
    assert_eq!(s.paragraphs, ["Intro line one line two"]);
    assert_eq!(s.block_quotes[0].lines, ["quote", "more"]);
    assert_eq!(
        s.blocks,
        [
            Block::Paragraph(0),
            Block::Bullets(0),
            Block::Code(0),
            Block::Quote(0),
            Block::Table(0),
            Block::Bullets(1),
        ]
    );
    assert_eq!(s.bullet_groups, [0..2, 2..3]);
}

#[test]
fn text_without_title_is_kept() {
    let slides = parse("# Deck\n---\nThank you!");
    assert_eq!(slides[1].subtitle, "");
    assert_eq!(slides[1].paragraphs, ["Thank you!"]);
}

#[test]
fn fence_info_string() {
    let cases = [
        ("```python", "python", None, ""),
        ("```bash +exec", "bash", Some(ExecMode::Exec), ""),
        ("```bash +pty", "bash", Some(ExecMode::Pty), ""),
        ("```rust {label: \"main.rs\"}", "rust", None, "main.rs"),
        ("```c++ +exec", "c++", Some(ExecMode::Exec), ""),
        ("```rust,ignore", "rust,ignore", None, ""),
        ("```objective-c", "objective-c", None, ""),
        (
            "```shell-session +pty {label: \"s\"}",
            "shell-session",
            Some(ExecMode::Pty),
            "s",
        ),
        ("```+exec", "", Some(ExecMode::Exec), ""),
        (
            "```python {label: \"{a}\"} +exec",
            "python",
            Some(ExecMode::Exec),
            "{a}",
        ),
        ("```{1|2} python +pty", "python", Some(ExecMode::Pty), ""),
        ("~~~python", "python", None, ""),
    ];
    for (open, language, exec_mode, label) in cases {
        let close = &open[..3];
        let slides = parse(&format!("# T\n{open}\n- body\n{close}"));
        let block = &slides[0].code_blocks[0];
        assert_eq!(block.language, language, "{open}");
        assert_eq!(block.exec_mode, exec_mode, "{open}");
        assert_eq!(block.label, label, "{open}");
        assert_eq!(block.code, "- body", "{open}");
    }
}

#[test]
fn ignored_fence_flags_are_reported() {
    for (open, ignored) in [
        ("```python +exce", "+exce"),
        ("```python {1-x}", "{1-x}"),
        ("```python {label: fib}", "{label: fib}"),
        ("```diagram style=brackets", "style=brackets"),
        ("```chart style=column", "style=column"),
    ] {
        let warning = format!("ignored '{ignored}' on a code fence");
        assert_warns(&format!("# T\n{open}\na: 1\n```"), &[(2, &warning)]);
    }
    assert_warns("# T\n```rust,ignore title=\"x\" {1,3-4|all}\n```", &[]);
}

#[test]
fn preamble_is_stored_per_language() {
    let src = "# Code\n<!-- preamble_start: python -->\nimport math\n<!-- preamble_end -->\n```python +exec\nprint(math.pi)\n```";
    let slide = &parse(src)[0];
    assert_eq!(slide.code_preambles["python"], "import math");
    assert_eq!(slide.code_blocks[0].code, "print(math.pi)");
    let twice = "# T\n<!-- preamble_start: c -->\na\n<!-- preamble_end -->\n<!-- preamble_start: c -->\nb\n<!-- preamble_end -->";
    assert_eq!(parse(twice)[0].code_preambles["c"], "a\nb");
}

#[test]
fn directive_values_without_effect_are_reported() {
    for directive in [
        "ascii_title: maybe",
        "loop_animation: sparkle(figlt)",
        "image_color: reddish",
    ] {
        let warning = directive.split_once(": ").map(|(_, v)| format!("'{v}'"));
        assert_warns(
            &format!("# T\n<!-- {directive} -->"),
            &[(2, &warning.unwrap())],
        );
    }
}

#[test]
fn image_directives_and_path_resolution() {
    let src = "# S\n<!-- image_scale: 50 -->\n<!-- image_render: ascii -->\n<!-- image_position: right -->\n<!-- image_color: #FF0000 -->\n![alt text](img/a.png)";
    let (_, slides) = parse_presentation(src, Some(Path::new("/deck"))).unwrap();
    let img = slides[0].image.as_ref().unwrap();
    assert_eq!(img.path, Path::new("/deck/img/a.png"));
    assert_eq!(img.alt_text, "alt text");
    assert_eq!(img.scale, 50);
    assert_eq!(img.render_mode, ImageRenderMode::Ascii);
    assert_eq!(img.position, ImagePosition::Right);
    assert_eq!(img.color_override, "#FF0000");
}

#[test]
fn image_paths_and_images_that_cannot_show() {
    for (line, path) in [
        ("![a](my pic (1).png)", "my pic (1).png"),
        ("![a](b.png \"Title\")", "b.png"),
        ("  ![a](b.png 'x')  ", "b.png"),
    ] {
        let slide = &parse(&format!("# T\n{line}"))[0];
        let image = slide.image.as_ref().expect(line);
        assert_eq!(image.path, Path::new(path), "{line}");
    }
    assert_warns("# T\n![a](a.png)\n![b](b.png)", &[(3, "replaces the last")]);
    assert_warns(
        "# T\n<!-- column_layout: [1, 1] -->\n<!-- column: 0 -->\n![a](a.png)\n<!-- column: 1 -->\n![b](b.png)\n<!-- reset_layout -->\n![c](c.png)",
        &[],
    );
    assert_warns(
        "# T\n- ![a](a.png)\n> see ![a](a.png) here\n\nwrite `![a](a.png)`",
        &[(2, "alone on its line"), (3, "alone on its line")],
    );
}

#[test]
fn columns_route_content_by_column() {
    let slides = parse(
        "# T\n<!-- column_layout: [2, 1] -->\n<!-- column_separator: none -->\n<!-- column: 0 -->\n**Header**\n- a\n**Later**\n- b\n<!-- column: 1 -->\n![i](c.png)\n<!-- image_scale: 40 -->\n| k | v |\n|---|---|\n| a | 1 |\n<!-- column: 1 -->\n> [!TIP]\n> inside\n<!-- column: 5 -->\n- out of range\n<!-- reset_layout -->\n- after\n> outside",
    );
    let s = &slides[0];
    let cols = s.columns.as_ref().unwrap();
    assert_eq!(cols.ratios, [2, 1]);
    assert!(!cols.separator);
    assert_eq!(cols.contents[0].text_lines, ["**Header**", "**Later**"]);
    assert_eq!(cols.contents[0].bullets[1].text, "b");
    assert_eq!(
        cols.contents[0].items,
        [
            ColumnItem::Text(0),
            ColumnItem::Bullet(0),
            ColumnItem::Text(1),
            ColumnItem::Bullet(1)
        ]
    );
    let img = cols.contents[1].image.as_ref().unwrap();
    assert_eq!((img.path.as_str(), img.scale), ("c.png", Some(40)));
    assert_eq!(
        cols.contents[1].items,
        [
            ColumnItem::Image,
            ColumnItem::Table(0),
            ColumnItem::Quote(0)
        ],
        "a table or quote ends with its column"
    );
    assert_eq!(cols.contents[1].tables[0].rows, [["a", "1"]]);
    let slide_bullets: Vec<&str> = s.bullets.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(slide_bullets, ["out of range", "after"]);
    assert_eq!(
        s.blocks,
        [Block::Columns, Block::Bullets(0), Block::Quote(0)]
    );
}

#[test]
fn a_second_column_layout_keeps_the_first_ones_content() {
    let src = concat!(
        "# T\n<!-- column_layout: [1, 2] -->\n<!-- column: 0 -->\n- a\n<!-- reset_layout -->\nmid\n",
        "<!-- column_layout: [1, 1, 3] -->\n<!-- column: 0 -->\n- b\n<!-- column: 2 -->\n- c",
    );
    let columns = parse(src)[0].columns.clone().unwrap();
    assert_eq!(columns.ratios, [1, 2, 3]);
    let texts = columns.contents.iter().map(|c| c.bullets.iter());
    let texts: Vec<Vec<&str>> = texts
        .map(|b| b.map(|b| b.text.as_str()).collect())
        .collect();
    assert_eq!(texts, [vec!["a", "b"], vec![], vec!["c"]]);
    assert_warns(src, &[(7, "one column layout")]);
}

#[test]
fn what_a_column_cannot_hold_is_reported() {
    let in_column = |body: &str| {
        format!("# T\n<!-- column_layout: [1, 1] -->\n<!-- column: 0 -->\n{body}\n<!-- reset_layout -->")
    };
    let src = in_column("```chart\na: 1\n```");
    assert_eq!(parse(&src)[0].charts.len(), 1);
    assert_warns(&src, &[(4, "a chart cannot go in a column")]);
    assert_warns(&in_column("```mermaid\nA\n```"), &[(4, "Mermaid")]);
    assert_warns(&in_column("```sh\nls\n```\n$$x$$"), &[]);
    assert_warns(
        "# T\n<!-- column_layout: [300, 1] -->",
        &[(2, "'[300, 1]'")],
    );
}

#[test]
fn tables_keep_alignment_and_empty_cells() {
    let src = "# Slide\n| Name | Unit | Value |\n| :--- | :---: | ---: |\n| foo | m | 1 |\n| bar |  | 2 |";
    let table = &parse(src)[0].tables[0];
    assert_eq!(table.headers, ["Name", "Unit", "Value"]);
    assert_eq!(
        table.alignments,
        [TableAlign::Left, TableAlign::Center, TableAlign::Right]
    );
    assert_eq!(table.rows, [["foo", "m", "1"], ["bar", "", "2"]]);

    let rows = |body: &str| {
        let table = parse(&format!("# T\n| a | b |\n|---|--:|\n{body}"))[0].tables[0].clone();
        assert_eq!(table.alignments, [TableAlign::Left, TableAlign::Right]);
        table.rows
    };
    let indented = &parse("# T\n- a\n  | h |\n  |---|\n  | 1 |")[0];
    assert_eq!(indented.tables[0].rows, [["1"]]);
    let open = &parse("# T\n\na | b\n--- | ---\n1 | 2\n- x | y\n\nx | y")[0];
    assert_eq!(open.tables[0].headers, ["a", "b"]);
    assert_eq!(open.tables[0].rows, [["1", "2"]]);
    assert_eq!(open.bullets[0].text, "x | y");
    assert_eq!(open.paragraphs, ["x | y"]);
    for (body, expected) in [
        ("| - | - |\n| 1 | 2 |", [["-", "-"], ["1", "2"]]),
        ("| 1 | 2\n| 3 | 4 |", [["1", "2"], ["3", "4"]]),
        ("| `x \\| y` | \\| |\n| | |", [["`x | y`", "|"], ["", ""]]),
    ] {
        assert_eq!(rows(body), expected, "{body}");
    }
}

#[test]
fn table_rows_wider_than_the_header_are_reported() {
    assert_warns(
        "# T\n| a | b |\n|---|---|\n| `x | y` | 1 |\n| 1 |",
        &[(4, "more cells than the header")],
    );
}

#[test]
fn pipe_lines_without_a_separator_row_are_text() {
    let s = &parse("# T\nsub\n\n| one |\n| two |\n- a\ntext\n|x|\n<!-- pause -->\nend")[0];
    assert!(s.tables.is_empty());
    assert_eq!(s.paragraphs, ["| one |", "| two |", "text", "|x|", "end"]);
    assert_eq!(s.steps, [Step::Pause(5)]);
}

#[test]
fn bundled_decks_parse_into_titled_slides() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("presentations/examples");
    let mut decks = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "md") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let (meta, slides) = parse_presentation(&source, path.parent()).unwrap();
        assert!(!meta.title.is_empty(), "{path:?}: front matter");
        assert!(!slides.is_empty(), "{path:?}");
        for slide in &slides {
            assert!(
                !slide.title.is_empty(),
                "{path:?}: slide {} has no title",
                slide.number
            );
        }
        decks += 1;
    }
    assert!(decks > 0, "no decks in {dir:?}");

    let source = std::fs::read_to_string(dir.join("test_presentation.md")).unwrap();
    let (_, slides) = parse_presentation(&source, None).unwrap();
    assert!(slides.iter().any(|s| !s.tables.is_empty()));
    assert!(slides.iter().any(|s| !s.block_quotes.is_empty()));
    assert!(slides.iter().any(|s| s.columns.is_some()));
}

#[test]
fn pauses_and_highlight_groups_become_build_steps() {
    let s = &parse(concat!(
        "# T\n<!-- pause -->\nIntro\n- a\n<!-- pause -->\n- b\n",
        "```rust {label: \"x.rs\"} {1,3-4|all}\nfn main() {}\n```\n",
        "```py {label: \"bad\"} {2-1}\npass\n```",
    ))[0];
    assert_eq!(
        s.subtitle, "",
        "text after a pause is not the always-visible subtitle"
    );
    assert_eq!(
        s.blocks,
        [
            Block::Paragraph(0),
            Block::Bullets(0),
            Block::Bullets(1),
            Block::Code(0),
            Block::Code(1)
        ]
    );
    assert_eq!(
        s.steps,
        [
            Step::Pause(0),
            Step::Pause(2),
            Step::Highlight { code: 0, group: 1 }
        ]
    );
    assert_eq!(s.code_blocks[0].label, "x.rs");
    assert_eq!(s.code_blocks[0].highlights, [vec![(1, 1), (3, 4)], vec![]]);
    assert!(s.code_blocks[1].highlights.is_empty());
}

#[test]
fn github_alerts_become_callouts() {
    let s = &parse("# T\n> [!WARNING]\n> Careful\n\n> [!tip] Pro move\n> x\n\n> [!bogus]\n> y")[0];
    let callouts: Vec<_> = s.block_quotes.iter().map(|q| q.callout.clone()).collect();
    assert_eq!(
        callouts,
        [
            Some((Callout::Warning, "Warning".to_string())),
            Some((Callout::Tip, "Pro move".to_string())),
            None,
        ]
    );
    assert_eq!(s.block_quotes[0].lines, ["Careful"]);
    assert_eq!(s.block_quotes[2].lines, ["[!bogus]", "y"]);
}

#[test]
fn charts_polls_and_qr_codes_parse() {
    let s = &parse(concat!(
        "# T\n```chart style=columns\n# Latency\np50: 12 ms\np99: 1,250 ms\nno value here\n```\n",
        "```qr\n  https://x.dev  \n```\n",
        "```poll\n# Tabs or spaces?\n- Tabs\n\n2. Spaces\nBoth\n```",
    ))[0];
    assert_eq!(s.blocks, [Block::Chart(0), Block::Qr(0), Block::Poll(0)]);
    assert_eq!(
        s.polls[0],
        Poll {
            question: "Tabs or spaces?".into(),
            options: vec!["Tabs".into(), "Spaces".into(), "Both".into()],
        }
    );
    let chart = &s.charts[0];
    assert!(chart.columns);
    assert_eq!(chart.title.as_deref(), Some("Latency"));
    assert_eq!(
        chart.bars,
        [
            ("p50".to_string(), 12.0, "12 ms".to_string()),
            ("p99".to_string(), 1250.0, "1,250 ms".to_string()),
        ]
    );
    assert_eq!(s.qr_codes, ["https://x.dev"]);
}

#[test]
fn chart_lines_that_draw_no_bar_are_reported() {
    let src = "# T\n```chart\n# c\n10:30: 38 ms (p50: fast)\n\nb: -5\nc: $38\n```";
    let bars = &parse(src)[0].charts[0].bars;
    let expected = ("10:30".to_string(), 38.0, "38 ms (p50: fast)".to_string());
    assert_eq!(bars, &[expected]);
    assert_warns(src, &[(6, "chart line"), (7, "chart line")]);
}

#[test]
fn front_matter_duration_is_minutes_unless_marked() {
    let minutes = |v: &str| {
        let src = format!("---\nduration: {v}\n---\n# One");
        let (meta, _) = parse_presentation(&src, None).unwrap();
        meta.duration.map(|d| d.as_secs_f64() / 60.0)
    };
    for (value, expected) in [
        ("20", Some(20.0)),
        ("45m", Some(45.0)),
        ("45 min", Some(45.0)),
        ("1h", Some(60.0)),
        ("1h30m", Some(90.0)),
        ("0", None),
        ("soon", None),
        ("1e30", None),
    ] {
        assert_eq!(minutes(value), expected, "{value}");
    }
}

#[test]
fn pauses_inside_columns_tag_the_items_after_them() {
    let s = &parse(concat!(
        "# T\n<!-- column_layout: [1, 1] -->\n<!-- column: 0 -->\n- a\n<!-- pause -->\n- b\n",
        "<!-- column: 1 -->\n<!-- pause -->\n- c\n<!-- reset_layout -->\nAfter",
    ))[0];
    let cols = s.columns.as_ref().unwrap();
    assert_eq!(cols.contents[0].pauses_before, [0, 1]);
    assert_eq!(cols.contents[1].pauses_before, [2]);
    assert_eq!(s.steps, [Step::Pause(1), Step::Pause(1)]);
    assert_eq!(s.blocks, [Block::Columns, Block::Paragraph(0)]);
}

#[test]
fn templates_apply_their_directives_where_they_appear() {
    let src = concat!(
        "---\ntitle: T\ntemplates:\n  divider:\n    align: center\n    title_decoration: box\n",
        "  title:\n    ascii_title:\n    align: hcenter\n---\n",
        "# A\n<!-- template: divider -->\n<!-- title_decoration: underline -->\n---\n",
        "# B\n<!-- template: closing -->\n---\n",
        "# C\n<!-- template: title -->\n---\n",
        "# D\n<!-- template: nope -->",
    );
    let (meta, s) = parse_presentation(src, None).unwrap();
    assert_eq!(meta.title, "T");
    assert_eq!(
        meta.default_alignment, None,
        "template lines are not deck settings"
    );
    assert_eq!(s[0].alignment, Some(SlideAlignment::Center));
    assert_eq!(
        s[0].title_decoration.as_deref(),
        Some("underline"),
        "later directives win"
    );
    assert!(s[1].ascii_title && s[1].alignment == Some(SlideAlignment::Center));
    assert_eq!(s[1].loop_animations[0].1.as_deref(), Some("figlet"));
    assert_eq!(
        (s[2].alignment, s[2].ascii_title),
        (Some(SlideAlignment::HCenter), true),
        "a deck template replaces the built-in, and may set a directive without a value"
    );
    assert_eq!(meta.warnings[0].message, "unknown template 'nope'");
}

#[test]
fn ignored_keys_and_directives_are_reported_at_their_line() {
    let src = concat!(
        "---\nthme: nord\nduration: 20 minutes\n---\n",
        "# A\n<!-- algn: center -->\n<!-- transition: zoom -->\n<!-- TODO -->\n",
        "<!-- column_layout: [1, 1] -->\n<!-- column: 2 -->\n<!-- pause -->",
    );
    let (meta, _) = parse_presentation(src, None).unwrap();
    let got: Vec<(usize, &str)> = meta
        .warnings
        .iter()
        .map(|w| (w.line, w.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (2, "unknown front matter key 'thme' (did you mean 'theme'?)"),
            (3, "invalid value '20 minutes' for 'duration'"),
            (6, "unknown directive 'algn' (did you mean 'align'?)"),
            (7, "invalid value 'zoom' for 'transition'"),
            (10, "invalid value '2' for 'column'"),
        ]
    );
}

#[test]
fn display_math_blocks_and_math_in_titles() {
    let s = &parse(concat!(
        "# Area $\\pi r^2$\n",
        "$$\n\\frac{a}{b}\n$$\n",
        "$$ E = mc^2 $$\n",
        "$$ x\n+ y $$\n",
        "$$x$$ inline stays a paragraph\n",
        "$$$ premium tier\n",
        "<!-- column_layout: [1, 1] -->\n<!-- column: 1 -->\n$$ \\alpha $$",
    ))[0];
    assert_eq!(s.title, "Area πr²");
    let titles = [
        ("Save \\$5 or $x^2$", "Save $5 or x²"),
        ("**Bold** \\* `a_b` [link](https://a.b)", "Bold * a_b link"),
        ("snake_case 2 * 3 * 4", "snake_case 2 * 3 * 4"),
    ];
    for (source, title) in titles {
        assert_eq!(parse(&format!("# {source}"))[0].title, title);
    }
    assert_eq!(
        s.blocks,
        [
            Block::Math(0),
            Block::Math(1),
            Block::Math(2),
            Block::Paragraph(0),
            Block::Columns
        ]
    );
    assert!(s.paragraphs[0].contains("premium tier"), "`$$$` is text");
    let unclosed = &parse("# T\n$$ \\alpha\n- kept")[0];
    assert!(
        unclosed.math.is_empty() && unclosed.bullets.len() == 1,
        "an unclosed `$$` does not swallow the slide"
    );
    assert_eq!(s.math, ["\\frac{a}{b}", "E = mc^2", "x\n+ y"]);
    let column = &s.columns.as_ref().unwrap().contents[1];
    assert_eq!(
        (column.items.as_slice(), column.math.as_slice()),
        (
            [ColumnItem::Math(0)].as_slice(),
            ["\\alpha".to_string()].as_slice()
        )
    );
}

#[test]
fn a_code_block_missing_its_closer_does_not_swallow_the_next_slide() {
    let src = "# A\n```bash\necho a\n---\n# B\n```python\nprint(1)\n```\n---\n# C\n```yaml\na: 1\n---\nb: 2\n```";
    let (meta, slides) = parse_presentation(src, None).unwrap();
    assert_eq!(titles(&slides), ["A", "B", "C"]);
    assert_eq!(slides[0].code_blocks[0].code, "echo a");
    assert_eq!(slides[1].code_blocks[0].code, "print(1)");
    assert_eq!(
        slides[2].code_blocks[0].code, "a: 1\n---\nb: 2",
        "a closed block may still hold a `---` line"
    );
    let got: Vec<(usize, &str)> = meta
        .warnings
        .iter()
        .map(|w| (w.line, w.message.as_str()))
        .collect();
    assert_eq!(got, [(2, "code block has no closing fence")]);
}

/// Each warning of `src` as (line, message).
fn warnings(src: &str) -> Vec<(usize, String)> {
    let (meta, _) = parse_presentation(src, None).unwrap();
    let warnings = meta.warnings.into_iter();
    warnings.map(|w| (w.line, w.message)).collect()
}

/// Asserts that `src` warns once per entry, at that line and with that text in the message.
#[track_caller]
fn assert_warns(src: &str, expected: &[(usize, &str)]) {
    let got = warnings(src);
    let matches = got.len() == expected.len()
        && got
            .iter()
            .zip(expected)
            .all(|((line, message), (at, text))| line == at && message.contains(text));
    assert!(matches, "{src}\n got {got:?}\nwant {expected:?}");
}

#[test]
fn a_comment_that_ends_early_or_never_is_reported() {
    let leak = "# T\n<!-- notes:\nSHOW: <!-- pause --> steps\nsecret\n-->\n- a";
    let s = &parse(leak)[0];
    assert_eq!(s.notes, "SHOW: <!-- pause", "it ends where GitHub ends it");
    assert_warns(
        leak,
        &[
            (3, "inside the comment from line 2"),
            (5, "`-->` outside a comment"),
        ],
    );
    for (comment, warning) in [
        (
            "<!-- notes: a <!-- pause --> secret -->",
            "inside the comment from line 2",
        ),
        ("<!-- notes: a --> b, secret -->", "`-->` outside a comment"),
        ("<!-- notes: a\nb --> secret", "is hidden"),
    ] {
        let src = format!("# T\n{comment}\n- b");
        let at = 1 + comment.lines().count();
        assert_warns(&src, &[(at, warning)]);
        let s = &parse(&src)[0];
        assert!(
            s.paragraphs.is_empty() && s.subtitle.is_empty(),
            "{comment}"
        );
    }
    assert_warns(
        "# T\n<!-- notes: hidden\n- b",
        &[(2, "comment has no closing `-->`")],
    );
    assert_warns(
        "# T\n<!-- preamble_start: python -->\nimport x",
        &[(2, "preamble has no `preamble_end`")],
    );
}

#[test]
fn an_unclosed_comment_does_not_swallow_the_next_slide() {
    let src = "# A\n<!-- notes:\nforgot\n---\n# B\n- b\n<!-- pause -->\n- c\n---\n# C";
    assert_eq!(titles(&parse(src)), ["A", "B", "C"]);
    assert_warns(src, &[(2, "comment has no closing `-->`")]);
}

#[test]
fn text_and_comments_share_a_line() {
    let s = &parse(concat!(
        "# T <!-- notes: one -->\n",
        "- a <!-- notes: two -->\n",
        "<!-- pause --> - b\n",
        "- c <!-- pause -->\n",
        "- d <!-- notes: three\nfour -->\nend\n",
        "- `<!-- pause -->` and a <!-- b\n\n",
        "- e",
    ))[0];
    assert_eq!(s.title, "T");
    let bullets: Vec<&str> = s.bullets.iter().map(|b| b.text.trim()).collect();
    assert_eq!(
        bullets,
        ["a", "b", "c", "d", "`<!-- pause -->` and a <!-- b", "e"]
    );
    assert!(s.bullets.iter().all(|b| b.depth == 0));
    assert_eq!(s.paragraphs, ["end"]);
    assert_eq!(s.notes, "one\ntwo\nthree\nfour");
    assert_eq!(s.steps, [Step::Pause(1), Step::Pause(2)]);
}

#[test]
fn comments_over_several_lines_hold_notes_or_say_why_not() {
    let s = &parse("# T\n<!--\nnotes: a\nb\n-->\n<!-- notes :\nc\n-->")[0];
    assert_eq!(s.notes, "a\nb\nc");
    for (comment, warning) in [
        ("<!-- notes\nx\n-->", "notes need a colon"),
        ("<!-- Notes:\nx\n-->", "did you mean 'notes'"),
        ("<!-- footer: a\nb -->", "'footer' must be on one line"),
        ("<!-- image-scale: 40 -->", "did you mean 'image_scale'"),
    ] {
        assert_warns(&format!("# T\n{comment}"), &[(2, warning)]);
    }
    assert_warns("# T\n<!--\nTODO: reword\nthis\n-->", &[]);
}
