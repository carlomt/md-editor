//! Turns Markdown source into styled runs.
//!
//! The text shown in the editor is always the unmodified source, so nothing is
//! ever lost in a conversion. The formatted view only changes how it is drawn:
//! syntax markers such as `**` are collapsed, unless the caret touches them.
//!
//! This module knows nothing about AppKit. Offsets are bytes while parsing and
//! UTF-16 code units (what AppKit uses) in everything that is public.

use std::ops::Range;
use std::rc::Rc;

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

/// Syntax extensions shared by the editor and the exporters.
pub fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

/// Character-level flags.
pub mod flag {
    pub const BOLD: u16 = 1;
    pub const ITALIC: u16 = 1 << 1;
    pub const STRIKE: u16 = 1 << 2;
    /// Monospaced text: code, tables, HTML.
    pub const MONO: u16 = 1 << 3;
    /// Inline code background.
    pub const CODE: u16 = 1 << 4;
    /// Syntax that is visible but should recede.
    pub const DIM: u16 = 1 << 5;
    /// Takes no space at all.
    pub const COLLAPSED: u16 = 1 << 6;
    /// Keeps its space but is not drawn, because a decoration replaces it.
    pub const INVISIBLE: u16 = 1 << 7;
    /// `<u>` tags, since Markdown itself has no underline.
    pub const UNDERLINE: u16 = 1 << 8;
}

/// What a list line starts with; used to align the text that follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListMarker {
    /// Continuation line, or not a list.
    #[default]
    None,
    Bullet,
    /// Ordered item, with the length of `12. ` in characters.
    Number(u8),
    Task,
}

/// Paragraph-level style, constant over a whole line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paragraph {
    pub heading: u8,
    pub quote: u8,
    pub list: u8,
    pub marker: ListMarker,
    pub code: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub flags: u16,
    pub paragraph: Paragraph,
    pub link: Option<Rc<str>>,
}

impl Style {
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}

/// A stretch of consecutive UTF-16 units sharing one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub len: usize,
    pub style: Style,
}

/// Something drawn behind the text or in place of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoration {
    Bullet,
    Checkbox(bool),
    Rule,
    CodeBlock,
    Quote,
}

#[derive(Clone, Copy, Default)]
struct Cell {
    flags: u16,
    paragraph: Paragraph,
    /// Index into `Document::links`, plus one.
    link: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Hide {
    /// Remove the marker from the layout.
    Collapse,
    /// Keep the space, a decoration is drawn there.
    Blank,
}

struct Marker {
    range: Range<usize>,
    /// The marker is shown while the caret is in here (ends included).
    scope: Range<usize>,
    hide: Hide,
}

struct Placed {
    range: Range<usize>,
    kind: Decoration,
}

/// An inline element and the length of its opening and closing markers.
struct Span {
    range: Range<usize>,
    flag: u16,
    open: usize,
    close: usize,
}

/// An inline element around the selection, in UTF-16 offsets.
#[derive(Debug, PartialEq, Eq)]
pub struct Enclosing {
    pub range: Range<usize>,
    pub open: usize,
    pub close: usize,
}

/// Parsed text, ready to produce runs for any caret position.
#[derive(Default)]
pub struct Document {
    cells: Vec<Cell>,
    markers: Vec<Marker>,
    spans: Vec<Span>,
    decorations: Vec<Placed>,
    links: Vec<Rc<str>>,
    headings: Vec<(String, usize)>,
    /// Byte offset -> UTF-16 offset.
    utf16: Vec<u32>,
    ends_with_newline: bool,
}

struct OpenLink {
    range: Range<usize>,
    inner: Option<Range<usize>>,
}

struct OpenHeading {
    start: usize,
    text: String,
}

impl Document {
    pub fn parse(text: &str) -> Self {
        let mut doc = Document {
            cells: vec![Cell::default(); text.len()],
            utf16: utf16_offsets(text),
            ends_with_newline: text.ends_with('\n'),
            ..Default::default()
        };
        doc.walk(text);
        doc.finish_lines(text);
        doc
    }

