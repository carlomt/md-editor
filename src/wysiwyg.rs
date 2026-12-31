//! Editing in the formatted view, where Markdown syntax is never on screen.
//!
//! The text is still Markdown, so every edit has to step over the hidden
//! characters and leave valid syntax behind. Inline edits work on the visible
//! characters of the lines involved: each one carries the marks (bold, link…)
//! that apply to it, and the source is written again from them.

use std::ops::Range;
use std::rc::Rc;

use crate::edit::{self, Edit};
use crate::markdown::{Document, Kind, Zone};

/// Extent of the user-perceived character at an offset.
pub type Cluster<'a> = &'a dyn Fn(usize) -> Range<usize>;

const NEWLINE: u16 = 10;

fn is_blank(unit: u16) -> bool {
    unit == 32 || unit == 9
}

/// An inline style, with the syntax that produces it.
#[derive(Clone, Debug)]
pub struct Mark {
    pub kind: Kind,
    open: Rc<[u16]>,
    close: Rc<[u16]>,
    /// Tells links apart.
    id: usize,
}

impl Mark {
    pub fn new(kind: Kind) -> Self {
        let (open, close) = match kind {
            Kind::Bold => ("**", "**"),
            Kind::Italic => ("*", "*"),
            Kind::Strike => ("~~", "~~"),
            Kind::Underline => ("<u>", "</u>"),
            Kind::Code => ("`", "`"),
            Kind::Link => ("[", "]()"),
        };
        Mark {
            kind,
            open: open.encode_utf16().collect(),
            close: close.encode_utf16().collect(),
            id: usize::MAX,
        }
    }

    fn link(url: &str) -> Self {
        let mut close = String::from("](");
        for c in url.trim().chars() {
            match c {
                ' ' => close.push_str("%20"),
                '(' => close.push_str("%28"),
                ')' => close.push_str("%29"),
                '<' => close.push_str("%3C"),
                '\n' | '\r' => {}
                c => close.push(c),
            }
        }
        close.push(')');
        Mark {
            close: close.encode_utf16().collect(),
            ..Mark::new(Kind::Link)
        }
    }

    fn same(&self, other: &Mark) -> bool {
        self.kind == other.kind && (!self.is_link() || self.id == other.id)
    }

    fn is_emphasis(&self) -> bool {
        matches!(self.kind, Kind::Bold | Kind::Italic | Kind::Strike)
    }

    fn is_link(&self) -> bool {
        self.kind == Kind::Link
    }
}

pub fn has_kind(marks: &[Mark], kind: Kind) -> bool {
    marks.iter().any(|m| m.kind == kind)
}

fn has(marks: &[Mark], mark: &Mark) -> bool {
    marks.iter().any(|m| m.same(mark))
}

/// A visible character.
#[derive(Clone)]
struct Unit {
    unit: u16,
    marks: Vec<Mark>,
    /// Offset in the source.
    at: usize,
    prefix: bool,
    /// The rest of the source, if the character stands for an image.
    rest: Rc<[u16]>,
}

/// An edit, and the marks for what is typed after it.
#[derive(Debug)]
pub struct Change {
    pub edit: Edit,
    pub marks: Vec<Mark>,
}

/// Marks that text typed at an offset gets by default.
pub fn marks_at(doc: &Document, at: usize) -> Vec<Mark> {
    marks_where(doc, |inner| inner.start <= at && at <= inner.end)
}

/// The marks on the whole of a selection, or at the caret.
pub fn marks_of(doc: &Document, text: &[u16], sel: &Range<usize>) -> Vec<Mark> {
    if sel.is_empty() {
        return marks_at(doc, sel.start);
    }
    let mut units = units(doc, text, sel)
        .into_iter()
        .filter(|u| !u.prefix && u.unit != NEWLINE && !is_blank(u.unit));
    let Some(first) = units.next() else {
        return Vec::new();
    };
    units.fold(first.marks, |mut marks, unit| {
        marks.retain(|m| has(&unit.marks, m));
        marks
    })
}

fn marks_where(doc: &Document, applies: impl Fn(&Range<usize>) -> bool) -> Vec<Mark> {
    let mut found: Vec<(usize, Mark)> = doc
        .spans()
        .iter()
        .enumerate()
        .filter(|(_, span)| applies(&span.inner()))
        .map(|(id, span)| {
            let mark = Mark {
                id,
                ..Mark::new(span.kind)
            };
            (span.range.len(), mark)
        })
        .collect();
    // Outermost first.
    found.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
    found.into_iter().map(|(_, mark)| mark).collect()
}

/// Whole lines around `sel`, extended to the inline elements that cross them.
fn region(doc: &Document, text: &[u16], sel: &Range<usize>) -> Range<usize> {
    let mut region = sel.clone();
    loop {
        let start = line_start(text, region.start);
        let end = line_end(text, region.end);
        region = start..end;
        let mut wider = region.clone();
        let spans = doc.spans().iter().map(|s| &s.range);
        for range in spans.chain(doc.images()) {
            if range.start < region.end && region.start < range.end {
                wider.start = wider.start.min(range.start);
                wider.end = wider.end.max(range.end);
            }
        }
        if wider == region {
            return region;
        }
        region = wider;
    }
}

