//! Presenter behavior checked on the composed screen.

use super::*;
use crate::terminal::protocols::ImageProtocol;

pub(super) fn presenter(md: &str) -> Presenter {
    // State writes fail quietly here, so tests never touch the disk.
    presenter_at(md, PathBuf::from("/nonexistent/ostendo-test/deck.md"))
}

pub(super) fn presenter_at(md: &str, presentation_path: PathBuf) -> Presenter {
    let (meta, slides) = crate::markdown::parse_presentation(md, None).unwrap();
    let mut p = Presenter::new(PresenterConfig {
        slides,
        meta,
        theme: ThemeRegistry::load().get("terminal_green").unwrap(),
        theme_explicit: true,
        start: Some(0),
        presentation_path,
        image_protocol: Some(ImageProtocol::Blocks),
        remote: None,
        allow_exec: true,
        allow_remote_exec: false,
        fullscreen: false,
        timer: false,
        scale: 100,
        record: None,
        kiosk: false,
        kiosk_interval: 15.0,
    });
    p.watcher = None;
    p.width = 60;
    p.height = 20;
    p
}

/// Screen rows as plain text, trailing spaces trimmed.
pub(super) fn screen(p: &mut Presenter) -> Vec<String> {
    p.compose()
        .rows
        .iter()
        .map(|r| {
            let text: String = r.line.spans.iter().map(|s| s.text.as_str()).collect();
            text.trim_end().to_string()
        })
        .collect()
}

fn row_of(rows: &[String], needle: &str) -> Option<usize> {
    rows.iter().position(|r| r.contains(needle))
}

#[test]
fn pauses_build_the_slide_without_moving_it() {
    let mut p = presenter(
        "# Plan\n<!-- align: center -->\n- one\n<!-- pause -->\n- two, a longer item\n<!-- pause -->\nDone.\n---\n# Next",
    );
    let first = screen(&mut p);
    assert!(row_of(&first, "two").is_none() && row_of(&first, "Done").is_none());
    p.next_slide();
    let second = screen(&mut p);
    assert!(row_of(&second, "two").is_some() && row_of(&second, "Done").is_none());
    p.next_slide();
    let built = screen(&mut p);
    assert!(row_of(&built, "Done").is_some());
    assert_eq!(
        row_of(&first, "one"),
        row_of(&built, "one"),
        "content shifted"
    );
    let bullet_col = |needle: &str| built[row_of(&built, needle).unwrap()].find('•');
    assert_eq!(
        bullet_col("one"),
        bullet_col("two"),
        "a list split by pauses stays aligned"
    );

    p.next_slide();
    assert_eq!(p.current, 1);
    p.prev_slide();
    assert!(
        row_of(&screen(&mut p), "Done").is_some(),
        "going back shows it built"
    );
}

#[test]
fn code_highlights_step_through_their_groups() {
    let mut p = presenter("# Code\n```rust {1|2|all}\nlet a = 1;\nlet b = 2;\n```");
    let bars = |p: &mut Presenter| -> Vec<bool> {
        let screen = p.compose();
        ["let a", "let b"]
            .iter()
            .map(|needle| {
                let row = screen.rows.iter().find(|r| {
                    r.line
                        .spans
                        .iter()
                        .map(|s| s.text.as_str())
                        .collect::<String>()
                        .contains(needle)
                });
                row.is_some_and(|r| r.line.spans.iter().any(|s| s.text == "▌"))
            })
            .collect()
    };
    assert_eq!(bars(&mut p), [true, false]);
    p.next_slide();
    assert_eq!(bars(&mut p), [false, true]);
    p.next_slide();
    assert_eq!(bars(&mut p), [false, false]);
}

#[test]
fn reload_jumps_to_the_edited_slide_fully_built() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let deck =
        |last: &str| format!("# One\n---\n# Two\n---\n# Three\n- a\n<!-- pause -->\n- {last}");
    std::fs::write(&path, deck("b")).unwrap();
    let mut p = presenter_at(&deck("b"), path.clone());

    std::fs::write(&path, deck("changed")).unwrap();
    p.reload();
    assert_eq!((p.current, p.step), (2, 1));
    assert!(row_of(&screen(&mut p), "changed").is_some());

    p.goto_slide(0);
    std::fs::write(&path, format!("---\ntitle: New\n---\n{}", deck("changed"))).unwrap();
    p.reload();
    assert_eq!(p.current, 0, "front matter edits keep the position");
}

