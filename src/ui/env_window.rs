//! Environment Variables (Commands menu): what a new terminal window gets,
//! and where each variable comes from (a line in a startup file, the login
//! session, or the shell). Variables can be added, changed, and removed,
//! and a cleanup check offers fixes; every change is shown before it is
//! saved, and the files are backed up (see crate::env).

use std::cell::{Cell, OnceCell, RefCell};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSFont, NSLayoutAttribute, NSLineBreakMode, NSScrollView, NSSearchField,
    NSSegmentedControl, NSStackView, NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTextField, NSTextView, NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowDelegate,
};
use objc2_foundation::{
    NSArray, NSEdgeInsets, NSInteger, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
};

use super::dialogs;
use super::diff_window::{column, find, text_cell, window};
use super::util::{mtm, ns, small_label};
use crate::env::{self, Change, Snapshot, Source, Variable};

thread_local! {
    static WINDOWS: RefCell<Vec<Retained<EnvWindow>>> = const { RefCell::new(Vec::new()) };
}

/// Variables the shell and apps depend on: not removed.
const ESSENTIAL: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "TERM", "PWD", "SHLVL", "_"];

struct Parts {
    window: Retained<NSWindow>,
    table: Retained<NSTableView>,
    detail: Retained<NSTextView>,
    status: Retained<NSTextField>,
    scope: Retained<NSSegmentedControl>,
    secrets: Retained<NSButton>,
    filter: Retained<NSSearchField>,
    /// Need a variable selected: Change, Remove, and Open.
    for_selection: Vec<Retained<NSButton>>,
    /// Need the shell read: everything that changes files.
    for_snapshot: Vec<Retained<NSButton>>,
}

pub struct EnvIvars {
    parts: OnceCell<Parts>,
    snapshot: RefCell<Option<Snapshot>>,
    /// Indexes into the snapshot's variables, as shown.
    rows: RefCell<Vec<usize>>,
    loading: Cell<bool>,
    /// After a change: the variable, and the value it should now have
    /// (None: gone), to say so if something later still overrides it.
    expect: RefCell<Option<(String, Option<String>)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ForkzEnvWindow"]
    #[ivars = EnvIvars]
    struct EnvWindow;

    impl EnvWindow {
        #[unsafe(method(refresh:))]
        fn refresh(&self, _sender: Option<&AnyObject>) {
            self.load();
        }

        #[unsafe(method(showChanged:))]
        fn show_changed(&self, _sender: Option<&AnyObject>) {
            self.reload();
        }

        #[unsafe(method(addVariable:))]
        fn add_variable(&self, _sender: Option<&AnyObject>) {
            self.add();
        }

        #[unsafe(method(changeVariable:))]
        fn change_variable(&self, _sender: Option<&AnyObject>) {
            if let Some(variable) = self.selected() {
                self.change(&variable);
            }
        }

        /// Double-click: change the value.
        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _sender: Option<&AnyObject>) {
            let row = self.parts().table.clickedRow();
            if let Some(variable) = usize::try_from(row).ok().and_then(|r| self.variable_at(r)) {
                self.change(&variable);
            }
        }

        #[unsafe(method(removeVariable:))]
        fn remove_variable(&self, _sender: Option<&AnyObject>) {
            if let Some(variable) = self.selected() {
                self.remove(&variable);
            }
        }

        #[unsafe(method(addToPath:))]
        fn add_to_path(&self, _sender: Option<&AnyObject>) {
            self.add_folder();
        }

        #[unsafe(method(openSource:))]
        fn open_source(&self, _sender: Option<&AnyObject>) {
            if let Some(Variable { source: Source::File(origin), .. }) = self.selected() {
                let size = std::fs::metadata(&origin.file).map_or(0, |m| m.len());
                super::viewer::open_at_line(crate::vfs::local(), origin.file, size, origin.line);
            }
        }

        #[unsafe(method(cleanUp:))]
        fn clean_up(&self, _sender: Option<&AnyObject>) {
            self.cleanup();
        }
    }

    unsafe impl NSObjectProtocol for EnvWindow {}

    unsafe impl NSControlTextEditingDelegate for EnvWindow {}

    unsafe impl NSWindowDelegate for EnvWindow {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            let me = self as *const EnvWindow as usize;
            DispatchQueue::main().exec_async(move || {
                WINDOWS.with(|v| v.borrow_mut().retain(|x| Retained::as_ptr(x) as usize != me));
            });
        }
    }

    unsafe impl NSTableViewDataSource for EnvWindow {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().rows.borrow().len() as NSInteger
        }
    }

    unsafe impl NSTableViewDelegate for EnvWindow {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            table: &NSTableView,
            column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            let id = column.map(|c| c.identifier().to_string()).unwrap_or_default();
            usize::try_from(row).ok().and_then(|row| self.cell(table, &id, row))
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            self.show_detail();
        }
    }
);