    fn walk(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut quote = 0u8;
        let mut lists = 0u8;
        let mut item_starts: Vec<usize> = Vec::new();
        let mut links: Vec<OpenLink> = Vec::new();
        let mut heading: Option<OpenHeading> = None;
        let mut slugs = Slugs::default();
        let mut underlines: Vec<Range<usize>> = Vec::new();

        for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
            // Remember where the visible part of an open link begins and ends.
            if !matches!(event, Event::End(_))
                && let Some(link) = links.last_mut()
            {
                let inner = link.inner.get_or_insert(range.clone());
                inner.start = inner.start.min(range.start);
                inner.end = inner.end.max(range.end);
            }
            if let (Some(h), Event::Text(t) | Event::Code(t)) = (&mut heading, &event) {
                h.text.push_str(t);
            }

            match event {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        self.each_line(text, &range, |cell| cell.paragraph.heading = level as u8);
                        self.heading_markers(bytes, &range);
                        heading = Some(OpenHeading {
                            start: range.start,
                            text: String::new(),
                        });
                    }
                    Tag::Strong => {
                        self.wrap(&range, flag::BOLD, 2, 2);
                    }
                    Tag::Emphasis => {
                        self.wrap(&range, flag::ITALIC, 1, 1);
                    }
                    Tag::Strikethrough => {
                        let tildes = count(&bytes[range.clone()], b'~').min(2);
                        self.wrap(&range, flag::STRIKE, tildes, tildes);
                    }
                    Tag::Link {
                        dest_url,
                        link_type,
                        ..
                    } => {
                        let url = if link_type == LinkType::Email {
                            format!("mailto:{dest_url}")
                        } else {
                            dest_url.to_string()
                        };
                        self.link(&range, url);
                        links.push(OpenLink { range, inner: None });
                    }
                    Tag::Image { dest_url, .. } => {
                        self.link(&range, dest_url.to_string());
                        self.flag(&range, flag::ITALIC);
                        links.push(OpenLink { range, inner: None });
                    }
                    Tag::CodeBlock(kind) => {
                        self.flag(&range, flag::MONO);
                        self.each_line(text, &range, |cell| cell.paragraph.code = true);
                        if matches!(kind, CodeBlockKind::Fenced(_)) {
                            self.fence_markers(bytes, &range);
                        }
                        self.decorate(range, Decoration::CodeBlock);
                    }
                    Tag::BlockQuote(_) => {
                        if quote == 0 {
                            self.quote_markers(bytes, &range);
                            self.decorate(range.clone(), Decoration::Quote);
                        }
                        quote = quote.saturating_add(1);
                        self.each_line(text, &range, |cell| cell.paragraph.quote = quote);
                    }
                    Tag::List(_) => lists = lists.saturating_add(1),
                    Tag::Item => {
                        item_starts.push(range.start);
                        self.each_line(text, &range, |cell| {
                            cell.paragraph.list = lists;
                            cell.paragraph.marker = ListMarker::None;
                        });
                        self.item_marker(text, range.start);
                    }
                    Tag::Table(_) => {
                        self.flag(&range, flag::MONO);
                        self.table_markers(bytes, &range);
                    }
                    Tag::TableHead => self.flag(&range, flag::BOLD),
                    Tag::HtmlBlock | Tag::MetadataBlock(_) => {
                        self.flag(&range, flag::MONO | flag::DIM);
                    }
                    _ => {}
                },
                Event::End(TagEnd::Paragraph | TagEnd::TableCell) => underlines.clear(),
                Event::End(tag) => match tag {
                    TagEnd::BlockQuote(_) => quote -= 1,
                    TagEnd::List(_) => lists -= 1,
                    TagEnd::Item => {
                        item_starts.pop();
                    }
                    TagEnd::Heading(_) => {
                        underlines.clear();
                        if let Some(h) = heading.take() {
                            let at = self.utf16[h.start] as usize;
                            self.headings.push((slugs.unique(&h.text), at));
                        }
                    }
                    TagEnd::Link | TagEnd::Image => {
                        if let Some(link) = links.pop()
                            && let Some(inner) = link.inner
                        {
                            let scope = link.range;
                            self.hide(scope.start..inner.start, scope.clone());
                            self.hide(inner.end..scope.end, scope.clone());
                        }
                    }
                    _ => {}
                },
                Event::Code(_) => {
                    let ticks = count(&bytes[range.clone()], b'`');
                    self.wrap(&range, flag::MONO | flag::CODE, ticks, ticks);
                }
                Event::InlineHtml(tag) => {
                    self.flag(&range, flag::MONO | flag::DIM);
                    if tag.eq_ignore_ascii_case("<u>") {
                        underlines.push(range);
                    } else if tag.eq_ignore_ascii_case("</u>")
                        && let Some(open) = underlines.pop()
                    {
                        let whole = open.start..range.end;
                        self.wrap(&whole, flag::UNDERLINE, open.len(), range.len());
                    }
                }
                Event::Rule => {
                    let line = range.start..line_end(bytes, range.start);
                    self.markers.push(Marker {
                        range: line.clone(),
                        scope: line.clone(),
                        hide: Hide::Blank,
                    });
                    self.decorate(line, Decoration::Rule);
                }
                Event::TaskListMarker(done) => {
                    if let Some(&start) = item_starts.last() {
                        // The checkbox takes the place of the bullet.
                        self.decorations
                            .retain(|d| d.kind != Decoration::Bullet || d.range.start != start);
                        self.markers.retain(|m| m.range != (start..start + 1));
                        self.hide_always(start..range.start, Hide::Collapse);
                        let line = line_start(bytes, start)..line_end(bytes, start);
                        for cell in &mut self.cells[line] {
                            cell.paragraph.marker = ListMarker::Task;
                        }
                    }
                    self.hide_always(range.clone(), Hide::Blank);
                    self.decorate(range, Decoration::Checkbox(done));
                }
                _ => {}
            }
        }
    }

    /// Applies `f` to every cell of every line touched by `range`, so that the
    /// paragraph style also covers indentation and the line break.
    fn each_line(&mut self, text: &str, range: &Range<usize>, f: impl Fn(&mut Cell)) {
        let bytes = text.as_bytes();
        let end = trim_newline(bytes, range);
        let last = (line_end(bytes, end) + 1).min(bytes.len());
        self.cells[line_start(bytes, range.start)..last]
            .iter_mut()
            .for_each(f);
    }

    fn flag(&mut self, range: &Range<usize>, flags: u16) {
        for cell in &mut self.cells[range.clone()] {
            cell.flags |= flags;
        }
    }

    fn link(&mut self, range: &Range<usize>, url: String) {
        self.links.push(url.into());
        let id = self.links.len() as u32;
        for cell in &mut self.cells[range.clone()] {
            cell.link = id;
        }
    }

    fn decorate(&mut self, range: Range<usize>, kind: Decoration) {
        self.decorations.push(Placed { range, kind });
    }

    fn hide(&mut self, range: Range<usize>, scope: Range<usize>) {
        if !range.is_empty() {
            self.markers.push(Marker {
                range,
                scope,
                hide: Hide::Collapse,
            });
        }
    }

    fn hide_always(&mut self, range: Range<usize>, hide: Hide) {
        #[allow(clippy::reversed_empty_ranges)]
        let never = 1..0;
        self.markers.push(Marker {
            range,
            scope: never,
            hide,
        });
    }

    /// Styles an inline element and hides the markers at its ends.
    fn wrap(&mut self, range: &Range<usize>, flag: u16, open: usize, close: usize) {
        self.flag(range, flag);
        if range.len() >= open + close {
            self.hide(range.start..range.start + open, range.clone());
            self.hide(range.end - close..range.end, range.clone());
            self.spans.push(Span {
                range: range.clone(),
                flag,
                open,
                close,
            });
        }
    }

    fn heading_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let end = trim_newline(bytes, range);
        let scope = range.start..end;
        let hashes = count(&bytes[scope.clone()], b'#');
        if hashes > 0 {
            let blanks = bytes[range.start + hashes..end]
                .iter()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            self.hide(range.start..range.start + hashes + blanks, scope);
        } else {
            // Setext heading: the last line is the underline.
            let underline = line_start(bytes, end);
            if underline > range.start {
                self.hide(underline..end, scope);
            }
        }
    }

    fn fence_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let end = trim_newline(bytes, range);
        let scope = range.start..end;
        let fence = bytes[range.start];
        let first = (line_end(bytes, range.start) + 1).min(bytes.len());
        self.hide(range.start..first, scope.clone());
        let last = line_start(bytes, end);
        if last >= first {
            let line = &bytes[last..end];
            let body = line
                .iter()
                .position(|b| !matches!(b, b' ' | b'\t' | b'>'))
                .unwrap_or(line.len());
            if line.get(body) == Some(&fence) && count(&line[body..], fence) >= 3 {
                self.hide(last + body..(end + 1).min(bytes.len()), scope);
            }
        }
    }

    fn quote_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let end = trim_newline(bytes, range);
        let mut start = range.start;
        while start < end {
            let stop = line_end(bytes, start);
            let mut mark = start;
            let mut i = start;
            while i < stop && matches!(bytes[i], b' ' | b'\t' | b'>') {
                i += 1;
                if bytes[i - 1] == b'>' {
                    if i < stop && bytes[i] == b' ' {
                        i += 1;
                    }
                    mark = i;
                }
            }
            self.hide(start..mark, start..stop);
            start = stop + 1;
        }
    }

    fn item_marker(&mut self, text: &str, start: usize) {
        let bytes = text.as_bytes();
        let marker = if bytes[start].is_ascii_digit() {
            let digits = bytes[start..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            self.flag(&(start..(start + digits + 1).min(bytes.len())), flag::DIM);
            ListMarker::Number(digits as u8 + 2)
        } else {
            self.hide_always(start..start + 1, Hide::Blank);
            self.decorate(start..start + 1, Decoration::Bullet);
            ListMarker::Bullet
        };
        let line = line_start(bytes, start)..(line_end(bytes, start) + 1).min(bytes.len());
        for cell in &mut self.cells[line] {
            // In `- - x` the outer marker decides the alignment.
            if cell.paragraph.marker == ListMarker::None {
                cell.paragraph.marker = marker;
            }
        }
    }

    fn table_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let second = (line_end(bytes, range.start) + 1).min(range.end);
        let second = second..line_end(bytes, second).min(range.end);
        for i in range.clone() {
            let escaped = i > 0 && bytes[i - 1] == b'\\';
            if second.contains(&i) || (bytes[i] == b'|' && !escaped) {
                self.cells[i].flags |= flag::DIM;
            }
        }
    }

    /// Indentation inside lists comes from the paragraph style, so the spaces
    /// typed in the source are collapsed.
    fn finish_lines(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut start = 0;
        while start < bytes.len() {
            let end = line_end(bytes, start);
            let p = self.cells[start].paragraph;
            if p.list > 0 && !p.code {
                let blanks = bytes[start..end]
                    .iter()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                self.hide(start..start + blanks, start..start + blanks);
            }
            start = end + 1;
        }
    }

    fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16[range.start] as usize..self.utf16[range.end] as usize
    }

    fn shown(&self, marker: &Marker, caret: Option<usize>) -> bool {
        let scope = &marker.scope;
        scope.start <= scope.end
            && caret.is_some_and(|c| {
                self.utf16[scope.start] as usize <= c && c <= self.utf16[scope.end] as usize
            })
    }

    /// Styled runs covering the whole text. `caret` is where the user is
    /// editing, if anywhere; markers around it stay visible.
    pub fn runs(&self, caret: Option<usize>) -> Vec<Run> {
        let mut flags: Vec<u16> = self.cells.iter().map(|c| c.flags).collect();
        for marker in &self.markers {
            let extra = match marker.hide {
                _ if self.shown(marker, caret) => flag::DIM,
                Hide::Collapse => flag::COLLAPSED,
                Hide::Blank => flag::INVISIBLE,
            };
            for f in &mut flags[marker.range.clone()] {
                *f |= extra;
            }
        }

        let mut runs = Vec::new();
        let mut start = 0;
        while start < flags.len() {
            let cell = &self.cells[start];
            let same = |i: usize| {
                flags[i] == flags[start]
                    && self.cells[i].paragraph == cell.paragraph
                    && self.cells[i].link == cell.link
            };
            let mut end = start + 1;
            while end < flags.len() && same(end) {
                end += 1;
            }
            let span = self.to_utf16(&(start..end));
            runs.push(Run {
                len: span.len(),
                style: Style {
                    flags: flags[start],
                    paragraph: cell.paragraph,
                    link: (cell.link > 0).then(|| self.links[cell.link as usize - 1].clone()),
                },
            });
            start = end;
        }
        runs
    }

    /// Decorations to draw, with their UTF-16 range.
    pub fn decorations(&self, caret: Option<usize>) -> Vec<(Range<usize>, Decoration)> {
        self.decorations
            .iter()
            .map(|d| (self.to_utf16(&d.range), d.kind))
            .filter(|(range, kind)| {
                // A rule turns back into `---` while the caret is on it.
                *kind != Decoration::Rule
                    || !caret.is_some_and(|c| range.start <= c && c <= range.end)
            })
            .collect()
    }

    /// The innermost element with style `flag` that contains the selection.
    pub fn enclosing(&self, flag: u16, sel: &Range<usize>) -> Option<Enclosing> {
        self.spans
            .iter()
            .filter(|span| span.flag & flag != 0)
            .map(|span| Enclosing {
                range: self.to_utf16(&span.range),
                open: span.open,
                close: span.close,
            })
            .filter(|e| {
                if sel.is_empty() {
                    e.range.start < sel.start && sel.end < e.range.end
                } else {
                    e.range.start <= sel.start && sel.end <= e.range.end
                }
            })
            .min_by_key(|e| e.range.len())
    }

    /// Paragraph style of the line that contains a UTF-16 position.
    pub fn paragraph_at(&self, at: usize) -> Paragraph {
        let mut i = self.utf16.partition_point(|&u| (u as usize) < at);
        if i >= self.cells.len() && !self.ends_with_newline {
            i = self.cells.len().saturating_sub(1);
        }
        self.cells.get(i).map(|c| c.paragraph).unwrap_or_default()
    }

    /// Position of the heading that `#anchor` refers to.
    pub fn heading(&self, anchor: &str) -> Option<usize> {
        self.headings
            .iter()
            .find(|(slug, _)| slug == anchor)
            .map(|(_, at)| *at)
    }
}

