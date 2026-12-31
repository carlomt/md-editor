//! A Markdown file and its window.
//!
//! `NSDocument` provides opening, autosaving, versions, renaming, tabs and
//! recent files; this class adds the editor and the exports.

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAutoresizingMaskOptions, NSBackingStoreType, NSControlStateValueOff,
    NSControlStateValueOn, NSDocument, NSDocumentController, NSMenuItem, NSModalResponseOK,
    NSPopUpButton, NSSavePanel, NSScrollView, NSSegmentedControl, NSTextDelegate, NSTextStorage,
    NSTextStorageDelegate, NSTextStorageEditActions, NSTextView, NSTextViewDelegate,
    NSViewFrameDidChangeNotification, NSWindow, NSWindowController, NSWindowOrderingMode,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSError, NSInteger, NSNotification, NSNotificationCenter, NSObjectProtocol,
    NSPoint, NSRange, NSRect, NSSize, NSString, NSURL, NSUserDefaults, ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use super::editing::{Pane, configure};
use super::format_bar::FormatBar;
use super::images;
use super::menu::tr;
use super::print::PrintJob;
use super::text_view::EditorView;
use super::theme;
use crate::edit::{self, Block};
use crate::export;
use crate::markdown::Kind;

const BOM: &str = "\u{feff}";

#[derive(Default)]
pub struct Ivars {
    /// Contents read from disk, until there is a view to put them in.
    loaded: RefCell<String>,
    has_bom: Cell<bool>,
    pub(super) main: OnceCell<Rc<Pane>>,
    /// The cell of a table that is being edited.
    pub(super) cell: RefCell<Option<Rc<Pane>>>,
    /// The last cell, which AppKit may still be using.
    pub(super) retired: RefCell<Option<Rc<Pane>>>,
    pub(super) bar: OnceCell<FormatBar>,
    /// Whether the window has already been on screen.
    shown: Cell<bool>,
    /// Images to insert as soon as the document is saved.
    pub(super) waiting: RefCell<Vec<PathBuf>>,
    pub(super) source: Cell<bool>,
    /// Set once the user clicks or types in the document.
    pub(super) touched: Cell<bool>,
    /// Edits and selections are being made exactly as given.
    pub(super) raw: Cell<bool>,
    /// The main text is changing because the cell has changed.
    pub(super) committing: Cell<bool>,
    /// Where the caret was before its last movement.
    pub(super) came_from: Cell<usize>,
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

        /// The first file takes the place of an empty new document.
        #[unsafe(method(showWindows))]
        fn show_windows(&self) {
            let first = !self.ivars().shown.replace(true);
            let blank = if first { self.blank_document() } else { None };
            if let Some(blank) = &blank {
                self.take_place_of(blank);
            }
            let _: () = unsafe { msg_send![super(self), showWindows] };
            if let Some(blank) = blank {
                blank.close();
            }
        }

