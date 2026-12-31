//! A Markdown file and its window.
//!
//! `NSDocument` provides opening, autosaving, versions, renaming, tabs and
//! recent files; this class adds the editor and the exports.

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSControlStateValueOff, NSControlStateValueOn, NSDocument, NSDocumentController, NSMenuItem,
    NSModalResponseOK, NSPopUpButton, NSSavePanel, NSScrollView, NSTextDelegate, NSTextField,
    NSTextInputClient, NSTextStorage, NSTextStorageDelegate, NSTextStorageEditActions, NSTextView,
    NSTextViewDelegate, NSViewFrameDidChangeNotification, NSWindow, NSWindowController,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSError, NSInteger, NSNotFound, NSNotification, NSNotificationCenter,
    NSObject, NSObjectNSDelayedPerforming, NSObjectProtocol, NSPoint, NSRange, NSRect,
    NSRunLoopCommonModes, NSSize, NSString, NSURL, NSUserDefaults, ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use super::format_bar::{FormatBar, State};
use super::menu::tr;
use super::print::PrintJob;
use super::table_view::{PlacedTable, TableLayout};
use super::text_view::EditorView;
use super::theme;
use crate::edit::{self, Block, Edit};
use crate::export;
use crate::markdown::{Document, ListMarker, Run, Style, Table, dirty_range, flag};

const BOM: &str = "\u{feff}";

/// What the editor currently shows.
#[derive(Default)]
struct Shown {
    text: Vec<u16>,
    parsed: Document,
    runs: Vec<Run>,
    /// Layouts of the drawn tables, kept while nothing about them changes.
    tables: Vec<(Table, Rc<TableLayout>)>,
    /// Text width and font size used for `tables`.
    fit: (f64, f64),
}

#[derive(Default)]
pub struct Ivars {
    /// Contents read from disk, until there is a view to put them in.
    loaded: RefCell<String>,
    has_bom: Cell<bool>,
    view: OnceCell<Retained<EditorView>>,
    bar: OnceCell<FormatBar>,
    shown: RefCell<Shown>,
    /// Characters changed since the last restyle.
    edited: RefCell<Option<Range<usize>>>,
    source: Cell<bool>,
    /// Set once the user clicks or types. Until then no syntax is revealed, so
    /// that a file that was just opened can be read as it is.
    touched: Cell<bool>,
    job: RefCell<Option<Retained<PrintJob>>>,
}