#[test]
fn chart_bars_scale_to_the_largest_value() {
    let mut p = presenter("# Chart\n```chart\nFull: 10\nHalf: 5 ms\n```");
    let rows = screen(&mut p);
    let row = |label: &str| rows[row_of(&rows, label).unwrap()].clone();
    let (full, half) = (
        row("Full").matches('█').count(),
        row("Half").matches('█').count(),
    );
    assert!(
        full > 20 && full.abs_diff(half * 2) <= 1,
        "{full} vs {half}"
    );
    let value_col = |label: &str, value: &str| {
        let r = row(label);
        assert!(r.ends_with(value), "{r:?}");
        r.chars().count() - value.chars().count()
    };
    assert_eq!(
        value_col("Full", "10"),
        value_col("Half", "5 ms"),
        "values line up"
    );
}

#[test]
fn the_timer_shows_how_far_behind_pace_the_talk_is() {
    let mut p = presenter("---\nduration: 8\n---\n# A\n---\n# B\n---\n# C\n---\n# D");
    // Two minutes is the plan for the first of four slides; five have passed.
    p.timer_start = Instant::now().checked_sub(std::time::Duration::from_secs(300));
    let bar = screen(&mut p).pop().unwrap();
    assert!(bar.contains("/ 8:00 · 3:00 behind"), "{bar}");

    p.goto_slide(3);
    let bar = screen(&mut p).pop().unwrap();
    assert!(bar.contains("/ 8:00") && !bar.contains("behind"), "{bar}");
}

#[test]
fn overflow_report_names_slides_that_would_scroll() {
    let long: String = (1..=30).map(|i| format!("- item {i}\n")).collect();
    let md = format!("# Fits\n- one\n---\n# Long\n{long}---\n# Built\n- a\n<!-- pause -->\n{long}");
    let (meta, slides) = crate::markdown::parse_presentation(&md, None).unwrap();
    let mut p = presenter(&md);
    let config = PresenterConfig {
        slides,
        meta,
        theme: p.base_theme.clone(),
        theme_explicit: true,
        start: Some(0),
        presentation_path: p.presentation_path.clone(),
        image_protocol: Some(ImageProtocol::Blocks),
        remote: None,
        allow_exec: true,
        allow_remote_exec: false,
        fullscreen: false,
        timer: false,
        scale: 100,
        record: None,
        kiosk: false,
        kiosk_interval: 15.0,
    };
    let report = overflowing_slides(config, 60, 20);
    let slides: Vec<usize> = report.iter().map(|r| r.0).collect();
    assert_eq!(slides, [2, 3], "hidden steps count too");
    // The compact layout drops list spacing: 30 items plus the title fill 32 rows.
    let layout = {
        p.current = 1;
        p.layout()
    };
    assert_eq!(report[0].1, 32 - layout.content_rows);
}

#[test]
fn a_one_row_terminal_shows_a_scrolling_slide_without_panicking() {
    let long: String = (1..=30).map(|i| format!("- item {i}\n")).collect();
    let mut p = presenter(&format!("# Long\n{long}"));
    p.height = 1;
    assert_eq!(screen(&mut p).len(), 1);
}

/// A window can be dragged to any size mid-talk; the deck that shows every
/// feature must lay out at all of them.
#[test]
fn every_feature_composes_at_any_terminal_size() {
    // Mermaid blocks would start a browser each.
    let deck = include_str!("../../../presentations/examples/test_presentation.md")
        .replace("mermaid", "text");
    let emoji = "⚠\u{fe0f}".repeat(12);
    let deck = format!(
        "{deck}\n---\n# {emoji}\n- {emoji}\n\n```chart\n{emoji}: 5\n```\n---\n# {emoji}\n\n```sh\n{emoji}\n```\n\n| {emoji} |\n|---|\n| {emoji} |"
    );
    let mut p = presenter(&deck);
    p.audience_url = Some("http://192.168.1.20:8766".to_string());
    p.images.wait();
    for (width, height) in [
        (1, 1),
        (2, 3),
        (3, 40),
        (5, 9),
        (9, 2),
        (17, 6),
        (34, 24),
        (61, 4),
    ] {
        (p.width, p.height) = (width, height);
        for slide in 0..p.slides.len() {
            p.goto_slide(slide);
            p.step = p.slides[slide].steps.len();
            for (notes, side) in [(false, false), (true, false), (true, true)] {
                (p.show_notes, p.notes_side) = (notes, side);
                p.compose();
            }
        }
        for mode in [Mode::Help, Mode::Overview, Mode::Command, Mode::Search] {
            p.mode = mode;
            p.compose();
        }
        p.mode = Mode::Normal;
    }
}

