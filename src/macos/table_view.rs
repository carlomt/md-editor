//! Measures and draws the tables of the formatted view.

use std::ops::Range;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSAttributedStringNSExtendedStringDrawing, NSBezierPath, NSColor,
    NSForegroundColorAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSStringDrawingOptions, NSTextAlignment, NSUnderlineStyleAttributeName,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNumber, NSPoint, NSRect, NSSize, NSString,
};
use pulldown_cmark::Alignment;

use super::theme;
use crate::markdown::{Style, Table, TableCell, flag};
use crate::table::column_widths;

const PAD_X: f64 = 10.0;
const PAD_Y: f64 = 5.0;
/// Space above and below the table.
const MARGIN: f64 = 4.0;

struct Cell {
    text: Retained<NSAttributedString>,
    height: f64,
}

/// A table laid out for a given width. Coordinates are relative to its corner.
pub struct TableLayout {
    /// Left edge of each column, plus the right edge of the last one.
    columns: Vec<f64>,
    /// Top edge of each row, plus the bottom edge of the last one.
    rows: Vec<f64>,
    cells: Vec<Vec<Cell>>,
    /// Distance from the left margin of the text.
    pub indent: f64,
}

impl TableLayout {
    pub fn new(table: &Table, available: f64, size: f64, mtm: MainThreadMarker) -> Self {
        let indent = theme::block_indent(&table.paragraph);
        let available = (available - indent).max(1.0);
        let count = table.columns.len();
        let mut natural = vec![0.0_f64; count];
        let mut minimum = vec![0.0_f64; count];
        let mut texts = Vec::new();
        for row in &table.rows {
            let mut line = Vec::new();
            for (i, cell) in row.iter().enumerate().take(count) {
                let text = attributed(cell, table.columns[i], size, mtm);
                natural[i] = natural[i].max(measure(&text, 1.0e6).width);
                minimum[i] = minimum[i].max(longest_word(cell, size, mtm));
                line.push(text);
            }
            texts.push(line);
        }
        let padded = |widths: Vec<f64>| -> Vec<f64> {
            widths
                .iter()
                .map(|w| w.ceil() + 2.0 * PAD_X + 1.0)
                .collect()
        };
        let widths = column_widths(&padded(natural), &padded(minimum), available);

        let mut columns = vec![0.0];
        for width in &widths {
            columns.push(columns[columns.len() - 1] + width);
        }
        let empty_height = theme::line_height(size);
        let mut rows = vec![0.0];
        let mut cells = Vec::new();
        for line in texts {
            let line: Vec<Cell> = line
                .into_iter()
                .zip(&widths)
                .map(|(text, width)| {
                    let height = measure(&text, (width - 2.0 * PAD_X).max(1.0)).height.ceil();
                    Cell { text, height }
                })
                .collect();
            let height = line.iter().map(|c| c.height).fold(empty_height, f64::max);
            rows.push(rows[rows.len() - 1] + height + 2.0 * PAD_Y);
            cells.push(line);
        }
        TableLayout {
            columns,
            rows,
            cells,
            indent,
        }
    }

    /// Height to reserve in the text, margins included.
    pub fn space(&self) -> u32 {
        (self.rows[self.rows.len() - 1] + 2.0 * MARGIN).ceil() as u32
    }

    /// Draws the table in a flipped view.
    pub fn draw(&self, corner: NSPoint, dirty: NSRect) {
        let (x, y) = (corner.x, corner.y + MARGIN);
        let width = self.columns[self.columns.len() - 1];
        let height = self.rows[self.rows.len() - 1];
        let outline = rect(x + 0.5, y + 0.5, width - 1.0, height - 1.0);
        let outline = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(outline, 5.0, 5.0);

        if let Some(&header) = self.rows.get(1) {
            theme::code_background().setFill();
            NSBezierPath::fillRect(rect(x + 1.0, y + 1.0, width - 2.0, header - 1.0));
        }
        NSColor::separatorColor().set();
        outline.stroke();
        for row in self.inner(&self.rows) {
            NSBezierPath::fillRect(rect(x, y + row, width, 1.0));
        }
        for column in self.inner(&self.columns) {
            NSBezierPath::fillRect(rect(x + column, y, 1.0, height));
        }

        for (cells, edges) in self.cells.iter().zip(self.rows.windows(2)) {
            let (top, bottom) = (y + edges[0], y + edges[1]);
            if bottom < dirty.origin.y || top > dirty.origin.y + dirty.size.height {
                continue;
            }
            for (cell, edges) in cells.iter().zip(self.columns.windows(2)) {
                let area = rect(
                    x + edges[0] + PAD_X,
                    top + PAD_Y,
                    edges[1] - edges[0] - 2.0 * PAD_X,
                    cell.height,
                );
                cell.text
                    .drawWithRect_options_context(area, drawing_options(), None);
            }
        }
    }

