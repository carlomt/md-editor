//! The AppKit side of the application.

mod document;
mod editing;
mod format_bar;
mod images;
mod menu;
mod print;
mod settings;
mod table_view;
mod text_view;
mod theme;

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSButton,
    NSControlStateValueOn, NSPopUpButton, NSWindow,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};

const INFO_PLIST_FILE: &[u8] = include_bytes!("../../resources/Info.plist");

/// Embedded in the executable so that the document types are also known when it
/// runs outside of the application bundle, as with `cargo run`.
#[used]
#[unsafe(link_section = "__TEXT,__info_plist")]
static INFO_PLIST: [u8; INFO_PLIST_FILE.len()] = *include_bytes!("../../resources/Info.plist");

define_class!(
    // SAFETY: NSObject has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MDEAppDelegate"]
    #[ivars = OnceCell<Retained<NSWindow>>]
    struct AppDelegate;

    impl AppDelegate {
        #[unsafe(method(mdeShowSettings:))]
        fn show_settings(&self, _sender: Option<&AnyObject>) {
            let window = self.ivars().get_or_init(|| settings::window(self.mtm()));
            window.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(mdeChooseAppearance:))]
        fn choose_appearance(&self, sender: &NSPopUpButton) {
            let app = NSApplication::sharedApplication(self.mtm());
            settings::set_appearance(sender.indexOfSelectedItem(), &app);
        }

        #[unsafe(method(mdeCopyImages:))]
        fn copy_images(&self, sender: &NSButton) {
            settings::set_copies_images(sender.state() == NSControlStateValueOn);
        }

        #[unsafe(method(mdeAllowRemoteImages:))]
        fn allow_remote_images(&self, sender: &NSButton) {
            images::set_remote_allowed(sender.state() == NSControlStateValueOn);
            document::restyle_documents(self.mtm());
        }
    }

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            #[allow(deprecated)] // The replacement needs macOS 14.
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn supports_secure_restorable_state(&self, _app: &NSApplication) -> bool {
            true
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(OnceCell::new());
        // SAFETY: plain NSObject initializer.
        unsafe { msg_send![super(this), init] }
    }
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("main runs on the main thread");
    // Info.plist refers to the document class by name, so it must be registered
    // before AppKit looks for it.
    let _ = document::MarkdownDocument::class();

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    settings::apply_appearance(&app);
    menu::install(&app, mtm);
    app.run();
}
