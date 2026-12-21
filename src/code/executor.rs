//! Runs `+exec` / `+pty` code blocks for live demos.
//!
//! Every run is bounded: its own process group (so children die with it), a
//! 30 s deadline, and a 1 MB output cap. Output streams back line by line, and
//! dropping the [`Execution`] kills whatever is still running.
//!
//! Compiled languages (Rust, C, C++, Go) are built in a temp dir first; bare
//! snippets without a `main` are wrapped in one.

use crate::presentation::ExecMode;
use anyhow::{bail, Result};
use regex::{Captures, Regex};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_CODE_LENGTH: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// How long to keep draining pipes after the process group is gone.
const DRAIN_GRACE: Duration = Duration::from_millis(500);

const STDERR_START: &str = "\x1b[31m";
const STDERR_END: &str = "\x1b[39m";

const C_MAIN: &str = r"\b(?:int|void|auto)\s+main\s*\(";

/// A `#` line that only declares something; any other may govern statements.
static C_DECLARING_DIRECTIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#\s*(include|define)\b").unwrap());

/// Everything before a function's `(`: a type and a name, or `Class::Class`.
static C_FN_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:[\w:]+(?:<[^()]*>)?[\s*&]+)+(?:[\w:]+|operator[^\w\s]+)|\w+::~?\w+)\s*$")
        .unwrap()
});

/// What tells the prototype `int f(int n);` from the variable `string s(n);`.
static C_PARAMETERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:\)|(?:void|const|unsigned|signed|struct|int|char|float|double|long|short|bool|",
        r"size_t|auto|string|vector|std::\w+)\b\s*[\w*&,)<]|",
        r"[A-Za-z_][\w:]*(?:<[^()]*>)?\s+[*&]*[A-Za-z_]\w*\s*[,)=])",
    ))
    .unwrap()
});

static C_TYPE_DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(struct|union|enum|class)\b[^=(;]*\{|^(struct|class)\s+\w+\s*;").unwrap()
});

/// A capitalized constant whose value needs nothing from `main`. Others stay:
/// a global `size` would clash with `std::size`.
static C_CONSTANT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:static\s+)?(?:const|constexpr)\s[^=(;]*\b[A-Z]\w*\s*(?:\[[^\]]*\]\s*)*",
        r"=(?:[^\w(;]|\b\d[\w.]*)*;",
    ))
    .unwrap()
});

/// Comments, strings, and character literals in Rust, C, C++, and Go.
static LITERALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?s)//[^\n]*|/\*.*?\*/|R"\(.*?\)"|r"[^"]*"|`[^`]*`|"#,
        r##"r#".*?"#|"(?:\\.|[^"\\])*"|'(?:\\.[^'\n]*|[^'\\])'"##,
    ))
    .unwrap()
});

/// Go declarations that a function or method may depend on, so they cannot
/// stay behind in `main`. A `var` with a value can use one of its locals.
static GO_ITEM_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(func|type|const)\s|^var\s+\w[^=;\n]*(\n|$)").unwrap());