/// Opens the window (or brings it forward, read again).
pub fn open() {
    if let Some(existing) = WINDOWS.with(|v| v.borrow().first().cloned()) {
        existing.parts().window.makeKeyAndOrderFront(None);
        existing.load();
        return;
    }
    let mtm = mtm();
    let this = EnvWindow::alloc(mtm).set_ivars(EnvIvars {
        parts: OnceCell::new(),
        snapshot: RefCell::new(None),
        rows: RefCell::new(Vec::new()),
        loading: Cell::new(false),
        expect: RefCell::new(None),
    });
    let this: Retained<EnvWindow> = unsafe { msg_send![super(this), init] };
    this.build(mtm);
    WINDOWS.with(|v| v.borrow_mut().push(this.clone()));
    this.load();
}

impl EnvWindow {
    fn parts(&self) -> &Parts {
        self.ivars().parts.get().expect("built")
    }

    fn build(&self, mtm: MainThreadMarker) {
        let window = window("Environment Variables", NSSize::new(980.0, 680.0), mtm);
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        let target: &AnyObject = self.as_ref();
        let button = |title: &str, tip: &str, action| {
            let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), mtm) };
            b.setToolTip(Some(&ns(tip)));
            b
        };
        let scope = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&[ns("All"), ns("Yours")]),
                objc2_app_kit::NSSegmentSwitchTracking::SelectOne,
                Some(target),
                Some(sel!(showChanged:)),
                mtm,
            )
        };
        scope.setSelectedSegment(0);
        scope.setToolTip(Some(&ns("Yours: the variables your own startup files set")));
        let secrets = unsafe {
            NSButton::checkboxWithTitle_target_action(&ns("Show Secrets"), Some(target), Some(sel!(showChanged:)), mtm)
        };
        secrets.setState(NSControlStateValueOff);
        secrets.setToolTip(Some(&ns(
            "Values of variables named like tokens, keys, and passwords are hidden until you tick this",
        )));
        let filter = NSSearchField::new(mtm);
        filter.setPlaceholderString(Some(&ns("Filter")));
        unsafe {
            filter.setTarget(Some(target));
            filter.setAction(Some(sel!(showChanged:)));
        }
        filter.widthAnchor().constraintEqualToConstant(180.0).setActive(true);
        let add = button("Add\u{2026}", "Add a variable (in ~/.zshrc)", sel!(addVariable:));
        let change = button("Change\u{2026}", "Change the selected variable\u{2019}s value", sel!(changeVariable:));
        let remove =
            button("Remove\u{2026}", "Remove the selected variable from new terminal windows", sel!(removeVariable:));
        let open = button("Open Source", "Show the line that sets the selected variable", sel!(openSource:));
        let add_path =
            button("Add to PATH\u{2026}", "Add a folder where the shell looks for commands", sel!(addToPath:));
        let clean = button(
            "Clean Up\u{2026}",
            "Look for missing and duplicate PATH folders, unused lines, and more",
            sel!(cleanUp:),
        );
        let refresh = button("Refresh", "Read the startup files again", sel!(refresh:));

        let table = NSTableView::new(mtm);
        column(&table, "name", "Name", 230.0, false);
        column(&table, "value", "Value", 420.0, false);
        column(&table, "source", "Set By", 280.0, false);
        table.setColumnAutoresizingStyle(
            objc2_app_kit::NSTableViewColumnAutoresizingStyle::UniformColumnAutoresizingStyle,
        );
        table.setRowHeight(22.0);
        table.setStyle(objc2_app_kit::NSTableViewStyle::Plain);
        table.setUsesAlternatingRowBackgroundColors(true);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(self)));
            table.setDelegate(Some(ProtocolObject::from_ref(self)));
            table.setTarget(Some(target));
            table.setDoubleAction(Some(sel!(rowDoubleClicked:)));
        }
        let table_scroll = NSScrollView::new(mtm);
        table_scroll.setDocumentView(Some(&table));
        table_scroll.setHasVerticalScroller(true);

        let detail_scroll = NSTextView::scrollableTextView(mtm);
        let detail: Retained<NSTextView> =
            detail_scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()).expect("a text view");
        detail.setEditable(false);
        detail.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, unsafe {
            objc2_app_kit::NSFontWeightRegular
        })));
        detail.setTextContainerInset(NSSize::new(8.0, 8.0));

        detail_scroll.heightAnchor().constraintEqualToConstant(230.0).setActive(true);

        let status = small_label("Starting your shell\u{2026}", mtm);
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

        let row = |views: &[&NSView]| {
            let bar = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
            bar.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
            bar.setSpacing(8.0);
            bar.setEdgeInsets(NSEdgeInsets { top: 8.0, left: 10.0, bottom: 4.0, right: 10.0 });
            bar
        };
        let spacer = NSView::new(mtm);
        spacer.setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Horizontal);
        let top = row(&[&scope, &secrets, &spacer, &filter, &refresh]);
        let actions = row(&[&add, &change, &remove, &open, &add_path, &clean]);
        let bottom = row(&[&status]);
        bottom.setEdgeInsets(NSEdgeInsets { top: 4.0, left: 10.0, bottom: 6.0, right: 10.0 });
        let content = NSStackView::stackViewWithViews(
            &NSArray::from_slice(&[&*top as &NSView, &*actions, &*table_scroll, &*detail_scroll, &*bottom]),
            mtm,
        );
        content.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        content.setAlignment(NSLayoutAttribute::Leading);
        content.setSpacing(0.0);
        for view in [&*top as &NSView, &actions, &table_scroll, &detail_scroll, &bottom] {
            view.leadingAnchor().constraintEqualToAnchor(&content.leadingAnchor()).setActive(true);
            view.trailingAnchor().constraintEqualToAnchor(&content.trailingAnchor()).setActive(true);
        }
        table_scroll
            .setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Vertical);
        window.setContentView(Some(&content));
        window.setMinSize(NSSize::new(760.0, 420.0));
        window.center();
        window.makeKeyAndOrderFront(None);
        window.makeFirstResponder(Some(&table));
        let _ = self.ivars().parts.set(Parts {
            window: window.clone(),
            table,
            detail,
            status,
            scope,
            secrets,
            filter,
            for_selection: vec![change, remove, open.clone()],
            for_snapshot: vec![add, add_path, clean],
        });
        self.update_buttons();
    }

    /// Starts the shell again and reads everything.
    fn load(&self) {
        if self.ivars().loading.replace(true) {
            return;
        }
        let shell = env::login_shell();
        let name = shell.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.parts().status.setStringValue(&ns(&format!("Starting {name} as a new terminal window would\u{2026}")));
        let me = self as *const EnvWindow as usize;
        std::thread::spawn(move || {
            let result = env::snapshot();
            DispatchQueue::main().exec_async(move || {
                let Some(this) = find(&WINDOWS, me) else { return };
                this.ivars().loading.set(false);
                match result {
                    Ok(snapshot) => {
                        let note = this.check_expected(&snapshot);
                        *this.ivars().snapshot.borrow_mut() = Some(snapshot);
                        this.reload();
                        if let Some((message, detail)) = note {
                            dialogs::show_info(message, detail);
                        }
                    }
                    Err(e) => {
                        *this.ivars().snapshot.borrow_mut() = None;
                        this.reload();
                        this.parts().status.setStringValue(&ns(&format!("Your shell could not be read: {e}")));
                    }
                }
            });
        });
    }

    /// After a change: whether the variable now is what was asked for.
    fn check_expected(&self, snapshot: &Snapshot) -> Option<(String, String)> {
        let (name, wanted) = self.ivars().expect.borrow_mut().take()?;
        let now = snapshot.get(&name);
        let home = &snapshot.home;
        match (wanted, now) {
            (Some(wanted), Some(v)) if v.value == wanted => None,
            (None, None) => None,
            (_, Some(v)) => Some((
                format!("{name} is still set by {}.", v.set_by(home, &snapshot.shell_name())),
                "That runs after the line forkz changed, so it wins. Change it there (Open Source shows the line)."
                    .into(),
            )),
            (Some(_), None) => Some((
                format!("{name} is not set in a new terminal window."),
                "Something that runs later removes it.".into(),
            )),
        }
    }

    fn shows_secrets(&self) -> bool {
        self.parts().secrets.state() == NSControlStateValueOn
    }

    fn hidden(&self, variable: &Variable) -> bool {
        !self.shows_secrets() && env::looks_secret(&variable.name) && !variable.value.is_empty()
    }

    /// The rows again, from the snapshot, the scope, and the filter.
    fn reload(&self) {
        let parts = self.parts();
        let selected = self.selected().map(|v| v.name);
        let yours = parts.scope.selectedSegment() == 1;
        let filter = parts.filter.stringValue().to_string().to_lowercase();
        let snapshot = self.ivars().snapshot.borrow();
        let mut rows = Vec::new();
        let mut status = String::new();
        if let Some(snapshot) = snapshot.as_ref() {
            for (i, v) in snapshot.variables.iter().enumerate() {
                if yours && !v.is_users(&snapshot.home) {
                    continue;
                }
                let matches = filter.is_empty()
                    || v.name.to_lowercase().contains(&filter)
                    || (!self.hidden(v) && v.value.to_lowercase().contains(&filter))
                    || v.set_by(&snapshot.home, &snapshot.shell_name()).to_lowercase().contains(&filter);
                if matches {
                    rows.push(i);
                }
            }
            let count = snapshot.variables.len();
            let own = snapshot.variables.iter().filter(|v| v.is_users(&snapshot.home)).count();
            status = format!(
                "{count} variables in a new {} window, {own} set by your own files. Changes apply to terminal windows opened afterwards.",
                snapshot.shell_name()
            );
        }
        drop(snapshot);
        *self.ivars().rows.borrow_mut() = rows;
        parts.table.reloadData();
        if !status.is_empty() {
            parts.status.setStringValue(&ns(&status));
        }
        // Keep the selection.
        let row = selected.and_then(|name| {
            let snapshot = self.ivars().snapshot.borrow();
            let snapshot = snapshot.as_ref()?;
            self.ivars().rows.borrow().iter().position(|&i| snapshot.variables[i].name == name)
        });
        match row {
            Some(row) => {
                parts.table.selectRowIndexes_byExtendingSelection(
                    &objc2_foundation::NSIndexSet::indexSetWithIndex(row),
                    false,
                );
                parts.table.scrollRowToVisible(row as NSInteger);
            }
            None => unsafe { parts.table.deselectAll(None) },
        }
        self.show_detail();
    }

    fn update_buttons(&self) {
        let parts = self.parts();
        let loaded = self.ivars().snapshot.borrow().is_some();
        let selected = self.selected();
        for b in &parts.for_snapshot {
            b.setEnabled(loaded);
        }
        for b in &parts.for_selection {
            let on = match &selected {
                None => false,
                // Open Source: only for a line in a file.
                Some(v) if b.action() == Some(sel!(openSource:)) => matches!(v.source, Source::File(_)),
                Some(v) if b.action() == Some(sel!(removeVariable:)) => !ESSENTIAL.contains(&v.name.as_str()),
                Some(v) => v.source != Source::Shell && v.name != "PATH",
            };
            b.setEnabled(on);
        }
    }

    fn variable_at(&self, row: usize) -> Option<Variable> {
        let index = *self.ivars().rows.borrow().get(row)?;
        self.ivars().snapshot.borrow().as_ref()?.variables.get(index).cloned()
    }

    fn selected(&self) -> Option<Variable> {
        usize::try_from(self.parts().table.selectedRow()).ok().and_then(|r| self.variable_at(r))
    }

    fn cell(&self, table: &NSTableView, id: &str, row: usize) -> Option<Retained<NSView>> {
        let variable = self.variable_at(row)?;
        let snapshot = self.ivars().snapshot.borrow();
        let snapshot = snapshot.as_ref()?;
        let font = match id {
            "value" => NSFont::monospacedSystemFontOfSize_weight(NSFont::systemFontSize() - 1.0, unsafe {
                objc2_app_kit::NSFontWeightRegular
            }),
            _ => NSFont::systemFontOfSize(NSFont::systemFontSize()),
        };
        let field = text_cell(table, id, &font);
        field.setTextColor(Some(&NSColor::labelColor()));
        let text = match id {
            "name" => variable.name.clone(),
            "value" if self.hidden(&variable) => "\u{2022}".repeat(10),
            "value" if variable.value.is_empty() => {
                field.setTextColor(Some(&NSColor::tertiaryLabelColor()));
                "(empty)".into()
            }
            "value" => variable.value.replace('\n', " "),
            _ => {
                if !matches!(variable.source, Source::File(_)) {
                    field.setTextColor(Some(&NSColor::secondaryLabelColor()));
                }
                variable.set_by(&snapshot.home, &snapshot.shell_name())
            }
        };
        field.setStringValue(&ns(&text));
        field.setToolTip(
            match id {
                "value" if !self.hidden(&variable) => Some(ns(&variable.value)),
                "source" => match &variable.source {
                    Source::File(origin) => Some(ns(&origin.file.display().to_string())),
                    _ => None,
                },
                _ => None,
            }
            .as_deref(),
        );
        Some(Retained::into_super(Retained::into_super(field)))
    }

    /// The selected variable in full: every line that set it, and for PATH,
    /// each folder and where it came from.
    fn show_detail(&self) {
        self.update_buttons();
        let parts = self.parts();
        let Some(variable) = self.selected() else {
            parts.detail.setString(&ns(
                "Select a variable to see every line that sets it.\n\nVariables come from your shell\u{2019}s startup files (and the files they load), from the login session macOS starts for you, or from the shell itself.",
            ));
            return;
        };
        let snapshot = self.ivars().snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else { return };
        let home = &snapshot.home;
        let hidden = self.hidden(&variable);
        let mut text = String::new();
        text.push_str(&format!("{}\n", variable.name));
        let value = if hidden { "(hidden: tick Show Secrets)".to_string() } else { variable.value.clone() };
        if variable.name != "PATH" {
            text.push_str(&format!("Value:   {value}\n"));
        }
        let shell = snapshot.shell_name();
        text.push_str(&format!("Set by:  {}\n", variable.set_by(home, &shell)));
        match &variable.source {
            Source::Login => text.push_str(
                "\nmacOS gives it to every app when you log in; no startup file sets it. Setting it in a startup file overrides it for terminal windows.\n",
            ),
            Source::Shell => text.push_str(&format!("\n{shell} sets it itself, for each window.\n")),
            Source::File(_) => {}
        }
        if !variable.origins.is_empty() {
            text.push_str("\nEvery line that sets it, in the order they run:\n");
            let last = variable.origins.iter().rposition(|o| o.value.is_some());
            for (i, origin) in variable.origins.iter().enumerate() {
                let marker = match last {
                    Some(l) if i == l => "\u{2192} ",
                    _ => "  ",
                };
                let command = if hidden { format!("(sets {})", variable.name) } else { origin.command.clone() };
                text.push_str(&format!("{marker}{:<34} {command}\n", origin.place(home)));
            }
            if variable.origins.len() > 1 {
                text.push_str("\nThe arrow marks the line that gave it its value.\n");
            }
        }
        if variable.name == "PATH" {
            text.push_str("\nFolders, in the order the shell looks in them:\n");
            for (i, entry) in snapshot.path.iter().enumerate() {
                let from = entry.origin.as_ref().map_or("macOS (login session)".to_string(), |o| o.place(home));
                let mut notes = Vec::new();
                if !entry.exists {
                    notes.push("does not exist");
                }
                if entry.duplicate {
                    notes.push("listed earlier too, no effect");
                }
                let notes = if notes.is_empty() { String::new() } else { format!("  ({})", notes.join("; ")) };
                text.push_str(&format!("{:>3}. {}{notes}\n       from {from}\n", i + 1, entry.folder));
            }
        }
        parts.detail.setString(&ns(&text));
    }

    fn snapshot(&self) -> Option<Snapshot> {
        self.ivars().snapshot.borrow().clone()
    }

    fn add(&self) {
        let Some(snapshot) = self.snapshot() else { return };
        let Some(name) = dialogs::prompt(
            "Add a variable",
            "Its name: letters, digits, and underscores, not starting with a digit.",
            "Next",
            "",
            None,
        ) else {
            return;
        };
        let name = name.trim().to_string();
        if !env::is_name(&name) {
            dialogs::show_error(
                format!("\u{201c}{name}\u{201d} cannot be a variable name."),
                "Use letters, digits, and underscores, and start with a letter or an underscore.".into(),
            );
            return;
        }
        if let Some(existing) = snapshot.get(&name) {
            self.change(existing);
            return;
        }
        let Some(value) = dialogs::prompt_allow_empty(
            &format!("Value of {name}"),
            "Use $HOME or $PATH for their values when the shell starts.",
            "Next",
            "",
        ) else {
            return;
        };
        let changes = env::set_value(&snapshot, &name, &value, &env::default_file(&snapshot));
        self.review(changes, &format!("Add {name}?"), expectation(&name, &value, &snapshot));
    }

    fn change(&self, variable: &Variable) {
        let Some(snapshot) = self.snapshot() else { return };
        if variable.name == "PATH" {
            dialogs::show_info(
                "PATH is changed a folder at a time.".into(),
                "Use Add to PATH to add a folder, and Clean Up to remove missing and repeated ones. Open Source shows the lines that set it.".into(),
            );
            return;
        }
        if variable.source == Source::Shell {
            dialogs::show_info(
                format!("The shell sets {} itself.", variable.name),
                "It cannot be changed in a startup file.".into(),
            );
            return;
        }
        let initial = if self.hidden(variable) { String::new() } else { variable.value.clone() };
        let Some(value) = dialogs::prompt_allow_empty(
            &format!("Value of {}", variable.name),
            &format!(
                "Now set by {}. Use $HOME or $PATH for their values when the shell starts.",
                variable.set_by(&snapshot.home, &snapshot.shell_name())
            ),
            "Next",
            &initial,
        ) else {
            return;
        };
        let changes = env::set_value(&snapshot, &variable.name, &value, &env::default_file(&snapshot));
        self.review(changes, &format!("Change {}?", variable.name), expectation(&variable.name, &value, &snapshot));
    }

    fn remove(&self, variable: &Variable) {
        let Some(snapshot) = self.snapshot() else { return };
        if ESSENTIAL.contains(&variable.name.as_str()) {
            dialogs::show_error(
                format!("forkz does not remove {}.", variable.name),
                "The shell and apps depend on it.".into(),
            );
            return;
        }
        let changes = env::remove(&snapshot, &variable.name, &env::default_file(&snapshot));
        self.review(changes, &format!("Remove {}?", variable.name), Some((variable.name.clone(), None)));
    }

    fn add_folder(&self) {
        let Some(snapshot) = self.snapshot() else { return };
        let Some(folder) = dialogs::prompt(
            "Add a folder to PATH",
            "The shell looks for commands in it before the folders already in PATH. A path starting with ~/ is in your home folder.",
            "Next",
            "~/bin",
            None,
        ) else {
            return;
        };
        let folder = folder.trim().trim_end_matches('/').to_string();
        let full = match folder.strip_prefix("~/") {
            Some(rest) => snapshot.home.join(rest).display().to_string(),
            None => folder.clone(),
        };
        if !full.starts_with('/') {
            dialogs::show_error("Use a full path.".into(), "For example /opt/tools/bin or ~/bin.".into());
            return;
        }
        if snapshot.path.iter().any(|e| e.folder == full) {
            dialogs::show_info(format!("{full} is already in PATH."), String::new());
            return;
        }
        let written = match folder.strip_prefix("~/") {
            Some(rest) => format!("$HOME/{rest}"),
            None => folder,
        };
        let text = format!("export PATH={}", env::quote(&format!("{written}:$PATH")));
        let changes = vec![Change::Append { file: env::default_file(&snapshot), text }];
        let mut note = String::new();
        if !std::path::Path::new(&full).is_dir() {
            note = format!("{full} does not exist yet.");
        }
        self.review_with(changes, "Add the folder to PATH?", &note, None);
    }

    /// The cleanup check: findings with fixes to tick, and advice.
    fn cleanup(&self) {
        let Some(snapshot) = self.snapshot() else { return };
        let findings = env::check(&snapshot);
        if findings.is_empty() {
            dialogs::show_info(
                "Nothing to clean up.".into(),
                "PATH has no missing or repeated folders, and no line is overridden by a later one.".into(),
            );
            return;
        }
        let mtm = mtm();
        let alert = NSAlert::new(mtm);
        let fixable = findings.iter().filter(|f| !f.fix.is_empty()).count();
        alert.setMessageText(&ns(&format!(
            "{} thing{} to look at",
            findings.len(),
            if findings.len() == 1 { "" } else { "s" }
        )));
        alert.setInformativeText(&ns(if fixable > 0 {
            "Tick the ones to fix. You see every change before it is saved."
        } else {
            "None of these can be fixed here; the notes say what to do."
        }));
        if fixable > 0 {
            alert.addButtonWithTitle(&ns("Review Fixes\u{2026}"));
        }
        alert.addButtonWithTitle(&ns(if fixable > 0 { "Cancel" } else { "OK" }));
        let mut views: Vec<Retained<NSView>> = Vec::new();
        let mut boxes: Vec<(Retained<NSButton>, usize)> = Vec::new();
        const WIDTH: f64 = 560.0;
        for (i, finding) in findings.iter().enumerate() {
            if finding.fix.is_empty() {
                let title = NSTextField::wrappingLabelWithString(&ns(&format!("\u{2022} {}", finding.title)), mtm);
                title.setPreferredMaxLayoutWidth(WIDTH);
                views.push(title.into_super().into_super());
            } else {
                let check = unsafe { NSButton::checkboxWithTitle_target_action(&ns(&finding.title), None, None, mtm) };
                check.setState(NSControlStateValueOn);
                views.push(check.clone().into_super().into_super());
                boxes.push((check, i));
            }
            let detail = NSTextField::wrappingLabelWithString(&ns(&finding.detail), mtm);
            detail.setFont(Some(&NSFont::systemFontOfSize(NSFont::smallSystemFontSize())));
            detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
            detail.setPreferredMaxLayoutWidth(WIDTH - 20.0);
            views.push(detail.into_super().into_super());
        }
        let refs: Vec<&NSView> = views.iter().map(|v| &**v).collect();
        let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(&refs), mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(3.0);
        stack.setEdgeInsets(NSEdgeInsets { top: 0.0, left: 0.0, bottom: 0.0, right: 0.0 });
        let fitting = stack.fittingSize();
        stack.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, fitting.height)));
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH + 16.0, fitting.height.min(360.0))),
        );
        // The top first (a scroll view starts at the bottom of an unflipped view).
        scroll.setDocumentView(Some(&stack));
        scroll.setHasVerticalScroller(fitting.height > 360.0);
        scroll.setDrawsBackground(false);
        stack.scrollPoint(NSPoint::new(0.0, fitting.height));
        alert.setAccessoryView(Some(&scroll));
        NSApplication::sharedApplication(mtm).activate();
        let answer = alert.runModal();
        if fixable == 0 || answer != objc2_app_kit::NSAlertFirstButtonReturn {
            return;
        }
        let changes: Vec<Change> = boxes
            .iter()
            .filter(|(b, _)| b.state() == NSControlStateValueOn)
            .flat_map(|(_, i)| findings[*i].fix.clone())
            .collect();
        self.review(changes, "Make these fixes?", None);
    }

    fn review(&self, changes: Vec<Change>, message: &str, expect: Option<(String, Option<String>)>) {
        self.review_with(changes, message, "", expect);
    }

    /// Shows the changes; saves them if confirmed, then reads again.
    fn review_with(&self, changes: Vec<Change>, message: &str, note: &str, expect: Option<(String, Option<String>)>) {
        let Some(snapshot) = self.snapshot() else { return };
        if changes.is_empty() {
            dialogs::show_info("Nothing to change.".into(), "It already reads that way.".into());
            return;
        }
        let mut changes = changes;
        changes.dedup();
        let mut text: Vec<String> = changes.iter().map(|c| c.describe(&snapshot.home)).collect();
        if !note.is_empty() {
            text.push(note.to_string());
        }
        let backups = env::backup_folder().map(|f| env::tilde(&f, &snapshot.home)).unwrap_or_default();
        text.push(format!(
            "Each file is backed up first (in {backups}). Lines are turned into comments, not deleted. Terminal windows opened afterwards get the change."
        ));
        if !dialogs::confirm(message, &text.join("\n\n"), "Save", false) {
            return;
        }
        match env::apply(&changes) {
            Ok(_) => {
                *self.ivars().expect.borrow_mut() = expect;
                self.load();
            }
            Err(e) => dialogs::show_error("The change could not be saved.".into(), e.to_string()),
        }
        self.parts().window.makeKeyAndOrderFront(None);
    }
}

/// What to check after saving: the variable has the value (with $HOME
/// expanded; a value using other variables is not checked).
fn expectation(name: &str, value: &str, snapshot: &Snapshot) -> Option<(String, Option<String>)> {
    let home = snapshot.home.display().to_string();
    let value = value.replace("${HOME}", &home).replace("$HOME", &home);
    (!value.contains('$') && !value.contains('`')).then(|| (name.to_string(), Some(value)))
}