fn line_start(text: &[u16], at: usize) -> usize {
    text[..at]
        .iter()
        .rposition(|&u| u == NEWLINE)
        .map_or(0, |i| i + 1)
}

fn line_end(text: &[u16], at: usize) -> usize {
    text[at..]
        .iter()
        .position(|&u| u == NEWLINE)
        .map_or(text.len(), |i| at + i)
}

fn units(doc: &Document, text: &[u16], region: &Range<usize>) -> Vec<Unit> {
    let mut units: Vec<Unit> = region
        .clone()
        .map(|at| Unit {
            unit: text[at],
            marks: Vec::new(),
            at,
            prefix: doc.zones().get(at) == Some(&Zone::Prefix),
            rest: Rc::default(),
        })
        .collect();
    let mut hidden = vec![false; region.len()];
    let clip = |r: Range<usize>| {
        r.start.clamp(region.start, region.end) - region.start
            ..r.end.clamp(region.start, region.end) - region.start
    };
    let mut spans: Vec<_> = doc.spans().iter().enumerate().collect();
    spans.sort_by_key(|(_, span)| std::cmp::Reverse(span.range.len()));
    for (id, span) in spans {
        let inner = span.inner();
        let (open, close) = (span.range.start..inner.start, inner.end..span.range.end);
        if span.range.end <= region.start || span.range.start >= region.end {
            continue;
        }
        let mark = Mark {
            kind: span.kind,
            open: text[open.clone()].into(),
            close: text[close.clone()].into(),
            id,
        };
        hidden[clip(open)].fill(true);
        hidden[clip(close)].fill(true);
        for unit in &mut units[clip(inner)] {
            unit.marks.push(mark.clone());
        }
    }
    for image in doc.images() {
        if region.start <= image.start && image.end <= region.end {
            let rest = image.start + 1..image.end;
            units[image.start - region.start].rest = text[rest.clone()].into();
            hidden[clip(rest)].fill(true);
        }
    }
    let mut hidden = hidden.into_iter();
    units.retain(|_| !hidden.next().unwrap_or(false));
    units
}

/// Writes the source of some units. Also returns the offset right after each
/// of the `stops`, which count units.
fn write(units: &[Unit], stops: &[usize]) -> (Vec<u16>, Vec<usize>) {
    let mut out: Vec<u16> = Vec::new();
    let mut offsets = vec![0; stops.len()];
    let mut stack: Vec<Mark> = Vec::new();
    for i in 0..=units.len() {
        for (stop, offset) in stops.iter().zip(&mut offsets) {
            if *stop == i {
                *offset = out.len();
            }
        }
        let marks: &[Mark] = units.get(i).map_or(&[], |u| &u.marks);
        let keep = stack
            .iter()
            .position(|m| !has(marks, m))
            .unwrap_or(stack.len());
        for mark in stack.drain(keep..).rev() {
            out.extend_from_slice(&mark.close);
        }
        // When styles overlap, the inner one is closed and opened again. It
        // cannot be opened before a space, so it waits for the next character.
        let blank = units.get(i).is_some_and(|u| is_blank(u.unit));
        // The marks that go on for longer are the outer ones.
        let mut new: Vec<(usize, &Mark)> = marks
            .iter()
            .filter(|m| !has(&stack, m) && !(blank && m.is_emphasis()))
            .map(|m| {
                let len = units[i..].iter().take_while(|u| has(&u.marks, m)).count();
                (len, m)
            })
            .collect();
        new.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
        for (_, mark) in new {
            out.extend_from_slice(&mark.open);
            stack.push(mark.clone());
        }
        if let Some(unit) = units.get(i) {
            out.push(unit.unit);
            out.extend_from_slice(&unit.rest);
        }
    }
    (out, offsets)
}

/// Emphasis cannot begin or end with a space, nor contain an empty line.
fn trim(units: &mut [Unit]) {
    for kind in [Kind::Bold, Kind::Italic, Kind::Strike] {
        for i in 1..units.len() {
            if units[i].unit == NEWLINE && units[i - 1].unit == NEWLINE {
                units[i - 1].marks.retain(|m| m.kind != kind);
                units[i].marks.retain(|m| m.kind != kind);
            }
        }
        // Drops the mark from the blanks after a character that lacks it.
        let mut previous = false;
        for unit in units.iter_mut() {
            trim_unit(unit, kind, &mut previous);
        }
        let mut previous = false;
        for unit in units.iter_mut().rev() {
            trim_unit(unit, kind, &mut previous);
        }
    }
}

fn trim_unit(unit: &mut Unit, kind: Kind, previous: &mut bool) {
    // Next to an image, the syntax would not always be recognized.
    let empty = is_blank(unit.unit) || unit.unit == NEWLINE || !unit.rest.is_empty();
    if !*previous && empty {
        unit.marks.retain(|m| m.kind != kind);
    }
    *previous = has_kind(&unit.marks, kind);
}

/// The smallest edit that turns the text of `region` into `new`.
fn minimal(text: &[u16], region: &Range<usize>, new: &[u16], selection: Range<usize>) -> Edit {
    let old = &text[region.clone()];
    let common = old.len().min(new.len());
    let head = (0..common).take_while(|&i| old[i] == new[i]).count();
    let tail = (0..common - head)
        .take_while(|&i| old[old.len() - 1 - i] == new[new.len() - 1 - i])
        .count();
    Edit {
        range: region.start + head..region.end - tail,
        text: new[head..new.len() - tail].to_vec(),
        selection: region.start + selection.start..region.start + selection.end,
    }
}

