//! Measures and draws the tables of the formatted view.

use std::ops::Range;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSAttributedStringAttachmentConveniences, NSAttributedStringNSExtendedStringDrawing,
    NSBezierPath, NSColor, NSForegroundColorAttributeName, NSImage, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSStringDrawingOptions, NSTextAlignment, NSTextAttachment,
    NSUnderlineStyleAttributeName,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNumber, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};
use pulldown_cmark::Alignment;

use super::images;
use super::theme;
use crate::markdown::{Image, Style, Table, TableCell, flag};
use crate::table::column_widths;

const PAD_X: f64 = 10.0;
const PAD_Y: f64 = 5.0;
/// Space above and below the table.
const MARGIN: f64 = 4.0;

/// Looks for an image that has been loaded.
pub type Find<'a> = &'a dyn Fn(&Image) -> Option<Retained<NSImage>>;

/// The same, with the size to draw it.
type Fitted<'a> = &'a dyn Fn(&Image) -> Option<(Retained<NSImage>, (u32, u32))>;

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
    /// Width that images in a cell can have.
    pub image_limit: f64,
    /// Distance from the left margin of the text.
    pub indent: f64,
}

impl TableLayout {
    pub fn new(
        table: &Table,
        available: f64,
        size: f64,
        find: Find,
        mtm: MainThreadMarker,
    ) -> Self {
        let indent = theme::block_indent(&table.paragraph);
        let available = (available - indent).max(1.0);
        let count = table.columns.len();
        let image_limit = (available / count.max(1) as f64 - 2.0 * PAD_X - 2.0).max(24.0);
        let find = |image: &Image| {
            let image = find(image)?;
            let size = images::fit(&image, image_limit);
            Some((image, size))
        };
        let mut natural = vec![0.0_f64; count];
        let mut minimum = vec![0.0_f64; count];
        let mut texts = Vec::new();
        for row in &table.rows {
            let mut line = Vec::new();
            for (i, cell) in row.iter().enumerate().take(count) {
                let text = attributed(cell, table.columns[i], size, &find, mtm);
                natural[i] = natural[i].max(measure(&text, 1.0e6).width);
                minimum[i] = minimum[i].max(longest_word(cell, size, &find, mtm));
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
            image_limit,
            indent,
        }
    }

    /// Height to reserve in the text, margins included.
    pub fn space(&self) -> u32 {
        (self.rows[self.rows.len() - 1] + 2.0 * MARGIN).ceil() as u32
    }

    /// Draws the table in a flipped view.
    ///
    /// The text of the cell in `edited` is left out, since an editor covers it.
    /// `found` is a cell to highlight, because the selection is in it.
    pub fn draw(
        &self,
        corner: NSPoint,
        dirty: NSRect,
        edited: Option<(usize, usize)>,
        found: Option<(usize, usize)>,
    ) {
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

        if let Some(area) = found.and_then(|(row, column)| self.edges(row, column)) {
            NSColor::selectedTextBackgroundColor().setFill();
            NSBezierPath::fillRect(rect(
                x + area.origin.x + 1.0,
                y + area.origin.y + 1.0,
                area.size.width - 1.0,
                area.size.height - 1.0,
            ));
        }
        for (r, (cells, edges)) in self.cells.iter().zip(self.rows.windows(2)).enumerate() {
            let (top, bottom) = (y + edges[0], y + edges[1]);
            if bottom < dirty.origin.y || top > dirty.origin.y + dirty.size.height {
                continue;
            }
            for (c, (cell, edges)) in cells.iter().zip(self.columns.windows(2)).enumerate() {
                if edited == Some((r, c)) {
                    continue;
                }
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

    fn edges(&self, row: usize, column: usize) -> Option<NSRect> {
        let (left, right) = (*self.columns.get(column)?, *self.columns.get(column + 1)?);
        let (top, bottom) = (*self.rows.get(row)?, *self.rows.get(row + 1)?);
        Some(rect(left, top, right - left, bottom - top))
    }

    /// Where the text of a cell goes, for a table with the given corner.
    pub fn text_area(&self, corner: NSPoint, row: usize, column: usize) -> Option<NSRect> {
        let area = self.edges(row, column)?;
        Some(rect(
            corner.x + area.origin.x + PAD_X,
            corner.y + MARGIN + area.origin.y + PAD_Y,
            area.size.width - 2.0 * PAD_X,
            area.size.height - 2.0 * PAD_Y,
        ))
    }

    /// The whole table, for the given corner.
    pub fn area(&self, corner: NSPoint) -> NSRect {
        rect(
            corner.x,
            corner.y + MARGIN,
            self.columns[self.columns.len() - 1],
            self.rows[self.rows.len() - 1],
        )
    }

    fn inner<'a>(&self, edges: &'a [f64]) -> impl Iterator<Item = f64> + 'a {
        edges[1..edges.len() - 1].iter().map(|e| e.floor())
    }

    /// Row and column at a point, or `None` above, below or before the table.
    pub fn cell_at(&self, corner: NSPoint, point: NSPoint) -> Option<(usize, usize)> {
        let find = |edges: &[f64], at: f64| edges.windows(2).position(|e| e[0] <= at && at < e[1]);
        let last = self.columns.len() - 2;
        let x = point.x - corner.x;
        if x < 0.0 {
            return None;
        }
        let row = find(&self.rows, point.y - corner.y - MARGIN)?;
        Some((row, find(&self.columns, x).unwrap_or(last)))
    }
}

/// Paragraph style of the text in a cell.
pub fn cell_paragraph(alignment: Alignment) -> Retained<NSMutableParagraphStyle> {
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineHeightMultiple(theme::LINE_HEIGHT);
    paragraph.setAlignment(match alignment {
        Alignment::Center => NSTextAlignment::Center,
        Alignment::Right => NSTextAlignment::Right,
        Alignment::Left | Alignment::None => NSTextAlignment::Left,
    });
    paragraph
}

/// A table in the text, with the source range of each of its cells.
pub struct PlacedTable {
    pub range: Range<usize>,
    pub cells: Vec<Vec<Range<usize>>>,
    pub layout: std::rc::Rc<TableLayout>,
}

impl PlacedTable {
    /// Row and column of the cell that contains a source range.
    pub fn cell_with(&self, range: &Range<usize>) -> Option<(usize, usize)> {
        self.cells.iter().enumerate().find_map(|(r, row)| {
            let c = row
                .iter()
                .position(|cell| cell.start <= range.start && range.end <= cell.end)?;
            Some((r, c))
        })
    }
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
/// while the cell is being edited.
fn attributes(style: &Style, size: f64, mtm: MainThreadMarker) -> Retained<theme::Attributes> {
    let mut plain = Style {
        link: None,
        ..style.clone()
    };
    if style.image.is_some() {
        // The description of an image that is not available.
        plain.flags = flag::ITALIC;
    }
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
    find: Fitted,
    mtm: MainThreadMarker,
) -> Retained<NSAttributedString> {
    let paragraph = cell_paragraph(alignment);
    let result = NSMutableAttributedString::new();
    for (text, style) in &cell.pieces {
        if let Some((image, (width, height))) = style.image.as_deref().and_then(find) {
            let attachment = NSTextAttachment::new();
            attachment.setImage(Some(&image));
            attachment.setBounds(rect(0.0, 0.0, width.into(), height.into()));
            result.appendAttributedString(&NSAttributedString::attributedStringWithAttachment(
                &attachment,
            ));
            // Extra leading would be proportional to the image.
            paragraph.setLineHeightMultiple(1.0);
            continue;
        }
        let attributes = attributes(style, size, mtm);
        // SAFETY: the attributes are valid for any string.
        unsafe {
            let piece: Retained<NSAttributedString> = msg_send![
                NSAttributedString::alloc(),
                initWithString: &*NSString::from_str(text),
                attributes: &*attributes
            ];
            result.appendAttributedString(&piece);
        }
    }
    // SAFETY: a paragraph style is the documented value of this key.
    unsafe {
        result.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &paragraph,
            NSRange::new(0, result.length()),
        );
    }
    Retained::into_super(result)
}

fn longest_word(cell: &TableCell, size: f64, find: Fitted, mtm: MainThreadMarker) -> f64 {
    let mut longest = 0.0_f64;
    for (text, style) in &cell.pieces {
        if let Some((_, (width, _))) = style.image.as_deref().and_then(find) {
            longest = longest.max(width.into());
            continue;
        }
        let attributes = attributes(style, size, mtm);
        for word in text.split_whitespace() {
            longest = longest.max(theme::text_width(word, &attributes));
        }
    }
    longest
}