#[test]
fn the_remote_learns_what_comes_next() {
    let mut p = presenter("# Build\n- a\n<!-- pause -->\n- b\n---\n# Summary");
    let (tx, mut rx) = tokio::sync::broadcast::channel(8);
    p.state_broadcast = Some(tx);
    let mut up_next = |p: &mut Presenter| {
        p.broadcast_state();
        let json: serde_json::Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        json["up_next"].as_str().unwrap().to_string()
    };
    assert_eq!(up_next(&mut p), "1 more step on this slide");
    p.next_slide();
    assert_eq!(up_next(&mut p), "Summary");
    p.next_slide();
    assert_eq!(up_next(&mut p), "End of deck");
}

#[test]
fn columns_build_one_part_at_a_time() {
    let mut p = presenter(concat!(
        "# Cols\n<!-- column_layout: [1, 1] -->\n<!-- column: 0 -->\n- left one\n<!-- pause -->\n",
        "- left two\n<!-- column: 1 -->\n<!-- pause -->\n- right\n<!-- reset_layout -->\nAfter",
    ));
    let visible = |p: &mut Presenter| -> Vec<bool> {
        let rows = screen(p);
        ["left one", "left two", "right", "After"]
            .iter()
            .map(|t| row_of(&rows, t).is_some())
            .collect()
    };
    let first_row = row_of(&screen(&mut p), "left one");
    assert_eq!(visible(&mut p), [true, false, false, false]);
    p.next_slide();
    assert_eq!(visible(&mut p), [true, true, false, false]);
    p.next_slide();
    assert_eq!(visible(&mut p), [true, true, true, true]);
    assert_eq!(row_of(&screen(&mut p), "left one"), first_row);
}

#[test]
fn notes_move_beside_the_slide_and_resize() {
    let mut p = presenter("# Talk\n- point\n<!-- notes: say the thing -->");
    p.width = 100;
    p.show_notes = true;
    let below = screen(&mut p);
    assert!(row_of(&below, "say the thing").unwrap() > row_of(&below, "point").unwrap());

    p.move_notes();
    let beside = screen(&mut p);
    let row = row_of(&beside, "Notes").unwrap();
    assert_eq!(row, 0, "the panel starts at the top");
    let panel_col = beside[row].find("Notes").unwrap();
    assert!(panel_col > 60, "the panel sits on the right: {panel_col}");
    let slide_col = beside[row_of(&beside, "point").unwrap()]
        .find("point")
        .unwrap();
    assert!(slide_col < panel_col - 20, "the slide keeps the left side");

    let width_of = |p: &mut Presenter| 100 - screen(p)[0].find("──").unwrap();
    let before = width_of(&mut p);
    p.resize_notes(10);
    assert!(width_of(&mut p) > before);
}

#[test]
fn time_per_slide_is_recorded_for_the_pacing_report() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("talk.md");
    let mut p = presenter_at("# One\n---\n# Two\n---\n# Three", path.clone());
    let ago = |secs| {
        Instant::now()
            .checked_sub(Duration::from_secs(secs))
            .unwrap()
    };
    p.goto_slide(1); // Starts the timer.
    p.entered = ago(40);
    p.goto_slide(0);
    p.entered = ago(30);
    p.goto_slide(1);
    p.entered = ago(20);
    p.record_rehearsal();

    let runs = crate::presentation::rehearsal::load(&path);
    let secs: Vec<(&str, u64)> = runs[0]
        .slides
        .iter()
        .map(|(t, s)| (t.as_str(), s.round() as u64))
        .collect();
    assert_eq!(secs, [("One", 30), ("Two", 60), ("Three", 0)]);

    // A reset starts over, and a run under a minute is not a rehearsal.
    p.entered = ago(50);
    p.toggle_timer();
    p.toggle_timer();
    p.record_rehearsal();
    assert_eq!(crate::presentation::rehearsal::load(&path).len(), 1);
}

