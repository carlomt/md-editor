//! A Markdown file and its window.
//!
//! `NSDocument` provides opening, autosaving, versions, renaming, tabs and
//! recent files; this class adds the editor and the exports.

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAutoresizingMaskOptions, NSBackingStoreType, NSControlStateValueOff,
    NSControlStateValueOn, NSDocument, NSDocumentController, NSMenuItem, NSModalResponseOK,
    NSSavePanel, NSScrollView, NSTextDelegate, NSTextInputClient, NSTextStorage,
    NSTextStorageDelegate, NSTextStorageEditActions, NSTextView, NSTextViewDelegate, NSWindow,
    NSWindowController, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSError, NSInteger, NSNotFound, NSNotification, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString, NSURL, NSUserDefaults, ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use super::menu::tr;
use super::print::PrintJob;
use super::text_view::EditorView;
use super::theme;
use crate::edit::{self, Edit};
use crate::export;
use crate::markdown::{Document, Run, Style, dirty_range};

const BOM: &str = "\u{feff}";

/// What the editor currently shows.
#[derive(Default)]
struct Shown {
    text: Vec<u16>,
    parsed: Document,
    runs: Vec<Run>,
}

#[derive(Default)]
pub struct Ivars {
    /// Contents read from disk, until there is a view to put them in.
    loaded: RefCell<String>,
    has_bom: Cell<bool>,
    view: OnceCell<Retained<EditorView>>,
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

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            let action = item.action();
            if action == Some(sel!(toggleSource:)) {
                item.setState(if self.ivars().source.get() {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            if action == Some(sel!(exportPDF:)) || action == Some(sel!(printDocument:)) {
                !self.is_printing()
            } else {
                unsafe { msg_send![super(self), validateMenuItem: item] }
            }
        }

        #[unsafe(method(toggleSource:))]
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

        #[unsafe(method(toggleBold:))]
        fn toggle_bold(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_inline(text, sel, "**"));
        }

        #[unsafe(method(toggleItalic:))]
        fn toggle_italic(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_inline(text, sel, "*"));
        }

        #[unsafe(method(toggleCode:))]
        fn toggle_code(&self, _sender: Option<&AnyObject>) {
            self.edit(|text, sel| edit::toggle_inline(text, sel, "`"));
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
        window.setContentMinSize(NSSize::new(320.0, 240.0));
        window.setContentView(Some(&scroll));
        window.setInitialFirstResponder(Some(&view));
        window.center();

        let controller =
            NSWindowController::initWithWindow(NSWindowController::alloc(mtm), Some(&window));
        controller.setWindowFrameAutosaveName(ns_string!("Document"));
        self.addWindowController(&controller);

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
        let caret = (ivars.touched.get() && selection.length == 0).then_some(selection.location);

        let old = ivars.shown.take();
        let reuse = edited.is_none() && old.text.len() == storage.length() && !old.text.is_empty();
        let (text, parsed) = if reuse {
            (old.text.clone(), old.parsed)
        } else {
            let string = view.string().to_string();
            let parsed = if source {
                Document::default()
            } else {
                Document::parse(&string)
            };
            (string.encode_utf16().collect(), parsed)
        };
        let length = text.len();
        if length != storage.length() {
            return; // Not valid Unicode: leave it unstyled.
        }

        let runs = if source {
            vec![Run {
                len: length,
                style: Style::default(),
            }]
        } else {
            parsed.runs(caret)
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
        view.set_decorations(parsed.decorations(caret));
        ivars.shown.replace(Shown { text, parsed, runs });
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
        let Some(view) = self.ivars().view.get() else {
            return;
        };
        let selection = view.selectedRange();
        if selection.location == NSNotFound as usize {
            return;
        }
        let text: Vec<u16> = view.string().to_string().encode_utf16().collect();
        let sel = selection.location..selection.location + selection.length;
        if sel.end > text.len() {
            return;
        }
        let edit = command(&text, sel);
        let range = NSRange::from(edit.range);
        let new = NSString::from_str(&String::from_utf16_lossy(&edit.text));
        if view.shouldChangeTextInRange_replacementString(range, Some(&new)) {
            view.storage()
                .replaceCharactersInRange_withString(range, &new);
            view.didChangeText();
            view.setSelectedRange(NSRange::from(edit.selection));
        }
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
            let job = PrintJob::start(&self.html(), destination, window, self.mtm());
            self.ivars().job.replace(Some(job));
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
