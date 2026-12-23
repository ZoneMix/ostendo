//! The event loop and keyboard handling.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};

use super::types::Mode;
use super::Presenter;

/// Frame interval while something is moving.
const ANIMATION_TICK: Duration = Duration::from_millis(16);
/// Upper bound on sleeping, so file changes and remote commands are noticed.
const IDLE_TICK: Duration = Duration::from_millis(250);

impl Presenter {
    pub(crate) fn event_loop(&mut self) -> Result<()> {
        let mut out = io::stdout();
        loop {
            self.render(&mut out)?;
            self.broadcast_state();
            self.publish_poll();
            if event::poll(self.poll_timeout())? {
                loop {
                    if self.handle_event(event::read()?) {
                        return Ok(());
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }
            if super::terminal::stop_requested() {
                return Ok(());
            }
            self.tick();
        }
    }

    fn poll_timeout(&self) -> Duration {
        let slide = &self.slides[self.current];
        let gif = slide
            .image
            .as_ref()
            .is_some_and(|i| self.images.is_animated(&i.path));
        let moving = self.animation.is_some()
            || !slide.loop_animations.is_empty()
            || gif
            || self.exec.is_some()
            || self.images.busy();
        if moving && self.mode == Mode::Normal {
            return ANIMATION_TICK;
        }
        // In kiosk mode, wake up in time for the next auto-advance.
        if self.kiosk {
            if let Some(deadline) = self.kiosk_deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let cap = remaining.min(IDLE_TICK);
                return cap.max(Duration::from_millis(5));
            }
        }
        match self.timer_start {
            Some(start) => {
                let into_second = start.elapsed().subsec_millis();
                Duration::from_millis(u64::from(1000 - into_second) + 5).min(IDLE_TICK)
            }
            None => IDLE_TICK,
        }
    }

    /// Advances everything time-driven; runs once per loop iteration.
    fn tick(&mut self) {
        // Kiosk auto-advance: check if it's time to move on.
        if self.kiosk && self.mode == Mode::Normal && !self.blank {
            if let Some(deadline) = self.kiosk_deadline {
                if Instant::now() >= deadline {
                    self.reset_kiosk_deadline();
                    self.next_slide();
                }
            }
        }
        if self.animation.as_ref().is_some_and(|a| a.is_done()) {
            let finished = self.animation.take();
            let entrance = self.slides[self.current].entrance_animation;
            if let (Some(a), Some(e)) = (finished, entrance) {
                if matches!(
                    a.kind,
                    crate::render::animation::AnimationKind::Transition(_)
                ) {
                    self.animation =
                        Some(crate::render::animation::AnimationState::new_entrance(e));
                }
            }
        }
        if self.images.poll() {
            self.invalidate();
        }
        if let Some(img) = &self.slides[self.current].image {
            let path = img.path.clone();
            self.images.advance_gif(&path);
        }
        if self.poll_exec_output() {
            self.invalidate();
        }
        if self.watcher.as_ref().is_some_and(|w| w.check_modified()) {
            self.reload();
        }
        self.poll_remote();
    }

    /// Composes the screen and writes whatever changed.
    pub(crate) fn render(&mut self, out: &mut impl Write) -> Result<()> {
        if let Some(size) = self.font.take_pending() {
            self.change_font(size, out)?;
        }
        let screen = self.compose();
        let transmit = self.images.take_outbox();
        if !transmit.is_empty() {
            out.write_all(&transmit)?;
            if let Some(recorder) = &mut self.recorder {
                recorder.output(&transmit);
            }
        }
        let mut frame = Vec::new();
        if self.terminal_bg != Some(self.palette.bg) {
            self.terminal_bg = Some(self.palette.bg);
            frame.extend_from_slice(super::terminal::background_escape(self.palette.bg).as_bytes());
        }
        self.display
            .present(&screen, self.width, self.palette.text, &mut frame)?;
        out.write_all(&frame)?;
        out.flush()?;
        if let Some(recorder) = &mut self.recorder {
            recorder.output(&frame);
        }
        Ok(())
    }

    /// Changes the font size and waits briefly for the terminal to re-layout,
    /// so the next frame is drawn once at the new size.
    fn change_font(&mut self, size: f64, out: &mut impl Write) -> Result<()> {
        crossterm::queue!(out, crossterm::terminal::BeginSynchronizedUpdate)?;
        let before = (self.window.columns, self.window.rows);
        self.font.apply(size, out);
        let deadline = Instant::now() + Duration::from_millis(200);
        loop {
            self.window = crate::render::layout::WindowSize::query();
            if (self.window.columns, self.window.rows) != before || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.resize(self.window.columns, self.window.rows);
        Ok(())
    }

    /// Resets the kiosk auto-advance timer for the current slide/step.
    pub(crate) fn reset_kiosk_deadline(&mut self) {
        if !self.kiosk {
            return;
        }
        let slide = &self.slides[self.current];
        let interval = slide.auto_advance.unwrap_or(self.kiosk_interval);
        self.kiosk_deadline = Some(Instant::now() + Duration::from_secs_f64(interval));
    }

    /// Opens the current slide in `$VISUAL` / `$EDITOR`, then reloads, which
    /// shows the slide that changed.
    fn edit_slide(&mut self) {
        let editor = ["VISUAL", "EDITOR"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.trim().is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.to_string());
        let line = self.slides[self.current].line;
        let Some((program, args)) = editor_command(&editor, &self.presentation_path, line) else {
            return;
        };
        let status = super::terminal::hand_over(|| {
            std::process::Command::new(&program).args(&args).status()
        });
        // The hand-over reset the font and freed Kitty's images.
        self.font.terminal_reset();
        let (cols, rows) = crossterm::terminal::size().unwrap_or((self.width, self.height));
        self.resize(cols, rows);
        self.request_font();
        self.reload();
        match status {
            Ok(status) if status.success() => {}
            Ok(status) => self.notify(format!("{program} failed ({status})")),
            Err(e) => self.notify(format!("cannot start {program}: {e}")),
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        self.window = crate::render::layout::WindowSize::query();
        self.width = width.max(1);
        self.height = height.max(1);
        if let Some(recorder) = &mut self.recorder {
            recorder.resize(self.width, self.height);
        }
        self.images.clear();
        // The cached frame names images that were just freed.
        self.invalidate();
        self.display.invalidate();
        self.terminal_bg = None;
    }

    /// Handles one terminal event; returns true to quit.
    fn handle_event(&mut self, event: Event) -> bool {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => return self.handle_key(key),
            Event::Mouse(m) if self.mode == Mode::Normal && !self.blank => match m.kind {
                MouseEventKind::ScrollDown => self.scroll_by(3),
                MouseEventKind::ScrollUp => self.scroll_by(-3),
                _ => {}
            },
            Event::Resize(w, h) => self.resize(w, h),
            _ => {}
        }
        false
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return true;
        }
        if self.blank {
            // The key that brings the slide back does nothing else.
            self.blank = false;
            self.reset_kiosk_deadline();
            return false;
        }
        match self.mode {
            Mode::Help => {
                self.mode = Mode::Normal;
                self.request_font();
            }
            Mode::Overview => self.overview_key(key),
            Mode::Command | Mode::Goto | Mode::Search => {
                let typed = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
                return self.prompt_key(key.code, typed);
            }
            Mode::Normal => return self.normal_key(key.code, ctrl),
        }
        false
    }

    fn normal_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        let page = isize::try_from(self.height / 2).unwrap_or(1);
        match code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('d') if ctrl => self.scroll_by(page),
            KeyCode::Char('u') if ctrl => self.scroll_by(-page),
            KeyCode::Char('e') if ctrl => self.execute_code(),
            KeyCode::Right | KeyCode::Char('l' | ' ') | KeyCode::Enter | KeyCode::PageDown => {
                self.next_slide()
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace | KeyCode::PageUp => {
                self.prev_slide()
            }
            KeyCode::Home => self.goto_slide(0),
            KeyCode::End => self.goto_slide(usize::MAX),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Char('J') => self.next_section(),
            KeyCode::Char('K') => self.prev_section(),
            KeyCode::Char('g') => self.open_prompt(Mode::Goto),
            KeyCode::Char(':') => self.open_prompt(Mode::Command),
            KeyCode::Char('n') => self.toggle_notes(),
            KeyCode::Char('N') => self.notes_scroll += 1,
            KeyCode::Char('P') => self.notes_scroll = self.notes_scroll.saturating_sub(1),
            KeyCode::Char('f') => {
                self.fullscreen_default = !self.fullscreen;
                self.fullscreen = self.fullscreen_default;
            }
            KeyCode::Char('t') => self.toggle_timer(),
            KeyCode::Char('T') => self.show_theme_name = !self.show_theme_name,
            KeyCode::Char('S') => self.toggle_sections(),
            KeyCode::Char('D') => self.toggle_dark_mode(),
            KeyCode::Char('+' | '=') => self.adjust_scale(5),
            KeyCode::Char('-') => self.adjust_scale(-5),
            KeyCode::Char('>') => self.adjust_image_scale(10),
            KeyCode::Char('<') => self.adjust_image_scale(-10),
            KeyCode::Char(']') => self.adjust_font(1),
            KeyCode::Char('[') => self.adjust_font(-1),
            KeyCode::Char('0') => self.reset_font(),
            KeyCode::Char(c @ '1'..='9') => self.vote(None, c as usize - '1' as usize),
            KeyCode::Char('o') => self.open_overview(),
            KeyCode::Char('b') => self.blank = true,
            KeyCode::Char('m') => self.move_notes(),
            KeyCode::Char('{') => self.resize_notes(-5),
            KeyCode::Char('}') => self.resize_notes(5),
            KeyCode::Char('e') => self.edit_slide(),
            KeyCode::Char('/') => self.open_prompt(Mode::Search),
            KeyCode::Char('?') => self.open_help(),
            _ => {}
        }
        false
    }

