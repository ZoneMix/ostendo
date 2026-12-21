//! Terminal setup and guaranteed restoration, including after a panic.

use std::io::{self, Write};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, Once};

use crossterm::style::Color;
use crossterm::{cursor, execute, terminal};

/// Button and wheel reporting (SGR encoded) without motion events, which would
/// otherwise wake the event loop on every mouse move.
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1000l\x1b[?1006l";

/// Extra bytes to write on exit, e.g. the escape restoring the font size.
static EXIT_EXTRA: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// The signal that asked the process to stop; 0 for none.
static STOP: AtomicI32 = AtomicI32::new(0);

/// Restores the terminal when dropped.
pub(crate) struct TerminalGuard;

impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            let presenter = std::thread::current().id();
            std::panic::set_hook(Box::new(move |info| {
                // The talk goes on without a background thread that failed;
                // even a message would land on the slide.
                if std::thread::current().id() != presenter {
                    return;
                }
                restore();
                previous(info);
            }));
            #[cfg(unix)]
            catch_stop_signals();
        });
        take_over()?;
        Ok(Self)
    }
}

/// Turns `kill` and a Ctrl+C sent from outside into a normal quit, which
/// restores the terminal and saves the state. SIGHUP keeps ending the process,
/// as waiting for a key never returns with the window gone, but takes the
/// running program along.
#[cfg(unix)]
fn catch_stop_signals() {
    extern "C" fn stop(signal: libc::c_int) {
        STOP.store(signal, Ordering::Relaxed);
    }
    extern "C" fn hang_up(signal: libc::c_int) {
        crate::code::executor::kill_running();
        // SAFETY: both calls are async-signal-safe.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    let handler = hang_up as extern "C" fn(libc::c_int);
    // SAFETY: the handler makes only async-signal-safe calls.
    unsafe { libc::signal(libc::SIGHUP, handler as libc::sighandler_t) };
    let handler = stop as extern "C" fn(libc::c_int);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which is
        // async-signal-safe.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

/// Whether a signal asked the talk to end.
pub(crate) fn stop_requested() -> bool {
    STOP.load(Ordering::Relaxed) != 0
}

fn take_over() -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;
    out.write_all(MOUSE_ON.as_bytes())?;
    out.flush()
}

/// Gives the terminal to another program (an editor) for the duration of
/// `run`, then takes it back.
pub(crate) fn hand_over<T>(run: impl FnOnce() -> T) -> T {
    restore();
    let result = run();
    // Ctrl+C in the other program reaches this process too, but was not meant
    // for the talk.
    #[cfg(unix)]
    let _ = STOP.compare_exchange(libc::SIGINT, 0, Ordering::Relaxed, Ordering::Relaxed);
    let _ = take_over();
    result
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
    }
}

/// Registers bytes to emit during restoration (replacing earlier ones).
pub(crate) fn on_exit(bytes: Vec<u8>) {
    if let Ok(mut extra) = EXIT_EXTRA.lock() {
        *extra = bytes;
    }
}

fn restore() {
    let mut out = io::stdout();
    if let Ok(extra) = EXIT_EXTRA.lock() {
        let _ = out.write_all(&extra);
    }
    // OSC 111 restores the default background; d=A frees Kitty image memory.
    let _ = out.write_all(b"\x1b]111\x1b\\");
    let _ = out.write_all(crate::image_util::kitty::DELETE_ALL_IMAGES.as_bytes());
    let _ = out.write_all(MOUSE_OFF.as_bytes());
    let _ = execute!(out, cursor::Show, terminal::LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

/// OSC 11: the terminal's default background, so cells the terminal creates
/// itself (after a font-size change, say) match the theme.
pub(crate) fn background_escape(color: Color) -> String {
    match color {
        Color::Rgb { r, g, b } => format!("\x1b]11;rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\"),
        _ => String::new(),
    }
}
