//! Where HTML comments and code spans sit in a line. A comment ends at the first `-->`,
//! as in HTML and on GitHub: a `<!--` inside it does not nest.

/// The index after the code span whose backtick run starts at `at`, or after the run
/// itself when nothing closes it.
pub(super) fn skip_code(line: &str, at: usize) -> usize {
    let run = |from: usize| line[from..].bytes().take_while(|&b| b == b'`').count();
    let len = run(at);
    let mut i = at + len;
    while let Some(next) = line[i..].find('`') {
        let found = run(i + next);
        i += next + found;
        if found == len {
            return i;
        }
    }
    at + len
}

/// Byte ranges of the comments in `line` outside code spans. The last one has no end when
/// the line does not close it.
pub(super) fn comments(line: &str) -> Vec<(usize, Option<usize>)> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(next) = line[i..].find(['`', '<']) {
        let at = i + next;
        if line[at..].starts_with('`') {
            i = skip_code(line, at);
        } else if line[at..].starts_with("<!--") {
            let end = line[at + 4..].find("-->").map(|e| at + 4 + e + 3);
            found.push((at, end));
            let Some(end) = end else { break };
            i = end;
        } else {
            i = at + 1;
        }
    }
    found
}

/// The index of a comment that starts on the first of `lines` and goes on below it. After
/// other text it must close within the paragraph; otherwise the `<!--` is only text.
pub(super) fn opens_comment(lines: &[&str]) -> Option<usize> {
    let (line, below) = lines.split_first()?;
    let &(at, None) = comments(line).last()? else {
        return None;
    };
    let closes = || {
        below
            .iter()
            .take_while(|l| !l.trim().is_empty() && l.trim_end() != "---")
            .find_map(|l| match (l.find("-->"), l.find("<!--")) {
                (None, None) => None,
                (close, open) => Some(close.is_some_and(|c| open.is_none_or(|o| c < o))),
            })
            .unwrap_or(false)
    };
    (line[..at].trim().is_empty() || closes()).then_some(at)
}

/// Whether a comment left open above `body` ends in it. One that passes a `---` and then
/// another `<!--` was never closed: the `-->` further down belongs to a later comment.
pub(super) fn comment_ends_in(body: &[&str]) -> bool {
    let mut crossed = false;
    for line in body {
        let close = line.find("-->");
        if crossed
            && line
                .find("<!--")
                .is_some_and(|open| close.is_none_or(|c| open < c))
        {
            return false;
        }
        if close.is_some() {
            return true;
        }
        crossed |= line.trim_end() == "---";
    }
    false
}