/// The units around `sel`, if they can be written back without changes.
fn open_region(
    doc: &Document,
    text: &[u16],
    sel: &Range<usize>,
) -> Option<(Range<usize>, Vec<Unit>)> {
    if sel.end > text.len() || doc.zones().len() != text.len() {
        return None;
    }
    let region = region(doc, text, sel);
    let units = units(doc, text, &region);
    (write(&units, &[]).0 == text[region.clone()]).then_some((region, units))
}

/// Replaces what is visible in `sel` with `insert`.
///
/// `marks` are the ones for the new text, or `None` for those around it.
/// Returns `None` if the plain replacement is just as good.
pub fn replace(
    doc: &Document,
    text: &[u16],
    sel: Range<usize>,
    insert: &[u16],
    marks: Option<Vec<Mark>>,
) -> Option<Change> {
    let (region, mut units) = open_region(doc, text, &sel)?;
    let first = units.partition_point(|u| u.at < sel.start);
    let last = units.partition_point(|u| u.at < sel.end);
    let chosen = marks.is_some();
    let mut marks = marks.unwrap_or_else(|| {
        if first < last {
            units[first].marks.clone()
        } else {
            marks_at(doc, sel.start)
        }
    });
    // The syntax of the marks is that of the source.
    for mark in &mut marks {
        if let Some(known) = units.iter().flat_map(|u| &u.marks).find(|m| m.same(mark)) {
            *mark = known.clone();
        }
    }
    units.drain(first..last);

    // A link ends where its text ends, or when a space is typed after it.
    let blank = !insert.is_empty() && insert.iter().all(|&u| is_blank(u) || u == NEWLINE);
    marks.retain(|m| {
        let before = first > 0 && has(&units[first - 1].marks, m);
        let after = units.get(first).is_some_and(|u| has(&u.marks, m));
        !m.is_link() || after || (before && !blank)
    });
    if chosen {
        // Bold, typed after a space that follows bold, includes the space.
        for mark in marks.iter().filter(|m| !m.is_link()) {
            let blanks = units[..first]
                .iter()
                .rev()
                .take_while(|u| is_blank(u.unit))
                .count();
            let from = first - blanks;
            if from > 0 && has(&units[from - 1].marks, mark) {
                for unit in &mut units[from..first] {
                    if !has(&unit.marks, mark) {
                        unit.marks.push(mark.clone());
                    }
                }
            }
        }
    }
    let new = insert.iter().map(|&unit| Unit {
        unit,
        marks: if unit == NEWLINE {
            Vec::new()
        } else {
            marks.clone()
        },
        at: 0,
        prefix: false,
        rest: Rc::default(),
    });
    units.splice(first..first, new);
    trim(&mut units);

    let (new, stops) = write(&units, &[first + insert.len()]);
    let caret = stops[0];
    let plain = [
        &text[region.start..sel.start],
        insert,
        &text[sel.end..region.end],
    ]
    .concat();
    if new == plain && region.start + caret == sel.start + insert.len() {
        return None;
    }
    Some(Change {
        edit: minimal(text, &region, &new, caret..caret),
        marks,
    })
}

/// Adds a style to the selected text, or removes it if all of it has it.
pub fn toggle(doc: &Document, text: &[u16], sel: Range<usize>, kind: Kind) -> Option<Edit> {
    let on = has_kind(&marks_of(doc, text, &sel), kind);
    set_mark(doc, text, sel, kind, (!on).then(|| Mark::new(kind)))
}

/// Links the selected text, or the link around the caret, to `url`. An empty
/// `url` removes the link.
pub fn set_link(doc: &Document, text: &[u16], sel: Range<usize>, url: &str) -> Option<Edit> {
    let sel = match doc.enclosing(Kind::Link, &sel) {
        Some(link) => link.inner(),
        None => sel,
    };
    let mark = (!url.trim().is_empty()).then(|| Mark::link(url));
    if sel.is_empty() {
        let mark = mark?;
        let new: Vec<u16> = [
            &mark.open[..],
            &url.trim().encode_utf16().collect::<Vec<_>>(),
            &mark.close,
        ]
        .concat();
        let caret = sel.start + new.len();
        return Some(Edit {
            range: sel,
            text: new,
            selection: caret..caret,
        });
    }
    set_mark(doc, text, sel, Kind::Link, mark)
}

fn set_mark(
    doc: &Document,
    text: &[u16],
    sel: Range<usize>,
    kind: Kind,
    mark: Option<Mark>,
) -> Option<Edit> {
    let (region, units) = open_region(doc, text, &sel)?;
    let first = units.partition_point(|u| u.at < sel.start);
    let last = units.partition_point(|u| u.at < sel.end);
    let expected = visible(doc, text);
    // Markdown cannot express every overlap of styles in the middle of a word:
    // in that case, the style is applied to whole words.
    [first..last, whole_words(&units, first..last)]
        .into_iter()
        .find_map(|target| {
            let mut units = units.clone();
            for unit in &mut units[target] {
                if unit.prefix || unit.unit == NEWLINE {
                    continue;
                }
                unit.marks.retain(|m| m.kind != kind);
                unit.marks.extend(mark.clone());
            }
            trim(&mut units);
            let (new, stops) = write(&units, &[first, last]);
            let whole = [&text[..region.start], &new, &text[region.end..]].concat();
            let after = doc.parse_like(&String::from_utf16_lossy(&whole));
            (visible(&after, &whole) == expected)
                .then(|| minimal(text, &region, &new, stops[0]..stops[1]))
        })
}

