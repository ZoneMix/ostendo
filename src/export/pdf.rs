//! PDF export: an installed Chromium-based browser, run headless, prints the
//! HTML export. None is bundled; a missing browser is reported as an error.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::presentation::{PresentationMeta, Slide};
use crate::theme::Theme;

/// Names the browsers go by on `PATH`.
const COMMANDS: [&str; 10] = [
    "google-chrome",
    "google-chrome-stable",
    "chrome",
    "chromium",
    "chromium-browser",
    "microsoft-edge",
    "microsoft-edge-stable",
    "msedge",
    "brave-browser",
    "brave",
];

const MAC_APPS: [&str; 4] = [
    "Google Chrome",
    "Chromium",
    "Microsoft Edge",
    "Brave Browser",
];

/// Below any of the Windows program folders.
const WINDOWS_APPS: [&str; 4] = [
    "Google/Chrome/Application/chrome.exe",
    "Chromium/Application/chrome.exe",
    "Microsoft/Edge/Application/msedge.exe",
    "BraveSoftware/Brave-Browser/Application/brave.exe",
];

/// The first installed browser: on `PATH`, else where its installer puts it.
fn find_browser() -> Option<PathBuf> {
    let folder = |variable: &str| std::env::var_os(variable).map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = COMMANDS.iter().flat_map(|name| {
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        std::env::split_paths(&path).map(move |dir| dir.join(&file))
    });
    let mac_folders = [
        Some(PathBuf::from("/Applications")),
        folder("HOME").map(|home| home.join("Applications")),
    ];
    let mac = MAC_APPS.iter().flat_map(|app| {
        let file = format!("{app}.app/Contents/MacOS/{app}");
        let folders = mac_folders.iter().flatten();
        folders.map(move |dir| dir.join(&file))
    });
    let windows_folders = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"].map(folder);
    let windows = WINDOWS_APPS.iter().flat_map(|app| {
        let folders = windows_folders.iter().flatten();
        folders.map(move |dir| dir.join(app))
    });
    on_path
        .chain(mac)
        .chain(windows)
        .find(|file| file.is_file())
}

/// Render `slides` to a temporary HTML file and print it to `pdf_path`.
pub fn export_pdf(
    slides: &[Slide],
    meta: &PresentationMeta,
    theme: &Theme,
    title: &str,
    pdf_path: &Path,
) -> Result<()> {
    let browser = find_browser().context(
        "no browser found to print the PDF; install Chrome, Chromium, Edge or Brave, \
         or open the HTML export in another browser and print it",
    )?;
    let dir = tempfile::Builder::new()
        .prefix("ostendo-export-")
        .tempdir()?;
    // Browsers pick the renderer from the extension, so it must be .html.
    let html = dir.path().join("deck.html");
    super::html::export_html(slides, meta, theme, title, &html, None)?;
    print(&browser, &html, pdf_path)
}

/// Prints `html` to `pdf_path`, with the browser's files kept next to `html`.
fn print(browser: &Path, html: &Path, pdf_path: &Path) -> Result<()> {
    let printed = html.with_extension("pdf");
    let url = url::Url::from_file_path(html)
        .ok()
        .with_context(|| format!("not an absolute path: {}", html.display()))?;
    // `output()` drains stderr while waiting; `status()` with a piped stderr
    // deadlocks once the browser fills the pipe buffer.
    let output = Command::new(browser)
        .args(["--headless", "--disable-gpu", "--no-first-run"])
        // The second is what older versions call the first.
        .args(["--no-pdf-header-footer", "--print-to-pdf-no-header"])
        // Its own profile: with the user's, it can hand the job to the window
        // already open, or wait for that profile's lock.
        .arg(format!(
            "--user-data-dir={}",
            html.with_extension("profile").display()
        ))
        .arg(format!("--print-to-pdf={}", printed.display()))
        .arg(url.as_str())
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run {}", browser.display()))?;
    // The exit status does not tell: browsers report success after failing to
    // write the file, and failure when they hang while quitting after it.
    let pdf = std::fs::read(&printed).unwrap_or_default();
    if !pdf.trim_ascii_end().ends_with(b"%%EOF") {
        bail!(
            "{} did not print the PDF ({}): {}",
            browser.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    std::fs::write(pdf_path, pdf).with_context(|| format!("cannot write {}", pdf_path.display()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_that_prints_nothing_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("out.pdf");
        // Left by an earlier export; it must not pass for this one's.
        std::fs::write(&pdf, "old").unwrap();
        let html = dir.path().join("deck.html");
        let error = print(Path::new("/usr/bin/true"), &html, &pdf).unwrap_err();
        assert!(error.to_string().contains("did not print"), "{error:#}");
        assert_eq!(std::fs::read(&pdf).unwrap(), b"old");
    }
}
