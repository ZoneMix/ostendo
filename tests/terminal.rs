//! What the terminal is left with when the talk stops or hands over, checked
//! on a real pseudo-terminal.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

struct Talk {
    dir: tempfile::TempDir,
    child: Box<dyn Child + Send + Sync>,
    keys: Box<dyn Write + Send>,
    output: Arc<Mutex<Vec<u8>>>,
    _master: Box<dyn MasterPty + Send>,
}

impl Talk {
    /// Presents `deck` in a terminal that looks like Kitty.
    fn start(deck: &str, env: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.md");
        std::fs::write(&path, deck).unwrap();
        let size = PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pty = native_pty_system().openpty(size).unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_ostendo"));
        cmd.arg(&path);
        cmd.env("KITTY_WINDOW_ID", "1");
        cmd.env_remove("TMUX");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut reader = pty.master.try_clone_reader().unwrap();
        let seen = Arc::clone(&output);
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                seen.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        Self {
            dir,
            child,
            keys: pty.master.take_writer().unwrap(),
            output,
            _master: pty.master,
        }
    }

    /// Waits until `needle` is written after byte `from`; returns the offset
    /// past it.
    fn wait_for(&self, needle: &str, from: usize) -> usize {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let output = self.output.lock().unwrap().clone();
            let found = output[from..]
                .windows(needle.len())
                .position(|w| w == needle.as_bytes());
            if let Some(at) = found {
                return from + at + needle.len();
            }
            assert!(
                Instant::now() < deadline,
                "no {needle:?} in {:?}",
                String::from_utf8_lossy(&output[from..])
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn press(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).unwrap();
    }

    fn state_file(&self) -> PathBuf {
        self.dir.path().join(".ostendo-state.deck.json")
    }
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn a_terminated_talk_restores_the_terminal_and_keeps_its_place() {
    let mut talk = Talk::start("# First\n---\n# Second\n", &[]);
    talk.wait_for("First", 0);
    talk.press("l");
    let shown = talk.wait_for("Second", 0);
    let pid = talk.child.process_id().unwrap();
    // SAFETY: signals the child started above, which has not been waited for.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    talk.child.wait().unwrap();
    for restored in ["\x1b[?1000l", "\x1b[?25h", "\x1b[?1049l"] {
        talk.wait_for(restored, shown);
    }
    let state = std::fs::read_to_string(talk.state_file()).unwrap();
    assert!(state.contains("\"current_slide\": 1"), "{state}");
}

#[test]
fn closing_the_window_kills_the_running_program() {
    let deck = "# First\n```bash +exec\necho $$ > pid.tmp; mv pid.tmp pid; sleep 300\n```\n";
    let mut talk = Talk::start(deck, &[]);
    talk.wait_for("First", 0);
    talk.press("\x05");
    let deadline = Instant::now() + Duration::from_secs(120);
    let program: libc::pid_t = loop {
        if let Ok(pid) = std::fs::read_to_string(talk.dir.path().join("pid")) {
            break pid.trim().parse().unwrap();
        }
        assert!(Instant::now() < deadline, "the program did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    let pid = talk.child.process_id().unwrap();
    // SAFETY: signals the child started above, which has not been waited for.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP) };
    talk.child.wait().unwrap();
    // SAFETY: signal 0 only asks whether the process exists.
    while unsafe { libc::kill(program, 0) } == 0 {
        if Instant::now() > deadline {
            // SAFETY: the program this test started.
            unsafe { libc::kill(program, libc::SIGKILL) };
            panic!("the program is still running");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_failed_editor_is_reported_and_the_slide_gets_its_font_size_back() {
    let deck = "# First\n<!-- font_size: 4 -->\n";
    // An empty VISUAL counts as unset.
    let mut talk = Talk::start(deck, &[("VISUAL", ""), ("EDITOR", "false")]);
    let shown = talk.wait_for("First", 0);
    talk.press("e");
    let back = talk.wait_for("\x1b[?1049h", shown);
    talk.wait_for("set_font_size", back);
    talk.wait_for("false failed (exit status: 1)", back);
}

#[test]
fn ctrl_c_in_the_editor_does_not_end_the_talk() {
    let bin = tempfile::tempdir().unwrap();
    let editor = bin.path().join("editor");
    // The terminal sends Ctrl+C to the whole foreground process group.
    write_script(&editor, "trap '' INT; kill -INT 0");
    let editor = editor.display().to_string();
    let deck = "# First\n---\n# Second\n";
    let mut talk = Talk::start(deck, &[("VISUAL", &editor)]);
    let shown = talk.wait_for("First", 0);
    talk.press("e");
    let back = talk.wait_for("\x1b[?1049h", shown);
    talk.wait_for("First", back);
    talk.press("l");
    talk.wait_for("Second", back);
}

#[test]
fn the_mermaid_renderer_never_gets_the_terminal() {
    let bin = tempfile::tempdir().unwrap();
    let (mmdc, log) = (bin.path().join("mmdc"), bin.path().join("log"));
    let script = format!(
        "if [ -t 0 ]; then echo tty; else echo none; fi >>'{}'",
        log.display()
    );
    write_script(&mmdc, &script);
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let deck = "# First\n```mermaid\ngraph TD; A-->B\n```\n";
    let talk = Talk::start(deck, &[("PATH", &path)]);
    talk.wait_for("First", 0);
    // One run asks for the version, one renders.
    let deadline = Instant::now() + Duration::from_secs(120);
    let runs = loop {
        let runs = std::fs::read_to_string(&log).unwrap_or_default();
        if runs.lines().count() >= 2 {
            break runs;
        }
        assert!(Instant::now() < deadline, "mmdc ran: {runs:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!runs.contains("tty"), "{runs}");
}
