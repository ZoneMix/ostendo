//! In-memory styled text: frames are built as `Vec<StyledLine>` and written to
//! the terminal in one pass.

use crossterm::style::Color;
use unicode_width::UnicodeWidthStr;

/// A run of text with uniform styling. `None` colors inherit the row's defaults.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyledSpan {
    pub text: String,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    pub strikethrough: bool,
    pub underline: bool,
    /// OSC 66 scale factor (Kitty); 0 or 1 means normal size. Each character
    /// then occupies `text_scale` columns and rows.
    pub text_scale: u8,
    /// Whether per-span loop animations (spin) may alter this span.
    pub animatable: bool,
    /// Hyperlink target, sent to the terminal as OSC 8 so the text is clickable.
    pub link: Option<std::sync::Arc<str>>,
}

impl StyledSpan {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ..Self::default()
        }
    }

    pub fn with_fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self
    }

    pub fn with_bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub fn strikethrough(mut self) -> Self {
        self.strikethrough = true;
        self
    }

    /// Display width in columns, accounting for wide characters and OSC 66 scaling.
    pub fn width(&self) -> usize {
        self.text.width() * usize::from(self.text_scale.max(1))
    }
}

/// What a line holds, so loop animations can target it (`sparkle(figlet)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineContentType {
    #[default]
    Text,
    FigletTitle,
    AsciiImage,
    Diagram,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyledLine {
    pub spans: Vec<StyledSpan>,
    pub content_type: LineContentType,
}

impl StyledLine {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn plain(text: &str) -> Self {
        Self {
            spans: vec![StyledSpan::new(text)],
            content_type: LineContentType::Text,
        }
    }

    pub fn width(&self) -> usize {
        self.spans.iter().map(StyledSpan::width).sum()
    }

    pub fn push(&mut self, span: StyledSpan) {
        self.spans.push(span);
    }

    pub fn is_blank(&self) -> bool {
        self.spans
            .iter()
            .all(|s| s.bg.is_none() && s.text.chars().all(char::is_whitespace))
    }
}

/// Replaces control characters with spaces. Slide text comes from an untrusted
/// deck, and a raw ESC would let it drive the terminal (OSC 52 clipboard
/// writes, Kitty remote control); a space keeps the one column `width()`
/// counted for it.
pub fn printable(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(char::is_control) {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .into()
    } else {
        s.into()
    }
}

/// Splits `s` after the longest prefix of at most `max_cols` display columns.
/// `force` takes one character even if it is wider, so a wrap at the start of
/// a row cannot stall.
///
/// Prefixes are measured whole: an emoji sequence such as `⚠\u{fe0f}` is wider
/// than the sum of its characters.
pub fn split_at_width(s: &str, max_cols: usize, force: bool) -> (&str, &str) {
    let mut end = 0;
    for (i, ch) in s.char_indices() {
        let next = i + ch.len_utf8();
        if s[..next].width() > max_cols && !(force && i == 0) {
            break;
        }
        end = next;
    }
    s.split_at(end)
}

/// Truncates `s` to at most `max_cols` display columns.
pub fn truncate_to_width(s: &str, max_cols: usize) -> String {
    split_at_width(s, max_cols, false).0.to_string()
}

/// Truncates to `max_cols`, ending with `…` when something was cut.
pub fn ellipsize(s: &str, max_cols: usize) -> String {
    if s.width() <= max_cols {
        return s.to_string();
    }
    if max_cols == 0 {
        return String::new();
    }
    let mut out = truncate_to_width(s, max_cols - 1);
    out.push('…');
    out
}

/// Word-wraps `text` to `width` display columns. Words longer than a line are
/// split so no line exceeds `width`.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0;
    for word in text.split_whitespace() {
        let mut word = word;
        loop {
            let word_w = word.width();
            let sep = usize::from(current_w > 0);
            if current_w + sep + word_w <= width {
                if sep == 1 {
                    current.push(' ');
                }
                current.push_str(word);
                current_w += sep + word_w;
                break;
            }
            if current_w > 0 {
                lines.push(std::mem::take(&mut current));
                current_w = 0;
                continue;
            }
            // A word wider than the line is hard-split.
            let (head, tail) = split_at_width(word, width, true);
            lines.push(head.to_string());
            word = tail;
            if word.is_empty() {
                break;
            }
        }
    }
    if current_w > 0 || lines.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_text_measures_display_width_and_splits_long_words() {
        let cases: &[(&str, usize, &[&str])] = &[
            ("hello world foo", 11, &["hello world", "foo"]),
            ("", 10, &[""]),
            ("日本語 テキスト", 6, &["日本語", "テキス", "ト"]),
            ("abcdefghij", 4, &["abcd", "efgh", "ij"]),
            ("界", 1, &["界"]),
        ];
        for (text, width, expected) in cases {
            assert_eq!(wrap_text(text, *width), *expected, "{text:?} @ {width}");
        }
    }

    #[test]
    fn truncation_respects_wide_characters() {
        assert_eq!(truncate_to_width("a→b", 2), "a→");
        assert_eq!(truncate_to_width("日本", 3), "日");
        assert_eq!(truncate_to_width("⚠\u{fe0f}⚠\u{fe0f}", 3), "⚠\u{fe0f}⚠");
        assert_eq!(ellipsize("presentation", 6), "prese…");
        assert_eq!(ellipsize("short", 6), "short");
    }
}
