//! Deck-level structure: the front matter block and `---` slide boundaries.

use super::comments::{comment_ends_in, opens_comment};
use super::parser::FRONT_MATTER_KEYS;
use super::regex_patterns::FRONT_MATTER_KV_RE;

/// A ```` ``` ```` or `~~~` fence marker (3+ characters), indented under a list item or not.
#[derive(Clone, Copy)]
pub(super) struct Fence {
    tilde: bool,
    len: usize,
    indent: usize,
}

/// Bytes of leading spaces and tabs.
fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

impl Fence {
    /// Returns the fence and its trimmed info string.
    pub(super) fn parse(line: &str) -> Option<(Fence, &str)> {
        let indent = indent_of(line);
        let line = &line[indent..];
        let ch = *line
            .as_bytes()
            .first()
            .filter(|&&b| b == b'`' || b == b'~')?;
        let len = line.bytes().take_while(|&b| b == ch).count();
        let info = &line[len..];
        if len < 3 || (ch == b'`' && info.contains('`')) {
            return None;
        }
        Some((
            Fence {
                tilde: ch == b'~',
                len,
                indent,
            },
            info.trim(),
        ))
    }

    /// Whether the block that starts above `body` closes in it. One that passes a `---`
    /// and then a new opener such as ```` ```python ```` was left open: the closer further
    /// down belongs to the later block, and pairing them would merge the slides in between.
    fn closes_in(self, body: &[&str]) -> bool {
        let mut crossed = false;
        for line in body {
            if self.is_closed_by(line) {
                return true;
            }
            if line.trim_end() == "---" {
                crossed = true;
            } else if crossed
                && matches!(Fence::parse(line), Some((f, info)) if f.tilde == self.tilde && !info.is_empty())
            {
                return false;
            }
        }
        false
    }

    /// A marker indented deeper than the opener is part of the code.
    pub(super) fn is_closed_by(self, line: &str) -> bool {
        matches!(Fence::parse(line), Some((close, ""))
            if close.tilde == self.tilde && close.len >= self.len && close.indent <= self.indent)
    }

    /// A line of the block without the indentation the fence itself has.
    pub(super) fn dedent(self, line: &str) -> &str {
        &line[indent_of(line).min(self.indent)..]
    }
}

/// Splits off a leading `---` block made of `key: value` (or indented) lines. Anything else
/// after an opening `---` is a slide, so decks that start with a separator keep slide 1.
/// A block that starts with a known key or sets `title` may also hold `# comments` and lists
/// under a key; without either, a leading `# Heading` is more likely a slide's title.
pub(super) fn split_front_matter<'a>(
    lines: &'a [&'a str],
) -> (Option<&'a [&'a str]>, &'a [&'a str]) {
    let start = lines.iter().take_while(|l| l.trim().is_empty()).count();
    let is_separator = |l: &&str| l.trim_end() == "---";
    if lines.get(start).is_some_and(is_separator) {
        let rest = &lines[start + 1..];
        if let Some(len) = rest.iter().position(is_separator) {
            let block = &rest[..len];
            let mut filled = block.iter().filter(|l| !l.trim().is_empty());
            let first_key = filled.next().and_then(|l| FRONT_MATTER_KV_RE.captures(l));
            let known = first_key.is_some_and(|c| FRONT_MATTER_KEYS.contains(&&c[1]))
                || block.iter().any(|l| l.starts_with("title:"));
            let mut in_list = false;
            let is_meta = |l: &&str| {
                if let Some(caps) = FRONT_MATTER_KV_RE.captures(l) {
                    in_list = caps[2].trim().is_empty();
                    return true;
                }
                l.trim().is_empty()
                    || l.starts_with(char::is_whitespace)
                    || (known && (l.starts_with('#') || (in_list && l.starts_with("- "))))
            };
            if block.iter().all(is_meta) {
                return (Some(block), &rest[len + 1..]);
            }
        }
    }
    (None, lines)
}