#[test]
fn images_encode_in_the_background_without_moving_the_slide() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("pic.png");
    image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 40, 40, 255]))
        .save(&png)
        .unwrap();
    let md = format!("# Pic\n![]({})\nAfter the image", png.display());
    let (meta, slides) = crate::markdown::parse_presentation(&md, None).unwrap();
    let mut p = presenter("# placeholder");
    p = Presenter::new(PresenterConfig {
        slides,
        meta,
        theme: p.base_theme.clone(),
        theme_explicit: true,
        start: Some(0),
        presentation_path: p.presentation_path.clone(),
        image_protocol: Some(ImageProtocol::Sixel),
        remote: None,
        allow_exec: false,
        allow_remote_exec: false,
        fullscreen: false,
        timer: false,
        scale: 100,
        record: None,
        kiosk: false,
        kiosk_interval: 15.0,
    });
    p.watcher = None;
    p.width = 60;
    p.height = 20;
    let sixel = |p: &mut Presenter| match &p.compose().images[..] {
        [img] => match &img.kind {
            display::ImageKind::Inline { data, .. } => data.to_string(),
            display::ImageKind::Kitty { .. } => unreachable!(),
        },
        other => panic!("{} images", other.len()),
    };

    assert!(sixel(&mut p).is_empty(), "nothing waits for the encoder");
    let first = screen(&mut p);
    // Decoding, then encoding, each come back on a later frame.
    let mut drawn = String::new();
    for _ in 0..2 {
        p.images.wait();
        p.invalidate();
        drawn = sixel(&mut p);
    }
    assert!(drawn.starts_with("\x1bP"), "then the Sixel data is drawn");
    assert_eq!(
        row_of(&first, "After"),
        row_of(&screen(&mut p), "After"),
        "the image's cells were held while it encoded"
    );
}

#[test]
fn a_reload_that_fails_says_so_and_keeps_the_deck() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let deck = "# One\n---\n# Two";
    let mut p = presenter_at(deck, path.clone());
    let mut bar_after = |contents: Option<&[u8]>| {
        match contents {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => assert!(!path.exists()),
        }
        p.reload();
        screen(&mut p).pop().unwrap()
    };
    let missing = bar_after(None);
    assert!(missing.contains("cannot reload deck.md"), "{missing}");
    let binary = bar_after(Some(b"# \xff\xfe"));
    assert!(binary.contains("cannot reload deck.md"), "{binary}");
    assert!(binary.contains("1 / 2"), "{binary}");
    let good = bar_after(Some(deck.as_bytes()));
    assert!(
        !good.contains("cannot"),
        "the message is out of date: {good}"
    );
}

#[test]
fn the_overview_selection_stays_on_a_deck_that_got_shorter() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let mut p = presenter_at("# One\n---\n# Two\n---\n# Three", path.clone());
    p.mode = Mode::Overview;
    p.overview_sel = 2;
    std::fs::write(&path, "# One\n---\n# Two").unwrap();
    p.reload();
    let header = screen(&mut p).remove(0);
    assert!(header.contains("2 / 2"), "{header}");
}

#[test]
fn a_reload_applies_the_shown_slides_fullscreen_directive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let deck = "# One\n---\n# Two\n---\n# Three";
    let mut p = presenter_at(deck, path.clone());
    let bar_after = |p: &mut Presenter, text: String| {
        std::fs::write(&path, text).unwrap();
        p.reload();
        screen(p).pop().unwrap()
    };
    let hidden = bar_after(&mut p, deck.replace("Two", "Two\n<!-- fullscreen -->"));
    assert!(!hidden.contains("2 / 3"), "{hidden}");
    p.mode = Mode::Overview;
    p.overview_sel = 0;
    p.move_slide(true);
    p.mode = Mode::Normal;
    let still_hidden = screen(&mut p).pop().unwrap();
    assert!(!still_hidden.contains(" / 3"), "{still_hidden}");
    let back = bar_after(&mut p, deck.to_string());
    assert!(back.contains(" / 3"), "{back}");
}

#[test]
fn code_runs_from_the_first_block_after_a_reload_shows_another_slide() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let block = |word: &str| format!("```sh +exec\necho {word}\n```\n");
    let deck = format!("# A\n{0}{0}---\n# B\n{1}{1}", block("a"), block("b"));
    let mut p = presenter_at(&deck, path.clone());
    p.exec_block = 1;
    std::fs::write(&path, format!("{deck}\nedited")).unwrap();
    p.reload();
    p.execute_code();
    assert_eq!((p.current, p.exec_block), (1, 0));
}

