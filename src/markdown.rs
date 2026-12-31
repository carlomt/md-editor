//! Turns Markdown source into styled runs.
//!
//! The text shown in the editor is always the unmodified source, so nothing is
//! ever lost in a conversion. The formatted view only changes how it is drawn:
//! syntax markers such as `**` are collapsed. [`Zone`] says how the caret has to
//! treat them, and the `wysiwyg` module edits the text around them.
//!
//! This module knows nothing about AppKit. Offsets are bytes while parsing and
//! UTF-16 code units (what AppKit uses) in everything that is public.

use std::ops::Range;
use std::rc::Rc;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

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
    /// The character that stands for a whole image.
    pub const IMAGE: u16 = 1 << 9;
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
    /// Height of the line in points, if not zero: room for a drawn table.
    pub space: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub flags: u16,
    pub paragraph: Paragraph,
    pub link: Option<Rc<str>>,
    pub image: Option<Rc<Image>>,
    /// Width and height to leave for the image, in points.
    pub room: (u32, u32),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub url: String,
    /// Description, shown when the image is not available.
    pub alt: String,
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
    /// Index into `Document::images`, plus one, on the first character only.
    image: u32,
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
    hide: Hide,
    /// Whole-line markers are visible while they are being typed, which is the
    /// only time when the caret is on them.
    whole_line: bool,
}

/// How the caret deals with a UTF-16 unit in the formatted view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Text,
    /// Hidden marker inside a line, such as `**`.
    Inline,
    /// Start of a line that the caret cannot enter, such as `# ` or `- `.
    Prefix,
    /// A line without text of its own, such as a code fence.
    Line,
    /// Source of a table, which is edited cell by cell.
    Table,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Link,
    Underline,
    Strike,
    Bold,
    Italic,
    Code,
}

impl Kind {
    pub fn flags(self) -> u16 {
        match self {
            Kind::Link => 0,
            Kind::Italic => flag::ITALIC,
            Kind::Underline => flag::UNDERLINE,
            Kind::Strike => flag::STRIKE,
            Kind::Bold => flag::BOLD,
            Kind::Code => flag::MONO | flag::CODE,
        }
    }
}

struct Placed {
    range: Range<usize>,
    kind: Decoration,
}

/// A cell of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct TableCell {
    /// Where the content is in the source, in UTF-16 units.
    pub range: Range<usize>,
    /// The row ends before this column, so there is no place for the content.
    pub missing: bool,
    /// The content without Markdown syntax.
    pub pieces: Vec<(String, Style)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// Where the table is in the source, in UTF-16 units.
    pub range: Range<usize>,
    pub columns: Vec<Alignment>,
    /// Lists and quotes around the table.
    pub paragraph: Paragraph,
    /// The first row is the header.
    pub rows: Vec<Vec<TableCell>>,
}

impl Table {
    /// Whether two tables look the same, wherever they are in the text.
    pub fn looks_like(&self, other: &Table) -> bool {
        let same_row = |(a, b): (&Vec<TableCell>, &Vec<TableCell>)| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.pieces == b.pieces)
        };
        self.columns == other.columns
            && self.paragraph == other.paragraph
            && self.rows.len() == other.rows.len()
            && self.rows.iter().zip(&other.rows).all(same_row)
    }
}

/// A table while parsing, in byte offsets.
struct RawTable {
    range: Range<usize>,
    columns: Vec<Alignment>,
    rows: Vec<Vec<Range<usize>>>,
}

/// An inline element and the length of its opening and closing markers.
///
/// Markers are ASCII, except for the destination of a link: `Span` has byte
/// offsets while parsing and UTF-16 ones in [`Document::spans`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: Kind,
    pub open: usize,
    pub close: usize,
}

impl Span {
    pub fn inner(&self) -> Range<usize> {
        self.range.start + self.open..self.range.end - self.close
    }
}

