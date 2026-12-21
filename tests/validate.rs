//! `--validate --size` lays slides out on a headless presenter; nothing it does
//! may reach the terminal, even where font sizing and Kitty images are available.

use std::process::Command;

#[test]
fn problems_that_only_show_on_stage_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("text.png"), "not an image").unwrap();
    for (body, problem) in [
        (
            "---\naccent: \"#0a0a0a\"\n---\n# T",
            "accent #0a0a0a is unreadable",
        ),
        ("# T\n![x](text.png)", "cannot show image"),
        (
            "# T\n```rust {1|7}\nx\n```",
            "highlighted line 7 is past the end",
        ),
        (
            "# T\n<!-- column_layout: [1] -->\n<!-- column: 0 -->\n```rust {1|2}\nx\ny\n```",
            "only its first highlight group",
        ),
        (
            "# T\n<!-- preamble_start: python -->\nx\n<!-- preamble_end -->\n```py +exec\ny\n```",
            "no runnable 'python' block",
        ),
        ("# T\n```qr\n```", "QR code without text"),
        (
            "# T\n```diagram\n# only a title\n```",
            "diagram without nodes",
        ),
        (
            "# T\n<!-- notes:\nSay <!-- pause --> now\n-->",
            "shows on the slide",
        ),
    ] {
        let deck = dir.path().join("deck.md");
        std::fs::write(&deck, body).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_ostendo"))
            .arg("--validate")
            .arg(&deck)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&out.stdout);
        assert!(!out.status.success(), "{body}\n{report}");
        assert!(report.contains(problem), "{body}\n{report}");
    }
}

#[test]
fn validate_with_a_size_prints_only_its_report() {
    let out = Command::new(env!("CARGO_BIN_EXE_ostendo"))
        .args(["--validate", "--size", "100x30"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/presentations/examples/test_presentation.md"
        ))
        .env("KITTY_WINDOW_ID", "1")
        .env("TERM", "xterm-kitty")
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    for stream in [&out.stdout, &out.stderr] {
        assert!(
            !stream.contains(&0x1b),
            "escape sequence in output: {:?}",
            String::from_utf8_lossy(stream)
        );
    }
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("OK\n"));
}