    fn inner<'a>(&self, edges: &'a [f64]) -> impl Iterator<Item = f64> + 'a {
        edges[1..edges.len() - 1].iter().map(|e| e.floor())
    }

    /// Row and column at a point, or `None` outside of the table.
    pub fn cell_at(&self, corner: NSPoint, point: NSPoint) -> Option<(usize, usize)> {
        let find = |edges: &[f64], at: f64| edges.windows(2).position(|e| e[0] <= at && at < e[1]);
        Some((
            find(&self.rows, point.y - corner.y - MARGIN)?,
            find(&self.columns, point.x - corner.x)?,
        ))
    }
}

/// A table in the text, with the source range of each of its cells.
pub struct PlacedTable {
    pub range: Range<usize>,
    pub cells: Vec<Vec<Range<usize>>>,
    pub layout: std::rc::Rc<TableLayout>,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn drawing_options() -> NSStringDrawingOptions {
    NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading
}

fn measure(text: &NSAttributedString, width: f64) -> NSSize {
    text.boundingRectWithSize_options_context(NSSize::new(width, 1.0e6), drawing_options(), None)
        .size
}

/// Text attributes for a piece of a cell. Links are only colored: they open
/// from the source, or from an exported file.
fn attributes(style: &Style, size: f64, mtm: MainThreadMarker) -> Retained<theme::Attributes> {
    let plain = Style {
        link: None,
        ..style.clone()
    };
    let attributes = theme::formatted(&plain, size, mtm);
    if style.link.is_some() {
        // SAFETY: a color and a number are the documented values of these keys.
        unsafe {
            theme::set(
                &attributes,
                NSForegroundColorAttributeName,
                &NSColor::linkColor(),
            );
            theme::set(
                &attributes,
                NSUnderlineStyleAttributeName,
                &NSNumber::new_isize(1),
            );
        }
    }
    attributes
}

fn attributed(
    cell: &TableCell,
    alignment: Alignment,
    size: f64,
    mtm: MainThreadMarker,
) -> Retained<NSAttributedString> {
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineHeightMultiple(theme::LINE_HEIGHT);
    paragraph.setAlignment(match alignment {
        Alignment::Center => NSTextAlignment::Center,
        Alignment::Right => NSTextAlignment::Right,
        Alignment::Left | Alignment::None => NSTextAlignment::Left,
    });
    let result = NSMutableAttributedString::new();
    for (text, style) in &cell.pieces {
        let attributes = attributes(style, size, mtm);
        // SAFETY: a paragraph style is the documented value of this key, and
        // the attributes are valid for any string.
        unsafe {
            theme::set(&attributes, NSParagraphStyleAttributeName, &paragraph);
            let piece: Retained<NSAttributedString> = msg_send![
                NSAttributedString::alloc(),
                initWithString: &*NSString::from_str(text),
                attributes: &*attributes
            ];
            result.appendAttributedString(&piece);
        }
    }
    Retained::into_super(result)
}

fn longest_word(cell: &TableCell, size: f64, mtm: MainThreadMarker) -> f64 {
    let mut longest = 0.0_f64;
    for (text, style) in &cell.pieces {
        if style.has(flag::COLLAPSED) {
            continue;
        }
        let attributes = attributes(style, size, mtm);
        for word in text.split_whitespace() {
            longest = longest.max(theme::text_width(word, &attributes));
        }
    }
    longest
}