    fn open_help(&mut self) {
        self.mode = Mode::Help;
        self.request_font();
    }

    fn open_overview(&mut self) {
        self.overview_sel = self.current;
        self.mode = Mode::Overview;
        self.request_font();
    }

    fn open_prompt(&mut self, mode: Mode) {
        self.input.clear();
        self.mode = mode;
    }

    /// `typed` is false for chords (Ctrl/Alt), which never insert text.
    fn prompt_key(&mut self, code: KeyCode, typed: bool) -> bool {
        match code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Backspace => {
                if self.input.pop().is_none() {
                    self.mode = Mode::Normal;
                }
            }
            KeyCode::Enter => {
                let input = std::mem::take(&mut self.input);
                let mode = std::mem::replace(&mut self.mode, Mode::Normal);
                return match mode {
                    Mode::Goto => {
                        self.goto_number(&input);
                        false
                    }
                    Mode::Search => {
                        self.search(&input);
                        false
                    }
                    _ => self.execute_command(&input),
                };
            }
            KeyCode::Char(c) if typed && (self.mode != Mode::Goto || c.is_ascii_digit()) => {
                self.input.push(c)
            }
            _ => {}
        }
        false
    }

    fn goto_number(&mut self, text: &str) {
        if let Ok(n) = text.trim().parse::<usize>() {
            self.goto_slide(n.saturating_sub(1));
        }
    }

    /// Runs a `:` command; returns true to quit.
    fn execute_command(&mut self, cmd: &str) -> bool {
        let (name, arg) = cmd.trim().split_once(' ').unwrap_or((cmd.trim(), ""));
        match name {
            "q" | "quit" => return true,
            "theme" => {
                if let Some(theme) = self.find_theme(arg.trim()) {
                    self.set_base_theme(theme);
                    self.save_state();
                }
            }
            "goto" => self.goto_number(arg),
            n if n.parse::<usize>().is_ok() => self.goto_number(n),
            "notes" => self.toggle_notes(),
            "timer" => {
                if arg.trim() == "reset" {
                    self.reset_timer();
                } else {
                    self.start_timer();
                }
            }
            "overview" => self.open_overview(),
            "help" => self.open_help(),
            "reload" => self.reload(),
            _ => self.notify(format!("unknown command “{name}”")),
        }
        false
    }

    /// Rows of cards per overview page (must match `overview_screen`).
    fn overview_rows(&self) -> usize {
        (usize::from(self.height).saturating_sub(4) / 3).max(1)
    }

    fn overview_key(&mut self, key: KeyEvent) {
        let last = self.slides.len() - 1;
        let rows = self.overview_rows();
        let sel = self.overview_sel;
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let move_later = match key.code {
            KeyCode::Char('J') => Some(true),
            KeyCode::Char('K') => Some(false),
            KeyCode::Down if shift => Some(true),
            KeyCode::Up if shift => Some(false),
            _ => None,
        };
        if let Some(later) = move_later {
            return self.move_slide(later);
        }
        self.overview_sel = match key.code {
            KeyCode::Down | KeyCode::Char('j') => (sel + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => sel.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') => (sel + rows).min(last),
            KeyCode::Left | KeyCode::Char('h') => sel.saturating_sub(rows),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                self.request_font();
                self.goto_slide(sel);
                return;
            }
            KeyCode::Esc | KeyCode::Char('o' | 'q') => {
                self.mode = Mode::Normal;
                self.request_font();
                return;
            }
            _ => sel,
        };
    }

    fn adjust_font(&mut self, delta: i8) {
        if self.font.available() {
            self.font.adjust(self.current, delta);
            self.save_state();
        }
    }

    fn reset_font(&mut self) {
        if self.font.available() {
            self.font.reset(self.current);
            self.save_state();
        }
    }
}