#[test]
fn a_reload_applies_a_new_front_matter_theme_unless_another_was_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.md");
    let deck = |theme: &str| format!("---\ntheme: {theme}\n---\n# One");
    let edit = |p: &mut Presenter, text: &str| {
        std::fs::write(&path, text).unwrap();
        p.reload();
        p.theme.slug.clone()
    };
    let mut p = presenter_at(&deck("terminal_green"), path.clone());
    assert_eq!(edit(&mut p, &deck("nord")), "nord");
    edit(&mut p, &deck("nrod"));
    let bar = screen(&mut p).pop().unwrap();
    assert!(bar.contains("did you mean 'nord'"), "{bar}");

    let dracula = p.registry.get("dracula").unwrap();
    p.set_base_theme(dracula);
    assert_eq!(edit(&mut p, &deck("nord")), "dracula", "chosen live");

    // `presenter_at` passes its theme the way --theme does.
    let mut p = presenter_at("# One", path.clone());
    assert_eq!(edit(&mut p, &deck("nord")), "terminal_green", "--theme");
}

#[test]
fn a_recording_contains_the_kitty_images_it_places() {
    let dir = tempfile::tempdir().unwrap();
    let (png, cast) = (dir.path().join("pic.png"), dir.path().join("talk.cast"));
    image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 40, 40, 255]))
        .save(&png)
        .unwrap();
    let mut p = presenter(&format!("# Pic\n![]({})", png.display()));
    p.images = images::ImageStore::new(ImageProtocol::Kitty, &p.slides);
    p.recorder = Some(record::Recorder::create(&cast, 60, 20, "Pic").unwrap());
    for _ in 0..3 {
        p.images.wait();
        p.invalidate();
        p.render(&mut Vec::new()).unwrap();
    }
    p.recorder = None;
    let text = std::fs::read_to_string(&cast).unwrap();
    let sent = text.find("a=t,").expect("the image data is recorded");
    assert!(sent < text.find("a=p,").expect("the image is placed"));
}

#[test]
fn a_regenerated_image_shows_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let (path, png) = (dir.path().join("deck.md"), dir.path().join("plot.png"));
    let draw = |rgb: [u8; 3], age: u64| {
        let [r, g, b] = rgb;
        image::RgbaImage::from_pixel(64, 32, image::Rgba([r, g, b, 255]))
            .save(&png)
            .unwrap();
        let time = std::time::SystemTime::now() - Duration::from_secs(age);
        let file = std::fs::File::options().write(true).open(&png).unwrap();
        file.set_modified(time).unwrap();
    };
    draw([200, 0, 0], 60);
    let deck = format!("# Plot\n![]({})", png.display());
    std::fs::write(&path, &deck).unwrap();
    let mut p = presenter_at(&deck, path);
    let pixel = |p: &mut Presenter| {
        p.images.wait();
        p.invalidate();
        let rows = p.compose().rows;
        let spans = rows.iter().flat_map(|r| &r.line.spans);
        spans.filter(|s| s.text == "▀").find_map(|s| s.fg)
    };
    let rgb = |r, g, b| Some(Color::Rgb { r, g, b });
    assert_eq!(pixel(&mut p), rgb(200, 0, 0));
    draw([0, 0, 200], 30);
    p.reload();
    assert_eq!(pixel(&mut p), rgb(0, 0, 200));
}

#[test]
fn an_image_the_encoder_cannot_handle_does_not_stop_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let image = |name: &str, width, height| {
        let png = dir.path().join(name);
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 40, 255]))
            .save(&png)
            .unwrap();
        png.display().to_string()
    };
    let (thin, fine) = (image("thin.png", 1, 3000), image("fine.png", 64, 32));
    let mut p = presenter(&format!("# Thin\n![]({thin})\n---\n# Fine\n![]({fine})"));
    p.images = images::ImageStore::new(ImageProtocol::Sixel, &p.slides);
    let deadline = Instant::now() + Duration::from_secs(60);
    let settle = |p: &mut Presenter| {
        while p.images.busy() && Instant::now() < deadline {
            p.images.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        p.invalidate();
        p.compose()
    };
    settle(&mut p);
    settle(&mut p);
    p.goto_slide(1);
    settle(&mut p);
    let shown = settle(&mut p).images;
    let drawn = |i: &display::PlacedImage| matches!(&i.kind, display::ImageKind::Inline { data, .. } if !data.is_empty());
    assert!(shown.iter().any(drawn));
}
