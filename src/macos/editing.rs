//! Everything that happens in the text: styling, keys, commands and tables.
//!
//! A `Pane` is a text view with what is known about its contents. There is
//! always the main one; a second, smaller one covers the cell of a table while
//! it is being edited, and its text is copied to the main one at every change.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSBeep, NSEvent, NSModalResponseOK, NSOpenPanel,
    NSParagraphStyleAttributeName, NSTextField, NSTextInputClient, NSTextStorage, NSTextView,
};
use objc2_foundation::{
    NSArray, NSNotFound, NSObject, NSObjectNSDelayedPerforming, NSPoint, NSRange, NSRect,
    NSRunLoopCommonModes, NSSize, NSString,
};
use objc2_uniform_type_identifiers::UTTypeImage;
use pulldown_cmark::Alignment;

use super::document::{MarkdownDocument, font_size, show_error};
use super::format_bar::State;
use super::images;
use super::menu::tr;
use super::settings;
use super::table_view::{PlacedTable, TableLayout, cell_paragraph};
use super::text_view::{Click, EditorView, Owner, PlacedImage};
use super::theme;
use crate::edit::{self, Block, Edit};
use crate::export::{copy_into, image_markdown};
use crate::markdown::{
    Document, Image, Kind, ListMarker, Run, Style, Table, Zone, dirty_range, flag,
};
use crate::table::{Grid, decode_cell, encode_cell};
use crate::wysiwyg::{self, Action, Change, Mark};

/// What a view currently shows.
#[derive(Default)]
struct Shown {
    text: Rc<Vec<u16>>,
    parsed: Rc<Document>,
    runs: Vec<Run>,
    /// Layouts of the drawn tables, kept while nothing about them changes.
    tables: Vec<(Table, Rc<TableLayout>)>,
    /// Whether there are images, whose size depends on the width too.
    has_images: bool,
    /// Text width, font size and generation of the images used for `tables`.
    fit: (f64, f64, u64),
}

pub struct Pane {
    pub view: Retained<EditorView>,
    shown: RefCell<Shown>,
    /// Characters changed since the last restyle.
    pub edited: RefCell<Option<Range<usize>>>,
    /// Marks for the next typed character, if they are not those of the text
    /// around the caret, and the position that they are for.
    typing: RefCell<Option<(usize, Vec<Mark>)>>,
    spot: Option<Spot>,
}

/// Where the cell being edited belongs.
struct Spot {
    table: usize,
    row: usize,
    column: usize,
    alignment: Alignment,
    /// Width that images can have.
    image_limit: f64,
    /// The content of the cell in the main text.
    range: RefCell<Range<usize>>,
}

/// Where to put the caret in a cell.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Start,
    End,
    All,
}

impl Pane {
    pub fn new(view: Retained<EditorView>) -> Rc<Self> {
        Self::with_spot(view, None)
    }

    fn with_spot(view: Retained<EditorView>, spot: Option<Spot>) -> Rc<Self> {
        Rc::new(Pane {
            view,
            shown: RefCell::default(),
            edited: RefCell::default(),
            typing: RefCell::default(),
            spot,
        })
    }

    fn selection(&self) -> Range<usize> {
        let range = self.view.selectedRange();
        if range.location == NSNotFound as usize {
            return 0..0;
        }
        range.location..range.location + range.length
    }

    /// The parsed document and its text, if they are up to date.
    fn contents(&self) -> Option<(Rc<Document>, Rc<Vec<u16>>)> {
        let shown = self.shown.try_borrow().ok()?;
        (shown.text.len() == self.view.storage().length())
            .then(|| (shown.parsed.clone(), shown.text.clone()))
    }

    pub fn parsed(&self) -> Rc<Document> {
        self.shown.borrow().parsed.clone()
    }

    /// Whether tables and images were laid out for another width.
    pub fn is_stale(&self) -> bool {
        self.shown.try_borrow().is_ok_and(|s| {
            (!s.tables.is_empty() || s.has_images) && s.fit.0 != self.view.text_width()
        })
    }

    fn cluster(&self, at: usize) -> Range<usize> {
        if at >= self.view.storage().length() {
            return at..at;
        }
        let range = self
            .view
            .string()
            .rangeOfComposedCharacterSequenceAtIndex(at);
        range.location..range.location + range.length
    }

    fn marks(&self, doc: &Document, text: &[u16]) -> Vec<Mark> {
        let sel = self.selection();
        match &*self.typing.borrow() {
            Some((at, marks)) if *at == sel.start && sel.is_empty() => marks.clone(),
            _ => wysiwyg::marks_of(doc, text, &sel),
        }
    }
}

/// Lets a view call its document without keeping it alive.
pub struct WeakOwner(pub Weak<MarkdownDocument>);

impl Owner for WeakOwner {
    fn clicked(&self, view: &EditorView, click: Option<Click>, event: &NSEvent) -> bool {
        self.0
            .load()
            .is_some_and(|doc| doc.clicked(view, click, event))
    }

    fn copied(&self, view: &EditorView) -> Option<String> {
        self.0.load()?.copied(view)
    }

    fn dropped(&self, view: &EditorView, files: &[PathBuf]) -> bool {
        let Some(doc) = self.0.load() else {
            return false;
        };
        doc.pane_of(view)
            .is_some_and(|pane| doc.insert_images(&pane, files))
    }

    fn find(&self, view: &EditorView, sender: Option<&AnyObject>) -> bool {
        self.0.load().is_some_and(|doc| doc.find(view, sender))
    }
}

