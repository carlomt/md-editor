//! Formatting commands, expressed as plain edits on UTF-16 text.

use std::ops::Range;

use crate::markdown::Span;

/// Replace `range` with `text`, then select `selection`.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: Vec<u16>,
    pub selection: Range<usize>,
}

/// Adds an inline marker around the selection, or removes it if it is there.
///
/// Elements that contain more than the selection are handled by [`unwrap`].
pub fn toggle_inline(text: &[u16], sel: Range<usize>, open: &str, close: &str) -> Edit {
    let open: Vec<u16> = open.encode_utf16().collect();
    let close: Vec<u16> = close.encode_utf16().collect();
    let (before, after) = (&text[..sel.start], &text[sel.end..]);
    let mut wrapped = before.ends_with(&open) && after.starts_with(&close);
    let unit = open[0];
    if wrapped && open.iter().all(|&u| u == unit) {
        // `***x***` is both bold and italic: an odd count has a single marker,
        // two or more have a double one.
        let left = before.iter().rev().take_while(|&&u| u == unit).count();
        let right = after.iter().take_while(|&&u| u == unit).count();
        wrapped = open.len() > 1 || left.min(right) % 2 == 1;
    }
    if wrapped {
        let start = sel.start - open.len();
        return Edit {
            range: start..sel.end + close.len(),
            text: text[sel.clone()].to_vec(),
            selection: start..start + sel.len(),
        };
    }
    Edit {
        text: [&open, &text[sel.clone()], &close].concat(),
        selection: sel.start + open.len()..sel.end + open.len(),
        range: sel,
    }
}