/// A fenced code block, in UTF-16 offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fence {
    /// The opening line, without the line break.
    pub open: Range<usize>,
    pub closed: bool,
}

/// Parsed text, ready to produce runs for any caret position.
#[derive(Default)]
pub struct Document {
    inline: bool,
    cells: Vec<Cell>,
    markers: Vec<Marker>,
    spans: Vec<Span>,
    decorations: Vec<Placed>,
    raw_tables: Vec<RawTable>,
    tables: Vec<Table>,
    links: Vec<Rc<str>>,
    images: Vec<Rc<Image>>,
    /// Source of each image, in UTF-16 offsets once parsing is over.
    image_ranges: Vec<Range<usize>>,
    headings: Vec<(String, usize)>,
    /// Byte offset -> UTF-16 offset.
    utf16: Vec<u32>,
    /// Byte offsets where lines begin.
    lines: Vec<usize>,
    ends_with_newline: bool,
    /// Byte ranges of the zones other than `Inline`.
    marked: Vec<(Range<usize>, Zone)>,
    zones: Vec<Zone>,
    prefixes: Vec<Range<usize>>,
    /// Code blocks and tables, in whole lines.
    blocks: Vec<Range<usize>>,
    fences: Vec<Fence>,
}

struct OpenLink {
    range: Range<usize>,
    inner: Option<Range<usize>>,
    /// Destination, if it is an image.
    image: Option<String>,
    text: String,
}

impl OpenLink {
    fn new(range: Range<usize>, image: Option<String>) -> Self {
        OpenLink {
            range,
            inner: None,
            image,
            text: String::new(),
        }
    }
}

struct OpenHeading {
    start: usize,
    text: String,
}

impl Document {
    pub fn parse(text: &str) -> Self {
        Self::new(text, false)
    }

    /// Parses the content of a table cell, where only inline syntax counts.
    pub fn parse_inline(text: &str) -> Self {
        Self::new(text, true)
    }

    fn new(text: &str, inline: bool) -> Self {
        let mut doc = Document {
            inline,
            cells: vec![Cell::default(); text.len()],
            utf16: utf16_offsets(text),
            lines: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
            ends_with_newline: text.ends_with('\n'),
            ..Default::default()
        };
        doc.walk(text, inline);
        doc.finish_lines(text);
        doc.tables = doc.raw_tables.iter().map(|t| doc.table(text, t)).collect();
        doc.finish_zones();
        doc
    }

    /// Parses other text in the same way as this one.
    pub fn parse_like(&self, text: &str) -> Self {
        Self::new(text, self.inline)
    }

    /// Moves everything about zones and spans to UTF-16 offsets.
    fn finish_zones(&mut self) {
        let mut zones = vec![Zone::Text; self.utf16[self.cells.len()] as usize];
        for span in &mut self.spans {
            let at = |i: usize| self.utf16[i] as usize;
            let (range, inner) = (span.range.clone(), span.inner());
            zones[at(range.start)..at(inner.start)].fill(Zone::Inline);
            zones[at(inner.end)..at(range.end)].fill(Zone::Inline);
            span.open = at(inner.start) - at(range.start);
            span.close = at(range.end) - at(inner.end);
            span.range = at(range.start)..at(range.end);
        }
        self.image_ranges = self.image_ranges.iter().map(|r| self.to_utf16(r)).collect();
        for range in &self.image_ranges {
            zones[range.start + 1..range.end].fill(Zone::Inline);
        }
        for raw in &self.raw_tables {
            let lines = self.line_start(raw.range.start)..self.line_end(raw.range.end);
            self.marked.push((lines.clone(), Zone::Table));
            self.blocks.push(lines);
        }
        for (range, zone) in std::mem::take(&mut self.marked) {
            let range = self.to_utf16(&range);
            zones[range.clone()].fill(zone);
            if zone == Zone::Prefix {
                self.prefixes.push(range);
            }
        }
        self.blocks = self.blocks.iter().map(|b| self.to_utf16(b)).collect();
        self.zones = zones;
    }