define_class!(
    // SAFETY: the overridden methods follow the NSDocument contract.
    #[unsafe(super(NSDocument))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarkdownDocument"] // Also in Info.plist.
    #[ivars = Ivars]
    pub struct MarkdownDocument;

    unsafe impl NSObjectProtocol for MarkdownDocument {}

    impl MarkdownDocument {
        #[unsafe(method_id(init))]
        fn init(this: Allocated<Self>) -> Retained<Self> {
            let this = this.set_ivars(Ivars::default());
            unsafe { msg_send![super(this), init] }
        }

        #[unsafe(method(autosavesInPlace))]
        fn autosaves_in_place() -> bool {
            true
        }

        #[unsafe(method(makeWindowControllers))]
        fn make_window_controllers(&self) {
            self.make_window();
        }

        #[unsafe(method_id(dataOfType:error:))]
        fn data(&self, _type: &NSString, _error: *mut *mut NSError) -> Option<Retained<NSData>> {
            if let Some(view) = self.ivars().view.get() {
                view.breakUndoCoalescing();
            }
            let mut text = self.text();
            if self.ivars().has_bom.get() {
                text.insert_str(0, BOM);
            }
            Some(NSData::with_bytes(text.as_bytes()))
        }

        #[unsafe(method(readFromData:ofType:error:))]
        fn read(&self, data: &NSData, _type: &NSString, error: *mut *mut NSError) -> bool {
            match String::from_utf8(data.to_vec()) {
                Ok(text) => {
                    self.ivars().has_bom.set(text.starts_with(BOM));
                    self.load(text.strip_prefix(BOM).unwrap_or(&text));
                    true
                }
                Err(_) => {
                    // NSFileReadInapplicableStringEncodingError: AppKit already
                    // has a localized explanation for it.
                    // SAFETY: valid domain; callers expect an autoreleased error.
                    unsafe {
                        if !error.is_null() {
                            *error = Retained::autorelease_ptr(NSError::errorWithDomain_code_userInfo(
                                objc2_foundation::NSCocoaErrorDomain,
                                261,
                                None,
                            ));
                        }
                    }
                    false
                }
            }
        }

        /// Tables depend on the width of the window.
        #[unsafe(method(mdeViewFrameChanged:))]
        fn view_frame_changed(&self, _notification: &NSNotification) {
            let Some(view) = self.ivars().view.get() else {
                return;
            };
            let stale = self
                .ivars()
                .shown
                .try_borrow()
                .is_ok_and(|s| !s.tables.is_empty() && s.fit.0 != view.text_width());
            if stale {
                // The text may be in the middle of its layout, so wait for the
                // next turn of the run loop.
                // SAFETY: the method exists and takes one object.
                unsafe {
                    let update = sel!(mdeUpdateTables:);
                    NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(
                        self, update, None,
                    );
                    let modes = NSArray::from_slice(&[NSRunLoopCommonModes]);
                    self.performSelector_withObject_afterDelay_inModes(update, None, 0.0, &modes);
                }
            }
        }

        #[unsafe(method(mdeUpdateTables:))]
        fn update_tables(&self, _sender: Option<&AnyObject>) {
            self.restyle();
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            let action = item.action();
            if action == Some(sel!(mdeToggleSource:)) {
                item.setState(if self.ivars().source.get() {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            if action == Some(sel!(mdeToggleFormatBar:)) {
                item.setTitle(&NSString::from_str(if bar_hidden() {
                    tr("Show Toolbar", "Mostra barra strumenti")
                } else {
                    tr("Hide Toolbar", "Nascondi barra strumenti")
                }));
            }
            if action == Some(sel!(exportPDF:)) || action == Some(sel!(printDocument:)) {
                !self.is_printing()
            } else {
                unsafe { msg_send![super(self), validateMenuItem: item] }
            }
        }

        #[unsafe(method(mdeToggleSource:))]
        fn toggle_source(&self, _sender: Option<&AnyObject>) {
            let source = &self.ivars().source;
            source.set(!source.get());
            self.restyle_all();
            if let Some(view) = self.ivars().view.get() {
                view.scrollRangeToVisible(view.selectedRange());
            }
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _sender: Option<&AnyObject>) {
            self.set_font_size(font_size() + 1.0);
        }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _sender: Option<&AnyObject>) {
            self.set_font_size(font_size() - 1.0);
        }

        #[unsafe(method(zoomReset:))]
        fn zoom_reset(&self, _sender: Option<&AnyObject>) {
            self.set_font_size(theme::DEFAULT_SIZE);
        }

        #[unsafe(method(mdeToggleBold:))]
        fn toggle_bold(&self, _sender: Option<&AnyObject>) {
            self.toggle_inline(flag::BOLD, "**", "**");
        }

        #[unsafe(method(mdeToggleItalic:))]
        fn toggle_italic(&self, _sender: Option<&AnyObject>) {
            self.toggle_inline(flag::ITALIC, "*", "*");
        }

        #[unsafe(method(mdeToggleUnderline:))]
        fn toggle_underline(&self, _sender: Option<&AnyObject>) {
            self.toggle_inline(flag::UNDERLINE, "<u>", "</u>");
        }

        #[unsafe(method(mdeToggleStrikethrough:))]
        fn toggle_strikethrough(&self, _sender: Option<&AnyObject>) {
            self.toggle_inline(flag::STRIKE, "~~", "~~");
        }

        #[unsafe(method(mdeToggleCode:))]
        fn toggle_code(&self, _sender: Option<&AnyObject>) {
            self.toggle_inline(flag::CODE, "`", "`");
        }

        #[unsafe(method(mdeToggleBulletList:))]
        fn toggle_bullet_list(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_block(text, sel, Block::Bullet));
        }

        #[unsafe(method(mdeToggleNumberedList:))]
        fn toggle_numbered_list(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_block(text, sel, Block::Number));
        }

        #[unsafe(method(mdeToggleTaskList:))]
        fn toggle_task_list(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_block(text, sel, Block::Task));
        }

        #[unsafe(method(mdeToggleQuote:))]
        fn toggle_quote(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_block(text, sel, Block::Quote));
        }

        #[unsafe(method(mdeToggleFormatBar:))]
        fn toggle_format_bar(&self, _sender: Option<&AnyObject>) {
            set_bar_hidden(!bar_hidden(), self.mtm());
        }

        #[unsafe(method(askForLine:))]
        fn ask_for_line(&self, _sender: Option<&AnyObject>) {
            self.ask_line();
        }

        #[unsafe(method(chooseHeading:))]
        fn choose_heading(&self, sender: &NSPopUpButton) {
            let level = sender.selectedTag().clamp(0, 6) as usize;
            self.edit(|text, sel| edit::set_heading(text, sel, level));
        }

        #[unsafe(method(insertLink:))]
        fn insert_link(&self, _sender: Option<&AnyObject>) {
            self.edit(edit::insert_link);
        }

        #[unsafe(method(setHeading:))]
        fn set_heading(&self, sender: &NSMenuItem) {
            let level = sender.tag().clamp(0, 6) as usize;
            self.edit(|text, sel| edit::set_heading(text, sel, level));
        }

        #[unsafe(method(exportHTML:))]
        fn export_html(&self, _sender: Option<&AnyObject>) {
            self.ask_destination("html", |this, url| {
                let Some(path) = url.path() else { return };
                if let Err(error) = std::fs::write(path.to_string(), this.html()) {
                    let window = this.windowForSheet();
                    show_error(&error.to_string(), window.as_deref(), this.mtm());
                }
            });
        }

        #[unsafe(method(exportPDF:))]
        fn export_pdf(&self, _sender: Option<&AnyObject>) {
            self.ask_destination("pdf", |this, url| this.print(Some(url)));
        }

        #[unsafe(method(printDocument:))]
        fn print_document(&self, _sender: Option<&AnyObject>) {
            self.print(None);
        }
    }

    unsafe impl NSTextDelegate for MarkdownDocument {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _notification: &NSNotification) {
            self.ivars().touched.set(true);
            self.restyle();
        }
    }

    unsafe impl NSTextViewDelegate for MarkdownDocument {
        #[unsafe(method(textViewDidChangeSelection:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            // While text is being replaced the selection changes first; the
            // restyle then happens in textDidChange.
            if self.ivars().edited.borrow().is_none() {
                self.ivars().touched.set(true);
                self.restyle();
            }
        }

        #[unsafe(method(textView:doCommandBySelector:))]
        fn do_command(&self, _view: &NSTextView, command: Sel) -> bool {
            command == sel!(insertNewline:) && self.continue_list()
        }

        #[unsafe(method(textView:clickedOnLink:atIndex:))]
        fn clicked_on_link(&self, _view: &NSTextView, link: &AnyObject, _index: usize) -> bool {
            if let Some(link) = link.downcast_ref::<NSString>() {
                self.open_link(&link.to_string());
            }
            true
        }
    }

    unsafe impl NSTextStorageDelegate for MarkdownDocument {
        #[unsafe(method(textStorage:didProcessEditing:range:changeInLength:))]
        fn storage_did_process_editing(
            &self,
            _storage: &NSTextStorage,
            actions: NSTextStorageEditActions,
            range: NSRange,
            delta: NSInteger,
        ) {
            if !actions.contains(NSTextStorageEditActions::EditedCharacters) {
                return;
            }
            let mut new = range.location..range.location + range.length;
            let mut edited = self.ivars().edited.borrow_mut();
            if let Some(old) = edited.take() {
                let end = if old.end > new.start {
                    old.end.saturating_add_signed(delta)
                } else {
                    old.end
                };
                new = old.start.min(new.start)..end.max(new.end);
            }
            *edited = Some(new);
        }
    }
);