/// The process group of the running program; 0 for none. The presenter runs one
/// at a time.
#[cfg(unix)]
static RUNNING_GROUP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Kills the running program from a signal handler that is about to end the
/// process: only async-signal-safe calls.
#[cfg(unix)]
pub(crate) fn kill_running() {
    let group = RUNNING_GROUP.load(Ordering::Relaxed);
    if group > 0 {
        // SAFETY: plain syscall; a stale group id only yields ESRCH.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

/// A running (or finished) code execution.
pub struct Execution {
    rx: Receiver<Option<String>>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Execution {
    /// Returns the next output line, `Ok(None)` once the run has finished, or
    /// `Err(TryRecvError::Empty)` when nothing new has arrived yet.
    pub fn try_recv(&self) -> Result<Option<String>, TryRecvError> {
        match self.rx.try_recv() {
            Err(TryRecvError::Disconnected) => Ok(None),
            other => other,
        }
    }
}

impl Drop for Execution {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // On quit the process exits right after this, taking the worker with
        // it, so wait until the worker has killed the program.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Starts executing `code` in the background.
///
/// `pty_cols` sets the pseudo-terminal width for [`ExecMode::Pty`].
///
/// # Errors
/// Fails without spawning anything if the code is too long or the language is
/// not supported.
pub fn spawn(
    language: &str,
    code: &str,
    mode: ExecMode,
    working_dir: Option<&Path>,
    pty_cols: u16,
) -> Result<Execution> {
    if code.len() > MAX_CODE_LENGTH {
        bail!("code exceeds {} KB limit", MAX_CODE_LENGTH / 1024);
    }
    if !is_supported(language) {
        bail!("unsupported language '{language}'");
    }
    let lang = normalize_language(language);

    // Unbounded, so a presenter busy elsewhere never blocks the readers past
    // `DRAIN_GRACE`; `MAX_OUTPUT_BYTES` still bounds what can queue up.
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        lang,
        code: code.to_string(),
        pty: mode == ExecMode::Pty,
        pty_cols: pty_cols.max(20),
        working_dir: working_dir
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf),
        sink: Arc::new(Sink {
            tx,
            bytes: AtomicUsize::new(0),
            overflowed: AtomicBool::new(false),
        }),
        cancel: Arc::clone(&cancel),
        deadline: Instant::now() + TIMEOUT,
    };
    let worker = thread::spawn(move || {
        if let Err(e) = job.run() {
            job.sink
                .send(format!("{STDERR_START}[error] {e}{STDERR_END}"));
        }
        let _ = job.sink.tx.send(None);
    });
    Ok(Execution {
        rx,
        cancel,
        worker: Some(worker),
    })
}

/// Whether `language` (or an alias like `py`, `js`, `c++`) can be run.
pub fn is_supported(language: &str) -> bool {
    SUPPORTED.contains(&normalize_language(language))
}

const SUPPORTED: [&str; 9] = [
    "python",
    "bash",
    "sh",
    "javascript",
    "ruby",
    "rust",
    "c",
    "cpp",
    "go",
];

fn normalize_language(lang: &str) -> &'static str {
    let lang = lang.split([',', ' ']).next().unwrap_or_default();
    match lang.to_lowercase().as_str() {
        "python" | "python3" | "py" => "python",
        "bash" | "shell" | "zsh" => "bash",
        "sh" => "sh",
        "javascript" | "js" | "node" => "javascript",
        "ruby" | "rb" => "ruby",
        "rust" | "rs" => "rust",
        "c" => "c",
        "cpp" | "c++" | "cxx" | "cc" => "cpp",
        "go" | "golang" => "go",
        _ => "",
    }
}

/// Shared output channel with a byte budget across stdout and stderr.
struct Sink {
    tx: Sender<Option<String>>,
    bytes: AtomicUsize,
    overflowed: AtomicBool,
}

impl Sink {
    fn send(&self, line: String) -> bool {
        self.tx.send(Some(line)).is_ok()
    }

    fn remaining(&self) -> usize {
        MAX_OUTPUT_BYTES.saturating_sub(self.bytes.load(Ordering::Relaxed))
    }

    /// Sends a line that took `n` bytes; returns false once the budget is
    /// spent. The line that spends it is still sent, followed by a notice.
    fn charge(&self, line: String, n: usize) -> bool {
        if self.bytes.fetch_add(n, Ordering::Relaxed) + n <= MAX_OUTPUT_BYTES {
            return self.send(line);
        }
        if !self.overflowed.swap(true, Ordering::Relaxed) {
            self.send(line);
            self.send(format!(
                "{STDERR_START}[output truncated at {} MB]{STDERR_END}",
                MAX_OUTPUT_BYTES / (1024 * 1024)
            ));
        }
        false
    }
}

struct Job {
    lang: &'static str,
    code: String,
    pty: bool,
    pty_cols: u16,
    working_dir: Option<PathBuf>,
    sink: Arc<Sink>,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
}

struct Step {
    program: String,
    args: Vec<String>,
    env: Option<(&'static str, OsString)>,
}

fn step(program: impl Into<String>, args: &[&str]) -> Step {
    Step {
        program: program.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: None,
    }
}

impl Job {
    fn run(&self) -> Result<()> {
        let build_dir = tempfile::Builder::new().prefix("ostendo-").tempdir()?;
        let (build, run) = self.plan(build_dir.path())?;
        if let Some(build) = build {
            if !self.run_step(&build, false)? {
                return Ok(());
            }
        }
        self.run_step(&run, self.pty)?;
        Ok(())
    }

    /// Returns the optional compile step and the run step.
    fn plan(&self, dir: &Path) -> Result<(Option<Step>, Step)> {
        let code = self.code.as_str();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let bin = path("main");
        let write = |name: &str, source: String| -> Result<String> {
            let p = path(name);
            std::fs::write(&p, source)?;
            Ok(p)
        };
        Ok(match self.lang {
            "python" => {
                // A file, not `-c`: multiprocessing workers import the script
                // again and hang when there is nothing to import. Imports still
                // resolve from the deck's directory, as they do with `-c`.
                let src = write("main.py", code.to_string())?;
                let mut run = step("python3", &["-u", &src]);
                run.env = self.python_path().map(|path| ("PYTHONPATH", path));
                (None, run)
            }
            "bash" => (None, step("bash", &["-c", code])),
            "sh" => (None, step("sh", &["-c", code])),
            "javascript" => (None, step("node", &["-e", code])),
            "ruby" => (None, step("ruby", &["-e", code])),
            "rust" => {
                let src = write("main.rs", wrap_rust(code))?;
                let compile = step(
                    "rustc",
                    &["--edition", "2021", "-A", "warnings", "-o", &bin, &src],
                );
                (Some(compile), step(bin.clone(), &[]))
            }
            "c" => {
                let src = write("main.c", wrap_c(code))?;
                let compile = step("cc", &["-w", "-o", &bin, &src, "-lm"]);
                (Some(compile), step(bin.clone(), &[]))
            }
            "cpp" => {
                let src = write("main.cpp", wrap_cpp(code))?;
                let compile = step("c++", &["-std=c++17", "-w", "-o", &bin, &src]);
                (Some(compile), step(bin.clone(), &[]))
            }
            "go" => {
                let src = write("main.go", wrap_go(code))?;
                (None, step("go", &["run", &src]))
            }
            other => bail!("unsupported language '{other}'"),
        })
    }

    /// `None` when the deck's directory has a `:` in its name, which no search
    /// path can hold; the script then runs without the modules beside it.
    fn python_path(&self) -> Option<OsString> {
        let inherited = std::env::var_os("PYTHONPATH").unwrap_or_default();
        let dirs = std::env::split_paths(&inherited).filter(|p| !p.as_os_str().is_empty());
        std::env::join_paths([self.cwd()].into_iter().chain(dirs)).ok()
    }

    fn cwd(&self) -> PathBuf {
        self.working_dir
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Runs one step to completion or until cancelled; returns whether it succeeded.
    fn run_step(&self, step: &Step, pty: bool) -> Result<bool> {
        let mut proc = if pty {
            self.spawn_pty(step)?
        } else {
            self.spawn_piped(step)?
        };
        #[cfg(unix)]
        if let Some(pid) = proc.pid().and_then(|p| i32::try_from(p).ok()) {
            RUNNING_GROUP.store(pid, Ordering::Relaxed);
        }
        let mut timed_out = false;
        let result = loop {
            if let Some(success) = proc.try_wait()? {
                break success;
            }
            if self.cancel.load(Ordering::Relaxed) || self.sink.overflowed.load(Ordering::Relaxed) {
                proc.kill();
                break false;
            }
            if Instant::now() >= self.deadline {
                timed_out = true;
                break false;
            }
            thread::sleep(POLL_INTERVAL);
        };
        // Background children may still hold the pipes open.
        proc.kill();
        #[cfg(unix)]
        RUNNING_GROUP.store(0, Ordering::Relaxed);
        if !self.cancel.load(Ordering::Relaxed) {
            proc.join_readers();
        }
        if timed_out {
            self.sink.send(format!(
                "{STDERR_START}[timed out after {}s]{STDERR_END}",
                TIMEOUT.as_secs()
            ));
        }
        Ok(result)
    }

    fn spawn_piped(&self, step: &Step) -> Result<Proc> {
        let mut cmd = Command::new(&step.program);
        cmd.args(&step.args)
            .current_dir(self.cwd())
            .env("PYTHONUNBUFFERED", "1")
            .envs(step.env.clone())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // A new session: the run gets its own process group and no
            // controlling terminal, so it cannot read or draw on the TUI's tty.
            // SAFETY: setsid is async-signal-safe and touches no parent state.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("{}: {e}", step.program))?;
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(spawn_reader(out, false, Arc::clone(&self.sink)));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(spawn_reader(err, true, Arc::clone(&self.sink)));
        }
        Ok(Proc {
            kind: ProcKind::Piped(child),
            readers,
        })
    }

    fn spawn_pty(&self, step: &Step) -> Result<Proc> {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        let pair = native_pty_system().openpty(PtySize {
            rows: 40,
            cols: self.pty_cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        #[cfg(unix)]
        close_terminal_input(pair.master.as_ref())?;
        let mut cmd = CommandBuilder::new(&step.program);
        cmd.args(&step.args);
        cmd.cwd(self.cwd());
        cmd.env("TERM", "xterm-256color");
        cmd.env("PYTHONUNBUFFERED", "1");
        if let Some((key, value)) = &step.env {
            cmd.env(key, value);
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| anyhow::anyhow!("{}: {e}", step.program))?;
        // The master must see EOF once the child exits.
        drop(pair.slave);
        let reader = pair.master.try_clone_reader()?;
        Ok(Proc {
            kind: ProcKind::Pty {
                child,
                _master: pair.master,
            },
            readers: vec![spawn_reader(reader, false, Arc::clone(&self.sink))],
        })
    }
}

/// Makes reads from the terminal hit end of file, as they do from the closed
/// stdin of `+exec`: nobody can type an answer, so a prompt would only hang.
#[cfg(unix)]
fn close_terminal_input(master: &dyn portable_pty::MasterPty) -> Result<()> {
    let fd = master
        .as_raw_fd()
        .ok_or_else(|| anyhow::anyhow!("the pseudo-terminal is closed"))?;
    // SAFETY: `fd` stays open while `master` is borrowed, `termios` is plain
    // data that tcgetattr fills in, and `eof` outlives the write.
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut termios) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // Without this the output starts with an echoed `^D`.
        termios.c_lflag &= !libc::ECHO;
        // Each one ends a single read, and a program may read more than once.
        let eof = [termios.c_cc[libc::VEOF]; 64];
        if libc::tcsetattr(fd, libc::TCSANOW, &termios) != 0
            || libc::write(fd, eof.as_ptr().cast(), eof.len()) < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

enum ProcKind {
    Piped(std::process::Child),
    Pty {
        child: Box<dyn portable_pty::Child + Send + Sync>,
        // Held so the reader does not see a hang-up before the child exits.
        _master: Box<dyn portable_pty::MasterPty + Send>,
    },
}

struct Proc {
    kind: ProcKind,
    readers: Vec<JoinHandle<()>>,
}

impl Proc {
    fn try_wait(&mut self) -> Result<Option<bool>> {
        Ok(match &mut self.kind {
            ProcKind::Piped(c) => c.try_wait()?.map(|s| s.success()),
            ProcKind::Pty { child, .. } => child.try_wait()?.map(|s| s.success()),
        })
    }

    #[cfg(unix)]
    fn pid(&self) -> Option<u32> {
        match &self.kind {
            ProcKind::Piped(c) => Some(c.id()),
            ProcKind::Pty { child, .. } => child.process_id(),
        }
    }

    /// Kills the whole process group (the child is a session leader).
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid().and_then(|p| i32::try_from(p).ok()) {
            // SAFETY: plain syscall; a stale group id only yields ESRCH.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        match &mut self.kind {
            ProcKind::Piped(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
            ProcKind::Pty { child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn join_readers(&mut self) {
        let give_up = Instant::now() + DRAIN_GRACE;
        while self.readers.iter().any(|r| !r.is_finished()) && Instant::now() < give_up {
            thread::sleep(POLL_INTERVAL);
        }
        for reader in self.readers.drain(..).filter(|r| r.is_finished()) {
            let _ = reader.join();
        }
    }
}

fn spawn_reader(
    stream: impl Read + Send + 'static,
    stderr: bool,
    sink: Arc<Sink>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            // Bound each read by the remaining budget so a newline-free flood
            // cannot grow the buffer without limit.
            let limit = sink.remaining() as u64 + 1;
            match (&mut reader).take(limit).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf);
                    let line = text.trim_end_matches(['\n', '\r']);
                    let line = if stderr {
                        format!("{STDERR_START}{line}{STDERR_END}")
                    } else {
                        line.to_string()
                    };
                    if !sink.charge(line, n) {
                        break;
                    }
                }
            }
        }
    })
}

/// `code` with comments blanked and literals zeroed, byte for byte, so that
/// braces and names inside them are not taken for code.
fn mask_literals(code: &str) -> String {
    LITERALS
        .replace_all(code, |found: &Captures| {
            let fill = if found[0].starts_with('/') { ' ' } else { '0' };
            found[0]
                .bytes()
                .map(|b| if b == b'\n' { '\n' } else { fill })
                .collect::<String>()
        })
        .into_owned()
}

fn has_main(code: &str, pattern: &str) -> bool {
    Regex::new(pattern).is_ok_and(|main| main.is_match(&mask_literals(code)))
}

/// Splits a snippet into the parts that must sit outside `main` and the rest,
/// each in source order. `part` gets the masked code from the start of a
/// statement and says how many lines it spans and whether to hoist it.
fn hoist(code: &str, part: impl Fn(&str) -> (usize, bool)) -> (String, String) {
    let masked = mask_literals(code);
    let mut masked = masked.as_str();
    let (mut hoisted, mut body) = (String::new(), String::new());
    let mut lines = code.lines();
    while !masked.is_empty() {
        let (count, outside) = part(masked.trim_start_matches([' ', '\t']));
        // A last line that is only a comment is masked to nothing.
        let count = count.max(1);
        for line in lines.by_ref().take(count) {
            let out = if outside { &mut hoisted } else { &mut body };
            out.push_str(line);
            out.push('\n');
        }
        masked = masked
            .split_inclusive('\n')
            .take(count)
            .fold(masked, |rest, line| &rest[line.len()..]);
    }
    (hoisted, body)
}

/// Lines until every bracket is closed and the last line ends in one of
/// `ends` (or anything, if that is empty).
fn statement_lines(masked: &str, ends: &[char]) -> usize {
    let mut depth = 0i64;
    for (i, line) in masked.lines().enumerate() {
        for c in line.chars() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        if depth <= 0 && (ends.is_empty() || line.trim_end().ends_with(ends)) {
            return i + 1;
        }
    }
    masked.lines().count()
}

fn wrap_rust(code: &str) -> String {
    if has_main(code, r"\bfn\s+main\s*\(") {
        return code.to_string();
    }
    // Rust allows every item inside a function, in any order.
    format!("fn main() {{\n{code}\n}}\n")
}

fn wrap_c(code: &str) -> String {
    let prelude =
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <math.h>\n";
    wrap_c_family(code, prelude, "int main(void)")
}

fn wrap_cpp(code: &str) -> String {
    let prelude = "#include <iostream>\n#include <vector>\n#include <string>\n#include <algorithm>\n#include <cmath>\nusing namespace std;\n";
    wrap_c_family(code, prelude, "int main()")
}

fn wrap_c_family(code: &str, prelude: &str, main: &str) -> String {
    if has_main(code, C_MAIN) {
        return code.to_string();
    }
    // A macro that changes value has to change between the statements using it.
    let redefines = code.contains("#undef");
    let (items, body) = hoist(code, |rest| {
        let (lines, outside) = c_part(rest);
        (
            lines,
            outside && !(redefines && rest.starts_with("#define")),
        )
    });
    format!("{prelude}{items}{main} {{\n{body}    return 0;\n}}\n")
}

/// The [`hoist`] rule for C and C++.
fn c_part(rest: &str) -> (usize, bool) {
    let word = rest
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default();
    if rest.starts_with(['\r', '\n']) {
        return (1, false);
    }
    if rest.starts_with('#') {
        return directive_part(rest);
    }
    match word {
        "using" | "typedef" => return (statement_lines(rest, &[';']), true),
        "namespace" => return (statement_lines(rest, &['}']), true),
        "template" => {
            let of_type = Regex::new(r"^template\s*<[^{;]*>\s*(struct|class|union|using)\b")
                .is_ok_and(|re| re.is_match(rest));
            let ends: &[char] = if of_type { &[';'] } else { &[';', '}'] };
            return (statement_lines(rest, ends), true);
        }
        "if" | "for" | "while" | "switch" | "do" | "else" | "return" | "case" | "default"
        | "try" | "catch" | "goto" | "delete" | "new" | "throw" => {
            return (statement_lines(rest, &[]), false)
        }
        _ => {}
    }
    if C_TYPE_DEFINITION.is_match(rest) || C_CONSTANT.is_match(rest) {
        return (statement_lines(rest, &[';']), true);
    }
    match c_function(rest) {
        Some(end) => (statement_lines(rest, &[end]), true),
        None => (statement_lines(rest, &[]), false),
    }
}

/// The character that ends the function definition or prototype `rest`
/// starts with, if it does.
fn c_function(rest: &str) -> Option<char> {
    let (head, after) = rest.split_once('(')?;
    if !C_FN_HEAD.is_match(head) {
        return None;
    }
    let mut depth = 1;
    for c in after.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '{' if depth == 0 => return Some('}'),
            ';' if depth == 0 => return C_PARAMETERS.is_match(after).then_some(';'),
            _ => {}
        }
    }
    None
}

