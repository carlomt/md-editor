//! An `NSTextView` that also draws bullets, checkboxes, rules and blocks.

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::ptr;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSEvent, NSLayoutManager, NSLineCapStyle, NSPasteboard,
    NSPasteboardTypeString, NSTextContainer, NSTextStorage, NSTextView,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

use super::table_view::PlacedTable;
use super::theme;
use crate::markdown::Decoration;

/// What was clicked, other than text.
pub enum Click {
    /// Table, row and column.
    Cell(usize, usize, usize),
    /// Offset of the `[` of a checkbox.
    Checkbox(usize),
}

/// What the view asks of the document that owns it.
pub trait Owner {
    /// Any click in the view. Returns whether it has been dealt with.
    fn clicked(&self, view: &EditorView, click: Option<Click>, event: &NSEvent) -> bool;
    /// Markdown for the pasteboard, or `None` to copy the text as it is.
    fn copied(&self, view: &EditorView) -> Option<String>;
    /// Returns whether the search has been passed to another view.
    fn find(&self, view: &EditorView, sender: Option<&AnyObject>) -> bool;
}

pub type Decorations = Vec<(Range<usize>, Decoration)>;

pub struct Ivars {
    /// The view does not keep its storage alive when it is given a container.
    storage: Retained<NSTextStorage>,
    decorations: RefCell<Decorations>,
    tables: RefCell<Vec<PlacedTable>>,
    /// Table, row and column covered by the editor of a cell.
    edited: Cell<Option<(usize, usize, usize)>>,
    composing: Cell<bool>,
    owner: OnceCell<Box<dyn Owner>>,
}

define_class!(
    // SAFETY: the designated initializer is called, and the overridden
    // methods call super.
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MDEEditorView"]
    #[ivars = Ivars]
    pub struct EditorView;

    impl EditorView {
        #[unsafe(method(drawViewBackgroundInRect:))]
        fn draw_view_background(&self, rect: NSRect) {
            let _: () = unsafe { msg_send![super(self), drawViewBackgroundInRect: rect] };
            self.draw_decorations(rect);
            self.draw_tables(rect);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let click = self.click_at(point);
            let owner = self.ivars().owner.get();
            if !owner.is_some_and(|o| o.clicked(self, click, event)) {
                unsafe { msg_send![super(self), mouseDown: event] }
            }
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, text: &AnyObject, selected: NSRange, replaced: NSRange) {
            self.ivars().composing.set(true);
            unsafe {
                msg_send![
                    super(self),
                    setMarkedText: text,
                    selectedRange: selected,
                    replacementRange: replaced
                ]
            }
            self.ivars().composing.set(false);
        }

        #[unsafe(method(copy:))]
        fn copy_text(&self, sender: Option<&AnyObject>) {
            if !self.copy_markdown() {
                unsafe { msg_send![super(self), copy: sender] }
            }
        }

        #[unsafe(method(cut:))]
        fn cut_text(&self, sender: Option<&AnyObject>) {
            if self.copy_markdown() {
                // SAFETY: the sender may be null.
                unsafe { self.delete(sender) };
            } else {
                unsafe { msg_send![super(self), cut: sender] }
            }
        }

        #[unsafe(method(performTextFinderAction:))]
        fn text_finder_action(&self, sender: Option<&AnyObject>) {
            let owner = self.ivars().owner.get();
            if !owner.is_some_and(|o| o.find(self, sender)) {
                unsafe { msg_send![super(self), performTextFinderAction: sender] }
            }
        }
    }
);

impl EditorView {
    pub fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        // Building the text system by hand selects TextKit 1, whose layout
        // manager is needed to place the decorations.
        let storage = NSTextStorage::new();
        let layout = NSLayoutManager::new();
        storage.addLayoutManager(&layout);
        let container = NSTextContainer::initWithSize(
            <NSTextContainer as objc2::AnyThread>::alloc(),
            NSSize::new(frame.size.width, 1.0e7),
        );
        container.setWidthTracksTextView(true);
        layout.addTextContainer(&container);