/// Removes the markers at the ends of an element, keeping the selection.
pub fn unwrap(text: &[u16], sel: Range<usize>, element: &Span) -> Edit {
    let (range, open, inner) = (&element.range, element.open, element.inner());
    let shift = |at: usize| at.clamp(inner.start, inner.end) - open;
    Edit {
        range: range.clone(),
        selection: shift(sel.start)..shift(sel.end),
        text: text[inner.clone()].to_vec(),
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

/// Line prefixes that the toolbar can add and remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Bullet,
    Number,
    Task,
    Quote,
}

/// A line split into indentation (with quote marks), list marker and content.
struct Line<'a> {
    indent: &'a str,
    marker: Option<(Block, &'a str)>,
    content: &'a str,
}

impl<'a> Line<'a> {
    fn new(line: &'a str) -> Self {
        let rest = line.trim_start_matches([' ', '\t', '>']);
        let indent = &line[..line.len() - rest.len()];
        let marker = list_marker(rest);
        let content = &rest[marker.map_or(0, |(_, m)| m.len())..];
        Line {
            indent,
            marker,
            content,
        }
    }
}

fn list_marker(line: &str) -> Option<(Block, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let (kind, mark) = if digits > 0 && line[digits..].starts_with(['.', ')']) {
        (Block::Number, digits + 1)
    } else if line.starts_with(['-', '*', '+']) {
        (Block::Bullet, 1)
    } else {
        return None;
    };
    let after = &line[mark..];
    let blanks = after.len() - after.trim_start_matches(' ').len();
    if blanks == 0 {
        return None;
    }
    let end = mark + blanks;
    let boxed = ["[ ] ", "[x] ", "[X] "]
        .iter()
        .any(|b| line[end..].starts_with(b));
    if kind == Block::Bullet && boxed {
        return Some((Block::Task, &line[..end + 4]));
    }
    Some((kind, &line[..end]))
}

/// Turns the selected lines into a list or a quote, or back into plain text.
pub fn toggle_block(text: &[u16], sel: Range<usize>, block: Block) -> Edit {
    let newline = u16::from(b'\n');
    let start = text[..sel.start]
        .iter()
        .rposition(|&u| u == newline)
        .map_or(0, |i| i + 1);
    // A selection that ends at the start of a line does not include that line.
    let last = if sel.end > sel.start && text[sel.end - 1] == newline {
        sel.end - 1
    } else {
        sel.end
    };
    let end = text[last..]
        .iter()
        .position(|&u| u == newline)
        .map_or(text.len(), |i| last + i);
    let old = String::from_utf16_lossy(&text[start..end]);
    let lines: Vec<&str> = old.split('\n').collect();
    let single = lines.len() == 1;
    let counts = |line: &str| single || !line.trim().is_empty();
    let has = |line: &str| match block {
        Block::Quote => line.trim_start().starts_with('>'),
        _ => Line::new(line)
            .marker
            .is_some_and(|(kind, _)| kind == block),
    };
    let remove = lines.iter().filter(|l| counts(l)).all(|l| has(l));

    let mut number = 0;
    let new: Vec<String> = lines
        .iter()
        .map(|&line| {
            if block == Block::Quote {
                return if remove {
                    let rest = line.trim_start();
                    let rest = rest.strip_prefix('>').unwrap_or(rest);
                    rest.strip_prefix(' ').unwrap_or(rest).to_string()
                } else if line.trim().is_empty() && !single {
                    // Keeps the paragraphs in a single quote.
                    format!(">{line}")
                } else {
                    format!("> {line}")
                };
            }
            if !counts(line) {
                return line.to_string();
            }
            let Line {
                indent, content, ..
            } = Line::new(line);
            number += 1;
            let marker = match block {
                _ if remove => String::new(),
                Block::Number => format!("{number}. "),
                Block::Task => "- [ ] ".to_string(),
                Block::Bullet | Block::Quote => "- ".to_string(),
            };
            format!("{indent}{marker}{content}")
        })
        .collect();
    let new: Vec<u16> = new.join("\n").encode_utf16().collect();
    let selection = if sel.is_empty() {
        // Stay at the same distance from the end of the line.
        let caret = start + new.len().saturating_sub(end - sel.end);
        caret..caret
    } else {
        start..start + new.len()
    };
    Edit {
        range: start..end,
        text: new,
        selection,
    }
}

/// What Return does at the end of a list item: starts the next one, or ends the
/// list if the item is empty. `None` means a normal line break.
pub fn continue_list(text: &[u16], sel: Range<usize>) -> Option<Edit> {
    let newline = u16::from(b'\n');
    let start = text[..sel.start]
        .iter()
        .rposition(|&u| u == newline)
        .map_or(0, |i| i + 1);
    let head = String::from_utf16_lossy(&text[start..sel.start]);
    let line = Line::new(&head);
    let ends = text.get(sel.end).is_none_or(|&u| u == newline);
    if line.marker.is_none() && line.indent.contains('>') {
        return Some(continue_quote(sel, start, &line, ends));
    }
    let (kind, marker) = line.marker?;
    if line.content.is_empty() && ends {
        let indent = line.indent.encode_utf16().count();
        let caret = start + indent;
        return Some(Edit {
            range: caret..sel.end,
            text: Vec::new(),
            selection: caret..caret,
        });
    }
    let next = match kind {
        Block::Number => {
            let digits = marker.bytes().take_while(u8::is_ascii_digit).count();
            let n: u64 = marker[..digits].parse().ok()?;
            format!("{}{}", n.saturating_add(1), &marker[digits..])
        }
        Block::Task => marker.replace(['x', 'X'], " "),
        _ => marker.to_string(),
    };
    let new: Vec<u16> = format!("\n{}{next}", line.indent).encode_utf16().collect();
    let caret = sel.start + new.len();
    Some(Edit {
        range: sel,
        text: new,
        selection: caret..caret,
    })
}

fn continue_quote(sel: Range<usize>, start: usize, line: &Line, ends: bool) -> Edit {
    if line.content.is_empty() && ends {
        let level = line.indent.rfind('>').unwrap_or(0);
        let caret = start + level;
        return Edit {
            range: caret..sel.end,
            text: Vec::new(),
            selection: caret..caret,
        };
    }
    let new: Vec<u16> = format!("\n{}", line.indent).encode_utf16().collect();
    let caret = sel.start + new.len();
    Edit {
        range: sel,
        text: new,
        selection: caret..caret,
    }
}

/// Nests a list item under the previous one, or moves it back out.
pub fn indent_item(text: &[u16], sel: Range<usize>, deeper: bool) -> Option<Edit> {
    let newline = u16::from(b'\n');
    let start = text[..sel.start]
        .iter()
        .rposition(|&u| u == newline)
        .map_or(0, |i| i + 1);
    let end = text[start..]
        .iter()
        .position(|&u| u == newline)
        .map_or(text.len(), |i| start + i);
    let whole = String::from_utf16_lossy(&text[start..end]);
    let line = Line::new(&whole);
    let (kind, marker) = line.marker?;
    let width = match kind {
        Block::Number => marker.len(),
        _ => 2,
    };
    // Spaces after the last quote mark.
    let quote = line.indent.rfind('>').map_or(0, |i| i + 1);
    let blanks = line.indent.len() - quote;
    let at = start + line.indent.len();
    let (range, new) = if deeper {
        (at..at, " ".repeat(width))
    } else {
        (at - width.min(blanks)..at, String::new())
    };
    let shift = |i: usize| (i + new.len()).saturating_sub(range.len()).max(start);
    Some(Edit {
        selection: shift(sel.start)..shift(sel.end),
        text: new.encode_utf16().collect(),
        range,
    })
}

/// Range of a line, counted from 1, without its line break.
pub fn line_range(text: &[u16], number: usize) -> Option<Range<usize>> {
    let mut start = 0;
    text.split(|&u| u == u16::from(b'\n'))
        .enumerate()
        .find_map(|(i, line)| {
            let range = start..start + line.len();
            start = range.end + 1;
            (i + 1 == number).then_some(range)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{Document, Kind};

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
        let bold = |s: &str| run(s, |t, r| toggle_inline(t, r, "**", "**"));
        let italic = |s: &str| run(s, |t, r| toggle_inline(t, r, "*", "*"));
        assert_eq!(bold("a |b| c"), "a **|b|** c");
        assert_eq!(bold("a **|b|** c"), "a |b| c");
        assert_eq!(bold("*|b|*"), "***|b|***");
        assert_eq!(italic("**|b|**"), "***|b|***");
        assert_eq!(italic("***|b|***"), "**|b|**");
        assert_eq!(bold("|"), "**||**");
        assert_eq!(bold("**||**"), "||");
    }

    #[test]
    fn tags_toggle() {
        let u = |s: &str| run(s, |t, r| toggle_inline(t, r, "<u>", "</u>"));
        assert_eq!(u("a |b|"), "a <u>|b|</u>");
        assert_eq!(u("a <u>|b|</u>"), "a |b|");
    }

    #[test]
    fn unwraps_around_the_selection() {
        let f = |s: &str| {
            run(s, |t, r| {
                let doc = Document::parse(&String::from_utf16(t).unwrap());
                unwrap(t, r.clone(), doc.enclosing(Kind::Bold, &r).unwrap())
            })
        };
        assert_eq!(f("a **b|c** d"), "a b||c d");
        assert_eq!(f("a |**bc**| d"), "a |bc| d");
        assert_eq!(f("a *|*bc** d"), "a ||bc d");
    }

    #[test]
    fn lists_toggle() {
        let f = |s: &str, b| run(s, move |t, r| toggle_block(t, r, b));
        assert_eq!(f("a|b", Block::Bullet), "- a||b");
        assert_eq!(f("- a|b", Block::Bullet), "a||b");
        assert_eq!(f("|", Block::Bullet), "- ||");
        assert_eq!(f("-| a", Block::Bullet), "|| a".replace(' ', ""));
        assert_eq!(f("|a\n\n  b|", Block::Number), "|1. a\n\n  2. b|");
        assert_eq!(f("|a\n|b", Block::Bullet), "|- a|\nb");
        assert_eq!(f("|- a\n2. b|", Block::Task), "|- [ ] a\n- [ ] b|");
        assert_eq!(f("- [x] a|", Block::Bullet), "- a||");
        assert_eq!(f("> a|", Block::Bullet), "> - a||");
        assert_eq!(f("*a*|", Block::Bullet), "- *a*||");
    }

    #[test]
    fn quotes_toggle() {
        let f = |s: &str| run(s, |t, r| toggle_block(t, r, Block::Quote));
        assert_eq!(f("|a\n\nb|"), "|> a\n>\n> b|");
        assert_eq!(f("|> a\n>\n> b|"), "|a\n\nb|");
        assert_eq!(f("> > a|"), "> a||");
    }

    #[test]
    fn return_continues_lists() {
        let f = |s: &str| {
            let at = s.find('|').unwrap();
            let text: Vec<u16> = s.replace('|', "").encode_utf16().collect();
            continue_list(&text, at..at)?;
            Some(run(s, |t, r| continue_list(t, r).unwrap()))
        };
        assert_eq!(f("- a|").unwrap(), "- a\n- ||");
        assert_eq!(f("  9. a|b").unwrap(), "  9. a\n  10. ||b");
        assert_eq!(f("- [x] a|").unwrap(), "- [x] a\n- [ ] ||");
        assert_eq!(f("> - a|").unwrap(), "> - a\n> - ||");
        assert_eq!(f("- a\n- |").unwrap(), "- a\n||");
        assert_eq!(f("> a|b").unwrap(), "> a\n> ||b");
        assert_eq!(f("> a\n> |").unwrap(), "> a\n||");
        assert_eq!(f("a|"), None);
        assert_eq!(f("|- a"), None);
        assert_eq!(f("**a**|"), None);
    }

    #[test]
    fn list_items_move_in_and_out() {
        let f = |s: &str, deeper| run(s, move |t, r| indent_item(t, r, deeper).unwrap());
        assert_eq!(f("- a\n- b|", true), "- a\n  - b||");
        assert_eq!(f("  - b|", false), "- b||");
        assert_eq!(f("- b|", false), "- b||");
        assert_eq!(f("1. b|", true), "   1. b||");
        assert_eq!(indent_item(&[97], 0..0, true), None);
    }

    #[test]
    fn finds_lines() {
        let text: Vec<u16> = "ab\n\nc".encode_utf16().collect();
        assert_eq!(line_range(&text, 1), Some(0..2));
        assert_eq!(line_range(&text, 2), Some(3..3));
        assert_eq!(line_range(&text, 3), Some(4..5));
        assert_eq!(line_range(&text, 4), None);
        assert_eq!(line_range(&text, 0), None);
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