/// `#include` and `#define` belong outside `main`, as does an `#if` block of
/// nothing else. A block around statements stays with them.
fn directive_part(rest: &str) -> (usize, bool) {
    if !rest.starts_with("#if") {
        let continued = rest.lines().take_while(|l| l.ends_with('\\')).count();
        return (continued + 1, C_DECLARING_DIRECTIVE.is_match(rest));
    }
    let mut depth = 0;
    let mut declares = true;
    for (i, line) in rest.lines().enumerate() {
        if line.starts_with("#if") {
            depth += 1;
        } else if line.starts_with("#endif") {
            depth -= 1;
        }
        declares &= line.is_empty() || line.starts_with('#');
        if depth == 0 {
            return (i + 1, declares);
        }
    }
    (rest.lines().count(), false)
}

fn wrap_go(code: &str) -> String {
    if has_main(code, r"\bfunc\s+main\s*\(") {
        return code.to_string();
    }
    let (imports, code) = hoist(code, |rest| {
        let is_import = rest.starts_with("import ") || rest.starts_with("import(");
        (statement_lines(rest, &[]), is_import)
    });
    let (items, body) = hoist(&code, |rest| {
        (statement_lines(rest, &[]), GO_ITEM_PATTERN.is_match(rest))
    });
    let masked = mask_literals(&code);
    let used: String = ["fmt", "os", "strings", "strconv", "math", "time", "sort"]
        .iter()
        .filter(|p| !imports.contains(&format!("\"{p}\"")))
        .filter(|p| {
            Regex::new(&format!(r"(^|[^\w.]){p}\.")).is_ok_and(|used| used.is_match(&masked))
        })
        .map(|p| format!("import \"{p}\"\n"))
        .collect();
    format!("package main\n\n{imports}{used}\n{items}func main() {{\n{body}}}\n")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Collects all output lines, failing if the run does not finish in time.
    fn collect(exec: Execution, limit: Duration) -> Vec<String> {
        let deadline = Instant::now() + limit;
        let mut lines = Vec::new();
        loop {
            match exec.try_recv() {
                Ok(Some(line)) => lines.push(line),
                Ok(None) => return lines,
                Err(_) => {
                    assert!(Instant::now() < deadline, "run did not finish: {lines:?}");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn run(lang: &str, code: &str, limit: Duration) -> Vec<String> {
        collect(spawn(lang, code, ExecMode::Exec, None, 80).unwrap(), limit)
    }

    fn installed(program: &str) -> bool {
        Command::new(program)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    }

    #[test]
    fn stderr_flood_does_not_deadlock() {
        let lines = run(
            "sh",
            "head -c 300000 /dev/zero | tr '\\0' x >&2; echo done",
            Duration::from_secs(10),
        );
        assert!(lines.iter().any(|l| l == "done"), "stdout lost");
        assert!(lines.iter().any(|l| l.starts_with(STDERR_START)));
    }

    #[test]
    fn output_survives_a_presenter_that_reads_late() {
        // Enough lines to fill a queue, few enough bytes that `seq` can exit.
        let exec = spawn("sh", "seq 1 16000", ExecMode::Exec, None, 80).unwrap();
        thread::sleep(3 * DRAIN_GRACE);
        assert_eq!(collect(exec, Duration::from_secs(30)).len(), 16000);
    }

    #[test]
    fn the_timeout_notice_follows_the_last_output() {
        let (tx, rx) = mpsc::channel();
        // A `Job` of its own, so the test need not wait out `TIMEOUT`.
        let job = Job {
            lang: "sh",
            code: "head -c 900000 /dev/zero | tr '\\0' x; sleep 60".to_string(),
            pty: false,
            pty_cols: 80,
            working_dir: None,
            sink: Arc::new(Sink {
                tx,
                bytes: AtomicUsize::new(0),
                overflowed: AtomicBool::new(false),
            }),
            cancel: Arc::default(),
            deadline: Instant::now() + Duration::from_secs(3),
        };
        job.run().unwrap();
        drop(job);
        let lines: Vec<String> = rx.iter().flatten().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("timed out"), "output came last");
    }

    #[test]
    fn output_cap_kills_endless_writer() {
        for code in ["yes", "yes | tr -d '\\n'"] {
            let lines = run("sh", code, Duration::from_secs(30));
            let (notice, output) = lines.split_last().unwrap();
            assert!(notice.contains("output truncated"), "{code}: {notice}");
            assert!(output.concat().len() > MAX_OUTPUT_BYTES / 3, "{code}");
        }
    }

    #[test]
    fn background_children_are_killed_with_the_run() {
        // Without the group kill, `sleep` keeps the pipe open for 60s.
        let lines = run("sh", "sleep 60 & echo started", Duration::from_secs(5));
        assert_eq!(lines, ["started"]);
    }

    #[test]
    fn dropping_the_execution_kills_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let code = format!("echo $$ > {}; sleep 60", pid_file.display());
        let exec = spawn("sh", &code, ExecMode::Exec, None, 80).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                if !pid.trim().is_empty() {
                    break pid.trim().to_string();
                }
            }
            assert!(Instant::now() < deadline, "script never started");
            thread::sleep(Duration::from_millis(10));
        };
        drop(exec);
        // Checked at once: on quit nothing is left running to kill it later.
        let kill = Command::new("kill").args(["-0", &pid]).output().unwrap();
        assert!(!kill.status.success(), "process {pid} survived drop");
    }

    #[test]
    fn invalid_utf8_is_kept_lossily() {
        let lines = run(
            "sh",
            "printf 'a\\377b\\n'; echo after",
            Duration::from_secs(5),
        );
        assert_eq!(lines, ["a\u{FFFD}b", "after"]);
    }

    #[test]
    fn a_deck_opened_by_bare_file_name_runs_in_the_current_directory() {
        // `ostendo talk.md` gives the deck an empty parent path.
        let exec = spawn("sh", "pwd", ExecMode::Exec, Some(Path::new("")), 80).unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            collect(exec, Duration::from_secs(5)),
            [cwd.display().to_string()]
        );
    }

    #[test]
    fn python_runs_worker_processes_and_imports_beside_the_deck() {
        if !installed("python3") {
            eprintln!("skipping: python3 not installed");
            return;
        }
        let deck = tempfile::tempdir().unwrap();
        std::fs::write(deck.path().join("helper.py"), "BASE = 10\n").unwrap();
        let code = concat!(
            "from multiprocessing import get_context\n",
            "from helper import BASE\n",
            "def add(x): return BASE + x\n",
            "if __name__ == '__main__':\n",
            "    with get_context('spawn').Pool(1) as pool: print(pool.map(add, [1, 2]))",
        );
        let exec = spawn("python", code, ExecMode::Exec, Some(deck.path()), 80).unwrap();
        assert_eq!(collect(exec, 2 * TIMEOUT), ["[11, 12]"]);
    }

    #[test]
    fn rejects_unsupported_language_and_oversized_code() {
        assert!(spawn("yaml", "a: 1", ExecMode::Exec, None, 80).is_err());
        assert!(is_supported("rust,ignore") && is_supported("C++"));
        let huge = "x".repeat(MAX_CODE_LENGTH + 1);
        assert!(spawn("sh", &huge, ExecMode::Exec, None, 80).is_err());
    }

    #[test]
    fn pty_mode_reports_a_terminal() {
        let exec = spawn("sh", "[ -t 1 ] && echo tty", ExecMode::Pty, None, 80).unwrap();
        let lines = collect(exec, Duration::from_secs(5));
        assert_eq!(lines, ["tty"]);
    }

    #[test]
    fn pty_programs_that_read_input_get_end_of_file() {
        let code = "read a || echo first; read b || echo second";
        let exec = spawn("sh", code, ExecMode::Pty, None, 80).unwrap();
        // Hanging until `TIMEOUT` would add its notice.
        assert_eq!(collect(exec, 2 * TIMEOUT), ["first", "second"]);
    }

    const RUST_ITEMS: &str = r#"// no fn main() here