    /// One zone for each UTF-16 unit.
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Source of each image, in UTF-16 offsets.
    pub fn images(&self) -> &[Range<usize>] {
        &self.image_ranges
    }

    pub fn prefixes(&self) -> &[Range<usize>] {
        &self.prefixes
    }

    pub fn blocks(&self) -> &[Range<usize>] {
        &self.blocks
    }

    pub fn fences(&self) -> &[Fence] {
        &self.fences
    }

    fn walk(&mut self, text: &str, inline: bool) {
        let bytes = text.as_bytes();
        let mut quote = 0u8;
        let mut lists = 0u8;
        let mut item_starts: Vec<usize> = Vec::new();
        let mut links: Vec<OpenLink> = Vec::new();
        let mut heading: Option<OpenHeading> = None;
        let mut slugs = Slugs::default();
        let mut underlines: Vec<Range<usize>> = Vec::new();

        let options = if inline {
            Options::ENABLE_STRIKETHROUGH
        } else {
            options()
        };
        for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
            if inline && is_block(&event) {
                continue;
            }
            // Remember where the visible part of an open link begins and ends.
            if !matches!(event, Event::End(_))
                && let Some(link) = links.last_mut()
            {
                let inner = link.inner.get_or_insert(range.clone());
                inner.start = inner.start.min(range.start);
                inner.end = inner.end.max(range.end);
            }
            if let (Some(link), Event::Text(t) | Event::Code(t)) = (links.last_mut(), &event) {
                link.text.push_str(t);
            }
            if let (Some(h), Event::Text(t) | Event::Code(t)) = (&mut heading, &event) {
                h.text.push_str(t);
            }

            match event {
                Event::Start(tag) => match tag {
                    // A dash below a paragraph is probably a list being typed.
                    Tag::Heading { .. } if is_single_dash(bytes, &range) => {}
                    Tag::Heading { level, .. } => {
                        self.each_line(text, &range, |cell| cell.paragraph.heading = level as u8);
                        self.heading_markers(bytes, &range);
                        heading = Some(OpenHeading {
                            start: range.start,
                            text: String::new(),
                        });
                    }
                    Tag::Strong => {
                        self.wrap(&range, Kind::Bold, 2, 2);
                    }
                    Tag::Emphasis => {
                        self.wrap(&range, Kind::Italic, 1, 1);
                    }
                    Tag::Strikethrough => {
                        let tildes = count(&bytes[range.clone()], b'~').min(2);
                        self.wrap(&range, Kind::Strike, tildes, tildes);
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
                        links.push(OpenLink::new(range, None));
                    }
                    Tag::Image { dest_url, .. } => {
                        links.push(OpenLink::new(range, Some(dest_url.to_string())));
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
                    Tag::Table(columns) => {
                        self.table_markers(bytes, &range);
                        let end = trim_newline(bytes, &range);
                        self.raw_tables.push(RawTable {
                            range: range.start..end,
                            columns,
                            rows: Vec::new(),
                        });
                    }
                    Tag::TableHead | Tag::TableRow => {
                        if matches!(tag, Tag::TableHead) {
                            self.flag(&range, flag::BOLD);
                        }
                        if let Some(table) = self.raw_tables.last_mut() {
                            table.rows.push(Vec::new());
                        }
                    }
                    Tag::TableCell => {
                        if let Some(row) =
                            self.raw_tables.last_mut().and_then(|t| t.rows.last_mut())
                        {
                            row.push(trim_blanks(bytes, range));
                        }
                    }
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
                        let Some(link) = links.pop() else { continue };
                        if let Some(url) = link.image {
                            self.image(link.range, url, link.text);
                        } else if let Some(inner) = link.inner {
                            let open = inner.start - link.range.start;
                            let close = link.range.end - inner.end;
                            self.wrap(&link.range, Kind::Link, open, close);
                        }
                    }
                    _ => {}
                },
                Event::Code(_) => {
                    let ticks = count(&bytes[range.clone()], b'`');
                    self.wrap(&range, Kind::Code, ticks, ticks);
                }
                Event::InlineHtml(tag) => {
                    self.flag(&range, flag::MONO | flag::DIM);
                    if tag.eq_ignore_ascii_case("<u>") {
                        underlines.push(range);
                    } else if tag.eq_ignore_ascii_case("</u>")
                        && let Some(open) = underlines.pop()
                    {
                        let whole = open.start..range.end;
                        self.wrap(&whole, Kind::Underline, open.len(), range.len());
                    }
                }
                Event::Rule => {
                    let line = range.start..line_end(bytes, range.start);
                    self.hide_line(line.clone(), Hide::Blank);
                    self.zone(line.start..(line.end + 1).min(bytes.len()), Zone::Line);
                    self.decorate(line, Decoration::Rule);
                }
                Event::TaskListMarker(done) => {
                    if let Some(&start) = item_starts.last() {
                        // The checkbox takes the place of the bullet.
                        self.decorations
                            .retain(|d| d.kind != Decoration::Bullet || d.range.start != start);
                        self.markers.retain(|m| m.range != (start..start + 1));
                        self.hide(start..range.start, Hide::Collapse);
                        let line = line_start(bytes, start)..line_end(bytes, start);
                        for cell in &mut self.cells[line] {
                            cell.paragraph.marker = ListMarker::Task;
                        }
                    }
                    let blank = usize::from(bytes.get(range.end) == Some(&b' '));
                    self.zone(range.start..range.end + blank, Zone::Prefix);
                    self.hide(range.clone(), Hide::Blank);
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

    /// An image is a single character to the caret: the first one.
    fn image(&mut self, range: Range<usize>, url: String, alt: String) {
        self.images.push(Rc::new(Image { url, alt }));
        self.cells[range.start].image = self.images.len() as u32;
        self.cells[range.start].flags |= flag::IMAGE;
        self.hide(range.start..range.start + 1, Hide::Blank);
        self.hide(range.start + 1..range.end, Hide::Collapse);
        // Whatever is in the description is not styled text.
        self.spans
            .retain(|s| s.range.start < range.start || s.range.end > range.end);
        self.image_ranges.push(range);
    }

    fn decorate(&mut self, range: Range<usize>, kind: Decoration) {
        self.decorations.push(Placed { range, kind });
    }

    fn hide(&mut self, range: Range<usize>, hide: Hide) {
        self.markers.push(Marker {
            range,
            hide,
            whole_line: false,
        });
    }

    fn hide_line(&mut self, range: Range<usize>, hide: Hide) {
        self.markers.push(Marker {
            range,
            hide,
            whole_line: true,
        });
    }

    fn zone(&mut self, range: Range<usize>, zone: Zone) {
        if !range.is_empty() {
            self.marked.push((range, zone));
        }
    }

    /// Hides the start of a line. If nothing follows, its last character keeps
    /// its size, or the line would be flat.
    fn hide_prefix(&mut self, bytes: &[u8], range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let flat = range.end == bytes.len();
        let end = range.end - usize::from(flat);
        self.hide(range.start..end, Hide::Collapse);
        self.hide(end..range.end, Hide::Blank);
        self.zone(range, Zone::Prefix);
    }

    /// Styles an inline element and hides the markers at its ends.
    fn wrap(&mut self, range: &Range<usize>, kind: Kind, open: usize, close: usize) {
        self.flag(range, kind.flags());
        if range.len() >= open + close {
            self.hide(range.start..range.start + open, Hide::Collapse);
            self.hide(range.end - close..range.end, Hide::Collapse);
            self.spans.push(Span {
                range: range.clone(),
                kind,
                open,
                close,
            });
        }
    }

    fn heading_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let end = trim_newline(bytes, range);
        let hashes = count(&bytes[range.start..end], b'#');
        if hashes > 0 {
            let blanks = bytes[range.start + hashes..end]
                .iter()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            // Without a space the user is still typing the hashes.
            if blanks > 0 {
                self.hide_prefix(bytes, range.start..range.start + hashes + blanks);
            }
        } else {
            // Setext heading: the last line is the underline.
            let underline = line_start(bytes, end);
            if underline > range.start {
                self.hide_line(underline..end, Hide::Collapse);
                self.zone(underline..(end + 1).min(bytes.len()), Zone::Line);
            }
        }
    }

    fn fence_markers(&mut self, bytes: &[u8], range: &Range<usize>) {
        let end = trim_newline(bytes, range);
        let fence = bytes[range.start];
        let open = range.start..line_end(bytes, range.start);
        let first = (open.end + 1).min(bytes.len());
        self.hide_line(range.start..first, Hide::Collapse);
        self.zone(range.start..first, Zone::Line);
        self.blocks
            .push(line_start(bytes, range.start)..(line_end(bytes, end) + 1).min(bytes.len()));
        let last = line_start(bytes, end);
        let mut closed = false;
        if last >= first {
            let line = &bytes[last..end];
            let body = line
                .iter()
                .position(|b| !matches!(b, b' ' | b'\t' | b'>'))
                .unwrap_or(line.len());
            if line.get(body) == Some(&fence) && count(&line[body..], fence) >= 3 {
                let stop = (end + 1).min(bytes.len());
                self.hide_line(last + body..stop, Hide::Collapse);
                self.zone(last..stop, Zone::Line);
                closed = true;
            }
        }
        self.fences.push(Fence {
            open: self.to_utf16(&open),
            closed,
        });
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
                    // One zone for each level, to remove them one by one.
                    self.hide_prefix(bytes, mark..i);
                    mark = i;
                }
            }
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
            self.hide(start..start + 1, Hide::Blank);
            self.decorate(start..start + 1, Decoration::Bullet);
            ListMarker::Bullet
        };
        let length = match marker {
            ListMarker::Number(n) => n as usize - 1,
            _ => 1,
        };
        let after = start + length;
        let blanks = bytes[after..line_end(bytes, start)]
            .iter()
            .take_while(|b| **b == b' ')
            .count();
        // More than four spaces are the content: an indented code block.
        let blanks = if blanks > 4 { 1 } else { blanks };
        self.zone(start..after + blanks, Zone::Prefix);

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
                self.hide_prefix(bytes, start..start + blanks);
            }
            start = end + 1;
        }
    }

    /// Extracts what has to be drawn for a table.
    fn table(&self, text: &str, raw: &RawTable) -> Table {
        // Flags of the whole table with every marker hidden.
        let start = raw.range.start;
        let mut flags: Vec<u16> = self.cells[raw.range.clone()]
            .iter()
            .map(|c| c.flags)
            .collect();
        for marker in &self.markers {
            let from = marker.range.start.max(start);
            let to = marker.range.end.min(raw.range.end);
            let is_image = self.cells[marker.range.start].image > 0;
            if from < to && !is_image {
                for f in &mut flags[from - start..to - start] {
                    *f |= flag::COLLAPSED;
                }
            }
        }
        let bytes = text.as_bytes();
        let cell = |range: &Range<usize>| {
            let mut pieces: Vec<(String, Style)> = Vec::new();
            for (at, c) in text[range.clone()].char_indices() {
                let at = range.start + at;
                let escape = c == '\\' && bytes.get(at + 1) == Some(&b'|');
                if flags[at - start] & flag::COLLAPSED != 0 || escape {
                    continue;
                }
                let image = self.image_of(&self.cells[at]);
                let mut style = Style {
                    flags: flags[at - start],
                    link: self.link_of(&self.cells[at]),
                    image: image.clone(),
                    ..Default::default()
                };
                if let Some(image) = image {
                    pieces.push((image.alt.clone(), style));
                    continue;
                }
                if c == '|' {
                    style.flags &= !flag::DIM;
                }
                match pieces.last_mut() {
                    Some((piece, last)) if *last == style => piece.push(c),
                    _ => pieces.push((c.to_string(), style)),
                }
            }
            for (piece, style) in &mut pieces {
                if style.has(flag::DIM) {
                    for tag in ["<br>", "<br/>", "<br />"] {
                        *piece = piece.replace(tag, "\n");
                    }
                }
            }
            TableCell {
                range: self.to_utf16(range),
                missing: range.is_empty() && bytes.get(range.start) != Some(&b'|'),
                pieces,
            }
        };
        Table {
            range: self.to_utf16(&raw.range),
            columns: raw.columns.clone(),
            paragraph: self.cells[start].paragraph,
            rows: raw
                .rows
                .iter()
                .map(|row| row.iter().map(cell).collect())
                .collect(),
        }
    }

    pub fn tables(&self) -> &[Table] {
        &self.tables
    }

    fn image_of(&self, cell: &Cell) -> Option<Rc<Image>> {
        (cell.image > 0).then(|| self.images[cell.image as usize - 1].clone())
    }

    fn link_of(&self, cell: &Cell) -> Option<Rc<str>> {
        (cell.link > 0).then(|| self.links[cell.link as usize - 1].clone())
    }

    fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16[range.start] as usize..self.utf16[range.end] as usize
    }

    fn line_start(&self, at: usize) -> usize {
        self.lines[self.lines.partition_point(|&l| l <= at) - 1]
    }

    /// End of the line that contains `at`, line break included.
    fn line_end(&self, at: usize) -> usize {
        let next = self.lines.partition_point(|&l| l <= at);
        self.lines.get(next).copied().unwrap_or(self.cells.len())
    }

    /// Styled runs covering the whole text.
    ///
    /// `caret` is where the user is typing, if anywhere. `heights` has the
    /// space to reserve for each table.
    pub fn runs(&self, caret: Option<usize>, heights: &[u32]) -> Vec<Run> {
        let mut flags: Vec<u16> = self.cells.iter().map(|c| c.flags).collect();
        for marker in &self.markers {
            let extra = match marker.hide {
                _ if marker.whole_line && self.touches(&marker.range, caret) => flag::DIM,
                Hide::Collapse => flag::COLLAPSED,
                Hide::Blank => flag::INVISIBLE,
            };
            for f in &mut flags[marker.range.clone()] {
                *f |= extra;
            }
        }

        let mut paragraphs: Vec<Paragraph> = self.cells.iter().map(|c| c.paragraph).collect();
        for (i, raw) in self.raw_tables.iter().enumerate() {
            // From the start of the first line to the end of the last one.
            let first = self.line_start(raw.range.start);
            flags[first..self.line_end(raw.range.end)].fill(flag::COLLAPSED);
            let space = heights.get(i).copied().unwrap_or(0);
            for paragraph in &mut paragraphs[first..self.line_end(first)] {
                paragraph.space = space;
            }
        }

        let mut runs = Vec::new();
        let mut start = 0;
        while start < flags.len() {
            let cell = &self.cells[start];
            let same = |i: usize| {
                flags[i] == flags[start]
                    && paragraphs[i] == paragraphs[start]
                    && self.cells[i].link == cell.link
                    && self.cells[i].image == cell.image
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
                    paragraph: paragraphs[start],
                    link: self.link_of(cell),
                    image: self
                        .image_of(cell)
                        .filter(|_| flags[start] & flag::COLLAPSED == 0),
                    room: (0, 0),
                },
            });
            start = end;
        }
        runs
    }

    /// Whether the caret is in a byte range, not counting its line break.
    fn touches(&self, range: &Range<usize>, caret: Option<usize>) -> bool {
        let end = if self.lines.contains(&range.end) {
            range.end - 1
        } else {
            range.end
        };
        let range = self.to_utf16(&(range.start..end));
        caret.is_some_and(|c| range.start <= c && c <= range.end)
    }

    /// Decorations to draw, with their UTF-16 range.
    pub fn decorations(&self, caret: Option<usize>) -> Vec<(Range<usize>, Decoration)> {
        self.decorations
            .iter()
            // A rule is still text while it is being typed.
            .filter(|d| d.kind != Decoration::Rule || !self.touches(&d.range, caret))
            .map(|d| (self.to_utf16(&d.range), d.kind))
            .collect()
    }

    /// The innermost element of a kind that contains the selection.
    pub fn enclosing(&self, kind: Kind, sel: &Range<usize>) -> Option<&Span> {
        self.spans
            .iter()
            .filter(|span| span.kind == kind)
            .filter(|e| {
                if sel.is_empty() {
                    e.range.start < sel.start && sel.end < e.range.end
                } else {
                    e.range.start <= sel.start && sel.end <= e.range.end
                }
            })
            .min_by_key(|e| e.range.len())
    }

    /// Destination of the link at a UTF-16 position.
    pub fn url_at(&self, at: usize) -> Option<Rc<str>> {
        let i = self.utf16.partition_point(|&u| (u as usize) < at);
        self.link_of(self.cells.get(i)?)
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

/// Block-level events, which mean nothing inside a table cell.
fn is_block(event: &Event) -> bool {
    match event {
        Event::Start(tag) => matches!(
            tag,
            Tag::Heading { .. }
                | Tag::CodeBlock(_)
                | Tag::BlockQuote(_)
                | Tag::List(_)
                | Tag::Item
                | Tag::HtmlBlock
        ),
        Event::End(tag) => matches!(
            tag,
            TagEnd::Heading(_)
                | TagEnd::CodeBlock
                | TagEnd::BlockQuote(_)
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::HtmlBlock
        ),
        Event::Rule => true,
        _ => false,
    }
}

fn is_single_dash(bytes: &[u8], range: &Range<usize>) -> bool {
    let end = trim_newline(bytes, range);
    let last = line_start(bytes, end);
    last > range.start && bytes[last..end].trim_ascii() == b"-"
}

fn trim_blanks(bytes: &[u8], mut range: Range<usize>) -> Range<usize> {
    let blank = |i: usize| matches!(bytes[i], b' ' | b'\t' | b'\r');
    while !range.is_empty() && blank(range.start) {
        range.start += 1;
    }
    while !range.is_empty() && blank(range.end - 1) {
        range.end -= 1;
    }
    range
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
        for run in Document::parse(text).runs(caret, &[]) {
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
        for run in Document::parse(text).runs(None, &[]) {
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
    fn only_lines_being_typed_are_revealed() {
        assert_eq!(visible("**a** and **b**", Some(3)), "a and b");
        assert_eq!(visible("# T\nx", Some(2)), "T\nx");
        assert_eq!(visible("#", Some(1)), "#");
        assert_eq!(visible("a\n```", Some(5)), "a\n```");
        assert_eq!(visible("```\nx\n```\n", Some(4)), "x\n");
        assert_eq!(visible("a\n- ", Some(4)), "a\n- ");
        assert_eq!(style_of("a\n- ", "a").paragraph.heading, 0);
    }

    #[test]
    fn empty_lines_keep_their_height() {
        assert_eq!(visible("# ", None), " ");
        assert_eq!(visible("a\n\n> ", None), "a\n\n ");
        assert_eq!(visible("# \nx", None), "\nx");
    }

    #[test]
    fn zones() {
        let zones = |text: &str| -> String {
            Document::parse(text)
                .zones()
                .iter()
                .map(|z| match z {
                    Zone::Text => '.',
                    Zone::Inline => 'i',
                    Zone::Prefix => 'p',
                    Zone::Line => 'l',
                    Zone::Table => 't',
                })
                .collect()
        };
        assert_eq!(zones("è **b**\n"), "..ii.ii.");
        assert_eq!(zones("# [a](é)"), "ppi.iiii");
        assert_eq!(zones("- [ ] a\n  - b\n"), "pppppp..pppp..");
        assert_eq!(zones("12. a\n"), "pppp..");
        assert_eq!(zones("> - a\n"), "pppp..");
        assert_eq!(zones("```\nx\n```\ny"), "llll..llll.");
        assert_eq!(zones("a\n\n---\nb"), "...llll.");
        assert_eq!(zones("|a|\n|-|\n\nb"), "tttttttt..");
    }

    #[test]
    fn cells_have_no_blocks() {
        let doc = Document::parse_inline("# **a**\n- b");
        assert_eq!(doc.spans().len(), 1);
        assert!(!doc.zones().contains(&Zone::Prefix));
        assert_eq!(doc.paragraph_at(0), Paragraph::default());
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
    fn tables() {
        let text = "x\n\n| **A** | b |\n|--|:-:|\n| `p\\|q` | [l](u)<br>é |\n| 1 |\n\ny";
        let doc = Document::parse(text);
        let table = &doc.tables()[0];
        assert_eq!(table.columns, [Alignment::None, Alignment::Center]);
        let cell = |r: usize, c: usize| -> String {
            table.rows[r][c].pieces.iter().map(|p| &*p.0).collect()
        };
        assert_eq!((cell(0, 0), cell(0, 1)), ("A".into(), "b".into()));
        assert_eq!((cell(1, 0), cell(1, 1)), ("p|q".into(), "l\né".into()));
        assert_eq!((cell(2, 0), cell(2, 1)), ("1".into(), "".into()));
        assert_eq!(table.rows[0][0].range, 5..10);
        assert!(table.rows[0][0].pieces[0].1.has(flag::BOLD));
        assert_eq!(table.rows[1][1].pieces[0].1.link.as_deref(), Some("u"));

        // Drawn: the source takes no space, except for the reserved height.
        let runs = doc.runs(None, &[90]);
        assert_eq!(visible(text, None), "x\n\n\ny");
        assert_eq!(
            runs.iter()
                .filter(|r| r.style.paragraph.space == 90)
                .count(),
            1
        );
        let missing: Vec<bool> = table.rows[2].iter().map(|c| c.missing).collect();
        assert_eq!(missing, [false, true]);
        assert!(!Document::parse("||a|\n|-|-|\n").tables()[0].rows[0][0].missing);
        assert_eq!(
            Document::parse("|  |  |\n|--|--|\n|  |  |").tables().len(),
            1
        );
    }

    #[test]
    fn images_are_one_character() {
        let text = "a ![b **c**](x.png) ![](y.png)";
        assert_eq!(visible(text, None), "a ! !");
        let doc = Document::parse(text);
        assert_eq!(doc.images(), [2..19, 20..30]);
        assert!(doc.spans().is_empty());
        let image = style_of(text, "![b").image.unwrap();
        assert_eq!((&*image.url, &*image.alt), ("x.png", "b c"));
        // Inside of a link, as badges often are.
        let badge = "[![b](x.png)](u)";
        assert_eq!(visible(badge, None), "!");
        assert_eq!(style_of(badge, "![b").link.as_deref(), Some("u"));

        let doc = Document::parse("|![b](x.png) c|\n|-|\n");
        let pieces = &doc.tables()[0].rows[0][0].pieces;
        assert_eq!((&*pieces[0].0, &*pieces[1].0), ("b", " c"));
        assert!(pieces[0].1.image.is_some() && pieces[1].1.image.is_none());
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
        let bold = |sel: Range<usize>| doc.enclosing(Kind::Bold, &sel).map(|e| e.range.clone());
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
        for run in Document::parse(text).runs(None, &[]) {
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
            let (ra, rb) = (
                Document::parse(a).runs(None, &[]),
                Document::parse(b).runs(None, &[]),
            );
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
        let mut runs = Document::parse(&text).runs(None, &[]);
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
            let new_runs = Document::parse(&text).runs(caret, &[]);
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