        let this = Self::alloc(mtm).set_ivars(Ivars {
            storage,
            decorations: RefCell::default(),
            tables: RefCell::default(),
            edited: Cell::default(),
            composing: Cell::default(),
            owner: OnceCell::new(),
        });
        // SAFETY: this is the designated initializer of NSTextView.
        unsafe { msg_send![super(this), initWithFrame: frame, textContainer: &*container] }
    }

    pub fn storage(&self) -> &NSTextStorage {
        &self.ivars().storage
    }

    pub fn set_decorations(&self, decorations: Decorations) {
        self.ivars().decorations.replace(decorations);
        self.setNeedsDisplay(true);
    }

    /// Whether an input method is changing the text.
    pub fn is_composing(&self) -> bool {
        self.ivars().composing.get()
    }

    pub fn set_owner(&self, owner: Box<dyn Owner>) {
        let _ = self.ivars().owner.set(owner);
    }

    /// Marks the cell that another view covers.
    pub fn set_edited(&self, cell: Option<(usize, usize, usize)>) {
        self.ivars().edited.set(cell);
        self.setNeedsDisplay(true);
    }

    /// Where the text of a cell is, in the coordinates of this view.
    pub fn cell_area(&self, table: usize, row: usize, column: usize) -> Option<NSRect> {
        let tables = self.ivars().tables.borrow();
        let table = tables.get(table)?;
        let corner = self.table_corner(table)?;
        table.layout.text_area(corner, row, column)
    }

    fn copy_markdown(&self) -> bool {
        let owner = self.ivars().owner.get();
        let Some(text) = owner.and_then(|o| o.copied(self)) else {
            return false;
        };
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: the static is a valid AppKit constant.
        pasteboard.setString_forType(&NSString::from_str(&text), unsafe {
            NSPasteboardTypeString
        })
    }

    fn click_at(&self, point: NSPoint) -> Option<Click> {
        let tables = self.ivars().tables.borrow();
        for (i, table) in tables.iter().enumerate() {
            if let Some(corner) = self.table_corner(table)
                && let Some((row, column)) = table.layout.cell_at(corner, point)
            {
                return Some(Click::Cell(i, row, column));
            }
        }
        drop(tables);
        // SAFETY: called on the main thread.
        let (layout, container) = unsafe { (self.layoutManager()?, self.textContainer()?) };
        let origin = self.textContainerOrigin();
        let decorations = self.ivars().decorations.borrow();
        let hit = decorations.iter().find(|(range, kind)| {
            if !matches!(kind, Decoration::Checkbox(_)) || range.end > self.storage().length() {
                return false;
            }
            // SAFETY: the range was just checked and the out pointer may be null.
            let glyphs = unsafe {
                layout.glyphRangeForCharacterRange_actualCharacterRange(
                    NSRange::from(range.clone()),
                    ptr::null_mut(),
                )
            };
            let area = layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container);
            let (x, y) = (point.x - origin.x, point.y - origin.y);
            area.origin.x <= x
                && x < area.origin.x + area.size.width
                && area.origin.y <= y
                && y < area.origin.y + area.size.height
        });
        hit.map(|(range, _)| Click::Checkbox(range.start))
    }

    /// Whether the caret is on the first or on the last line on screen.
    pub fn caret_edges(&self) -> (bool, bool) {
        // SAFETY: called on the main thread.
        let parts = unsafe { (self.layoutManager(), self.textContainer()) };
        let (Some(layout), Some(container)) = parts else {
            return (true, true);
        };
        let (caret, length) = (self.selectedRange().location, self.storage().length());
        if length == 0 {
            return (true, true);
        }
        layout.ensureLayoutForTextContainer(&container);
        let bottom = layout.usedRectForTextContainer(&container).size.height;
        let extra = layout.extraLineFragmentRect();
        let line = if caret >= length && extra.size.height > 0.0 {
            extra
        } else {
            let glyph = layout.glyphIndexForCharacterAtIndex(caret.min(length - 1));
            // SAFETY: the glyph exists and the out pointer may be null.
            unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, ptr::null_mut()) }
        };
        (
            line.origin.y < 1.0,
            line.origin.y + line.size.height > bottom - 1.0,
        )
    }

    pub fn set_tables(&self, tables: Vec<PlacedTable>) {
        self.ivars().tables.replace(tables);
        self.setNeedsDisplay(true);
    }

    /// Width that text can use.
    pub fn text_width(&self) -> f64 {
        // SAFETY: called on the main thread.
        let container = unsafe { self.textContainer() };
        container.map_or(0.0, |c| c.size().width - 2.0 * c.lineFragmentPadding())
    }

    /// Top left corner of the space reserved for a table.
    fn table_corner(&self, table: &PlacedTable) -> Option<NSPoint> {
        if table.range.end > self.storage().length() {
            return None; // Not restyled yet.
        }
        // SAFETY: called on the main thread, and the out pointer may be null.
        unsafe {
            let (layout, container) = (self.layoutManager()?, self.textContainer()?);
            let glyph = layout.glyphIndexForCharacterAtIndex(table.range.start);
            if glyph >= layout.numberOfGlyphs() {
                return None;
            }
            let line =
                layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, ptr::null_mut());
            let origin = self.textContainerOrigin();
            Some(NSPoint::new(
                origin.x + container.lineFragmentPadding() + table.layout.indent,
                origin.y + line.origin.y,
            ))
        }
    }

    fn draw_tables(&self, dirty: NSRect) {
        let selection = self.selectedRange();
        let selected = selection.location..selection.location + selection.length;
        for (i, table) in self.ivars().tables.borrow().iter().enumerate() {
            let Some(corner) = self.table_corner(table) else {
                continue;
            };
            let bottom = corner.y + f64::from(table.layout.space());
            if bottom >= dirty.origin.y && corner.y <= dirty.origin.y + dirty.size.height {
                let edited = self.ivars().edited.get();
                let edited = edited.filter(|e| e.0 == i).map(|e| (e.1, e.2));
                let found = (!selected.is_empty())
                    .then(|| table.cell_with(&selected))
                    .flatten();
                table.layout.draw(corner, dirty, edited, found);
            }
        }
    }

    fn draw_decorations(&self, dirty: NSRect) {
        // SAFETY: called on the main thread, with the text system set up in `new`.
        let parts = unsafe { (self.layoutManager(), self.textContainer()) };
        let (Some(layout), Some(container)) = parts else {
            return;
        };
        let decorations = self.ivars().decorations.borrow();
        let length = self.storage().length();
        let origin = self.textContainerOrigin();
        let left = origin.x + container.lineFragmentPadding();
        let width = container.size().width - 2.0 * container.lineFragmentPadding();

        let area = NSRect::new(
            NSPoint::new(dirty.origin.x - origin.x, dirty.origin.y - origin.y),
            dirty.size,
        );
        let glyphs = layout.glyphRangeForBoundingRect_inTextContainer(area, &container);
        // SAFETY: the out pointers may be null.
        let shown =
            unsafe { layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, ptr::null_mut()) };

        for (range, kind) in decorations.iter() {
            // Between an edit and the next restyle, positions can be stale.
            if range.is_empty()
                || range.end > length
                || range.end < shown.location
                || range.start > shown.location + shown.length
            {
                continue;
            }
            // SAFETY: the range was just checked and the out pointer may be null.
            let glyphs = unsafe {
                layout.glyphRangeForCharacterRange_actualCharacterRange(
                    NSRange::from(range.clone()),
                    ptr::null_mut(),
                )
            };
            let mut bounds = layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container);
            bounds.origin.x += origin.x;
            bounds.origin.y += origin.y;
            let middle = bounds.origin.y + bounds.size.height / 2.0;

            match kind {
                Decoration::CodeBlock => {
                    theme::code_background().setFill();
                    let rect = NSRect::new(
                        NSPoint::new(left, bounds.origin.y - 4.0),
                        NSSize::new(width, bounds.size.height + 8.0),
                    );
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0).fill();
                }
                Decoration::Quote => {
                    NSColor::tertiaryLabelColor().setFill();
                    let rect = NSRect::new(
                        NSPoint::new(left, bounds.origin.y),
                        NSSize::new(3.0, bounds.size.height),
                    );
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 1.5, 1.5).fill();
                }
                Decoration::Rule => {
                    NSColor::separatorColor().setFill();
                    let rect =
                        NSRect::new(NSPoint::new(left, middle.floor()), NSSize::new(width, 1.0));
                    NSBezierPath::fillRect(rect);
                }
                Decoration::Bullet => {
                    NSColor::secondaryLabelColor().setFill();
                    let d = (bounds.size.height * 0.28).round();
                    let rect = NSRect::new(
                        NSPoint::new(bounds.origin.x, middle - d / 2.0 + 1.0),
                        NSSize::new(d, d),
                    );
                    NSBezierPath::bezierPathWithOvalInRect(rect).fill();
                }
                Decoration::Checkbox(done) => draw_checkbox(bounds, *done),
            }
        }
    }
}

fn draw_checkbox(bounds: NSRect, done: bool) {
    let side = (bounds.size.height * 0.62).round();
    let x = bounds.origin.x;
    let y = (bounds.origin.y + (bounds.size.height - side) / 2.0).round() + 0.5;
    let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(side, side));
    let square = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
    if !done {
        NSColor::secondaryLabelColor().setStroke();
        square.stroke();
        return;
    }
    NSColor::controlAccentColor().setFill();
    square.fill();
    // The view is flipped: y grows downwards.
    let at = |fx: f64, fy: f64| NSPoint::new(x + side * fx, y + side * fy);
    let tick = NSBezierPath::new();
    tick.moveToPoint(at(0.25, 0.52));
    tick.lineToPoint(at(0.43, 0.70));
    tick.lineToPoint(at(0.75, 0.32));
    tick.setLineWidth(1.5);
    tick.setLineCapStyle(NSLineCapStyle::Round);
    NSColor::whiteColor().setStroke();
    tick.stroke();
}