/// Generates GitHub-style heading anchors.
#[derive(Default)]
pub struct Slugs(std::collections::HashMap<String, usize>);

impl Slugs {
    pub fn unique(&mut self, title: &str) -> String {
        let slug: String = title
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                _ => None,
            })
            .collect();
        let seen = self.0.entry(slug.clone()).or_insert(0);
        *seen += 1;
        match *seen {
            1 => slug,
            n => format!("{slug}-{}", n - 1),
        }
    }
}

/// The smallest range (in the new text) whose attributes may need updating.
///
/// Characters outside of it kept both their content and their style, so their
/// layout can be left alone; this is what keeps typing fast.
pub fn dirty_range(
    old_text: &[u16],
    old_runs: &[Run],
    new_text: &[u16],
    new_runs: &[Run],
) -> Range<usize> {
    let len = new_text.len();
    let common = old_text.len().min(len);
    let text_head = (0..common)
        .take_while(|&i| old_text[i] == new_text[i])
        .count();
    let text_tail = (0..common - text_head)
        .take_while(|&i| old_text[old_text.len() - 1 - i] == new_text[len - 1 - i])
        .count();
    let head = text_head.min(common_style(old_runs.iter(), new_runs.iter()));
    let tail = text_tail.min(common_style(old_runs.iter().rev(), new_runs.iter().rev()));
    head..(len - tail).max(head)
}

