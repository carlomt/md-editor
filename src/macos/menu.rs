//! The menu bar, in Italian or English depending on the system language.
//!
//! Shortcuts follow TextEdit wherever it has the same command.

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

    /// Adds a second shortcut for an action that is already in a menu.
    fn shortcut(&self, action: Sel, key: &str, modifiers: NSEventModifierFlags) {
        let item = self.item("", action, key);
        item.setKeyEquivalentModifierMask(modifiers);
        item.setHidden(true);
        item.setAllowsKeyEquivalentWhenHidden(true);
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
    let shift = NSEventModifierFlags::Shift;
    let bar = Builder::new("", mtm);

    let m = Builder::new("MD Editor", mtm);
    m.item(
        tr("About MD Editor", "Informazioni su MD Editor"),
        sel!(orderFrontStandardAboutPanel:),
        "",
    );
    m.separator();
    m.item(
        tr("Settings…", "Impostazioni…"),
        sel!(mdeShowSettings:),
        ",",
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
    // AppKit adds the Open Recent menu here.
    m.separator();
    m.item(tr("Close", "Chiudi"), sel!(performClose:), "w");
    m.item(tr("Save…", "Salva…"), sel!(saveDocument:), "s");
    m.item(tr("Duplicate", "Duplica"), sel!(duplicateDocument:), "S");
    let save_as = m.item(
        tr("Save As…", "Salva col nome…"),
        sel!(saveDocumentAs:),
        "S",
    );
    save_as.setKeyEquivalentModifierMask(command | option | shift);
    save_as.setAlternate(true);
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
        "",
    );
    m.item(
        tr("Export as HTML…", "Esporta come HTML…"),
        sel!(exportHTML:),
        "",
    );
    m.separator();
    m.item(
        tr("Page Setup…", "Formato di Stampa…"),
        sel!(runPageLayout:),
        "P",
    );
    m.item(tr("Print…", "Stampa…"), sel!(printDocument:), "p");
    bar.submenu(&m);

    let m = Builder::new(tr("Edit", "Modifica"), mtm);
    m.item(tr("Undo", "Annulla"), sel!(undo:), "z");
    m.item(tr("Redo", "Ripristina"), sel!(redo:), "Z");
    m.separator();
    m.item(tr("Cut", "Taglia"), sel!(cut:), "x");
    m.item(tr("Copy", "Copia"), sel!(copy:), "c");
    m.item(tr("Paste", "Incolla"), sel!(paste:), "v");
    m.item(
        tr("Paste and Match Style", "Incolla e adatta stile"),
        sel!(pasteAsPlainText:),
        "V",
    )
    .setKeyEquivalentModifierMask(command | option | shift);
    m.item(tr("Select All", "Seleziona tutto"), sel!(selectAll:), "a");
    m.separator();
    m.item(tr("Add Link", "Aggiungi link"), sel!(insertLink:), "k");
    m.separator();
    let find = Builder::new(tr("Find", "Cerca"), mtm);
    // The tags are NSTextFinderAction values.
    for (title, key, tag) in [
        (tr("Find…", "Cerca…"), "f", 1),
        (tr("Find and Replace…", "Trova e sostituisci…"), "f", 12),
        (tr("Find Next", "Trova successivo"), "g", 2),
        (tr("Find Previous", "Trova precedente"), "G", 3),
        (
            tr("Use Selection for Find", "Usa selezione per la ricerca"),
            "e",
            7,
        ),
    ] {
        let item = find.item(title, sel!(performTextFinderAction:), key);
        item.setTag(tag);
        if tag == 12 {
            item.setKeyEquivalentModifierMask(command | option);
        }
    }
    find.item(
        tr("Jump to Selection", "Vai alla selezione"),
        sel!(centerSelectionInVisibleArea:),
        "j",
    );
    find.item(
        tr("Select Line…", "Seleziona riga…"),
        sel!(askForLine:),
        "l",
    );
    m.submenu(&find);
    let spelling = Builder::new(tr("Spelling", "Ortografia"), mtm);
    spelling.item(
        tr(
            "Show Spelling and Grammar",
            "Mostra ortografia e grammatica",
        ),
        sel!(showGuessPanel:),
        ":",
    );
    spelling.item(
        tr("Check Document Now", "Controlla documento adesso"),
        sel!(checkSpelling:),
        ";",
    );
    spelling.separator();
    spelling.item(
        tr(
            "Check Spelling While Typing",
            "Controllo ortografia durante la scrittura",
        ),
        sel!(toggleContinuousSpellChecking:),
        "",
    );
    m.submenu(&spelling);
    bar.submenu(&m);

    let m = Builder::new(tr("Format", "Formato"), mtm);
    m.item(tr("Bold", "Grassetto"), sel!(mdeToggleBold:), "b");
    m.item(tr("Italic", "Corsivo"), sel!(mdeToggleItalic:), "i");
    m.item(
        tr("Underline", "Sottolineato"),
        sel!(mdeToggleUnderline:),
        "u",
    );
    m.item(
        tr("Strikethrough", "Barrato"),
        sel!(mdeToggleStrikethrough:),
        "X",
    );
    m.item(tr("Code", "Codice"), sel!(mdeToggleCode:), "k")
        .setKeyEquivalentModifierMask(command | option);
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
    m.separator();
    for (title, action) in [
        (
            tr("Bulleted List", "Elenco puntato"),
            sel!(mdeToggleBulletList:),
        ),
        (
            tr("Numbered List", "Elenco numerato"),
            sel!(mdeToggleNumberedList:),
        ),
        (
            tr("Task List", "Elenco di attività"),
            sel!(mdeToggleTaskList:),
        ),
        (tr("Quote", "Citazione"), sel!(mdeToggleQuote:)),
    ] {
        m.item(title, action, "");
    }
    m.item(
        tr("Insert Image…", "Inserisci immagine…"),
        sel!(mdeInsertImage:),
        "",
    );
    let table = Builder::new(tr("Table", "Tabella"), mtm);
    table.item(
        tr("Insert Table", "Inserisci tabella"),
        sel!(mdeInsertTable:),
        "",
    );
    table.separator();
    for (title, action) in [
        (tr("Add Row Below", "Aggiungi riga sotto"), sel!(mdeAddRow:)),
        (
            tr("Add Column After", "Aggiungi colonna dopo"),
            sel!(mdeAddColumn:),
        ),
        (tr("Delete Row", "Elimina riga"), sel!(mdeDeleteRow:)),
        (
            tr("Delete Column", "Elimina colonna"),
            sel!(mdeDeleteColumn:),
        ),
    ] {
        table.item(title, action, "");
    }
    m.submenu(&table);
    m.separator();
    // TextEdit has Make Plain Text here, with the same shortcut.
    m.item(
        tr("Show Markdown Source", "Mostra sorgente Markdown"),
        sel!(mdeToggleSource:),
        "T",
    );
    bar.submenu(&m);

    let m = Builder::new(tr("View", "Vista"), mtm);
    // The document changes the title when the bar is hidden.
    m.item(
        tr("Hide Toolbar", "Nascondi barra strumenti"),
        sel!(mdeToggleFormatBar:),
        "t",
    )
    .setKeyEquivalentModifierMask(command | option);
    m.separator();
    m.item(tr("Actual Size", "Dimensione reale"), sel!(zoomReset:), "0");
    m.item(tr("Zoom In", "Ingrandisci"), sel!(zoomIn:), "+");
    m.item(tr("Zoom Out", "Riduci"), sel!(zoomOut:), "-");
    // TextEdit uses these for zooming, and the ones above for the font size.
    m.shortcut(sel!(zoomIn:), ".", command | shift);
    m.shortcut(sel!(zoomOut:), ",", command | shift);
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