use std::fmt::{
    Debug,
    Display,
};
#[derive(Debug)]
struct P(i32);
const N: i32 = 2;
macro_rules! make {
    () => { P(N) };
}
fn show<A, B>(
    a: A,
    b: B,
)
where
    A: Debug,
    B: Display,
{
    println!("{a:?}\n{b}");
}
show(make!(), "{");
println!("fn main()
two");"#;

    const GO_ITEMS: &str = r#"// no func main() here
import (
    "errors"
    "fmt"
)
type P struct {
    x int
}
const N = 2
func (p P) times(
    n int,
) int {
    fmt.Println("{ os. func main()")
    return p.x * n
}
var (
    two = N
)
fmt.Println(P{N}.times(two))
fmt.Println(errors.New(`tw` + `o`))
// prints two"#;

    const C_ITEMS: &str = r#"// no int main() here
#define TWICE(n) \
    ((n) * 2)
typedef struct {
    int x;
} P;
const int ONE = 1;
P make(
    int x,
    int y
) {
    printf("{ int main(\n");
    return (P){x + y + ONE};
}
P p = make(TWICE(2), 2);
printf("%d\n", p.x);
#ifdef TWICE
puts("two");
#endif"#;

    const C_REDEFINITION: &str =
        "#define N 1\nprintf(\"%d\", N);\n#undef N\n#define N 2\nprintf(\"%d\\n\", N);";

    const CPP_ITEMS: &str = r#"struct Dog {
    string name;
};
template <typename T>
string braced(T value) {
    return "{" + to_string(value) + "}";
}
ostream& operator<<(ostream& os, const Dog& d) {
    return os << d.name;
}
int n = 3;
vector<int> v(n, 7);
cout << v.size() << endl;
cout << Dog{"Rex"} << endl;
cout << braced(n + 1) << endl;"#;

    #[test]
    fn bare_snippets_compile_and_run() {
        let cases = [
            (
                "rust",
                "use std::collections::HashMap;\nfn sq(x: i32) -> i32 { x * x }\nlet m: HashMap<i32, i32> = (1..4).map(|i| (i, sq(i))).collect();\nprintln!(\"{}\", m[&3]);",
                "rustc",
                "9",
            ),
            (
                "rust",
                RUST_ITEMS,
                "rustc",
                "P(2)|{|fn main()|two",
            ),
            (
                "c",
                "int twice(int n) {\n    return n * 2;\n}\nprintf(\"%d\\n\", twice(21));",
                "cc",
                "42",
            ),
            ("c", C_ITEMS, "cc", "{ int main(|7|two"),
            ("c", C_REDEFINITION, "cc", "12"),
            ("cpp", CPP_ITEMS, "c++", "3|Rex|{4}"),
            ("cpp", "cout << 6 * 7 << endl;", "c++", "42"),
            ("go", "fmt.Println(strings.Repeat(\"a\", 3))", "go", "aaa"),
            ("go", GO_ITEMS, "go", "{ os. func main()|4|two"),
        ];
        for (lang, code, tool, want) in cases {
            if !installed(tool) {
                eprintln!("skipping {lang}: {tool} not installed");
                continue;
            }
            let lines = run(lang, code, Duration::from_secs(60));
            assert_eq!(lines.join("|"), want, "{lang}: {code}");
        }
    }

    #[test]
    fn compile_errors_are_shown_and_stop_the_run() {
        let lines = run("rust", "let x: i32 = \"no\";", Duration::from_secs(60));
        assert!(lines.iter().any(|l| l.contains("mismatched types")));
    }
}