/// Settings shared by the main view and by the cells.
pub fn configure(view: &EditorView, document: &MarkdownDocument) {
    view.setRichText(false);
    view.setImportsGraphics(false);
    view.setUsesFontPanel(false);
    view.setUsesFindBar(true);
    view.setContinuousSpellCheckingEnabled(true);
    // These would replace characters that mean something in Markdown.
    view.setAutomaticQuoteSubstitutionEnabled(false);
    view.setAutomaticDashSubstitutionEnabled(false);
    view.setAutomaticTextReplacementEnabled(false);
    view.setAutomaticLinkDetectionEnabled(false);
    view.setDelegate(Some(ProtocolObject::from_ref(document)));
    view.storage()
        .setDelegate(Some(ProtocolObject::from_ref(document)));
    view.set_owner(Box::new(WeakOwner(Weak::new(document))));
}

/// Sets a flag for as long as the value lives.
struct Raised<'a>(&'a Cell<bool>, bool);

impl<'a> Raised<'a> {
    fn new(flag: &'a Cell<bool>) -> Self {
        Raised(flag, flag.replace(true))
    }
}

impl Drop for Raised<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

fn beep() {
    NSBeep();
}

// Styling.
impl MarkdownDocument {
    pub fn main_pane(&self) -> Option<Rc<Pane>> {
        self.ivars().main.get().cloned()
    }

    fn cell_pane(&self) -> Option<Rc<Pane>> {
        self.ivars().cell.borrow().clone()
    }

    /// The pane where the user is typing.
    fn active_pane(&self) -> Option<Rc<Pane>> {
        self.cell_pane().or_else(|| self.main_pane())
    }

    pub fn pane_of(&self, view: &NSTextView) -> Option<Rc<Pane>> {
        [self.cell_pane(), self.main_pane()]
            .into_iter()
            .flatten()
            .find(|pane| {
                let own: &NSTextView = &pane.view;
                ptr::eq(own, view)
            })
    }

    pub fn pane_with(&self, storage: &NSTextStorage) -> Option<Rc<Pane>> {
        [self.cell_pane(), self.main_pane()]
            .into_iter()
            .flatten()
            .find(|pane| ptr::eq(pane.view.storage(), storage))
    }

    fn is_undoing(&self) -> bool {
        self.undoManager()
            .is_some_and(|undo| undo.isUndoing() || undo.isRedoing())
    }

    /// Restyles from scratch, for changes that affect all of the text.
    pub fn restyle_all(&self) {
        for pane in [self.main_pane(), self.cell_pane()].into_iter().flatten() {
            pane.shown.take();
            self.restyle(&pane);
        }
    }

    /// Updates what depends on the window or on the images.
    pub fn restyle_panes(&self) {
        for pane in [self.main_pane(), self.cell_pane()].into_iter().flatten() {
            self.restyle(&pane);
        }
    }

    /// Updates the attributes after an edit or a movement of the caret.
    pub fn restyle(&self, pane: &Rc<Pane>) {
        let view = &pane.view;
        // Text being composed (accents, Asian input) has its own attributes.
        if view.hasMarkedText() {
            return;
        }
        let storage = view.storage();
        let edited = pane.edited.take();
        let source = self.ivars().source.get();
        let size = font_size();
        let selection = pane.selection();
        let caret = (self.ivars().touched.get() && selection.is_empty()).then_some(selection.start);

        let old = pane.shown.take();
        let reuse = edited.is_none() && old.text.len() == storage.length() && !old.text.is_empty();
        let (text, parsed) = if reuse {
            (old.text.clone(), old.parsed.clone())
        } else {
            let string = view.string().to_string();
            let parsed = if pane.spot.is_some() {
                Document::parse_inline(&string)
            } else {
                Document::parse(&string)
            };
            (Rc::new(string.encode_utf16().collect()), Rc::new(parsed))
        };
        let length = text.len();
        if length != storage.length() {
            return; // Not valid Unicode: leave it unstyled.
        }

        let folder = self.folder();
        let find = |image: &Image| images::find(&image.url, folder.as_deref(), self.mtm());
        if !source {
            // Loading an image changes the generation, so it has to be done
            // before using it.
            let cells = parsed.tables().iter().flat_map(|t| &t.rows).flatten();
            for (_, style) in cells.flat_map(|c| &c.pieces) {
                if let Some(image) = &style.image {
                    find(image);
                }
            }
        }
        let fit = (view.text_width(), size, images::generation());
        let mut tables: Vec<(Table, Rc<TableLayout>)> = Vec::new();
        if !source {
            for table in parsed.tables() {
                let known = old.tables.iter().find(|(t, _)| t.looks_like(table));
                let layout = match known {
                    Some((_, layout)) if old.fit == fit => layout.clone(),
                    _ => Rc::new(TableLayout::new(table, fit.0, size, &find, self.mtm())),
                };
                tables.push((table.clone(), layout));
            }
        }
        let heights: Vec<u32> = tables.iter().map(|(_, layout)| layout.space()).collect();

        let mut runs = if source {
            vec![Run {
                len: length,
                style: Style::default(),
            }]
        } else {
            parsed.runs(caret, &heights)
        };
        let mut placed: Vec<PlacedImage> = Vec::new();
        let mut at = 0;
        for run in &mut runs {
            if let Some(image) = run.style.image.clone() {
                let limit = match &pane.spot {
                    Some(spot) => spot.image_limit,
                    None => fit.0 - theme::block_indent(&run.style.paragraph) - 8.0,
                };
                let limit = limit.max(24.0);
                let found = find(&image);
                let label = image_label(&image);
                let size = match &found {
                    Some(found) => images::fit(found, limit),
                    None => theme::label_size(&label, limit),
                };
                run.style.room = size;
                placed.push(PlacedImage {
                    at,
                    size,
                    image: found,
                    label,
                });
            }
            at += run.len;
        }
        let has_images = !placed.is_empty();
        let mut dirty = dirty_range(&old.text, &old.runs, &text, &runs);
        // An empty edit is a deletion, which leaves nothing to restyle.
        if let Some(edited) = edited.filter(|e| !e.is_empty()) {
            dirty = if dirty.is_empty() {
                edited
            } else {
                dirty.start.min(edited.start)..dirty.end.max(edited.end)
            };
        }
        let dirty = dirty.start.min(length)..dirty.end.min(length);

        if !dirty.is_empty() {
            storage.beginEditing();
            let mut at = 0;
            for run in &runs {
                let range = at.max(dirty.start)..(at + run.len).min(dirty.end);
                at += run.len;
                if !range.is_empty() {
                    let attributes = self.attributes(pane, &run.style, size);
                    // SAFETY: the range is within the storage, and the values
                    // have the types that their keys require.
                    unsafe {
                        storage.setAttributes_range(Some(&attributes), NSRange::from(range));
                    }
                }
            }
            storage.endEditing();
        }
        view.set_decorations(if source {
            Vec::new()
        } else {
            parsed.decorations(caret)
        });
        view.set_images(placed);
        view.set_tables(
            tables
                .iter()
                .map(|(table, layout)| PlacedTable {
                    range: table.range.clone(),
                    cells: table
                        .rows
                        .iter()
                        .map(|row| row.iter().map(|cell| cell.range.clone()).collect())
                        .collect(),
                    layout: layout.clone(),
                })
                .collect(),
        );
        pane.shown.replace(Shown {
            text,
            parsed,
            runs,
            tables,
            has_images,
            fit,
        });
        let moved = pane
            .typing
            .borrow()
            .as_ref()
            .is_some_and(|(at, _)| selection != (*at..*at));
        if moved {
            pane.typing.take();
        }
        if pane.spot.is_none() {
            self.place_cell();
        }
        self.update_state();
    }

