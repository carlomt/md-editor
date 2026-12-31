//! The menu bar, in Italian or English depending on the system language.

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{NSLocale, NSString, ns_string};

/// Picks the text for the system language.
pub fn tr(en: &'static str, it: &'static str) -> &'static str {
    let italian = NSLocale::preferredLanguages()
        .firstObject()
        .is_some_and(|l| l.hasPrefix(ns_string!("it")));
    if italian { it } else { en }
}

struct Builder {
    menu: Retained<NSMenu>,
    mtm: MainThreadMarker,
}

impl Builder {
    fn new(title: &str, mtm: MainThreadMarker) -> Self {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        Self { menu, mtm }
    }

    /// Adds an item. An upper case `key` implies Shift.
    fn item(&self, title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
        // SAFETY: every action used here takes a single object, the sender.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        self.menu.addItem(&item);
        item
    }

    fn separator(&self) {
        self.menu.addItem(&NSMenuItem::separatorItem(self.mtm));
    }

    fn submenu(&self, child: &Builder) {
        let item = NSMenuItem::new(self.mtm);
        item.setTitle(&child.menu.title());
        item.setSubmenu(Some(&child.menu));
        self.menu.addItem(&item);
    }
}

pub fn install(app: &NSApplication, mtm: MainThreadMarker) {
    let command = NSEventModifierFlags::Command;
    let option = NSEventModifierFlags::Option;
    let bar = Builder::new("", mtm);

    let m = Builder::new("MD Editor", mtm);
    m.item(
        tr("About MD Editor", "Informazioni su MD Editor"),
        sel!(orderFrontStandardAboutPanel:),
        "",
    );
    m.separator();
    let services = Builder::new(tr("Services", "Servizi"), mtm);
    m.submenu(&services);
    app.setServicesMenu(Some(&services.menu));
    m.separator();
    m.item(tr("Hide MD Editor", "Nascondi MD Editor"), sel!(hide:), "h");
    m.item(
        tr("Hide Others", "Nascondi altre"),
        sel!(hideOtherApplications:),
        "h",
    )
    .setKeyEquivalentModifierMask(command | option);
    m.item(
        tr("Show All", "Mostra tutte"),
        sel!(unhideAllApplications:),
        "",
    );
    m.separator();
    m.item(
        tr("Quit MD Editor", "Esci da MD Editor"),
        sel!(terminate:),
        "q",
    );
    bar.submenu(&m);

    let m = Builder::new(tr("File", "File"), mtm);
    m.item(tr("New", "Nuovo"), sel!(newDocument:), "n");
    m.item(tr("Open…", "Apri…"), sel!(openDocument:), "o");
    // AppKit fills in the menu that contains the clearRecentDocuments: item.
    let recent = Builder::new(tr("Open Recent", "Apri recenti"), mtm);
    recent.item(
        tr("Clear Menu", "Cancella menu"),
        sel!(clearRecentDocuments:),
        "",
    );
    m.submenu(&recent);
    m.separator();
    m.item(tr("Close", "Chiudi"), sel!(performClose:), "w");
    m.item(tr("Save…", "Salva…"), sel!(saveDocument:), "s");
    m.item(tr("Duplicate", "Duplica"), sel!(duplicateDocument:), "S");
    m.item(tr("Rename…", "Rinomina…"), sel!(renameDocument:), "");
    m.item(tr("Move To…", "Sposta in…"), sel!(moveDocument:), "");
    m.item(
        tr("Revert to Saved", "Ripristina versione salvata"),
        sel!(revertDocumentToSaved:),
        "",
    );
    m.separator();
    m.item(
        tr("Export as PDF…", "Esporta come PDF…"),
        sel!(exportPDF:),
        "e",
    );
    m.item(
        tr("Export as HTML…", "Esporta come HTML…"),
        sel!(exportHTML:),
        "E",
    );
    m.separator();
    m.item(tr("Print…", "Stampa…"), sel!(printDocument:), "p");
    bar.submenu(&m);

    let m = Builder::new(tr("Edit", "Modifica"), mtm);
    m.item(tr("Undo", "Annulla"), sel!(undo:), "z");
    m.item(tr("Redo", "Ripristina"), sel!(redo:), "Z");
    m.separator();
    m.item(tr("Cut", "Taglia"), sel!(cut:), "x");
    m.item(tr("Copy", "Copia"), sel!(copy:), "c");
    m.item(tr("Paste", "Incolla"), sel!(paste:), "v");
    m.item(tr("Select All", "Seleziona tutto"), sel!(selectAll:), "a");
    m.separator();
    let find = Builder::new(tr("Find", "Cerca"), mtm);
    // The tags are NSTextFinderAction values.
    for (title, key, tag) in [
        (tr("Find…", "Cerca…"), "f", 1),
        (tr("Find Next", "Trova successivo"), "g", 2),
        (tr("Find Previous", "Trova precedente"), "G", 3),
        (
            tr("Use Selection for Find", "Usa selezione per la ricerca"),
            "",
            7,
        ),
    ] {
        find.item(title, sel!(performTextFinderAction:), key)
            .setTag(tag);
    }
    let replace = find.item(
        tr("Find and Replace…", "Trova e sostituisci…"),
        sel!(performTextFinderAction:),
        "f",
    );
    replace.setKeyEquivalentModifierMask(command | option);
    replace.setTag(12);
    m.submenu(&find);
    m.item(
        tr(
            "Check Spelling While Typing",
            "Controllo ortografia durante la scrittura",
        ),
        sel!(toggleContinuousSpellChecking:),
        "",
    );
    bar.submenu(&m);

    let m = Builder::new(tr("Format", "Formato"), mtm);
    m.item(tr("Bold", "Grassetto"), sel!(toggleBold:), "b");
    m.item(tr("Italic", "Corsivo"), sel!(toggleItalic:), "i");
    m.item(tr("Code", "Codice"), sel!(toggleCode:), "k")
        .setKeyEquivalentModifierMask(command | option);
    m.item(tr("Link", "Link"), sel!(insertLink:), "k");
    m.separator();
    for (title, key, level) in [
        (tr("Heading 1", "Titolo 1"), "1", 1),
        (tr("Heading 2", "Titolo 2"), "2", 2),
        (tr("Heading 3", "Titolo 3"), "3", 3),
        (tr("Body", "Corpo"), "0", 0),
    ] {
        let item = m.item(title, sel!(setHeading:), key);
        item.setTag(level);
        item.setKeyEquivalentModifierMask(command | option);
    }
    bar.submenu(&m);

    let m = Builder::new(tr("View", "Vista"), mtm);
    m.item(
        tr("Show Markdown Source", "Mostra sorgente Markdown"),
        sel!(toggleSource:),
        "u",
    );
    m.separator();
    m.item(tr("Actual Size", "Dimensione reale"), sel!(zoomReset:), "0");
    m.item(tr("Zoom In", "Ingrandisci"), sel!(zoomIn:), "+");
    m.item(tr("Zoom Out", "Riduci"), sel!(zoomOut:), "-");
    m.separator();
    m.item(
        tr("Enter Full Screen", "Attiva modalità a tutto schermo"),
        sel!(toggleFullScreen:),
        "f",
    )
    .setKeyEquivalentModifierMask(command | NSEventModifierFlags::Control);
    bar.submenu(&m);

    let m = Builder::new(tr("Window", "Finestra"), mtm);
    m.item(tr("Minimize", "Contrai"), sel!(performMiniaturize:), "m");
    m.item(tr("Zoom", "Ridimensiona"), sel!(performZoom:), "");
    m.separator();
    m.item(
        tr("Bring All to Front", "Porta tutto in primo piano"),
        sel!(arrangeInFront:),
        "",
    );
    bar.submenu(&m);
    app.setWindowsMenu(Some(&m.menu));

    app.setMainMenu(Some(&bar.menu));
}
