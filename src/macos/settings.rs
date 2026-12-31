//! The settings window, with the appearance of the app.

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSBackingStoreType, NSPopUpButton, NSTextAlignment, NSTextField, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSUserDefaults, ns_string};

use super::menu::tr;

/// Values of the `Appearance` preference: 0 follows the system.
const LIGHT: isize = 1;
const DARK: isize = 2;

pub fn appearance() -> isize {
    NSUserDefaults::standardUserDefaults().integerForKey(ns_string!("Appearance"))
}

/// Applies the preference to every window.
pub fn apply_appearance(app: &NSApplication) {
    // SAFETY: the statics are valid AppKit constants.
    let appearance = unsafe {
        match appearance() {
            LIGHT => NSAppearance::appearanceNamed(NSAppearanceNameAqua),
            DARK => NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua),
            _ => None,
        }
    };
    app.setAppearance(appearance.as_deref());
}

pub fn set_appearance(value: isize, app: &NSApplication) {
    NSUserDefaults::standardUserDefaults().setInteger_forKey(value, ns_string!("Appearance"));
    apply_appearance(app);
}

/// Creates the window. The pop-up button sends `mdeChooseAppearance:`.
pub fn window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
    // SAFETY: the window is not released on close, since the caller owns it.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, 380.0, 84.0),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            true,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(&NSString::from_str(tr("Settings", "Impostazioni")));

    let label =
        NSTextField::labelWithString(&NSString::from_str(tr("Appearance:", "Aspetto:")), mtm);
    label.setAlignment(NSTextAlignment::Right);
    label.setFrame(rect(20.0, 32.0, 100.0, 20.0));

    let choice = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        rect(126.0, 28.0, 230.0, 26.0),
        false,
    );
    for title in [
        tr("Match System", "Come il sistema"),
        tr("Light", "Chiaro"),
        tr("Dark", "Scuro"),
    ] {
        choice.addItemWithTitle(&NSString::from_str(title));
    }
    choice.selectItemAtIndex(appearance().clamp(0, DARK));
    // SAFETY: the action takes the sender; no target means the responder
    // chain, which ends with the delegate of the application.
    unsafe { choice.setAction(Some(sel!(mdeChooseAppearance:))) };

    if let Some(content) = window.contentView() {
        content.addSubview(&label);
        content.addSubview(&choice);
    }
    window.center();
    window
}
