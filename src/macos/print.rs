//! Printing and PDF export: the exported HTML page, laid out by WebKit.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob, NSWindow};
use objc2_foundation::{
    NSCopying, NSError, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_web_kit::{WKNavigation, WKNavigationDelegate, WKWebView, WKWebViewConfiguration};

use super::document::show_error;
use super::menu::tr;

const MARGIN: f64 = 56.0;

pub struct Ivars {
    web_view: Retained<WKWebView>,
    window: Retained<NSWindow>,
    /// Where to save the PDF, or `None` to print on paper.
    destination: Option<Retained<NSURL>>,
    /// Paper size and orientation, from Page Setup.
    page: Retained<NSPrintInfo>,
    running: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MDEPrintJob"]
    #[ivars = Ivars]
    pub struct PrintJob;

    unsafe impl NSObjectProtocol for PrintJob {}

    unsafe impl WKNavigationDelegate for PrintJob {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.print();
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, error: &NSError) {
            self.fail(&error.localizedDescription().to_string());
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_early(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, error: &NSError) {
            self.fail(&error.localizedDescription().to_string());
        }
    }

    impl PrintJob {
        #[unsafe(method(printOperationDidRun:success:contextInfo:))]
        fn did_run(&self, _operation: &NSPrintOperation, success: bool, _context: *mut c_void) {
            // On paper, no success usually means that the user cancelled.
            if success || self.ivars().destination.is_none() {
                self.ivars().running.set(false);
            } else {
                self.fail(tr("The PDF could not be written.", "Impossibile scrivere il PDF."));
            }
        }
    }
);

impl PrintJob {
    /// Starts loading `html`. The caller must keep the job alive while it runs.
    pub fn start(
        html: &str,
        destination: Option<Retained<NSURL>>,
        page: Retained<NSPrintInfo>,
        window: Retained<NSWindow>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(595.0, 842.0));
        // SAFETY: plain initializers, on the main thread.
        let web_view = unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            // Raw HTML in a document must not be able to run scripts here.
            configuration
                .defaultWebpagePreferences()
                .setAllowsContentJavaScript(false);
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration)
        };
        let this = Self::alloc(mtm).set_ivars(Ivars {
            web_view,
            window,
            destination,
            page,
            running: Cell::new(true),
        });
        // SAFETY: plain NSObject initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let web_view = &this.ivars().web_view;
        // SAFETY: the delegate is weak and owns the web view.
        unsafe {
            web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*this)));
            web_view.loadHTMLString_baseURL(&NSString::from_str(html), None);
        }
        this
    }

    pub fn is_running(&self) -> bool {
        self.ivars().running.get()
    }

    fn print(&self) {
        let ivars = self.ivars();
        let info = ivars.page.copy();
        info.setTopMargin(MARGIN);
        info.setBottomMargin(MARGIN);
        info.setLeftMargin(MARGIN);
        info.setRightMargin(MARGIN);
        info.setHorizontallyCentered(false);
        info.setVerticallyCentered(false);
        // SAFETY: a URL is the documented value of NSPrintJobSavingURL, and the
        // selector has the signature that NSPrintOperation expects.
        unsafe {
            if let Some(url) = &ivars.destination {
                info.setJobDisposition(NSPrintSaveJob);
                let dictionary = info.dictionary();
                let _: () = msg_send![
                    &*dictionary,
                    setObject: &**url,
                    forKey: NSPrintJobSavingURL
                ];
            }
            let operation = ivars.web_view.printOperationWithPrintInfo(&info);
            operation.setShowsPrintPanel(ivars.destination.is_none());
            operation.setShowsProgressPanel(ivars.destination.is_none());
            // WebKit renders in another process and prints blank pages without
            // an explicit frame and a run loop that keeps turning.
            operation.setCanSpawnSeparateThread(true);
            if let Some(view) = operation.view() {
                view.setFrame(ivars.web_view.bounds());
            }
            let delegate: &AnyObject = self;
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                &ivars.window,
                Some(delegate),
                Some(sel!(printOperationDidRun:success:contextInfo:)),
                ptr::null_mut(),
            );
        }
    }

    fn fail(&self, message: &str) {
        self.ivars().running.set(false);
        show_error(message, Some(&self.ivars().window), self.mtm());
    }
}
