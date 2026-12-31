//! Formatting commands, expressed as plain edits on UTF-16 text.

use std::ops::Range;

/// Replace `range` with `text`, then select `selection`.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: Vec<u16>,
    pub selection: Range<usize>,
}

/// Adds or removes an inline marker (`**`, `*` or `` ` ``) around the selection.
pub fn toggle_inline(text: &[u16], sel: Range<usize>, marker: &str) -> Edit {
    let marker: Vec<u16> = marker.encode_utf16().collect();
    let (unit, n) = (marker[0], marker.len());
    let before = text[..sel.start]
        .iter()
        .rev()
        .take_while(|&&u| u == unit)
        .count();
    let after = text[sel.end..].iter().take_while(|&&u| u == unit).count();
    let around = before.min(after);
    // `***x***` is both bold and italic: an odd count has a single marker, two
    // or more have a double one.
    let wrapped = if n == 1 { around % 2 == 1 } else { around >= n };
    if wrapped {
        let start = sel.start - n;
        return Edit {
            range: start..sel.end + n,
            text: text[sel.clone()].to_vec(),
            selection: start..start + sel.len(),
        };
    }
    let mut new = marker.clone();
    new.extend_from_slice(&text[sel.clone()]);
    new.extend_from_slice(&marker);
    Edit {
        selection: sel.start + n..sel.end + n,
        range: sel,
        text: new,
    }
}

/// Turns the selection into `[selection](url)`, with `url` selected.
pub fn insert_link(text: &[u16], sel: Range<usize>) -> Edit {
    let mut new: Vec<u16> = "[".encode_utf16().collect();
    new.extend_from_slice(&text[sel.clone()]);
    new.extend("](url)".encode_utf16());
    let url = sel.end + 3;
    Edit {
        range: sel,
        text: new,
        selection: url..url + 3,
    }
}

/// Makes the current line a heading, or body text if `level` is 0.
pub fn set_heading(text: &[u16], sel: Range<usize>, level: usize) -> Edit {
    let is = |c: u8| move |u: &&u16| **u == u16::from(c);
    let newline = u16::from(b'\n');
    let start = text[..sel.start]
        .iter()
        .rposition(|&u| u == newline)
        .map_or(0, |i| i + 1);
    let line = &text[start..];
    let hashes = line.iter().take_while(is(b'#')).count();
    let blanks = line[hashes..].iter().take_while(is(b' ')).count();
    // `#tag` is not a heading, unless nothing follows the hashes.
    let ends = line.get(hashes).is_none_or(|&u| u == newline);
    let old = if (1..=6).contains(&hashes) && (blanks > 0 || ends) {
        hashes + blanks
    } else {
        0
    };
    let mut prefix = "#".repeat(level);
    if level > 0 {
        prefix.push(' ');
    }
    let shift = |at: usize| start + prefix.len() + at.saturating_sub(start + old);
    Edit {
        range: start..start + old,
        selection: shift(sel.start)..shift(sel.end),
        text: prefix.encode_utf16().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a command on text where `|` marks the selection ends.
    fn run(input: &str, f: impl Fn(&[u16], Range<usize>) -> Edit) -> String {
        let a = input.find('|').unwrap();
        let b = input.rfind('|').unwrap();
        let end = if a == b { a } else { b - 1 };
        let mut text: Vec<u16> = input.replace('|', "").encode_utf16().collect();
        let edit = f(&text, a..end);
        text.splice(edit.range, edit.text);
        text.insert(edit.selection.end, u16::from(b'|'));
        text.insert(edit.selection.start, u16::from(b'|'));
        String::from_utf16(&text).unwrap()
    }

    #[test]
    fn inline_markers_toggle() {
        let bold = |s: &str| run(s, |t, r| toggle_inline(t, r, "**"));
        let italic = |s: &str| run(s, |t, r| toggle_inline(t, r, "*"));
        assert_eq!(bold("a |b| c"), "a **|b|** c");
        assert_eq!(bold("a **|b|** c"), "a |b| c");
        assert_eq!(bold("*|b|*"), "***|b|***");
        assert_eq!(italic("**|b|**"), "***|b|***");
        assert_eq!(italic("***|b|***"), "**|b|**");
        assert_eq!(bold("|"), "**||**");
        assert_eq!(bold("**||**"), "||");
    }

    #[test]
    fn links() {
        assert_eq!(run("a |b|", insert_link), "a [b](|url|)");
    }

    #[test]
    fn headings() {
        let h = |s: &str, n| run(s, move |t, r| set_heading(t, r, n));
        assert_eq!(h("x\nab|c", 2), "x\n## ab||c");
        assert_eq!(h("## ab|c", 1), "# ab||c");
        assert_eq!(h("## ab|c", 0), "ab||c");
        assert_eq!(h("#|# abc", 0), "||abc");
        assert_eq!(h("#tag|", 1), "# #tag||");
        assert_eq!(h("|", 1), "# ||");
    }
}