impl MarkdownDocument {
    fn make_window(&self) {
        let mtm = self.mtm();
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(720.0, 780.0));

        let view = EditorView::new(frame, mtm);
        view.setMinSize(NSSize::new(0.0, 0.0));
        view.setMaxSize(NSSize::new(1.0e7, 1.0e7));
        view.setVerticallyResizable(true);
        view.setHorizontallyResizable(false);
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        view.setTextContainerInset(NSSize::new(28.0, 24.0));
        view.setRichText(false);
        view.setImportsGraphics(false);
        view.setUsesFontPanel(false);
        view.setAllowsUndo(true);
        view.setUsesFindBar(true);
        view.setIncrementalSearchingEnabled(true);
        view.setContinuousSpellCheckingEnabled(true);
        // These would replace characters that mean something in Markdown.
        view.setAutomaticQuoteSubstitutionEnabled(false);
        view.setAutomaticDashSubstitutionEnabled(false);
        view.setAutomaticTextReplacementEnabled(false);
        view.setAutomaticLinkDetectionEnabled(false);
        view.setDelegate(Some(ProtocolObject::from_ref(self)));
        view.storage()
            .setDelegate(Some(ProtocolObject::from_ref(self)));

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setDocumentView(Some(&view));

        // SAFETY: the window is not released on close, since it is owned by its
        // controller.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                true,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setContentMinSize(NSSize::new(420.0, 240.0));
        window.setContentView(Some(&scroll));
        window.setInitialFirstResponder(Some(&view));
        let bar = FormatBar::new(&window, mtm);
        bar.set_hidden(bar_hidden());
        let _ = self.ivars().bar.set(bar);
        window.center();