/// The program and arguments that open `path` at `line` in `editor`, which
/// may carry its own arguments (`code --wait`). Editors without a known way
/// to take a line just open the file.
fn editor_command(
    editor: &str,
    path: &std::path::Path,
    line: usize,
) -> Option<(String, Vec<String>)> {
    let mut words = editor.split_whitespace();
    let program = words.next()?.to_string();
    let mut args: Vec<String> = words.map(str::to_string).collect();
    let name = std::path::Path::new(&program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let file = path.display().to_string();
    match name.as_str() {
        "vi" | "vim" | "nvim" | "nano" | "emacs" | "emacsclient" | "micro" | "kak" | "joe"
        | "mg" | "ne" => args.extend([format!("+{line}"), file]),
        "code" | "code-insiders" | "codium" | "cursor" => {
            args.extend(["--goto".to_string(), format!("{file}:{line}")]);
        }
        "subl" | "zed" | "hx" | "helix" => args.push(format!("{file}:{line}")),
        _ => args.push(file),
    }
    Some((program, args))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{presenter, presenter_at, screen};
    use super::*;

    fn press(p: &mut Presenter, keys: &str) {
        for c in keys.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            p.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
    }

    /// Font control that can change sizes; nothing is sent until a frame is drawn.
    fn sizable_font(slides: &[crate::presentation::Slide]) -> super::super::font::FontControl {
        super::super::font::FontControl::new(
            crate::terminal::protocols::FontSizeCapability::GhosttyKeystroke,
            slides,
            std::collections::HashMap::new(),
        )
    }

    #[test]
    fn the_overview_reorders_slides_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.md");
        let deck = "# A\n---\n# B\n---\n# C\n";
        std::fs::write(&path, deck).unwrap();
        let mut p = presenter_at(deck, path.clone());
        press(&mut p, "oJ");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# B\n---\n# A\n---\n# C\n"
        );
        assert_eq!(
            (p.mode, p.overview_sel),
            (Mode::Overview, 1),
            "the selection follows"
        );
        assert_eq!(
            p.slides[p.current].title, "A",
            "the current slide stays current"
        );
        press(&mut p, "K");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), deck);
        press(&mut p, "K");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            deck,
            "nothing before the first"
        );
    }

    #[test]
    fn editors_open_the_file_at_the_slide_line() {
        let path = std::path::Path::new("/talks/deck.md");
        let cases: &[(&str, &str, &[&str])] = &[
            ("nvim", "nvim", &["+12", "/talks/deck.md"]),
            (
                "/usr/bin/vim -u NONE",
                "/usr/bin/vim",
                &["-u", "NONE", "+12", "/talks/deck.md"],
            ),
            (
                "code --wait",
                "code",
                &["--wait", "--goto", "/talks/deck.md:12"],
            ),
            ("hx", "hx", &["/talks/deck.md:12"]),
            ("gedit", "gedit", &["/talks/deck.md"]),
        ];
        for (editor, program, args) in cases {
            let (p, a) = editor_command(editor, path, 12).unwrap();
            assert_eq!(
                (p.as_str(), a),
                (*program, args.iter().map(|s| s.to_string()).collect())
            );
        }
        assert!(editor_command("  ", path, 1).is_none());
    }

    #[test]
    fn blanking_hides_everything_and_the_next_key_only_restores() {
        let mut p = presenter("# One\n---\n# Two");
        press(&mut p, "b");
        assert!(screen(&mut p).iter().all(String::is_empty));
        press(&mut p, "l");
        assert_eq!(p.current, 0, "the restoring key must not advance");
        assert!(screen(&mut p).iter().any(|r| r.contains("One")));
    }

    #[test]
    fn search_finds_text_and_notes_wrapping_around() {
        let mut p = presenter(
            "# One\n---\n# Two\n<!-- notes: mention the Needle -->\n---\n# Three\n- a needle here",
        );
        press(&mut p, "/needle\n");
        assert_eq!(p.current, 1);
        press(&mut p, "/\n");
        assert_eq!(p.current, 2, "empty query repeats the last search");
        press(&mut p, "/\n");
        assert_eq!(p.current, 1, "search wraps past the end");
        press(&mut p, "/haystack\n");
        assert_eq!(p.current, 1);
        let bar = screen(&mut p).pop().unwrap();
        assert!(bar.contains("no slide mentions “haystack”"), "{bar}");
    }

    #[test]
    fn mistyped_commands_say_so() {
        let mut p = presenter("# One");
        for (typed, expected) in [
            (
                ":theme nrod\n",
                "unknown theme 'nrod' (did you mean 'nord'?)",
            ),
            (":thme nord\n", "unknown command “thme”"),
        ] {
            press(&mut p, typed);
            let bar = screen(&mut p).pop().unwrap();
            assert!(bar.contains(expected), "{bar}");
        }
    }

    #[test]
    fn votes_count_toward_the_poll_on_screen() {
        let mut p = presenter(concat!(
            "# Poll\nFirst a question.\n<!-- pause -->\n",
            "```poll\n# Best language?\n- Rust\n- Go\n```\n---\n# Next",
        ));
        let (polls, shown) = tokio::sync::watch::channel(String::new());
        p.audience = Some(polls);
        let (tx, rx) = std::sync::mpsc::channel();
        p.remote_rx = Some(rx);
        let audience = |p: &mut Presenter| {
            p.publish_poll();
            serde_json::from_str::<serde_json::Value>(&shown.borrow()).unwrap()
        };

        press(&mut p, "2");
        assert!(
            audience(&mut p).get("id").is_none(),
            "the poll is not built yet"
        );
        p.next_slide();
        let id = audience(&mut p)["id"].as_str().unwrap().to_string();
        press(&mut p, "229");
        let vote = |poll: &str, option| crate::remote::RemoteCommand::Vote {
            poll: poll.to_string(),
            option,
        };
        for v in [vote(&id, 0), vote("an-old-poll", 0), vote(&id, 7)] {
            tx.send(v).unwrap();
        }
        p.poll_remote();

        assert_eq!(audience(&mut p)["counts"], serde_json::json!([1, 2]));
        let rows = screen(&mut p);
        let go = rows.iter().find(|r| r.contains("2 Go")).unwrap();
        assert!(go.ends_with("2 · 66%"), "{go}");
        p.next_slide();
        assert!(audience(&mut p).get("id").is_none());
        press(&mut p, "/best language\n");
        assert_eq!(p.current, 0, "search finds poll questions");
    }

    #[test]
    fn code_runs_only_when_execution_is_allowed() {
        let ran = |allow_exec, allow_remote_exec, from_remote: bool| {
            let mut p = presenter("# Demo\n```sh +exec\necho hi\n```");
            p.allow_exec = allow_exec;
            p.allow_remote_exec = allow_remote_exec;
            if from_remote {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(crate::remote::RemoteCommand::ExecuteCode).unwrap();
                p.remote_rx = Some(rx);
                p.poll_remote();
            } else {
                p.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
            }
            // Set by a started run and by a failed start alike.
            p.exec_output.is_some()
        };
        assert!(ran(true, false, false), "Ctrl+E runs code");
        assert!(!ran(false, false, false), "--no-exec");
        assert!(!ran(true, false, true), "the remote needs --remote-exec");
        assert!(ran(true, true, true), "--remote-exec");
        assert!(!ran(false, true, true), "--no-exec wins over --remote-exec");
    }

    #[test]
    fn help_and_overview_use_the_terminals_own_font_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.md");
        let deck = "# One\n<!-- font_size: 4 -->\n---\n# Two\n";
        std::fs::write(&path, deck).unwrap();
        for typed in ["?", ":help\n", "o"] {
            let mut p = presenter_at(deck, path.clone());
            p.font = sizable_font(&p.slides);
            p.font.request(None);
            let own = p.font.take_pending();
            p.font.request(Some(0));
            press(&mut p, typed);
            assert_eq!(p.font.take_pending(), own, "{typed:?}");
            p.reload();
            assert_eq!(p.font.take_pending(), own, "{typed:?}, then a reload");
            press(&mut p, "\n");
            assert_ne!(p.font.take_pending(), own, "{typed:?} closed");
        }
    }

    #[test]
    fn a_font_adjustment_follows_its_slide_when_reordered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.md");
        let deck = "# A\n---\n# B\n---\n# C\n";
        std::fs::write(&path, deck).unwrap();
        let mut p = presenter_at(deck, path);
        p.font = sizable_font(&p.slides);
        press(&mut p, "]]oJ");
        let offsets: Vec<i8> = (0..3).map(|i| p.font.offset(i)).collect();
        assert_eq!(offsets, [0, 2, 0]);
    }

    #[test]
    fn search_matches_text_as_it_is_shown() {
        for (slide, query) in [
            ("some **bold** words", "some bold words"),
            ("run `cargo test` now", "run cargo test now"),
            ("see [the docs](https://x.dev/a) first", "the docs first"),
            ("see [the docs](https://x.dev/a) first", "x.dev/a"),
            ("```diagram\nClient -> Server\n```", "server"),
            ("<!-- footer: Acme 2026 -->", "acme"),
        ] {
            let mut p = presenter(&format!("# One\n---\n# Two\n{slide}"));
            press(&mut p, &format!("/{query}\n"));
            assert_eq!(p.current, 1, "{query:?} in {slide:?}");
        }
    }

    #[test]
    fn messages_show_while_the_status_bar_is_hidden() {
        let mut p = presenter("# One\n<!-- align: center -->\n<!-- fullscreen -->");
        let before = screen(&mut p);
        assert!(!before.last().unwrap().contains("1 / 1"));
        press(&mut p, ":nope\n");
        let after = screen(&mut p);
        assert!(after.last().unwrap().contains("unknown command “nope”"));
        assert_eq!(before[..19], after[..19], "the slide does not move");
    }

    #[test]
    fn the_wheel_does_not_scroll_behind_a_blank_screen() {
        let items: String = (0..60).map(|i| format!("- item {i}\n")).collect();
        let mut p = presenter(&format!("# Long\n{items}"));
        p.compose();
        press(&mut p, "b");
        p.handle_event(Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(p.scroll, 0);
    }

    #[test]
    fn help_lists_every_command_on_common_terminal_sizes() {
        for (width, height) in [(80, 24), (100, 30), (120, 40)] {
            let mut p = presenter("# One");
            (p.width, p.height) = (width, height);
            press(&mut p, "?");
            let rows = screen(&mut p);
            for key in ["J K", "Ctrl+E", "> <", ":theme <slug>", "q  Ctrl+C"] {
                assert!(
                    rows.iter().any(|r| r.contains(key)),
                    "{key} at {width}x{height}:\n{}",
                    rows.join("\n")
                );
            }
        }
    }

    #[test]
    fn a_kitty_image_is_sent_again_after_a_resize_back_to_the_same_size() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("pic.png");
        image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 40, 40, 255]))
            .save(&png)
            .unwrap();
        let mut p = presenter(&format!("# Pic\n![]({})", png.display()));
        let protocol = crate::terminal::protocols::ImageProtocol::Kitty;
        p.images = super::super::images::ImageStore::new(protocol, &p.slides);
        let settle = |p: &mut Presenter| {
            let mut out = Vec::new();
            for _ in 0..3 {
                if p.images.wait() {
                    p.invalidate();
                }
                p.render(&mut out).unwrap();
            }
            String::from_utf8(out).unwrap()
        };
        assert!(settle(&mut p).contains("a=p,"));
        // As when help changes the font size and closing it changes it back.
        p.handle_event(Event::Resize(60, 20));
        let again = settle(&mut p);
        assert!(
            again.contains("a=t,") && again.contains("a=p,"),
            "{again:?}"
        );
    }
}