fn whole_words(units: &[Unit], range: Range<usize>) -> Range<usize> {
    let ends = |u: &Unit| u.prefix || u.unit == NEWLINE || is_blank(u.unit);
    let mut range = range;
    while range.start > 0 && !ends(&units[range.start - 1]) {
        range.start -= 1;
    }
    while range.end < units.len() && !ends(&units[range.end]) {
        range.end += 1;
    }
    range
}

/// The text without its hidden inline syntax.
fn visible(doc: &Document, text: &[u16]) -> Vec<u16> {
    text.iter()
        .zip(doc.zones())
        .filter(|(_, zone)| **zone != Zone::Inline)
        .map(|(unit, _)| *unit)
        .collect()
}

/// The selection as Markdown that stands on its own.
pub fn copy(doc: &Document, text: &[u16], sel: Range<usize>) -> Vec<u16> {
    let Some((_, units)) = open_region(doc, text, &sel) else {
        return text[sel].to_vec();
    };
    let first = units.partition_point(|u| u.at < sel.start);
    let last = units.partition_point(|u| u.at < sel.end);
    let mut units = units[first..last].to_vec();
    trim(&mut units);
    write(&units, &[]).0
}

fn zone(doc: &Document, at: usize) -> Zone {
    doc.zones().get(at).copied().unwrap_or_default()
}

/// The hidden lines that contain an offset.
fn hidden_lines(doc: &Document, text: &[u16], at: usize) -> Option<Range<usize>> {
    let at_end = at == text.len() && at > 0 && text[at - 1] != NEWLINE;
    let inside = if at_end { at - 1 } else { at };
    if zone(doc, inside) != Zone::Line {
        return None;
    }
    let mut lines = inside..inside + 1;
    while lines.start > 0 && zone(doc, lines.start - 1) == Zone::Line {
        lines.start -= 1;
    }
    while zone(doc, lines.end) == Zone::Line {
        lines.end += 1;
    }
    Some(lines)
}

/// The closest place where the caret can be, preferably further on.
fn snap(doc: &Document, text: &[u16], mut at: usize, mut forward: bool) -> usize {
    for _ in 0..8 {
        if let Some(lines) = hidden_lines(doc, text, at) {
            let more = lines.end < text.len() || text[lines.end - 1] == NEWLINE;
            if forward && more {
                at = lines.end;
                continue;
            }
            if lines.start == 0 {
                return if more { lines.end } else { at };
            }
            at = lines.start - 1;
            forward = false;
            continue;
        }
        while zone(doc, at) == Zone::Prefix {
            at += 1;
        }
        // Next to hidden markers, the caret belongs to the text on its left.
        while at > 0 && zone(doc, at - 1) == Zone::Inline {
            at -= 1;
        }
        return at;
    }
    at
}

fn right(doc: &Document, text: &[u16], from: usize, cluster: Cluster) -> usize {
    let mut at = from;
    while zone(doc, at) == Zone::Inline {
        at += 1;
    }
    if at >= text.len() {
        return from;
    }
    snap(doc, text, cluster(at).end, true)
}

fn left(doc: &Document, text: &[u16], from: usize, cluster: Cluster) -> usize {
    let mut at = from;
    while at > 0 && zone(doc, at - 1) == Zone::Inline {
        at -= 1;
    }
    if at == 0 {
        return from;
    }
    if zone(doc, at - 1) == Zone::Prefix {
        let start = line_start(text, at);
        return if start == 0 {
            from
        } else {
            snap(doc, text, start - 1, false)
        };
    }
    snap(doc, text, cluster(at - 1).start, false)
}

/// Turns the selection that AppKit proposes into one that makes sense when the
/// hidden characters are not there.
pub fn adjust_selection(
    doc: &Document,
    text: &[u16],
    old: Range<usize>,
    new: Range<usize>,
    cluster: Cluster,
) -> Range<usize> {
    let len = text.len();
    if doc.zones().len() != len || new.end > len || old.end > len {
        return new;
    }
    // One end moved by a single character, as with the arrow keys.
    let step = |from: usize, to: usize| {
        if to > from && cluster(from).end == to {
            Some(right(doc, text, from, cluster))
        } else if to < from && cluster(from - 1).start == to {
            Some(left(doc, text, from, cluster))
        } else {
            None
        }
    };
    if new.is_empty() {
        let stepped = old.is_empty().then(|| step(old.start, new.start)).flatten();
        let at = stepped.unwrap_or_else(|| snap(doc, text, new.start, true));
        return at..at;
    }
    let mut sel = new.clone();
    if old.start == new.start
        && let Some(end) = step(old.end, new.end)
    {
        sel.end = end.max(sel.start);
    } else if old.end == new.end
        && let Some(start) = step(old.start, new.start)
    {
        sel.start = start.min(sel.end);
    }
    // Code blocks and tables are selected either inside or as a whole.
    for block in doc.blocks() {
        let inside = block.start <= sel.start && sel.end <= block.end;
        if !inside && sel.start < block.end && block.start < sel.end {
            sel = sel.start.min(block.start)..sel.end.max(block.end);
        }
    }
    sel
}