        let controller =
            NSWindowController::initWithWindow(NSWindowController::alloc(mtm), Some(&window));
        controller.setWindowFrameAutosaveName(ns_string!("Document"));
        self.addWindowController(&controller);

        // SAFETY: the method exists and takes the notification; AppKit removes
        // the observer by itself.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(mdeViewFrameChanged:),
                Some(NSViewFrameDidChangeNotification),
                Some(&view),
            );
        }
        let _ = self.ivars().view.set(view);
        let text = self.ivars().loaded.take();
        self.load(&text);
    }

    /// Replaces the whole contents with what was read from disk.
    fn load(&self, text: &str) {
        let Some(view) = self.ivars().view.get() else {
            self.ivars().loaded.replace(text.to_string());
            return;
        };
        view.setString(&NSString::from_str(text));
        view.setSelectedRange(NSRange::new(0, 0));
        if let Some(undo) = self.undoManager() {
            undo.removeAllActions();
        }
        self.ivars().touched.set(false);
        self.restyle_all();
    }

    fn text(&self) -> String {
        match self.ivars().view.get() {
            Some(view) => view.string().to_string(),
            None => self.ivars().loaded.borrow().clone(),
        }
    }

    /// Restyles from scratch, for changes that affect all of the text.
    fn restyle_all(&self) {
        self.ivars().shown.take();
        self.restyle();
    }

    /// Updates the attributes after an edit or a caret movement.
    fn restyle(&self) {
        let ivars = self.ivars();
        let Some(view) = ivars.view.get() else { return };
        // Text being composed (accents, Asian input) has its own attributes.
        if view.hasMarkedText() {
            return;
        }
        let storage = view.storage();
        let edited = ivars.edited.take();
        let source = ivars.source.get();
        let size = font_size();
        let selection = view.selectedRange();
        let editing = ivars
            .touched
            .get()
            .then(|| selection.location..selection.location + selection.length);
        let editing = editing.as_ref();

        let old = ivars.shown.take();
        let reuse = edited.is_none() && old.text.len() == storage.length() && !old.text.is_empty();
        let (text, parsed) = if reuse {
            (old.text.clone(), old.parsed)
        } else {
            let string = view.string().to_string();
            let parsed = Document::parse(&string);
            (string.encode_utf16().collect(), parsed)
        };
        let length = text.len();
        if length != storage.length() {
            return; // Not valid Unicode: leave it unstyled.
        }

        let fit = (view.text_width(), size);
        let mut tables: Vec<(Table, Rc<TableLayout>)> = Vec::new();
        if !source {
            for table in parsed.tables() {
                let known = old.tables.iter().find(|(t, _)| t.looks_like(table));
                let layout = match known {
                    Some((_, layout)) if old.fit == fit => layout.clone(),
                    _ => Rc::new(TableLayout::new(table, fit.0, size, self.mtm())),
                };
                tables.push((table.clone(), layout));
            }
        }
        let heights: Vec<u32> = tables.iter().map(|(_, layout)| layout.space()).collect();

        let runs = if source {
            vec![Run {
                len: length,
                style: Style::default(),
            }]
        } else {
            parsed.runs(editing, &heights)
        };
        let mut dirty = dirty_range(&old.text, &old.runs, &text, &runs);
        if let Some(edited) = edited {
            // An empty edit is a deletion, which leaves nothing to restyle.
            if !edited.is_empty() {
                dirty = if dirty.is_empty() {
                    edited
                } else {
                    dirty.start.min(edited.start)..dirty.end.max(edited.end)
                };
            }
        }
        let dirty = dirty.start.min(length)..dirty.end.min(length);

        let attributes = |style: &Style| {
            if source {
                theme::source(size)
            } else {
                theme::formatted(style, size, self.mtm())
            }
        };
        if !dirty.is_empty() {
            storage.beginEditing();
            let mut at = 0;
            for run in &runs {
                let range = at.max(dirty.start)..(at + run.len).min(dirty.end);
                at += run.len;
                if !range.is_empty() {
                    // SAFETY: the range is within the storage, and the values
                    // have the types that their keys require.
                    unsafe {
                        storage.setAttributes_range(
                            Some(&attributes(&run.style)),
                            NSRange::from(range),
                        );
                    }
                }
            }
            storage.endEditing();
        }
        // SAFETY: as above.
        unsafe { view.setTypingAttributes(&attributes(&Style::default())) };
        view.set_decorations(if source {
            Vec::new()
        } else {
            parsed.decorations(editing)
        });
        view.set_tables(
            tables
                .iter()
                .filter(|(table, _)| !table.is_edited(editing))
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
        ivars.shown.replace(Shown {
            text,
            parsed,
            runs,
            tables,
            fit,
        });
        self.update_bar();
    }

    /// Makes the formatting bar reflect the text at the caret.
    fn update_bar(&self) {
        let (Some(bar), Some(view)) = (self.ivars().bar.get(), self.ivars().view.get()) else {
            return;
        };
        let selection = view.selectedRange();
        let sel = selection.location..selection.location + selection.length;
        let shown = self.ivars().shown.borrow();
        let paragraph = shown.parsed.paragraph_at(sel.start);
        let within = |flag| shown.parsed.enclosing(flag, &sel).is_some();
        bar.update(&State {
            heading: paragraph.heading,
            bold: within(flag::BOLD),
            italic: within(flag::ITALIC),
            underline: within(flag::UNDERLINE),
            strike: within(flag::STRIKE),
            code: within(flag::CODE),
            list: match paragraph.marker {
                ListMarker::None => None,
                ListMarker::Bullet => Some(Block::Bullet),
                ListMarker::Number(_) => Some(Block::Number),
                ListMarker::Task => Some(Block::Task),
            },
            quote: paragraph.quote > 0,
            source: self.ivars().source.get(),
        });
    }

    fn set_font_size(&self, size: f64) {
        NSUserDefaults::standardUserDefaults()
            .setDouble_forKey(size.clamp(9.0, 40.0), ns_string!("FontSize"));
        // The size is shared by all windows.
        for document in NSDocumentController::sharedDocumentController(self.mtm()).documents() {
            if let Some(document) = document.downcast_ref::<Self>() {
                document.restyle_all();
            }
        }
    }

    /// Runs a formatting command as a single undoable edit.
    fn edit(&self, command: impl FnOnce(&[u16], Range<usize>) -> Edit) {
        self.try_edit(|text, sel| Some(command(text, sel)));
        // Clicking a button switches it on or off, even when nothing changed.
        self.update_bar();
    }

    /// Returns whether the command produced an edit.
    fn try_edit(&self, command: impl FnOnce(&[u16], Range<usize>) -> Option<Edit>) -> bool {
        let Some(view) = self.ivars().view.get() else {
            return false;
        };
        let selection = view.selectedRange();
        if selection.location == NSNotFound as usize {
            return false;
        }
        let text: Vec<u16> = view.string().to_string().encode_utf16().collect();
        let sel = selection.location..selection.location + selection.length;
        if sel.end > text.len() {
            return false;
        }
        let Some(edit) = command(&text, sel) else {
            return false;
        };
        let range = NSRange::from(edit.range);
        let new = NSString::from_str(&String::from_utf16_lossy(&edit.text));
        if view.shouldChangeTextInRange_replacementString(range, Some(&new)) {
            view.storage()
                .replaceCharactersInRange_withString(range, &new);
            view.didChangeText();
            view.setSelectedRange(NSRange::from(edit.selection));
        }
        true
    }

    fn toggle_inline(&self, flag: u16, open: &str, close: &str) {
        self.edit(|text, sel| {
            let shown = self.ivars().shown.borrow();
            match shown.parsed.enclosing(flag, &sel) {
                Some(element) if shown.text == text => edit::unwrap(text, sel, &element),
                _ => edit::toggle_inline(text, sel, open, close),
            }
        });
    }

    /// Handles Return inside a list.
    fn continue_list(&self) -> bool {
        self.try_edit(|text, sel| {
            let shown = self.ivars().shown.borrow();
            if shown.parsed.paragraph_at(sel.start).code {
                return None;
            }
            edit::continue_list(text, sel)
        })
    }

    /// Asks for a line number and selects that line.
    fn ask_line(&self) {
        let (Some(view), Some(window)) = (self.ivars().view.get(), self.windowForSheet()) else {
            return;
        };
        let mtm = self.mtm();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(tr("Select Line", "Seleziona riga")));
        alert.setInformativeText(&NSString::from_str(tr("Line number:", "Numero di riga:")));
        alert.addButtonWithTitle(&NSString::from_str(tr("Select", "Seleziona")));
        alert.addButtonWithTitle(&NSString::from_str(tr("Cancel", "Annulla")));
        let field = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(200.0, 24.0)),
        );
        alert.setAccessoryView(Some(&field));
        alert.window().setInitialFirstResponder(Some(&field));
        let view = view.clone();
        let handler = RcBlock::new(move |response| {
            if response != NSAlertFirstButtonReturn {
                return;
            }
            let text: Vec<u16> = view.string().to_string().encode_utf16().collect();
            let number = field.stringValue().to_string().trim().parse();
            if let Some(line) = number.ok().and_then(|n| edit::line_range(&text, n)) {
                let range = NSRange::from(line);
                view.setSelectedRange(range);
                view.scrollRangeToVisible(range);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
    }

    fn open_link(&self, link: &str) {
        if let Some(anchor) = link.strip_prefix('#') {
            let anchor = export::percent_decode(anchor).to_lowercase();
            let target = self.ivars().shown.borrow().parsed.heading(&anchor);
            if let (Some(at), Some(view)) = (target, self.ivars().view.get()) {
                view.setSelectedRange(NSRange::new(at, 0));
                view.scrollRangeToVisible(NSRange::new(at, 0));
            }
            return;
        }
        let workspace = NSWorkspace::sharedWorkspace();
        let lower = link.to_lowercase();
        if ["http://", "https://", "mailto:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
        {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(link)) {
                workspace.openURL(&url);
            }
            return;
        }
        // A document could come from anyone, so other local files are only
        // shown in the Finder, never opened.
        let path = export::percent_decode(link.split('#').next().unwrap_or_default());
        let folder = self.fileURL().and_then(|url| url.path());
        let Some(folder) = folder else { return };
        let folder = std::path::PathBuf::from(folder.to_string());
        let target = folder.with_file_name("").join(path);
        if !target.exists() {
            return;
        }
        let url = NSURL::fileURLWithPath(&NSString::from_str(&target.to_string_lossy()));
        let extension = target.extension().and_then(|e| e.to_str());
        if extension.is_some_and(|e| ["md", "markdown", "txt"].contains(&e)) {
            let mtm = self.mtm();
            let done = RcBlock::new(
                move |_doc: *mut NSDocument, _open: objc2::runtime::Bool, error: *mut NSError| {
                    // SAFETY: AppKit passes a valid error or null.
                    if let Some(error) = unsafe { error.as_ref() } {
                        show_error(&error.localizedDescription().to_string(), None, mtm);
                    }
                },
            );
            NSDocumentController::sharedDocumentController(mtm)
                .openDocumentWithContentsOfURL_display_completionHandler(&url, true, &done);
        } else {
            workspace.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        }
    }

    /// File name without extension, or the name of an untitled document.
    fn title(&self) -> String {
        self.fileURL()
            .and_then(|url| url.URLByDeletingPathExtension()?.lastPathComponent())
            .unwrap_or_else(|| self.displayName())
            .to_string()
    }

    fn html(&self) -> String {
        let folder = self
            .fileURL()
            .and_then(|url| url.path())
            .map(|path| std::path::PathBuf::from(path.to_string()).with_file_name(""));
        export::to_html(&self.text(), &self.title(), folder.as_deref())
    }

    fn ask_destination(
        &self,
        extension: &str,
        then: impl Fn(&MarkdownDocument, Retained<NSURL>) + 'static,
    ) {
        let Some(window) = self.windowForSheet() else {
            return;
        };
        let panel = NSSavePanel::savePanel(self.mtm());
        if let Some(kind) = UTType::typeWithFilenameExtension(&NSString::from_str(extension)) {
            panel.setAllowedContentTypes(&NSArray::from_retained_slice(&[kind]));
        }
        panel.setNameFieldStringValue(&NSString::from_str(&self.title()));
        let this = objc2::Message::retain(self);
        let handler = {
            let panel = panel.clone();
            RcBlock::new(move |response| {
                if response == NSModalResponseOK
                    && let Some(url) = panel.URL()
                {
                    // Otherwise the next sheet would have to wait for this one.
                    panel.orderOut(None);
                    then(&this, url);
                }
            })
        };
        panel.beginSheetModalForWindow_completionHandler(&window, &handler);
    }

    fn is_printing(&self) -> bool {
        let job = self.ivars().job.borrow();
        job.as_ref().is_some_and(|job| job.is_running())
    }

    fn print(&self, destination: Option<Retained<NSURL>>) {
        let Some(window) = self.windowForSheet() else {
            return;
        };
        if !self.is_printing() {
            let job = PrintJob::start(
                &self.html(),
                destination,
                self.printInfo(),
                window,
                self.mtm(),
            );
            self.ivars().job.replace(Some(job));
        }
    }
}

fn bar_hidden() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("HideToolbar"))
}

/// Shows or hides the formatting bar in every window.
fn set_bar_hidden(hidden: bool, mtm: MainThreadMarker) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(hidden, ns_string!("HideToolbar"));
    for document in NSDocumentController::sharedDocumentController(mtm).documents() {
        if let Some(document) = document.downcast_ref::<MarkdownDocument>()
            && let Some(bar) = document.ivars().bar.get()
        {
            bar.set_hidden(hidden);
        }
    }
}

fn font_size() -> f64 {
    let size = NSUserDefaults::standardUserDefaults().doubleForKey(ns_string!("FontSize"));
    if size > 0.0 {
        size
    } else {
        theme::DEFAULT_SIZE
    }
}

pub fn show_error(message: &str, window: Option<&NSWindow>, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(tr(
        "The operation could not be completed.",
        "Impossibile completare l’operazione.",
    )));
    alert.setInformativeText(&NSString::from_str(message));
    match window {
        Some(window) => alert.beginSheetModalForWindow_completionHandler(window, None),
        None => {
            alert.runModal();
        }
    }
}
