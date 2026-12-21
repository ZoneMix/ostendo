//! Mermaid diagram rendering via the external `mmdc` CLI
//! (`npm install -g @mermaid-js/mermaid-cli`).
//!
//! Diagrams render to transparent PNGs inside a private temporary directory
//! that is removed when the renderer is dropped. mmdc drives a headless
//! Chromium and takes seconds, so diagrams render on a few worker threads.

use anyhow::{bail, Result};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A wedged browser must not hold a render forever.
const RENDER_TIMEOUT: Duration = Duration::from_secs(20);

/// Page width diagrams are drawn at. Image protocols scale the PNG to its
/// cells, so one size serves every terminal size and no resize re-renders.
const WIDTH: usize = 1600;

/// Diagrams rendered at once; each one is a browser.
const WORKERS: usize = 3;

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<(u64, Job)>,
    workers: usize,
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    // A job runs outside the lock, so a panic cannot leave the queue half changed.
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct MermaidRenderer {
    /// Created with a random name and owner-only permissions, so other users
    /// cannot pre-create it or plant symlinks for mmdc to write through.
    dir: tempfile::TempDir,
    queue: Arc<Mutex<Queue>>,
}

impl MermaidRenderer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            dir: tempfile::Builder::new()
                .prefix("ostendo-mermaid-")
                .tempdir()?,
            queue: Arc::default(),
        })
    }

    /// Queues `source` to be rendered to a PNG named by `key`; `done` gets its
    /// path on a worker thread.
    ///
    /// Rendering fails if `mmdc` is not installed, cannot be started, exits
    /// unsuccessfully (the error includes its stderr), or runs longer than
    /// 20 seconds.
    pub fn submit(
        &self,
        source: &str,
        key: u64,
        done: impl FnOnce(Result<PathBuf>) + Send + 'static,
    ) {
        let dir = self.dir.path().to_path_buf();
        let source = source.to_string();
        let job: Job = Box::new(move || done(render(&dir, &source, key)));
        let mut queue = lock(&self.queue);
        queue.jobs.push_back((key, job));
        if queue.workers == WORKERS {
            return;
        }
        queue.workers += 1;
        let queue = Arc::clone(&self.queue);
        std::thread::spawn(move || loop {
            let job = {
                let mut queue = lock(&queue);
                let job = queue.jobs.pop_front();
                if job.is_none() {
                    queue.workers -= 1;
                }
                job
            };
            let Some((_, job)) = job else { break };
            job();
        });
    }

    /// Renders `key` next if it is still waiting: its slide is on screen.
    pub fn prioritize(&self, key: u64) {
        let mut queue = lock(&self.queue);
        if let Some(job) =
            (queue.jobs.iter().position(|(k, _)| *k == key)).and_then(|at| queue.jobs.remove(at))
        {
            queue.jobs.push_front(job);
        }
    }
}

fn is_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let mut command = Command::new("mmdc");
        command
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run(command, RENDER_TIMEOUT).is_ok_and(|status| status.success())
    })
}

fn render(dir: &Path, source: &str, key: u64) -> Result<PathBuf> {
    if !is_available() {
        bail!("install mermaid-cli (mmdc) to render");
    }
    let input = dir.join(format!("{key}.mmd"));
    let output = dir.join(format!("{key}.png"));
    let log = dir.join(format!("{key}.log"));
    std::fs::write(&input, source)?;

    let mut command = Command::new("mmdc");
    command
        .arg("-i")
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .arg("-w")
        .arg(WIDTH.to_string())
        .args(["--backgroundColor", "transparent"])
        .stdout(Stdio::null())
        // A file, not a pipe: nothing drains a pipe while we wait.
        .stderr(std::fs::File::create(&log)?);
    let status = run(command, RENDER_TIMEOUT)?;
    if !status.success() {
        let stderr = std::fs::read_to_string(&log).unwrap_or_default();
        bail!(
            "render failed: mmdc exited with {status}: {}",
            stderr.trim()
        );
    }
    Ok(output)
}

/// Run `command` to completion or kill it after `timeout`. On Unix it gets its
/// own process group so the browser processes it spawned die with it.
fn run(mut command: Command, timeout: Duration) -> Result<ExitStatus> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    // Node puts the terminal on its stdin back to how it found it when it
    // exits, which would end raw mode under a running talk.
    command.stdin(Stdio::null());
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            #[cfg(unix)]
            // SAFETY: killpg only sends a signal; the group id is the child's
            // pid because of process_group(0) above.
            unsafe {
                libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            bail!("{command:?} timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn run_kills_commands_that_outlive_the_timeout() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        assert!(run(command, Duration::from_millis(200)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