/// What a key does, when it is not what AppKit would do.
#[derive(Debug)]
pub enum Action {
    Default,
    /// Delete this range with [`replace`].
    Delete(Range<usize>),
    Edit(Edit),
    Move(usize),
}

fn removal(range: Range<usize>) -> Action {
    Action::Edit(Edit {
        selection: range.start..range.start,
        range,
        text: Vec::new(),
    })
}

pub fn backspace(doc: &Document, text: &[u16], caret: usize, cluster: Cluster) -> Action {
    let mut at = caret;
    while at > 0 && zone(doc, at - 1) == Zone::Inline {
        at -= 1;
    }
    if at == 0 {
        return if caret == 0 {
            Action::Default
        } else {
            Action::Move(caret)
        };
    }
    match zone(doc, at - 1) {
        // The first press turns a heading or a list item into plain text.
        Zone::Prefix => {
            let Some(prefix) = doc.prefixes().iter().find(|p| p.end == at) else {
                return Action::Default;
            };
            let mut start = prefix.start;
            // Together with the bullet of a checkbox and the indentation of a
            // nested item.
            let is_box = text[start] == u16::from(b'[');
            let before = |at: usize| doc.prefixes().iter().find(|p| p.end == at);
            if is_box && let Some(bullet) = before(start) {
                start = bullet.start;
            }
            if let Some(indent) = before(start)
                && text[indent.clone()].iter().all(|&u| is_blank(u))
            {
                start = indent.start;
            }
            removal(start..at)
        }
        Zone::Line => {
            let line = line_start(text, at - 1)..at;
            let first = text[line.clone()].iter().find(|&&u| !is_blank(u));
            let is_rule = !doc
                .blocks()
                .iter()
                .any(|b| b.start <= line.start && line.end <= b.end)
                && first.is_some_and(|&u| u != u16::from(b'='))
                && doc.paragraph_at(line.start).heading == 0;
            if is_rule {
                removal(line)
            } else {
                Action::Move(snap(doc, text, at - 1, false))
            }
        }
        Zone::Table => Action::Move(at - 1),
        _ if at == caret => Action::Default,
        _ => Action::Delete(cluster(at - 1).start..at),
    }
}

pub fn delete_forward(doc: &Document, text: &[u16], caret: usize, cluster: Cluster) -> Action {
    let mut at = caret;
    while zone(doc, at) == Zone::Inline {
        at += 1;
    }
    if at >= text.len() {
        return Action::Move(caret);
    }
    let mut range = cluster(at);
    if text[at] == NEWLINE {
        match zone(doc, range.end) {
            Zone::Line | Zone::Table => return Action::Move(caret),
            _ => {
                while zone(doc, range.end) == Zone::Prefix {
                    range.end += 1;
                }
            }
        }
    }
    if at == caret && range == cluster(at) {
        Action::Default
    } else {
        Action::Delete(range)
    }
}

/// Return: goes on with lists and quotes, closes code fences, and does not let
/// a style run over the end of the line.
pub fn newline(doc: &Document, text: &[u16], sel: Range<usize>) -> Option<Edit> {
    if sel.is_empty()
        && let Some(fence) = doc.fences().iter().find(|f| f.open.end == sel.start)
        && !fence.closed
    {
        let marks = text[fence.open.clone()]
            .iter()
            .take_while(|&&u| u == text[fence.open.start])
            .count();
        let mut new = vec![NEWLINE, NEWLINE];
        new.extend_from_slice(&text[fence.open.start..fence.open.start + marks]);
        return Some(Edit {
            selection: sel.start + 1..sel.start + 1,
            range: sel,
            text: new,
        });
    }
    if doc.paragraph_at(sel.start).code {
        return None;
    }
    let listed = edit::continue_list(text, sel.clone());
    if let Some(edit) = &listed
        && edit.text.is_empty()
    {
        return listed;
    }
    let insert = listed.as_ref().map_or(vec![NEWLINE], |e| e.text.clone());
    match replace(doc, text, sel, &insert, Some(Vec::new())) {
        Some(change) => Some(change.edit),
        None => listed,
    }
}

/// Text typed next to a table would become a part of it: returns what to insert
/// instead, and where the caret goes in it.
pub fn beside_table(
    doc: &Document,
    text: &[u16],
    at: usize,
    insert: &[u16],
) -> Option<(Vec<u16>, usize)> {
    if insert.is_empty() || insert[0] == NEWLINE || zone(doc, at) == Zone::Table {
        return None;
    }
    let (start, end) = (line_start(text, at), line_end(text, at));
    if start != end {
        return None;
    }
    let below = start > 0 && zone(doc, start - 1) == Zone::Table;
    let above = end + 1 < text.len() && zone(doc, end + 1) == Zone::Table;
    if !below && !above {
        return None;
    }
    let mut new = Vec::new();
    if below {
        new.push(NEWLINE);
    }
    new.extend_from_slice(insert);
    let caret = new.len();
    if above {
        new.push(NEWLINE);
    }
    Some((new, caret))
}