    fn attributes(&self, pane: &Pane, style: &Style, size: f64) -> Retained<theme::Attributes> {
        if self.ivars().source.get() {
            return theme::source(size);
        }
        let Some(spot) = &pane.spot else {
            return theme::formatted(style, size, self.mtm());
        };
        let mut style = style.clone();
        if spot.row == 0 {
            style.flags |= flag::BOLD;
        }
        let attributes = theme::formatted(&style, size, self.mtm());
        // SAFETY: a paragraph style is the documented value of this key.
        unsafe {
            theme::set(
                &attributes,
                NSParagraphStyleAttributeName,
                &cell_paragraph(spot.alignment),
            );
        }
        attributes
    }

    /// Makes the formatting bar, and the next typed character, reflect the
    /// text at the caret.
    pub fn update_state(&self) {
        let (Some(bar), Some(pane)) = (self.ivars().bar.get(), self.active_pane()) else {
            return;
        };
        let Some((doc, text)) = pane.contents() else {
            return;
        };
        let sel = pane.selection();
        let source = self.ivars().source.get();
        let paragraph = doc.paragraph_at(sel.start);
        let marks = if source {
            Vec::new()
        } else {
            pane.marks(&doc, &text)
        };
        let within = |kind| {
            if source {
                doc.enclosing(kind, &sel).is_some()
            } else {
                wysiwyg::has_kind(&marks, kind)
            }
        };
        bar.update(&State {
            heading: paragraph.heading,
            bold: within(Kind::Bold),
            italic: within(Kind::Italic),
            underline: within(Kind::Underline),
            strike: within(Kind::Strike),
            code: within(Kind::Code),
            list: match paragraph.marker {
                ListMarker::None => None,
                ListMarker::Bullet => Some(Block::Bullet),
                ListMarker::Number(_) => Some(Block::Number),
                ListMarker::Task => Some(Block::Task),
            },
            quote: paragraph.quote > 0,
            source,
        });
        if pane.view.hasMarkedText() {
            return;
        }
        let mut style = Style {
            flags: marks.iter().fold(0, |flags, m| flags | m.kind.flags()),
            paragraph,
            ..Default::default()
        };
        // The height of a drawn table is not for text.
        style.paragraph.space = 0;
        if paragraph.code {
            style.flags |= flag::MONO;
        }
        let attributes = self.attributes(&pane, &style, font_size());
        // SAFETY: the values have the types that their keys require.
        unsafe { pane.view.setTypingAttributes(&attributes) };
    }
}

// What AppKit reports.
impl MarkdownDocument {
    pub fn text_changed(&self, pane: &Rc<Pane>) {
        self.ivars().touched.set(true);
        self.restyle(pane);
        if pane.spot.is_some() {
            self.commit_cell(pane);
        } else if !self.ivars().committing.get() {
            self.reload_cell();
        }
    }

    pub fn selection_changed(&self, pane: &Rc<Pane>) {
        // While text is being replaced the selection changes first; the
        // restyle then happens in `text_changed`.
        if pane.edited.borrow().is_some() {
            return;
        }
        self.ivars().touched.set(true);
        self.restyle(pane);
        if pane.spot.is_some() || self.cell_pane().is_some() || self.ivars().raw.get() {
            return;
        }
        let caret = pane.selection();
        let in_table = caret.is_empty()
            && !self.ivars().source.get()
            && pane.parsed().zones().get(caret.start) == Some(&Zone::Table);
        if in_table {
            self.later(sel!(mdeEnterTable:));
        }
    }

    /// Calls a method at the next turn of the run loop, once.
    pub fn later(&self, method: Sel) {
        // SAFETY: every method passed here exists and takes one object.
        unsafe {
            NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(self, method, None);
            let modes = NSArray::from_slice(&[NSRunLoopCommonModes]);
            self.performSelector_withObject_afterDelay_inModes(method, None, 0.0, &modes);
        }
    }

    pub fn adjusted_selection(&self, pane: &Pane, old: NSRange, new: NSRange) -> NSRange {
        let ivars = self.ivars();
        let busy = ivars.raw.get()
            || ivars.source.get()
            || pane.view.is_composing()
            || pane.edited.try_borrow().map_or(true, |e| e.is_some())
            || self.is_undoing();
        if busy || new.location == NSNotFound as usize || old.location == NSNotFound as usize {
            return new;
        }
        let Some((doc, text)) = pane.contents() else {
            return new;
        };
        if pane.spot.is_none() {
            ivars.came_from.set(old.location);
        }
        let range = |r: NSRange| r.location..r.location + r.length;
        let cluster = |at| pane.cluster(at);
        wysiwyg::adjust_selection(&doc, &text, range(old), range(new), &cluster).into()
    }