/// Number of units, from the start, on which two run lists agree.
fn common_style<'a>(
    mut a: impl Iterator<Item = &'a Run>,
    mut b: impl Iterator<Item = &'a Run>,
) -> usize {
    let mut same = 0;
    loop {
        let (Some(x), Some(y)) = (a.next(), b.next()) else {
            return same;
        };
        if x.style != y.style {
            return same;
        }
        same += x.len.min(y.len);
        if x.len != y.len {
            return same;
        }
    }
}

fn utf16_offsets(text: &str) -> Vec<u32> {
    let mut map = Vec::with_capacity(text.len() + 1);
    let mut at = 0;
    for c in text.chars() {
        map.extend(std::iter::repeat_n(at, c.len_utf8()));
        at += c.len_utf16() as u32;
    }
    map.push(at);
    map
}

fn count(bytes: &[u8], b: u8) -> usize {
    bytes.iter().take_while(|&&x| x == b).count()
}

fn line_start(bytes: &[u8], at: usize) -> usize {
    bytes[..at]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1)
}

/// Offset of the `\n` that ends the line, or the end of the text.
fn line_end(bytes: &[u8], at: usize) -> usize {
    bytes[at..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| at + i)
}

/// End of `range` without trailing line breaks.
fn trim_newline(bytes: &[u8], range: &Range<usize>) -> usize {
    let mut end = range.end;
    while end > range.start && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text as it appears on screen, without collapsed characters.
    fn visible(text: &str, caret: Option<usize>) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut at = 0;
        let mut out = Vec::new();
        for run in Document::parse(text).runs(caret) {
            if !run.style.has(flag::COLLAPSED) {
                out.extend_from_slice(&units[at..at + run.len]);
            }
            at += run.len;
        }
        assert_eq!(at, units.len(), "runs must cover the whole text");
        String::from_utf16(&out).unwrap()
    }

    fn style_of(text: &str, needle: &str) -> Style {
        let at = text[..text.find(needle).unwrap()].encode_utf16().count();
        let mut pos = 0;
        for run in Document::parse(text).runs(None) {
            pos += run.len;
            if at < pos {
                return run.style;
            }
        }
        panic!("not found");
    }

    #[test]
    fn hides_inline_markers() {
        assert_eq!(
            visible("a **b** *c* ~~d~~ `e` ``f`g``", None),
            "a b c d e f`g"
        );
        assert_eq!(visible("***x***", None), "x");
    }

    #[test]
    fn hides_link_syntax() {
        assert_eq!(
            visible("[a **b**](http://x) <http://y>", None),
            "a b http://y"
        );
        assert_eq!(visible("![alt](x.png)", None), "alt");
        assert_eq!(
            visible("[ref][1]\n\n[1]: http://x\n", None),
            "ref\n\n[1]: http://x\n"
        );
        assert_eq!(
            style_of("[a](http://x)", "a").link.as_deref(),
            Some("http://x")
        );
    }

    #[test]
    fn empty_link_stays_visible() {
        assert_eq!(visible("[](x)", None), "[](x)");
    }

    #[test]
    fn hides_heading_markers() {
        assert_eq!(visible("## Hi\ntext", None), "Hi\ntext");
        assert_eq!(visible("Hi\n===\ntext", None), "Hi\n\ntext");
        assert_eq!(style_of("## Hi", "Hi").paragraph.heading, 2);
        assert_eq!(style_of("## Hi\ntext", "text").paragraph.heading, 0);
    }

    #[test]
    fn hides_fences_and_quotes() {
        assert_eq!(visible("```rust\nlet x;\n```\nend", None), "let x;\nend");
        assert_eq!(visible("> a\n> > b\n", None), "a\nb\n");
        assert_eq!(style_of("> a\n> > b\n", "b").paragraph.quote, 2);
        assert_eq!(visible("```\nunclosed", None), "unclosed");
    }

    #[test]
    fn caret_reveals_only_what_it_touches() {
        let text = "**a** and **b**";
        assert_eq!(visible(text, Some(3)), "**a** and b");
        assert_eq!(visible(text, Some(7)), "a and b");
        assert_eq!(visible("# T\nx", Some(2)), "# T\nx");
        assert_eq!(visible("# T\nx", Some(5)), "T\nx");
    }

    #[test]
    fn lists() {
        let text = "- a\n  - b\n1. c\n- [x] d\n";
        assert_eq!(visible(text, None), "- a\n- b\n1. c\n[x] d\n");
        assert_eq!(style_of(text, "b").paragraph.list, 2);
        assert_eq!(style_of(text, "c").paragraph.marker, ListMarker::Number(3));
        assert_eq!(style_of(text, "d").paragraph.marker, ListMarker::Task);
        let kinds: Vec<_> = Document::parse(text)
            .decorations(None)
            .into_iter()
            .map(|(_, k)| k)
            .collect();
        assert_eq!(
            kinds,
            [
                Decoration::Bullet,
                Decoration::Bullet,
                Decoration::Checkbox(true)
            ]
        );
    }

    #[test]
    fn underline_tags() {
        assert_eq!(visible("a <u>b **c**</u> <b>d</b>", None), "a b c <b>d</b>");
        assert_eq!(visible("<u>a\n\nb</u>", None), "<u>a\n\nb</u>");
        assert!(style_of("x <u>b</u>", "b").has(flag::UNDERLINE));
    }

    #[test]
    fn state_at_the_caret() {
        let doc = Document::parse("è **ab** c\n\n- [ ] x");
        let bold = |sel: Range<usize>| doc.enclosing(flag::BOLD, &sel).map(|e| e.range);
        assert_eq!(bold(5..5), Some(2..8));
        assert_eq!(bold(4..6), Some(2..8));
        assert_eq!(bold(8..8), None);
        assert_eq!(bold(6..10), None);
        assert_eq!(doc.paragraph_at(5).marker, ListMarker::None);
        assert_eq!(doc.paragraph_at(19).marker, ListMarker::Task);
        assert_eq!(Document::parse("# a\n").paragraph_at(3).heading, 1);
        assert_eq!(Document::parse("# a\n").paragraph_at(4).heading, 0);
        assert_eq!(Document::parse("").paragraph_at(0), Paragraph::default());
    }

    #[test]
    fn offsets_are_utf16() {
        let text = "😀è **b**";
        assert_eq!(visible(text, None), "😀è b");
        assert_eq!(style_of(text, "b").flags, flag::BOLD);
    }

    #[test]
    fn rule_is_replaced_until_edited() {
        let doc = Document::parse("a\n\n---\n\nb");
        assert_eq!(doc.decorations(None), [(3..6, Decoration::Rule)]);
        assert!(doc.decorations(Some(4)).is_empty());
    }

    #[test]
    fn heading_anchors() {
        let doc = Document::parse("# È vero, sì!\n\n## A\n\n## A\n");
        assert_eq!(doc.heading("è-vero-sì"), Some(0));
        assert_eq!(doc.heading("a-1"), Some(21));
    }

    #[test]
    fn paragraph_style_is_constant_over_a_line() {
        let text = "> - a **b**\n>   c\n\n1. x\n   ```\n   y\n   ```\n- - z\n";
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut at = 0;
        let mut current = None;
        for run in Document::parse(text).runs(None) {
            for unit in &units[at..at + run.len] {
                let p = *current.get_or_insert(run.style.paragraph);
                assert_eq!(p, run.style.paragraph, "at {at}");
                if *unit == u16::from(b'\n') {
                    current = None;
                }
            }
            at += run.len;
        }
    }

    #[test]
    fn dirty_range_is_minimal_and_sufficient() {
        let diff = |a: &str, b: &str| {
            let (ta, tb): (Vec<u16>, Vec<u16>) =
                (a.encode_utf16().collect(), b.encode_utf16().collect());
            let (ra, rb) = (Document::parse(a).runs(None), Document::parse(b).runs(None));
            dirty_range(&ta, &ra, &tb, &rb)
        };
        assert_eq!(diff("abc", "abc"), 3..3);
        assert_eq!(diff("plain text", "plain Xtext"), 6..7);
        assert_eq!(diff("x **b y", "x **b** y"), 2..7);
        assert_eq!(diff("abc", ""), 0..0);
        assert_eq!(diff("", "abc"), 0..3);
    }

    /// Applying only the dirty range must give the same result as restyling
    /// everything, whatever the edit. Also checks that no input panics.
    #[test]
    fn incremental_equals_full() {
        let sample = "# T\n\n- a\n  - [ ] b **c**\n\n> q `k` [l](u)\n> - z\n\n```r\nx\n```\n\n\
                      |a|b|\n|-|-|\n|1|2|\n\n---\r\n<b>è😀</b>\n\n1) k\n\n***m*** ~~n~~\n===\n";
        let pieces = [
            "*", "\n", "`", "- ", "> ", "#", "```\n", "[", "](", "é", "😀", "\t", "",
        ];
        let mut seed = 7usize;
        let mut rand = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let expand = |runs: &[Run]| -> Vec<Style> {
            runs.iter()
                .flat_map(|r| std::iter::repeat_n(r.style.clone(), r.len))
                .collect()
        };
        let mut text = sample.to_string();
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let mut runs = Document::parse(&text).runs(None);
        for step in 0..4000 {
            if step % 200 == 0 {
                text = sample.to_string();
            }
            let mut a = rand(text.len() + 1);
            while !text.is_char_boundary(a) {
                a -= 1;
            }
            let mut b = (a + rand(4)).min(text.len());
            while !text.is_char_boundary(b) {
                b += 1;
            }
            text.replace_range(a..b, pieces[rand(pieces.len())]);
            let new_units: Vec<u16> = text.encode_utf16().collect();
            let caret = (rand(2) == 0).then(|| rand(new_units.len() + 1));
            let new_runs = Document::parse(&text).runs(caret);
            let dirty = dirty_range(&units, &runs, &new_units, &new_runs);
            let (old, new) = (expand(&runs), expand(&new_runs));
            assert_eq!(new.len(), new_units.len());
            assert_eq!(old[..dirty.start], new[..dirty.start]);
            let tail = new.len() - dirty.end;
            assert_eq!(old[old.len() - tail..], new[dirty.end..]);
            (units, runs) = (new_units, new_runs);
        }
    }
}