/// Whether the text ends with a hidden line right below the caret, so that
/// there is no line to move down to.
pub fn needs_last_line(doc: &Document, text: &[u16], caret: usize) -> bool {
    let end = line_end(text, caret);
    end + 1 < text.len()
        && text[text.len() - 1] != NEWLINE
        && doc.zones()[end + 1..].iter().all(|z| *z == Zone::Line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units_of(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Splits `a|b|c` into the text and the selection.
    fn parse(input: &str) -> (Document, Vec<u16>, Range<usize>) {
        let bars: Vec<usize> = units_of(input)
            .iter()
            .enumerate()
            .filter(|(_, u)| **u == u16::from(b'|'))
            .map(|(i, _)| i)
            .collect();
        let sel = bars[0]..bars.get(1).map_or(bars[0], |b| b - 1);
        let text = input.replace('|', "");
        (Document::parse(&text), units_of(&text), sel)
    }

    fn show(text: &[u16], edit: Edit) -> String {
        let mut text = text.to_vec();
        text.splice(edit.range, edit.text);
        text.insert(edit.selection.end, u16::from(b'|'));
        if !edit.selection.is_empty() {
            text.insert(edit.selection.start, u16::from(b'|'));
        }
        String::from_utf16(&text).unwrap()
    }

    fn cluster(at: usize) -> Range<usize> {
        at..at + 1
    }

    fn typed(input: &str, insert: &str) -> String {
        let (doc, text, sel) = parse(input);
        let insert = units_of(insert);
        match replace(&doc, &text, sel.clone(), &insert, None) {
            Some(change) => show(&text, change.edit),
            None => {
                let caret = sel.start + insert.len();
                show(
                    &text,
                    Edit {
                        range: sel,
                        text: insert,
                        selection: caret..caret,
                    },
                )
            }
        }
    }

    #[test]
    fn typing_keeps_the_style() {
        assert_eq!(typed("**ab|** c", "x"), "**abx|** c");
        assert_eq!(typed("**ab**| c", "x"), "**ab**x| c");
        assert_eq!(typed("a| **b**", "x"), "ax| **b**");
        assert_eq!(typed("**|ab|** c", "x"), "**x|** c");
        assert_eq!(typed("[ab|](u) c", "x"), "[abx|](u) c");
    }

    #[test]
    fn spaces_stay_out_of_emphasis() {
        assert_eq!(typed("**ab|** c", " "), "**ab** | c");
        assert_eq!(typed("[ab|](u)", " "), "[ab](u) |");
        // And what follows goes back in.
        let (doc, text, sel) = parse("**ab** |");
        let marks = vec![Mark::new(Kind::Bold)];
        let change = replace(&doc, &text, sel, &units_of("c"), Some(marks)).unwrap();
        assert_eq!(show(&text, change.edit), "**ab c|**");
    }

    #[test]
    fn deleting_leaves_valid_markdown() {
        assert_eq!(typed("a **|b|** c", ""), "a | c");
        assert_eq!(typed("a| **b |c** d", ""), "a|**c** d");
        assert_eq!(typed("**ab |c|** d", ""), "**ab** | d");
        assert_eq!(typed("|a ***b* c|d** e", ""), "|**d** e");
        assert_eq!(typed("x [|ab|](u) y", ""), "x | y");
        assert_eq!(typed("# a|b\n- **c|d**", ""), "# a|**d**");
    }

    #[test]
    fn images_are_edited_as_a_whole() {
        // The caret after an image is really after its first character.
        assert_eq!(typed("a !|[b](x.png)", "c"), "a ![b](x.png)c|");
        assert_eq!(typed("a |!|[b](x.png) c", ""), "a | c");
        assert_eq!(typed("a |![b](x.png)", "c"), "a c|![b](x.png)");
        let (doc, text, sel) = parse("a !|[b](x.png)");
        let edit = newline(&doc, &text, sel).unwrap();
        assert_eq!(show(&text, edit), "a ![b](x.png)\n|");
        let (doc, text, sel) = parse("|a !|[b](x.png)");
        let edit = toggle(&doc, &text, sel.clone(), Kind::Bold).unwrap();
        assert_eq!(show(&text, edit), "|**a** ![b](x.png)|");
        assert_eq!(copy(&doc, &text, sel), text);
    }

    #[test]
    fn styles_toggle() {
        let f = |s: &str, kind| {
            let (doc, text, sel) = parse(s);
            show(&text, toggle(&doc, &text, sel, kind).unwrap())
        };
        assert_eq!(f("a |b| c", Kind::Bold), "a |**b|** c");
        assert_eq!(f("a **|b|** c", Kind::Bold), "a |b| c");
        assert_eq!(f("**a |b| c**", Kind::Bold), "**a** |b| **c**");
        assert_eq!(f("**a** |b|", Kind::Bold), "**a** |**b|**");
        assert_eq!(f("a |b c| d", Kind::Underline), "a |<u>b c|</u> d");
        assert_eq!(f("|- a\n- b|", Kind::Bold), "|- **a**\n- **b|**");
        assert_eq!(f("**|b|**", Kind::Italic), "|***b|***");
        assert_eq!(f("a| b |c", Kind::Bold), "a| **b** |c");
    }

    #[test]
    fn links() {
        let f = |s: &str, url| {
            let (doc, text, sel) = parse(s);
            show(&text, set_link(&doc, &text, sel, url).unwrap())
        };
        assert_eq!(f("a |b| c", "http://x/(y)"), "a |[b|](http://x/%28y%29) c");
        assert_eq!(f("a [b|b](u) c", "v"), "a |[bb|](v) c");
        assert_eq!(f("a [b|b](u) c", ""), "a |bb| c");
        assert_eq!(f("a |", "u"), "a [u](u)|");
    }

    #[test]
    fn copies_are_complete() {
        let f = |s: &str| {
            let (doc, text, sel) = parse(s);
            String::from_utf16(&copy(&doc, &text, sel)).unwrap()
        };
        assert_eq!(f("a| **b |c**"), " **b** ");
        assert_eq!(f("**a|b|c**"), "**b**");
        assert_eq!(f("x |**ab|** y"), "**ab**");
    }

    #[test]
    fn caret_skips_hidden_text() {
        // Every stop, going right and then left.
        let walk = |s: &str| {
            let text = units_of(s);
            let doc = Document::parse(s);
            let mut at = adjust_selection(&doc, &text, 0..0, 0..0, &cluster).start;
            let mut there = vec![at];
            loop {
                let next = (at + 1).min(text.len());
                let new = adjust_selection(&doc, &text, at..at, next..next, &cluster).start;
                if new <= at {
                    break;
                }
                at = new;
                there.push(at);
            }
            let mut back = vec![at];
            while at > 0 {
                let new = adjust_selection(&doc, &text, at..at, at - 1..at - 1, &cluster).start;
                if new >= at {
                    break;
                }
                at = new;
                back.push(at);
            }
            back.reverse();
            assert_eq!(there.len(), back.len(), "{s:?} {there:?} {back:?}");
            there
        };
        assert_eq!(walk("a **b** c"), [0, 1, 2, 5, 8, 9]);
        assert_eq!(walk("# ab\nc"), [2, 3, 4, 5, 6]);
        assert_eq!(walk("a\n- [ ] b"), [0, 1, 8, 9]);
        assert_eq!(walk("a\n\n---\n\nb"), [0, 1, 2, 7, 8, 9]);
        assert_eq!(walk("```\nx\n```\ny"), [4, 5, 10, 11]);
        assert_eq!(walk("[a](u)"), [0, 2]);
        assert_eq!(walk("a![b](x)c"), [0, 1, 2, 9]);
    }

    #[test]
    fn deletion_keys() {
        let back = |s: &str| {
            let (doc, text, sel) = parse(s);
            match backspace(&doc, &text, sel.start, &cluster) {
                Action::Edit(edit) => show(&text, edit),
                Action::Delete(range) => {
                    let edit = replace(&doc, &text, range.clone(), &[], None).map(|c| c.edit);
                    show(
                        &text,
                        edit.unwrap_or(Edit {
                            selection: range.start..range.start,
                            range,
                            text: vec![],
                        }),
                    )
                }
                Action::Move(at) => format!("move {at}"),
                Action::Default => "default".into(),
            }
        };
        assert_eq!(back("# |a"), "|a");
        assert_eq!(back("- a\n  - |b"), "- a\n|b");
        assert_eq!(back("- [ ] |b"), "|b");
        assert_eq!(back("> > |b"), "> |b");
        assert_eq!(back("**ab**|"), "**a|**");
        assert_eq!(back("**a**|"), "|");
        assert_eq!(back("a\n\n---\n|b"), "a\n\n|b");
        assert_eq!(back("```\nx\n```\n|b"), "move 5");
        assert_eq!(back("a|"), "default");

        let forward = |s: &str| {
            let (doc, text, sel) = parse(s);
            match delete_forward(&doc, &text, sel.start, &cluster) {
                Action::Delete(range) => format!("{range:?}"),
                Action::Default => "default".into(),
                _ => "move".into(),
            }
        };
        assert_eq!(forward("a|**b**"), "3..4");
        assert_eq!(forward("a|\n- b"), "1..4");
        assert_eq!(forward("a|\nb"), "default");
    }

    #[test]
    fn return_key() {
        let f = |s: &str| {
            let (doc, text, sel) = parse(s);
            newline(&doc, &text, sel).map(|e| show(&text, e))
        };
        assert_eq!(f("**a|b**").unwrap(), "**a**\n|**b**");
        assert_eq!(f("**ab|**").unwrap(), "**ab**\n|");
        assert_eq!(f("- **a|b**").unwrap(), "- **a**\n- |**b**");
        assert_eq!(f("- a\n- |").unwrap(), "- a\n|");
        assert_eq!(f("```rust|").unwrap(), "```rust\n|\n```");
        assert_eq!(f("```\n- a|\n```"), None);
        assert_eq!(f("ab|"), None);
    }

    #[test]
    fn around_blocks() {
        let text = units_of("x\n\n|a|\n|-|\n");
        let doc = Document::parse("x\n\n|a|\n|-|\n");
        let y = units_of("y");
        assert_eq!(beside_table(&doc, &text, 2, &y), Some((units_of("y\n"), 1)));
        assert_eq!(
            beside_table(&doc, &text, 11, &y),
            Some((units_of("\ny"), 2))
        );
        assert_eq!(beside_table(&doc, &text, 1, &y), None);
        assert_eq!(adjust_selection(&doc, &text, 0..0, 0..5, &cluster), 0..11);
        assert_eq!(adjust_selection(&doc, &text, 4..4, 4..5, &cluster), 4..5);

        let code = Document::parse("```\nx\n```");
        assert!(needs_last_line(&code, &units_of("```\nx\n```"), 5));
        let code = Document::parse("```\nx\n```\n");
        assert!(!needs_last_line(&code, &units_of("```\nx\n```\n"), 5));
    }

    fn seen(text: &[u16]) -> Vec<u16> {
        visible(&Document::parse(&String::from_utf16(text).unwrap()), text)
    }

    /// Deleting any selection must remove exactly what is visible in it.
    #[test]
    fn any_deletion_is_exact() {
        for sample in [
            "one **two three** four *five* six",
            "a **b *c d* e** f ~~g h~~ `i j` k",
            "see [the **big** link](http://x.y) and <u>under *it* all</u>.",
            "***all*** of **it** here",
            "an ![im *a* ge](x.png) and **![other](y.png) b** c",
        ] {
            let text = units_of(sample);
            let doc = Document::parse(sample);
            for a in 0..=text.len() {
                for b in a..=text.len() {
                    let sel = adjust_selection(&doc, &text, 0..0, a..b, &cluster);
                    let edit = replace(&doc, &text, sel.clone(), &[], None).map_or(
                        Edit {
                            range: sel.clone(),
                            text: vec![],
                            selection: 0..0,
                        },
                        |c| c.edit,
                    );
                    let mut new = text.clone();
                    new.splice(edit.range, edit.text);
                    let expected: Vec<u16> = text
                        .iter()
                        .zip(doc.zones())
                        .enumerate()
                        .filter(|(i, (_, z))| **z != Zone::Inline && !sel.contains(i))
                        .map(|(_, (u, _))| *u)
                        .collect();
                    assert_eq!(seen(&new), expected, "{sample:?} {sel:?}");
                }
            }
        }
    }

    #[test]
    fn styles_never_show_syntax() {
        let (mut done, mut refused) = (0, 0);
        for sample in [
            "one **two three** four *five* six",
            "a **b *c d* e** f ~~g h~~ `i j` k",
            "see [the **big** link](http://x.y) and <u>under *it* all</u>.",
        ] {
            let text = units_of(sample);
            let doc = Document::parse(sample);
            for kind in [Kind::Bold, Kind::Italic, Kind::Strike, Kind::Underline] {
                for a in 0..=text.len() {
                    for b in a + 1..=text.len() {
                        let sel = adjust_selection(&doc, &text, 0..0, a..b, &cluster);
                        let Some(edit) = toggle(&doc, &text, sel, kind) else {
                            refused += 1;
                            continue;
                        };
                        let mut new = text.clone();
                        new.splice(edit.range, edit.text);
                        assert_eq!(seen(&new), seen(&text), "{sample:?} {kind:?} {a} {b}");
                        done += 1;
                    }
                }
            }
        }
        assert!(refused * 100 < done, "{refused} of {done}");
    }

    /// No edit may panic or leave the text, whatever the input.
    #[test]
    fn random_edits_are_safe() {
        let pieces = [
            "**",
            "*",
            "a",
            " ",
            "\n",
            "- ",
            "> ",
            "# ",
            "`",
            "~~",
            "[x](y)",
            "![x](y)",
            "<u>",
            "</u>",
            "|",
            "---\n",
            "```\n",
            "è",
            "😀",
            "\n\n",
            "|a|b|\n|-|-|\n",
        ];
        let mut seed = 11usize;
        let mut rand = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..3000 {
            let source: String = (0..rand(14)).map(|_| pieces[rand(pieces.len())]).collect();
            let doc = Document::parse(&source);
            let text = units_of(&source);
            let (a, b) = (rand(text.len() + 1), rand(text.len() + 1));
            let sel = adjust_selection(&doc, &text, a..a, a.min(b)..a.max(b), &|at| {
                at..(at + 1).min(text.len())
            });
            assert!(sel.start <= sel.end && sel.end <= text.len());
            let mut edits: Vec<Edit> = Vec::new();
            for insert in ["", "x", " "] {
                let marks = (rand(2) == 0).then(|| vec![Mark::new(Kind::Bold)]);
                let change = replace(&doc, &text, sel.clone(), &units_of(insert), marks);
                edits.extend(change.map(|c| c.edit));
            }
            edits.extend(toggle(&doc, &text, sel.clone(), Kind::Italic));
            edits.extend(set_link(&doc, &text, sel.clone(), "u"));
            edits.extend(newline(&doc, &text, sel.clone()));
            copy(&doc, &text, sel.clone());
            needs_last_line(&doc, &text, sel.start);
            let near = |at: usize| at..(at + 1).min(text.len());
            for action in [
                backspace(&doc, &text, sel.start, &near),
                delete_forward(&doc, &text, sel.start, &near),
            ] {
                match action {
                    Action::Edit(edit) => edits.push(edit),
                    Action::Move(at) => assert!(at <= text.len()),
                    Action::Delete(range) => assert!(range.end <= text.len()),
                    Action::Default => {}
                }
            }
            for edit in edits {
                let mut new = text.clone();
                new.splice(edit.range, edit.text);
                assert!(edit.selection.end <= new.len(), "{source:?}");
            }
        }
    }
}