    /// Returns whether AppKit should go on with a change. If not, it has been
    /// made here in a way that keeps the syntax valid.
    pub fn allows_change(&self, pane: &Rc<Pane>, range: NSRange, new: Option<&NSString>) -> bool {
        let ivars = self.ivars();
        let plain = ivars.raw.get()
            || ivars.source.get()
            || pane.view.is_composing()
            || pane.view.hasMarkedText()
            || self.is_undoing();
        let (false, Some(new)) = (plain, new) else {
            return true;
        };
        let Some((doc, text)) = pane.contents() else {
            return true;
        };
        let sel = range.location..range.location + range.length;
        if sel.end > text.len() {
            return true;
        }
        let insert: Vec<u16> = new.to_string().encode_utf16().collect();
        if pane.spot.is_none() {
            if sel.is_empty()
                && let Some((new, caret)) = wysiwyg::beside_table(&doc, &text, sel.start, &insert)
            {
                let caret = sel.start + caret;
                self.perform(
                    pane,
                    Edit {
                        range: sel,
                        text: new,
                        selection: caret..caret,
                    },
                );
                return false;
            }
            let inside = |b: &Range<usize>| b.start <= sel.start && sel.end < b.end;
            if doc.zones().get(sel.start) == Some(&Zone::Table) && doc.blocks().iter().any(inside) {
                return true;
            }
        }
        let marks = pane
            .typing
            .borrow()
            .as_ref()
            .filter(|(at, _)| sel == (*at..*at))
            .map(|(_, marks)| marks.clone());
        match wysiwyg::replace(&doc, &text, sel, &insert, marks) {
            Some(change) => {
                self.perform_change(pane, change);
                false
            }
            None => true,
        }
    }

    /// Handles a key in the formatted view. Returns `false` for the default.
    pub fn key(&self, pane: &Rc<Pane>, command: Sel) -> bool {
        let Some((doc, text)) = pane.contents() else {
            return false;
        };
        let sel = pane.selection();
        if self.ivars().source.get() {
            if command != sel!(insertNewline:) || doc.paragraph_at(sel.start).code {
                return false;
            }
            let edit = edit::continue_list(&text, sel);
            return edit.map(|edit| self.perform(pane, edit)).is_some();
        }
        if pane.spot.is_some() && self.cell_key(pane, command, &sel, text.len()) {
            return true;
        }
        let cluster = |at| pane.cluster(at);
        if command == sel!(deleteBackward:) && sel.is_empty() {
            let action = wysiwyg::backspace(&doc, &text, sel.start, &cluster);
            return self.act(pane, &doc, &text, action);
        }
        if command == sel!(deleteForward:) && sel.is_empty() {
            let action = wysiwyg::delete_forward(&doc, &text, sel.start, &cluster);
            return self.act(pane, &doc, &text, action);
        }
        if pane.spot.is_some() {
            return false;
        }
        if command == sel!(insertNewline:) {
            let edit = wysiwyg::newline(&doc, &text, sel);
            return edit.map(|edit| self.perform(pane, edit)).is_some();
        }
        if command == sel!(insertTab:) || command == sel!(insertBacktab:) {
            let edit = edit::indent_item(&text, sel, command == sel!(insertTab:));
            return edit.map(|edit| self.perform(pane, edit)).is_some();
        }
        // The way out of a code block at the end of the file.
        let forward = command == sel!(moveDown:)
            || (command == sel!(moveRight:) && text.get(sel.end) == Some(&10));
        if forward && sel.is_empty() && wysiwyg::needs_last_line(&doc, &text, sel.start) {
            self.add_last_line(pane, text.len());
            return true;
        }
        false
    }

    fn act(&self, pane: &Rc<Pane>, doc: &Document, text: &[u16], action: Action) -> bool {
        match action {
            Action::Default => return false,
            Action::Edit(edit) => self.perform(pane, edit),
            Action::Move(at) => pane.view.setSelectedRange(NSRange::new(at, 0)),
            Action::Delete(range) => match wysiwyg::replace(doc, text, range.clone(), &[], None) {
                Some(change) => self.perform_change(pane, change),
                None => self.perform(
                    pane,
                    Edit {
                        selection: range.start..range.start,
                        range,
                        text: Vec::new(),
                    },
                ),
            },
        }
        true
    }

    fn add_last_line(&self, pane: &Rc<Pane>, length: usize) {
        self.perform(
            pane,
            Edit {
                range: length..length,
                text: vec![10],
                selection: length + 1..length + 1,
            },
        );
    }

    /// Makes an undoable edit, exactly as given.
    fn perform(&self, pane: &Rc<Pane>, edit: Edit) {
        let _raw = Raised::new(&self.ivars().raw);
        let view = &pane.view;
        let range = NSRange::from(edit.range);
        let new = NSString::from_str(&String::from_utf16_lossy(&edit.text));
        view.breakUndoCoalescing();
        if view.shouldChangeTextInRange_replacementString(range, Some(&new)) {
            view.storage()
                .replaceCharactersInRange_withString(range, &new);
            view.didChangeText();
            let length = view.storage().length();
            let selection = edit.selection.start.min(length)..edit.selection.end.min(length);
            view.setSelectedRange(NSRange::from(selection));
        }
    }

    fn perform_change(&self, pane: &Rc<Pane>, change: Change) {
        let caret = change.edit.selection.end;
        self.perform(pane, change.edit);
        self.set_typing(pane, caret, change.marks);
        pane.view.scrollRangeToVisible(NSRange::new(caret, 0));
    }