/// Splits on `---` lines outside fences and multi-line comments, returning the line
/// range of each slide. An opener with no closer anywhere below is an ordinary line, so
/// one unclosed fence cannot swallow the deck; see also [`Fence::closes_in`]
/// and [`comment_ends_in`].
pub(super) fn split_slides(lines: &[&str]) -> Vec<std::ops::Range<usize>> {
    let last_comment_end = lines.iter().rposition(|l| l.contains("-->"));
    // longest_close[i][tilde]: longest bare fence of that kind at or after line i.
    let mut longest_close = vec![[0usize; 2]; lines.len() + 1];
    for (i, line) in lines.iter().enumerate().rev() {
        longest_close[i] = longest_close[i + 1];
        if let Some((fence, "")) = Fence::parse(line) {
            let slot = &mut longest_close[i][usize::from(fence.tilde)];
            *slot = (*slot).max(fence.len);
        }
    }

    let mut blocks = Vec::new();
    let mut start = 0;
    let mut fence: Option<Fence> = None;
    let mut in_comment = false;
    for (i, line) in lines.iter().enumerate() {
        if let Some(open) = fence {
            if open.is_closed_by(line) {
                fence = None;
            }
        } else if in_comment {
            in_comment = !line.contains("-->");
        } else if line.trim_end() == "---" {
            blocks.push(start..i);
            start = i + 1;
        } else if let Some((open, _)) = Fence::parse(line) {
            if longest_close[i + 1][usize::from(open.tilde)] >= open.len
                && open.closes_in(&lines[i + 1..])
            {
                fence = Some(open);
            }
        } else {
            in_comment = last_comment_end.is_some_and(|end| end > i)
                && opens_comment(&lines[i..]).is_some()
                && comment_ends_in(&lines[i + 1..]);
        }
    }
    blocks.push(start..lines.len());
    blocks
}

/// `source` with slides `first` and `first + 1` (counted as the parser counts
/// them, skipping blank ones) trading places. Everything else, front matter
/// and separators included, is left as written. `None` when there is no such
/// pair.
pub fn swap_adjacent_slides(source: &str, first: usize) -> Option<String> {
    if let Some(source) = source.strip_prefix('\u{feff}') {
        return swap_adjacent_slides(source, first).map(|out| format!("\u{feff}{out}"));
    }
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let raw: Vec<&str> = source.split_inclusive('\n').collect();
    let lines: Vec<&str> = raw
        .iter()
        .map(|l| l.trim_end_matches(['\n', '\r']))
        .collect();
    let (_, body) = split_front_matter(&lines);
    let offset = lines.len() - body.len();
    let slides: Vec<std::ops::Range<usize>> = split_slides(body)
        .into_iter()
        .filter(|r| body[r.clone()].iter().any(|l| !l.trim().is_empty()))
        .map(|r| r.start + offset..r.end + offset)
        .collect();
    let (a, b) = (slides.get(first)?.clone(), slides.get(first + 1)?.clone());
    // Each moved slide must end its own line, wherever it lands.
    let text = |r: &std::ops::Range<usize>| {
        let mut t = raw[r.clone()].concat();
        if !t.ends_with('\n') {
            t.push_str(newline);
        }
        t
    };
    let mut out = raw[..a.start].concat();
    out.push_str(&text(&b));
    out.push_str(&raw[a.end..b.start].concat());
    out.push_str(&text(&a));
    out.push_str(&raw[b.end..].concat());
    if !source.ends_with('\n') && out.ends_with(newline) {
        out.truncate(out.len() - newline.len());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapping_slides_moves_only_their_text() {
        let deck = "---\ntitle: T\n---\n# A\n- a\n\n---\n\n---\n# B\n---  \n# C";
        assert_eq!(
            swap_adjacent_slides(deck, 0).unwrap(),
            "---\ntitle: T\n---\n# B\n---\n\n---\n# A\n- a\n\n---  \n# C"
        );
        assert_eq!(
            swap_adjacent_slides(deck, 1).unwrap(),
            "---\ntitle: T\n---\n# A\n- a\n\n---\n\n---\n# C\n---  \n# B",
            "the last slide keeps the file's missing final newline"
        );
        assert!(swap_adjacent_slides(deck, 2).is_none());
        for (deck, swapped) in [
            ("# A\r\n---\r\n# B\r\n", "# B\r\n---\r\n# A\r\n"),
            ("# A\r\n---\r\n# B", "# B\r\n---\r\n# A"),
            ("\u{feff}# A\n---\n# B\n", "\u{feff}# B\n---\n# A\n"),
        ] {
            assert_eq!(swap_adjacent_slides(deck, 0).unwrap(), swapped);
        }
    }
}