        #[unsafe(method_id(dataOfType:error:))]
        fn data(&self, _type: &NSString, _error: *mut *mut NSError) -> Option<Retained<NSData>> {
            if let Some(pane) = self.main_pane() {
                pane.view.breakUndoCoalescing();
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
            // The text may be in the middle of its layout.
            if self.main_pane().is_some_and(|pane| pane.is_stale()) {
                self.later(sel!(mdeUpdateTables:));
            }
        }

        #[unsafe(method(mdeUpdateTables:))]
        fn update_tables(&self, _sender: Option<&AnyObject>) {
            self.restyle_panes();
        }

        #[unsafe(method(mdeEnterTable:))]
        fn enter_table_now(&self, _sender: Option<&AnyObject>) {
            self.enter_table();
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
            let is = |actions: &[Sel]| action.is_some_and(|a| actions.contains(&a));
            if is(&[
                sel!(mdeAddRow:),
                sel!(mdeAddColumn:),
                sel!(mdeDeleteRow:),
                sel!(mdeDeleteColumn:),
            ]) {
                self.is_in_cell()
            } else if is(&[
                sel!(setHeading:),
                sel!(mdeToggleBulletList:),
                sel!(mdeToggleNumberedList:),
                sel!(mdeToggleTaskList:),
                sel!(mdeToggleQuote:),
            ]) {
                !self.is_in_cell()
            } else if is(&[sel!(mdeInsertTable:)]) {
                !self.is_in_cell() && !self.ivars().source.get()
            } else if action == Some(sel!(exportPDF:)) || action == Some(sel!(printDocument:)) {
                !self.is_printing()
            } else {
                unsafe { msg_send![super(self), validateMenuItem: item] }
            }
        }

        #[unsafe(method(mdeToggleSource:))]
        fn toggle_source(&self, _sender: Option<&AnyObject>) {
            self.show_source(!self.ivars().source.get());
        }

        #[unsafe(method(mdeChooseView:))]
        fn choose_view(&self, sender: &NSSegmentedControl) {
            self.show_source(sender.selectedSegment() == 1);
        }

        #[unsafe(method(mdeInsertImage:))]
        fn insert_image(&self, _sender: Option<&AnyObject>) {
            self.ask_image();
        }

        #[unsafe(method(mdeDocument:didSave:contextInfo:))]
        fn did_save(&self, _document: &NSDocument, saved: bool, _context: *mut c_void) {
            let files = self.ivars().waiting.take();
            if saved {
                self.insert_waiting(&files);
            }
        }

        #[unsafe(method(mdeInsertTable:))]
        fn insert_table_here(&self, _sender: Option<&AnyObject>) {
            self.insert_table();
        }

        #[unsafe(method(mdeAddRow:))]
        fn add_row(&self, _sender: Option<&AnyObject>) {
            self.change_table(|grid, row, column| {
                grid.insert_row(row + 1);
                Some((row + 1, column))
            });
        }

        #[unsafe(method(mdeAddColumn:))]
        fn add_column(&self, _sender: Option<&AnyObject>) {
            self.change_table(|grid, row, column| {
                grid.insert_column(column + 1);
                Some((row, column + 1))
            });
        }

        #[unsafe(method(mdeDeleteRow:))]
        fn delete_row(&self, _sender: Option<&AnyObject>) {
            self.change_table(|grid, row, column| {
                grid.rows.remove(row);
                let last = grid.rows.len().checked_sub(1)?;
                Some((row.min(last), column))
            });
        }

        #[unsafe(method(mdeDeleteColumn:))]
        fn delete_column(&self, _sender: Option<&AnyObject>) {
            self.change_table(|grid, row, column| {
                grid.remove_column(column);
                let last = grid.columns.len().checked_sub(1)?;
                Some((row, column.min(last)))
            });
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
            self.toggle_style(Kind::Bold, "**", "**");
        }

        #[unsafe(method(mdeToggleItalic:))]
        fn toggle_italic(&self, _sender: Option<&AnyObject>) {
            self.toggle_style(Kind::Italic, "*", "*");
        }

        #[unsafe(method(mdeToggleUnderline:))]
        fn toggle_underline(&self, _sender: Option<&AnyObject>) {
            self.toggle_style(Kind::Underline, "<u>", "</u>");
        }

        #[unsafe(method(mdeToggleStrikethrough:))]
        fn toggle_strikethrough(&self, _sender: Option<&AnyObject>) {
            self.toggle_style(Kind::Strike, "~~", "~~");
        }

        #[unsafe(method(mdeToggleCode:))]
        fn toggle_code(&self, _sender: Option<&AnyObject>) {
            self.toggle_style(Kind::Code, "`", "`");
        }

        #[unsafe(method(mdeToggleBulletList:))]
        fn toggle_bullet_list(&self, _sender: Option<&AnyObject>) {
            self.edit_lines(|text, sel| edit::toggle_block(text, sel, Block::Bullet));
        }

        #[unsafe(method(mdeToggleNumberedList:))]
        fn toggle_numbered_list(&self, _sender: Option<&AnyObject>) {
            self.edit_lines(|text, sel| edit::toggle_block(text, sel, Block::Number));
        }

        #[unsafe(method(mdeToggleTaskList:))]
        fn toggle_task_list(&self, _sender: Option<&AnyObject>) {
            self.edit_lines(|text, sel| edit::toggle_block(text, sel, Block::Task));
        }

        #[unsafe(method(mdeToggleQuote:))]
        fn toggle_quote(&self, _sender: Option<&AnyObject>) {
            self.edit_lines(|text, sel| edit::toggle_block(text, sel, Block::Quote));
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
            self.edit_lines(|text, sel| edit::set_heading(text, sel, level));
        }

        #[unsafe(method(insertLink:))]
        fn insert_link(&self, _sender: Option<&AnyObject>) {
            self.ask_link();
        }

        #[unsafe(method(setHeading:))]
        fn set_heading(&self, sender: &NSMenuItem) {
            let level = sender.tag().clamp(0, 6) as usize;
            self.edit_lines(|text, sel| edit::set_heading(text, sel, level));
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
        fn text_did_change(&self, notification: &NSNotification) {
            if let Some(pane) = self.notified_pane(notification) {
                self.text_changed(&pane);
            }
        }
    }

    unsafe impl NSTextViewDelegate for MarkdownDocument {
        #[unsafe(method(textViewDidChangeSelection:))]
        fn selection_did_change(&self, notification: &NSNotification) {
            if let Some(pane) = self.notified_pane(notification) {
                self.selection_changed(&pane);
            }
        }

        #[unsafe(method(textView:willChangeSelectionFromCharacterRange:toCharacterRange:))]
        fn will_change_selection(&self, view: &NSTextView, old: NSRange, new: NSRange) -> NSRange {
            match self.pane_of(view) {
                Some(pane) if old != new => self.adjusted_selection(&pane, old, new),
                _ => new,
            }
        }

        #[unsafe(method(textView:shouldChangeTextInRange:replacementString:))]
        fn should_change(&self, view: &NSTextView, range: NSRange, new: Option<&NSString>) -> bool {
            self.pane_of(view)
                .is_none_or(|pane| self.allows_change(&pane, range, new))
        }

        #[unsafe(method(textView:doCommandBySelector:))]
        fn do_command(&self, view: &NSTextView, command: Sel) -> bool {
            self.pane_of(view)
                .is_some_and(|pane| self.key(&pane, command))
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
            storage: &NSTextStorage,
            actions: NSTextStorageEditActions,
            range: NSRange,
            delta: NSInteger,
        ) {
            if !actions.contains(NSTextStorageEditActions::EditedCharacters) {
                return;
            }
            let Some(pane) = self.pane_with(storage) else {
                return;
            };
            let mut new = range.location..range.location + range.length;
            let mut edited = pane.edited.borrow_mut();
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
        configure(&view, self);
        view.setAllowsUndo(true);
        view.setIncrementalSearchingEnabled(true);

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
        window.setContentMinSize(NSSize::new(710.0, 240.0));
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
        let _ = self.ivars().main.set(Pane::new(view));
        let text = self.ivars().loaded.take();
        self.load(&text);
    }

    fn window(&self) -> Option<Retained<NSWindow>> {
        self.windowControllers().firstObject()?.window()
    }

    /// A new document where nothing has been written, if this one is a file.
    fn blank_document(&self) -> Option<Retained<MarkdownDocument>> {
        self.fileURL()?;
        let documents = NSDocumentController::sharedDocumentController(self.mtm()).documents();
        documents
            .iter()
            .filter_map(|document| document.downcast::<MarkdownDocument>().ok())
            .find(|document| {
                document.fileURL().is_none()
                    && !document.isDocumentEdited()
                    && document.text().is_empty()
                    && document
                        .window()
                        .is_some_and(|w| w.isVisible() && w.attachedSheet().is_none())
            })
    }

    /// Puts the window where that of another document is.
    fn take_place_of(&self, other: &MarkdownDocument) {
        let (Some(new), Some(old)) = (self.window(), other.window()) else {
            return;
        };
        if let Some(controller) = self.windowControllers().firstObject() {
            controller.setShouldCascadeWindows(false);
        }
        new.setFrame_display(old.frame(), false);
        let tabs = old.tabbedWindows().map_or(0, |tabs| tabs.len());
        if tabs > 1 || old.styleMask().contains(NSWindowStyleMask::FullScreen) {
            // Closing the old window then leaves this one in the same group.
            old.addTabbedWindow_ordered(&new, NSWindowOrderingMode::Above);
        }
    }

    /// Replaces the whole contents with what was read from disk.
    fn load(&self, text: &str) {
        let Some(pane) = self.main_pane() else {
            self.ivars().loaded.replace(text.to_string());
            return;
        };
        self.end_cell(false);
        images::retry();
        pane.view.setString(&NSString::from_str(text));
        pane.view.setSelectedRange(NSRange::new(0, 0));
        if let Some(undo) = self.undoManager() {
            undo.removeAllActions();
        }
        self.restyle_all();
        // Out of the hidden start of a heading.
        let start = self.adjusted_selection(&pane, NSRange::new(0, 0), NSRange::new(0, 0));
        self.ivars().raw.set(true);
        pane.view.setSelectedRange(start);
        self.ivars().raw.set(false);
        self.ivars().touched.set(false);
    }

    fn text(&self) -> String {
        match self.main_pane() {
            Some(pane) => pane.view.string().to_string(),
            None => self.ivars().loaded.borrow().clone(),
        }
    }

    fn notified_pane(&self, notification: &NSNotification) -> Option<Rc<Pane>> {
        let object = notification.object()?;
        self.pane_of(object.downcast_ref::<NSTextView>()?)
    }

    fn show_source(&self, source: bool) {
        if self.ivars().source.replace(source) != source {
            self.end_cell(true);
            self.restyle_all();
            if let Some(pane) = self.main_pane() {
                // The caret may be where the formatted view does not allow it.
                let sel = pane.view.selectedRange();
                pane.view
                    .setSelectedRange(self.adjusted_selection(&pane, sel, sel));
                pane.view.scrollRangeToVisible(pane.view.selectedRange());
            }
        }
        self.update_state();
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

    fn open_link(&self, link: &str) {
        if let Some(anchor) = link.strip_prefix('#') {
            let anchor = export::percent_decode(anchor).to_lowercase();
            if let Some(pane) = self.main_pane()
                && let Some(at) = pane.parsed().heading(&anchor)
            {
                self.end_cell(true);
                pane.view.setSelectedRange(NSRange::new(at, 0));
                pane.view.scrollRangeToVisible(NSRange::new(at, 0));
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
        let folder = PathBuf::from(folder.to_string());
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

    /// Folder of the file, which relative paths start from.
    pub fn folder(&self) -> Option<PathBuf> {
        let path = self.fileURL()?.path()?;
        Some(PathBuf::from(path.to_string()).with_file_name(""))
    }

    fn html(&self) -> String {
        let folder = self.folder();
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
            let mut html = self.html();
            if !images::remote_allowed() {
                let policy =
                    "<meta http-equiv=\"Content-Security-Policy\" content=\"img-src data:\">";
                html = html.replacen("<head>", &format!("<head>\n{policy}"), 1);
            }
            let job = PrintJob::start(&html, destination, self.printInfo(), window, self.mtm());
            self.ivars().job.replace(Some(job));
        }
    }
}

/// Updates every document, after a change in the images.
pub fn restyle_documents(mtm: MainThreadMarker) {
    for document in NSDocumentController::sharedDocumentController(mtm).documents() {
        if let Some(document) = document.downcast_ref::<MarkdownDocument>() {
            document.later(sel!(mdeUpdateTables:));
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

pub fn font_size() -> f64 {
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