    /// Remembers the marks for the next character, if they are not obvious.
    fn set_typing(&self, pane: &Pane, caret: usize, marks: Vec<Mark>) {
        let kinds = |marks: &[Mark]| {
            let mut kinds: Vec<Kind> = marks.iter().map(|m| m.kind).collect();
            kinds.sort();
            kinds
        };
        let natural = wysiwyg::marks_at(&pane.parsed(), caret);
        let typing = (kinds(&natural) != kinds(&marks)).then_some((caret, marks));
        pane.typing.replace(typing);
        self.update_state();
    }
}

// Commands.
impl MarkdownDocument {
    pub fn toggle_style(&self, kind: Kind, open: &str, close: &str) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let Some((doc, text)) = pane.contents() else {
            return;
        };
        let sel = pane.selection();
        if self.ivars().source.get() {
            let edit = match doc.enclosing(kind, &sel) {
                Some(element) => edit::unwrap(&text, sel, element),
                None => edit::toggle_inline(&text, sel, open, close),
            };
            self.perform(&pane, edit);
        } else if sel.is_empty() {
            // The style is for what is typed next.
            let mut marks = pane.marks(&doc, &text);
            if wysiwyg::has_kind(&marks, kind) {
                marks.retain(|m| m.kind != kind);
            } else {
                marks.push(Mark::new(kind));
            }
            self.set_typing(&pane, sel.start, marks);
        } else if let Some(edit) = wysiwyg::toggle(&doc, &text, sel, kind) {
            self.perform(&pane, edit);
        } else {
            beep();
        }
        // Clicking a button switches it on or off, even when nothing changed.
        self.update_state();
    }

    /// Runs a command on whole lines, which cells do not have.
    pub fn edit_lines(&self, command: impl FnOnce(&[u16], Range<usize>) -> Edit) {
        if let Some(pane) = self.main_pane()
            && self.cell_pane().is_none()
            && let Some((_, text)) = pane.contents()
        {
            self.perform(&pane, command(&text, pane.selection()));
            // Out of the hidden start of the line.
            let sel = pane.view.selectedRange();
            let settled = self.adjusted_selection(&pane, sel, sel);
            if settled != sel {
                pane.view.setSelectedRange(settled);
            }
        }
        self.update_state();
    }

    pub fn is_in_cell(&self) -> bool {
        self.ivars().cell.borrow().is_some()
    }

    /// Asks for the address of a link.
    pub fn ask_link(&self) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let Some((doc, text)) = pane.contents() else {
            return;
        };
        let sel = pane.selection();
        if self.ivars().source.get() {
            self.perform(&pane, edit::insert_link(&text, sel));
            return;
        }
        let known = doc
            .enclosing(Kind::Link, &sel)
            .and_then(|link| doc.url_at(link.inner().start));
        self.ask(
            tr("Link", "Link"),
            tr(
                "Address. Leave it empty to remove the link.",
                "Indirizzo. Lascialo vuoto per togliere il link.",
            ),
            known.as_deref().unwrap_or_default(),
            move |this, url| {
                // The text may have changed while the sheet was open.
                let Some((doc, text)) = pane.contents() else {
                    return;
                };
                if sel.end <= text.len()
                    && let Some(edit) = wysiwyg::set_link(&doc, &text, sel.clone(), url)
                {
                    this.perform(&pane, edit);
                }
            },
        );
    }

    /// Asks for image files to insert.
    pub fn ask_image(&self) {
        let (Some(pane), Some(window)) = (self.active_pane(), self.windowForSheet()) else {
            return;
        };
        let panel = NSOpenPanel::openPanel(self.mtm());
        // SAFETY: the static is a valid constant.
        panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeImage }]));
        panel.setAllowsMultipleSelection(true);
        let this = objc2::Message::retain(self);
        let handler = {
            let panel = panel.clone();
            RcBlock::new(move |response| {
                if response == NSModalResponseOK {
                    let files: Vec<PathBuf> = panel
                        .URLs()
                        .iter()
                        .filter_map(|url| Some(PathBuf::from(url.path()?.to_string())))
                        .collect();
                    // Another sheet may be needed.
                    panel.orderOut(None);
                    this.insert_images(&pane, &files);
                }
            })
        };
        panel.beginSheetModalForWindow_completionHandler(&window, &handler);
    }

    /// Inserts images in place of the selection. Returns whether it is done.
    fn insert_images(&self, pane: &Rc<Pane>, files: &[PathBuf]) -> bool {
        let Some((doc, text)) = pane.contents() else {
            return false;
        };
        let sel = pane.selection();
        let source = self.ivars().source.get();
        let on_table = pane.spot.is_none() && doc.zones().get(sel.start) == Some(&Zone::Table);
        if sel.end > text.len() || (on_table && !source) {
            beep(); // Images go in the cells, one at a time.
            return true;
        }
        let folder = self.folder();
        let mut copies = Vec::new();
        if settings::copies_images() {
            let Some(folder) = &folder else {
                self.save_and_insert(files);
                return true;
            };
            for file in files {
                match copy_into(folder, file) {
                    Ok(copy) => copies.push(copy),
                    Err(error) => {
                        let message = format!("{}: {error}", file.display());
                        let window = self.windowForSheet();
                        show_error(&message, window.as_deref(), self.mtm());
                        return true;
                    }
                }
            }
        }
        let files = if copies.is_empty() { files } else { &copies };
        let images: Vec<String> = files
            .iter()
            .map(|file| image_markdown(file, folder.as_deref()))
            .collect();
        let mut new: Vec<u16> = images.join(" ").encode_utf16().collect();
        let mut caret = new.len();
        if !source {
            if pane.spot.is_none()
                && sel.is_empty()
                && let Some(beside) = wysiwyg::beside_table(&doc, &text, sel.start, &new)
            {
                (new, caret) = beside;
            }
            let marks = Some(Vec::new());
            if caret == new.len()
                && let Some(change) = wysiwyg::replace(&doc, &text, sel.clone(), &new, marks)
            {
                self.perform(pane, change.edit);
                return true;
            }
        }
        let caret = sel.start + caret;
        self.perform(
            pane,
            Edit {
                range: sel,
                text: new,
                selection: caret..caret,
            },
        );
        true
    }

    /// A document without a file has no folder for the images: saves it first.
    fn save_and_insert(&self, files: &[PathBuf]) {
        self.ivars().waiting.replace(files.to_vec());
        // SAFETY: the method has the signature that NSDocument expects.
        unsafe {
            self.saveDocumentWithDelegate_didSaveSelector_contextInfo(
                Some(self),
                Some(sel!(mdeDocument:didSave:contextInfo:)),
                ptr::null_mut(),
            );
        }
    }

    /// Goes on after the document has been saved.
    pub fn insert_waiting(&self, files: &[PathBuf]) {
        if !files.is_empty()
            && self.fileURL().is_some()
            && let Some(pane) = self.active_pane()
        {
            self.insert_images(&pane, files);
        }
    }

    /// Asks for a line number and selects that line.
    pub fn ask_line(&self) {
        self.end_cell(true);
        self.ask(
            tr("Select Line", "Seleziona riga"),
            tr("Line number:", "Numero di riga:"),
            "",
            |this, answer| {
                let Some(pane) = this.main_pane() else { return };
                let Some((_, text)) = pane.contents() else {
                    return;
                };
                let number = answer.trim().parse().ok();
                if let Some(line) = number.and_then(|n| edit::line_range(&text, n)) {
                    let range = NSRange::from(line);
                    pane.view.setSelectedRange(range);
                    pane.view.scrollRangeToVisible(range);
                }
            },
        );
    }

    /// Shows a sheet with a text field.
    fn ask(
        &self,
        title: &str,
        message: &str,
        value: &str,
        then: impl Fn(&MarkdownDocument, &str) + 'static,
    ) {
        let Some(window) = self.windowForSheet() else {
            return;
        };
        let mtm = self.mtm();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(message));
        alert.addButtonWithTitle(&NSString::from_str("OK"));
        alert.addButtonWithTitle(&NSString::from_str(tr("Cancel", "Annulla")));
        let field = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 24.0)),
        );
        field.setStringValue(&NSString::from_str(value));
        alert.setAccessoryView(Some(&field));
        alert.window().setInitialFirstResponder(Some(&field));
        let this = objc2::Message::retain(self);
        let handler = RcBlock::new(move |response| {
            if response == NSAlertFirstButtonReturn {
                then(&this, &field.stringValue().to_string());
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
    }

    fn clicked(&self, view: &EditorView, click: Option<Click>, event: &NSEvent) -> bool {
        let Some(main) = self.main_pane() else {
            return false;
        };
        if !ptr::eq(&*main.view, view) {
            return false;
        }
        match click {
            Some(Click::Cell(table, row, column)) => {
                let Some(cell) = self.begin_cell(table, row, column, Place::End) else {
                    return false;
                };
                // The cell puts the caret where the click was.
                cell.view.mouseDown(event);
                true
            }
            Some(Click::Checkbox(at)) => {
                self.end_cell(true);
                let Some((_, text)) = main.contents() else {
                    return false;
                };
                let Some(state) = text.get(at + 1) else {
                    return false;
                };
                let new = if *state == u16::from(b' ') {
                    b'x'
                } else {
                    b' '
                };
                self.perform(
                    &main,
                    Edit {
                        range: at + 1..at + 2,
                        text: vec![u16::from(new)],
                        selection: main.selection(),
                    },
                );
                true
            }
            None => {
                self.end_cell(true);
                false
            }
        }
    }

    fn copied(&self, view: &EditorView) -> Option<String> {
        if self.ivars().source.get() {
            return None;
        }
        let pane = self.pane_of(view)?;
        let (doc, text) = pane.contents()?;
        let sel = pane.selection();
        (!sel.is_empty()).then(|| String::from_utf16_lossy(&wysiwyg::copy(&doc, &text, sel)))
    }

    fn find(&self, view: &EditorView, sender: Option<&AnyObject>) -> bool {
        let Some(main) = self.main_pane() else {
            return false;
        };
        if ptr::eq(&*main.view, view) {
            return false;
        }
        self.end_cell(true);
        // SAFETY: the sender is the one that AppKit has just passed.
        unsafe { main.view.performTextFinderAction(sender) };
        true
    }
}

// Tables.
impl MarkdownDocument {
    /// The caret has moved into a table: goes on in the nearest cell.
    pub fn enter_table(&self) {
        let Some(main) = self.main_pane() else { return };
        let caret = main.selection();
        let doc = main.parsed();
        let inside = doc.zones().get(caret.start) == Some(&Zone::Table);
        if !inside || !caret.is_empty() || self.is_in_cell() || self.ivars().source.get() {
            return;
        }
        let Some(index) = doc
            .tables()
            .iter()
            .position(|t| caret.start <= t.range.end + 1)
        else {
            return;
        };
        let table = &doc.tables()[index];
        let at_caret = table.rows.iter().enumerate().find_map(|(r, row)| {
            let c = row
                .iter()
                .position(|c| c.range.start <= caret.start && caret.start <= c.range.end)?;
            Some((r, c))
        });
        let last = (table.rows.len() - 1, table.columns.len() - 1);
        let from_below = self.ivars().came_from.get() > table.range.end;
        let (row, column) = match at_caret {
            Some(cell) => cell,
            None if from_below => last,
            None => (0, 0),
        };
        self.begin_cell(index, row, column, Place::End);
    }

    /// Opens the editor of a cell.
    fn begin_cell(
        &self,
        table: usize,
        row: usize,
        column: usize,
        place: Place,
    ) -> Option<Rc<Pane>> {
        self.end_cell(false);
        let main = self.main_pane()?;
        let (mut doc, mut text) = main.contents()?;
        if doc.tables().get(table)?.rows.get(row)?.get(column)?.missing {
            // Writes the table again, with all of its cells.
            let found = &doc.tables()[table];
            let source = Grid::read(found, &text).write(&line_prefix(&text, found.range.start));
            let start = found.range.start;
            self.perform(
                &main,
                Edit {
                    range: found.range.clone(),
                    text: source.encode_utf16().collect(),
                    selection: start..start,
                },
            );
            (doc, text) = main.contents()?;
        }
        let found = doc.tables().get(table)?;
        let range = found.rows.get(row)?.get(column)?.range.clone();
        let area = main.view.cell_area(table, row, column)?;
        let image_limit = main.shown.borrow().tables.get(table)?.1.image_limit;

        let view = EditorView::new(area, self.mtm());
        configure(&view, self);
        view.setAllowsUndo(false); // The main view does it.
        view.setDrawsBackground(false);
        view.setHorizontallyResizable(false);
        view.setVerticallyResizable(false);
        view.setTextContainerInset(NSSize::new(0.0, 0.0));
        // SAFETY: called on the main thread.
        if let Some(container) = unsafe { view.textContainer() } {
            container.setLineFragmentPadding(0.0);
        }
        let pane = Pane::with_spot(
            view,
            Some(Spot {
                table,
                row,
                column,
                alignment: found.columns[column],
                image_limit,
                range: RefCell::new(range.clone()),
            }),
        );
        self.ivars().cell.replace(Some(pane.clone()));
        {
            let _raw = Raised::new(&self.ivars().raw);
            let content = decode_cell(&String::from_utf16_lossy(&text[range.clone()]));
            pane.view.setString(&NSString::from_str(&content));
            self.restyle(&pane);
            main.view.setSelectedRange(NSRange::new(range.end, 0));
        }
        main.view.addSubview(&pane.view);
        main.view.set_edited(Some((table, row, column)));
        if let Some(window) = main.view.window() {
            window.makeFirstResponder(Some(&pane.view));
        }
        let length = pane.view.storage().length();
        pane.view.setSelectedRange(match place {
            Place::Start => NSRange::new(0, 0),
            Place::End => NSRange::new(length, 0),
            Place::All => NSRange::new(0, length),
        });
        main.view.scrollRectToVisible(area);
        Some(pane)
    }

    /// Closes the editor of a cell, whose text is already in the main view.
    pub fn end_cell(&self, focus: bool) {
        let Some(pane) = self.ivars().cell.take() else {
            return;
        };
        pane.view.setDelegate(None);
        pane.view.storage().setDelegate(None);
        if let Some(main) = self.main_pane() {
            main.view.set_edited(None);
            if focus && let Some(window) = main.view.window() {
                window.makeFirstResponder(Some(&main.view));
            }
        }
        pane.view.removeFromSuperview();
        // It may be in the middle of handling a key.
        self.ivars().retired.replace(Some(pane));
        self.update_state();
    }

    /// Keeps the editor over its cell when the table changes.
    fn place_cell(&self) {
        let (Some(main), Some(cell)) = (self.main_pane(), self.cell_pane()) else {
            return;
        };
        let Some(spot) = &cell.spot else { return };
        if let Some(area) = main.view.cell_area(spot.table, spot.row, spot.column) {
            cell.view.setFrame(area);
        }
    }

    /// Copies the text of the cell to the main view.
    fn commit_cell(&self, cell: &Rc<Pane>) {
        let (Some(main), Some(spot)) = (self.main_pane(), &cell.spot) else {
            return;
        };
        let Some((_, text)) = main.contents() else {
            return;
        };
        let source = encode_cell(&cell.view.string().to_string());
        let source: Vec<u16> = source.encode_utf16().collect();
        let range = spot.range.borrow().clone();
        if range.end > text.len() || text[range.clone()] == source {
            return;
        }
        let _committing = Raised::new(&self.ivars().committing);
        let end = range.start + source.len();
        spot.range.replace(range.start..end);
        self.perform(
            &main,
            Edit {
                range,
                text: source,
                selection: end..end,
            },
        );
        self.place_cell();
    }

    /// The main text has changed by itself, as when undoing.
    fn reload_cell(&self) {
        let (Some(main), Some(cell)) = (self.main_pane(), self.cell_pane()) else {
            return;
        };
        let (Some((doc, text)), Some(spot)) = (main.contents(), &cell.spot) else {
            return;
        };
        let found = doc
            .tables()
            .get(spot.table)
            .and_then(|t| t.rows.get(spot.row)?.get(spot.column));
        let Some(found) = found.filter(|c| !c.missing) else {
            self.end_cell(true);
            return;
        };
        let content = decode_cell(&String::from_utf16_lossy(&text[found.range.clone()]));
        spot.range.replace(found.range.clone());
        if content != cell.view.string().to_string() {
            let _raw = Raised::new(&self.ivars().raw);
            cell.view.setString(&NSString::from_str(&content));
            self.restyle(&cell);
        }
        self.place_cell();
    }

    /// Keys that move between cells.
    fn cell_key(&self, cell: &Rc<Pane>, command: Sel, sel: &Range<usize>, length: usize) -> bool {
        let Some(spot) = &cell.spot else { return false };
        let Some(main) = self.main_pane() else {
            return false;
        };
        let doc = main.parsed();
        let Some(table) = doc.tables().get(spot.table) else {
            return false;
        };
        let (rows, columns) = (table.rows.len(), table.columns.len());
        let (t, row, column) = (spot.table, spot.row, spot.column);
        let next = if column + 1 < columns {
            Some((row, column + 1))
        } else {
            (row + 1 < rows).then_some((row + 1, 0))
        };
        let previous = if column > 0 {
            Some((row, column - 1))
        } else {
            (row > 0).then(|| (row - 1, columns - 1))
        };
        let below = (row + 1 < rows).then_some((row + 1, column));
        let above = (row > 0).then(|| (row - 1, column));
        let go = |to: Option<(usize, usize)>, place, down| {
            match to {
                Some((row, column)) => {
                    self.begin_cell(t, row, column, place);
                }
                None => self.leave_table(down),
            }
            true
        };
        let (first_line, last_line) = cell.view.caret_edges();

        if command == sel!(insertTab:) {
            if next.is_none() {
                self.change_table(|grid, _, _| {
                    grid.insert_row(rows);
                    Some((rows, 0))
                });
                return true;
            }
            go(next, Place::All, true)
        } else if command == sel!(insertBacktab:) {
            previous.is_none() || go(previous, Place::All, false)
        } else if command == sel!(insertNewline:) {
            go(below, Place::End, true)
        } else if command == sel!(cancelOperation:) {
            go(None, Place::End, true)
        } else if command == sel!(moveDown:) && last_line {
            go(below, Place::End, true)
        } else if command == sel!(moveUp:) && first_line {
            go(above, Place::End, false)
        } else if command == sel!(moveRight:) && *sel == (length..length) {
            go(next, Place::Start, true)
        } else if command == sel!(moveLeft:) && *sel == (0..0) {
            go(previous, Place::End, false)
        } else {
            command == sel!(deleteBackward:) && *sel == (0..0)
        }
    }

    /// Goes on in the text before or after the table.
    fn leave_table(&self, below: bool) {
        let Some(main) = self.main_pane() else { return };
        let index = self
            .cell_pane()
            .and_then(|cell| cell.spot.as_ref().map(|spot| spot.table));
        self.end_cell(true);
        let Some((doc, text)) = main.contents() else {
            return;
        };
        let Some(table) = index.and_then(|i| doc.tables().get(i)) else {
            return;
        };
        let newline = |u: &u16| *u == 10;
        if below {
            match text[table.range.end..].iter().position(newline) {
                Some(i) => {
                    let after = table.range.end + i + 1;
                    main.view.setSelectedRange(NSRange::new(after, 0));
                }
                None => self.add_last_line(&main, text.len()),
            }
        } else {
            match text[..table.range.start].iter().rposition(newline) {
                Some(i) => main.view.setSelectedRange(NSRange::new(i, 0)),
                None => self.perform(
                    &main,
                    Edit {
                        range: 0..0,
                        text: vec![10],
                        selection: 0..0,
                    },
                ),
            }
        }
        main.view.scrollRangeToVisible(main.view.selectedRange());
    }

    /// Changes the structure of the table being edited. The closure returns
    /// the cell to go to, or `None` to delete the table.
    pub fn change_table(
        &self,
        change: impl FnOnce(&mut Grid, usize, usize) -> Option<(usize, usize)>,
    ) {
        let (Some(main), Some(cell)) = (self.main_pane(), self.cell_pane()) else {
            return;
        };
        let (Some((doc, text)), Some(spot)) = (main.contents(), &cell.spot) else {
            return;
        };
        let Some(table) = doc.tables().get(spot.table) else {
            return;
        };
        let mut grid = Grid::read(table, &text);
        let target = change(&mut grid, spot.row, spot.column);
        self.end_cell(true);
        let start = table.range.start;
        let source = match target {
            Some(_) => grid.write(&line_prefix(&text, start)),
            None => String::new(),
        };
        self.perform(
            &main,
            Edit {
                range: table.range.clone(),
                text: source.encode_utf16().collect(),
                selection: start..start,
            },
        );
        if let Some((row, column)) = target {
            self.begin_cell(spot.table, row, column, Place::End);
        }
    }

    pub fn insert_table(&self) {
        let Some(main) = self.main_pane() else { return };
        let Some((doc, text)) = main.contents() else {
            return;
        };
        let caret = main.selection().end;
        if self.is_in_cell() || self.ivars().source.get() || doc.paragraph_at(caret).code {
            beep();
            return;
        }
        let newline = |u: &u16| *u == 10;
        let start = text[..caret].iter().rposition(newline).map_or(0, |i| i + 1);
        let end = text[caret..]
            .iter()
            .position(newline)
            .map_or(text.len(), |i| caret + i);
        // Tables need an empty line on both sides.
        let empty = start == end;
        let follows_text = start >= 2 && text[start - 2] != 10;
        let before = match (empty, follows_text) {
            (false, _) => "\n\n",
            (true, true) => "\n",
            (true, false) => "",
        };
        let after = match text.get(end + 1) {
            None if end == text.len() => "\n",
            Some(&u) if u != 10 => "\n",
            _ => "",
        };
        let table = Grid::new(3, 3).write("");
        let at = end + before.len();
        self.perform(
            &main,
            Edit {
                range: end..end,
                text: format!("{before}{table}{after}").encode_utf16().collect(),
                selection: end..end,
            },
        );
        let doc = main.parsed();
        if let Some(index) = doc.tables().iter().position(|t| t.range.start == at) {
            self.begin_cell(index, 0, 0, Place::Start);
        }
    }
}

/// What to show in place of an image that is not available.
fn image_label(image: &Image) -> String {
    if !image.alt.trim().is_empty() {
        return image.alt.replace('\n', " ");
    }
    let name = image.url.rsplit('/').next().unwrap_or_default();
    if name.is_empty() || image.url.starts_with("data:") {
        tr("Image", "Immagine").to_string()
    } else {
        name.to_string()
    }
}

/// What the lines of a table begin with, when it is in a quote or in a list.
fn line_prefix(text: &[u16], start: usize) -> String {
    let line = text[..start]
        .iter()
        .rposition(|&u| u == 10)
        .map_or(0, |i| i + 1);
    String::from_utf16_lossy(&text[line..start])
        .chars()
        .map(|c| if c == '>' { '>' } else { ' ' })
        .collect()
}
