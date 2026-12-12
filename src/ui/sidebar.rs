//! The sidebar: standard places, the user's favorites, mounted volumes,
//! sites, and Finder's color tags. Clicking an item opens it in the active
//! pane (a tag: everything with it).

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo, NSFont, NSImageView, NSMenu, NSMenuDelegate,
    NSMenuItem, NSPasteboardTypeFileURL, NSScrollView, NSTableCellView, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTableViewDropOperation, NSTableViewStyle, NSTextField, NSView,
};
use objc2_foundation::{
    NSArray, NSIndexSet, NSInteger, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
};

use super::util::{icon_for_path, ns, symbol};
use crate::pane::title_of;

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Header(&'static str),
    Place {
        title: String,
        path: PathBuf,
        symbol: Option<&'static str>,
        favorite: bool,
        /// A volume that can be ejected (not the startup disk).
        volume: Option<crate::fs::Volume>,
    },
    Site {
        id: String,
        title: String,
        detail: String,
        connected: bool,
    },
    /// A folder on a saved site.
    RemoteFavorite {
        site_id: String,
        path: PathBuf,
        title: String,
        detail: String,
        connected: bool,
    },
    /// A saved search (by its place in the settings).
    SmartFolder {
        index: usize,
        name: String,
    },
    /// A saved sync (by its place in the settings).
    Synclet {
        index: usize,
        name: String,
    },
    /// A saved rename preset (by its place in the settings): items
    /// dropped on it, or the selection when clicked, are renamed with it.
    Preset {
        index: usize,
        name: String,
    },
    /// The servers on the local network.
    Network,
    /// A Finder color tag.
    Tag {
        name: &'static str,
        color: u8,
    },
}

/// Actions in the Sites context menu (menu item tags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteAction {
    Connect = 1,
    ConnectInOther,
    Edit,
    Delete,
    New,
    Import,
    Disconnect,
}

impl SiteAction {
    fn from_tag(tag: isize) -> Option<SiteAction> {
        [Self::Connect, Self::ConnectInOther, Self::Edit, Self::Delete, Self::New, Self::Import, Self::Disconnect]
            .into_iter()
            .find(|a| *a as isize == tag)
    }
}

pub struct SidebarIvars {
    /// macOS's own sidebar background (restored without a theme).
    default_background: OnceCell<Retained<objc2_app_kit::NSColor>>,
    rows: RefCell<Vec<Row>>,
    table: OnceCell<Retained<NSTableView>>,
    scroll: OnceCell<Retained<NSScrollView>>,
    /// Selection changed by code (to follow the active pane), not a click.
    updating: Cell<bool>,
    menu_row: Cell<Option<usize>>,
    /// Row and text scale (View > Zoom In and Zoom Out).
    zoom: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ForkzSidebar"]
    #[ivars = SidebarIvars]
    pub struct Sidebar;

    impl Sidebar {
        #[unsafe(method(siteAction:))]
        fn site_action(&self, sender: &NSMenuItem) {
            let row = self.ivars().menu_row.take();
            let site = row.and_then(|r| match self.ivars().rows.borrow().get(r) {
                Some(Row::Site { id, .. }) => Some(id.clone()),
                Some(Row::RemoteFavorite { site_id, .. }) => Some(site_id.clone()),
                _ => None,
            });
            if let Some(action) = SiteAction::from_tag(sender.tag()) {
                super::site_action(action, site);
            }
        }

        /// The eject button of a connected site.
        #[unsafe(method(ejectSite:))]
        fn eject_site(&self, sender: &objc2_app_kit::NSButton) {
            let site = match self.ivars().rows.borrow().get(sender.tag() as usize) {
                Some(Row::Site { id, .. }) => Some(id.clone()),
                Some(Row::RemoteFavorite { site_id, .. }) => Some(site_id.clone()),
                _ => None,
            };
            if site.is_some() {
                super::site_action(SiteAction::Disconnect, site);
            }
        }

        /// The eject button of a volume: unmounted (a network share) or
        /// ejected (a disk).
        #[unsafe(method(ejectVolume:))]
        fn eject_volume(&self, sender: &objc2_app_kit::NSButton) {
            let path = match self.ivars().rows.borrow().get(sender.tag() as usize) {
                Some(Row::Place { path, volume: Some(volume), .. }) => Some((path.clone(), volume.network)),
                _ => None,
            };
            if let Some((path, network)) = path {
                super::eject_volume(&path, network);
            }
        }

        /// Smart folder menu items: 1 edit, 2 rename, 3 delete.
        #[unsafe(method(smartFolderAction:))]
        fn smart_folder_action(&self, sender: &NSMenuItem) {
            let row = self.ivars().menu_row.take();
            let index = row.and_then(|r| match self.ivars().rows.borrow().get(r) {
                Some(Row::SmartFolder { index, .. }) => Some(*index),
                _ => None,
            });
            if let Some(index) = index {
                let tag = sender.tag();
                dispatch2::DispatchQueue::main().exec_async(move || match tag {
                    1 => super::search::edit_smart_folder(index),
                    2 => super::search::rename_smart_folder(index),
                    _ => super::search::delete_smart_folder(index),
                });
            }
        }

        #[unsafe(method(scheduleSynclet:))]
        fn schedule_synclet(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().menu_row.take();
            let index = row.and_then(|r| match self.ivars().rows.borrow().get(r) {
                Some(Row::Synclet { index, .. }) => Some(*index),
                _ => None,
            });
            if let Some(index) = index {
                super::schedule_synclet(index);
            }
        }

        #[unsafe(method(deleteSynclet:))]
        fn delete_synclet(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().menu_row.take();
            let index = row.and_then(|r| match self.ivars().rows.borrow().get(r) {
                Some(Row::Synclet { index, .. }) => Some(*index),
                _ => None,
            });
            if let Some(index) = index {
                super::delete_synclet(index);
            }
        }

        #[unsafe(method(deletePreset:))]
        fn delete_preset(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().menu_row.take();
            let name = row.and_then(|r| match self.ivars().rows.borrow().get(r) {
                Some(Row::Preset { name, .. }) => Some(name.clone()),
                _ => None,
            });
            if let Some(name) = name {
                super::update_settings(|s| s.rename_presets.retain(|p| p.name != name));
                super::reload_sidebar();
            }
        }

        #[unsafe(method(removeFavorite:))]
        fn remove_favorite(&self, _sender: Option<&AnyObject>) {
            let Some(row) = self.ivars().menu_row.take() else { return };
            // Copied out first: removing reloads the sidebar, which replaces
            // the rows (a borrow held across that would panic).
            let clicked = self.ivars().rows.borrow().get(row).cloned();
            match clicked {
                Some(Row::Place { path, favorite: true, .. }) => super::remove_favorite(&path),
                Some(Row::RemoteFavorite { site_id, path, .. }) => super::remove_remote_favorite(&site_id, &path),
                _ => {}
            }
        }
    }

    unsafe impl NSObjectProtocol for Sidebar {}

    unsafe impl NSTableViewDataSource for Sidebar {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().rows.borrow().len() as NSInteger
        }

        /// Rows can be dragged to another place in their section.
        #[unsafe(method_id(tableView:pasteboardWriterForRow:))]
        fn pasteboard_writer(
            &self,
            _table: &NSTableView,
            row: NSInteger,
        ) -> Option<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> {
            self.row_writer(row)
        }

        /// Items dropped on a rename preset are renamed with it; folders
        /// dropped anywhere else become favorites; a dragged row moves
        /// within its section.
        #[unsafe(method(tableView:validateDrop:proposedRow:proposedDropOperation:))]
        fn validate_drop(
            &self,
            table: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: NSInteger,
            operation: NSTableViewDropOperation,
        ) -> NSDragOperation {
            if let Some(from) = dragged_row(info) {
                match self.move_target(from, row) {
                    Some(to) => {
                        table.setDropRow_dropOperation(to as NSInteger, NSTableViewDropOperation::Above);
                        NSDragOperation::Move
                    }
                    None => NSDragOperation::None,
                }
            } else if operation == NSTableViewDropOperation::On && self.preset_at(row).is_some() {
                NSDragOperation::Generic
            } else if super::pane_view::paths_on_pasteboard(&info.draggingPasteboard()).iter().any(|p| p.is_dir()) {
                table.setDropRow_dropOperation(-1, NSTableViewDropOperation::On);
                NSDragOperation::Link
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(tableView:acceptDrop:row:dropOperation:))]
        fn accept_drop(
            &self,
            _table: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: NSInteger,
            operation: NSTableViewDropOperation,
        ) -> bool {
            match (dragged_row(info), self.preset_at(row).filter(|_| operation == NSTableViewDropOperation::On)) {
                (Some(from), _) => self.move_row(from, row),
                (None, Some(index)) => {
                    let items = super::pane_view::dragged_items(info);
                    // After the drag ends: the rename window is modal.
                    dispatch2::DispatchQueue::main().exec_async(move || super::apply_rename_preset(index, items));
                    true
                }
                (None, None) => {
                    let paths = super::pane_view::paths_on_pasteboard(&info.draggingPasteboard());
                    for path in paths.into_iter().filter(|p| p.is_dir()) {
                        super::add_favorite(path);
                    }
                    true
                }
            }
        }
    }

    unsafe impl NSControlTextEditingDelegate for Sidebar {}

    unsafe impl NSTableViewDelegate for Sidebar {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            _table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            self.cell_for(row)
        }

        #[unsafe(method(tableView:isGroupRow:))]
        fn is_group_row(&self, _table: &NSTableView, row: NSInteger) -> bool {
            self.is_header(row)
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select_row(&self, table: &NSTableView, row: NSInteger) -> bool {
            let _ = table;
            !self.is_header(row)
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            if self.ivars().updating.get() {
                return;
            }
            let row = self.table().selectedRow();
            tracing::debug!("sidebar selected row {row}");
            match usize::try_from(row).ok().and_then(|r| self.ivars().rows.borrow().get(r).cloned()) {
                Some(Row::Place { path, .. }) => super::open_in_active_pane(path),
                Some(Row::Site { id, .. }) => super::site_action(SiteAction::Connect, Some(id)),
                Some(Row::RemoteFavorite { site_id, path, .. }) => super::open_remote_favorite(&site_id, &path),
                Some(Row::Tag { name, .. }) => super::show_tag(name),
                Some(Row::Network) => super::open_network(),
                Some(Row::Synclet { index, .. }) => {
                    self.deselect_soon();
                    super::open_synclet(index);
                }
                Some(Row::SmartFolder { index, .. }) => {
                    // Clicked again later: searched again.
                    self.deselect_soon();
                    dispatch2::DispatchQueue::main().exec_async(move || super::search::open_smart_folder(index));
                }
                Some(Row::Preset { index, .. }) => {
                    self.deselect_soon();
                    dispatch2::DispatchQueue::main().exec_async(move || super::apply_rename_preset(index, None));
                }
                _ => {}
            }
        }
    }

    unsafe impl NSMenuDelegate for Sidebar {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            menu.removeAllItems();
            let row = usize::try_from(self.table().clickedRow()).ok();
            let favorite = row.and_then(|r| self.ivars().rows.borrow().get(r).cloned());
            let add_site_item = |title: &str, action: SiteAction| {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(self.mtm()),
                        &ns(title),
                        Some(sel!(siteAction:)),
                        &ns(""),
                    )
                };
                item.setTag(action as isize);
                unsafe { item.setTarget(Some(self)) };
                menu.addItem(&item);
            };
            self.ivars().menu_row.set(row);
            match &favorite {
                Some(Row::Site { connected, .. }) => {
                    if *connected {
                        add_site_item("Disconnect", SiteAction::Disconnect);
                        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                    }
                    add_site_item("Connect", SiteAction::Connect);
                    add_site_item("Connect in Other Pane", SiteAction::ConnectInOther);
                    menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                    add_site_item("Edit\u{2026}", SiteAction::Edit);
                    add_site_item("Delete", SiteAction::Delete);
                    return;
                }
                Some(Row::Header("Sites")) | None => {
                    add_site_item("New Site\u{2026}", SiteAction::New);
                    add_site_item("Import from FileZilla\u{2026}", SiteAction::Import);
                    return;
                }
                Some(Row::SmartFolder { .. }) => {
                    for (tag, title) in [(1, "Edit Search\u{2026}"), (2, "Rename\u{2026}"), (3, "Delete Smart Folder")] {
                        let item = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(self.mtm()),
                                &ns(title),
                                Some(sel!(smartFolderAction:)),
                                &ns(""),
                            )
                        };
                        item.setTag(tag);
                        unsafe { item.setTarget(Some(self)) };
                        menu.addItem(&item);
                    }
                    return;
                }
                Some(Row::Synclet { .. }) => {
                    for (title, action) in
                        [("Schedule\u{2026}", sel!(scheduleSynclet:)), ("Delete Synclet", sel!(deleteSynclet:))]
                    {
                        let item = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(self.mtm()),
                                &ns(title),
                                Some(action),
                                &ns(""),
                            )
                        };
                        unsafe { item.setTarget(Some(self)) };
                        menu.addItem(&item);
                    }
                    return;
                }
                Some(Row::Preset { .. }) => {
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(self.mtm()),
                            &ns("Delete Preset"),
                            Some(sel!(deletePreset:)),
                            &ns(""),
                        )
                    };
                    unsafe { item.setTarget(Some(self)) };
                    menu.addItem(&item);
                    return;
                }
                Some(Row::RemoteFavorite { connected: true, .. }) => {
                    add_site_item("Disconnect", SiteAction::Disconnect);
                    menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                }
                _ => {}
            }
            if let Some(Row::Place { favorite: true, .. } | Row::RemoteFavorite { .. }) = favorite {
                self.ivars().menu_row.set(row);
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(self.mtm()),
                        &ns("Remove from Sidebar"),
                        Some(sel!(removeFavorite:)),
                        &ns(""),
                    )
                };
                unsafe { item.setTarget(Some(self)) };
                menu.addItem(&item);
            }
        }
    }
);

impl Sidebar {
    /// A row for dragging (headers stay put).
    fn row_writer(&self, row: NSInteger) -> Option<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> {
        if self.is_header(row) {
            return None;
        }
        let item = objc2_app_kit::NSPasteboardItem::new();
        item.setString_forType(&ns(&row.to_string()), &ns(ROW_TYPE));
        Some(ProtocolObject::from_retained(item))
    }

    /// The section a row is in: its header's row and the rows of items.
    fn section_of(&self, row: usize) -> Option<(usize, std::ops::Range<usize>)> {
        let rows = self.ivars().rows.borrow();
        let header = (0..=row.min(rows.len().checked_sub(1)?)).rev().find(|&i| matches!(rows[i], Row::Header(_)))?;
        let end = (header + 1..rows.len()).find(|&i| matches!(rows[i], Row::Header(_))).unwrap_or(rows.len());
        Some((header, header + 1..end))
    }

    /// Where a row dragged from `from` would go when dropped at `row`
    /// (between rows): within its own section only.
    fn move_target(&self, from: usize, row: NSInteger) -> Option<usize> {
        let (_, items) = self.section_of(from)?;
        let to = usize::try_from(row).ok()?;
        (items.start..=items.end).contains(&to).then_some(to)
    }

    /// Moves a row within its section and keeps that order.
    fn move_row(&self, from: usize, row: NSInteger) -> bool {
        let Some(to) = self.move_target(from, row) else { return false };
        let Some((header, items)) = self.section_of(from) else { return false };
        let (section, mut keys) = {
            let rows = self.ivars().rows.borrow();
            let section = match &rows[header] {
                Row::Header(title) => title.to_string(),
                _ => return false,
            };
            (section, rows[items.clone()].iter().map(key).collect::<Vec<String>>())
        };
        let moved = keys.remove(from - items.start);
        // Dropping below its old place: one row up, as it left.
        let at = if to > from { to - 1 } else { to } - items.start;
        keys.insert(at.min(keys.len()), moved);
        super::update_settings(|s| {
            s.sidebar_order.insert(section, keys);
        });
        super::reload_sidebar();
        true
    }

    fn preset_at(&self, row: NSInteger) -> Option<usize> {
        let rows = self.ivars().rows.borrow();
        match usize::try_from(row).ok().and_then(|r| rows.get(r)) {
            Some(Row::Preset { index, .. }) => Some(*index),
            _ => None,
        }
    }

    fn is_header(&self, row: NSInteger) -> bool {
        let rows = self.ivars().rows.borrow();
        matches!(usize::try_from(row).ok().and_then(|r| rows.get(r)), Some(Row::Header(_)))
    }

    fn cell_for(&self, row: NSInteger) -> Option<Retained<NSView>> {
        let zoom = self.ivars().zoom.get();
        let rows = self.ivars().rows.borrow();
        let index = usize::try_from(row).ok()?;
        let row = rows.get(index)?;
        Some(match row {
            Row::Header(title) => {
                let field = NSTextField::labelWithString(&ns(title), self.mtm());
                field.setFont(Some(&NSFont::boldSystemFontOfSize((NSFont::smallSystemFontSize() * zoom).round())));
                let color =
                    super::themed::colors().map_or_else(objc2_app_kit::NSColor::secondaryLabelColor, |c| c.secondary);
                field.setTextColor(Some(&color));
                Retained::into_super(Retained::into_super(field))
            }
            Row::Place { title, path, symbol: name, volume, .. } => {
                // A network share: a networked drive in the accent color
                // (macOS gives shares a plain drive icon).
                let network = volume.as_ref().filter(|v| v.network);
                let glyph = if network.is_some() { Some("externaldrive.connected.to.line.below") } else { *name };
                let icon = glyph.and_then(|name| symbol(name, title)).unwrap_or_else(|| icon_for_path(path));
                let tint = glyph.is_some().then(accent);
                let tip = network.map(|v| format!("Network volume: {}", share_address(&v.source)));
                let view = cell(self.mtm(), title, &icon, tint, tip.as_deref(), zoom);
                if volume.is_some() {
                    let what = if network.is_some() { "Disconnect" } else { "Eject" };
                    self.add_eject(&view, index, zoom, sel!(ejectVolume:), what);
                }
                view
            }
            Row::Site { title, detail, connected, .. } | Row::RemoteFavorite { title, detail, connected, .. } => {
                let icon = symbol("server.rack", title).unwrap_or_else(super::util::folder_icon);
                // Connected: a green icon and an eject button.
                let (tint, tip) = if *connected {
                    (objc2_app_kit::NSColor::systemGreenColor(), format!("{detail} (connected)"))
                } else {
                    (objc2_app_kit::NSColor::secondaryLabelColor(), detail.clone())
                };
                let view = cell(self.mtm(), title, &icon, Some(tint), Some(&tip), zoom);
                if *connected {
                    self.add_eject(&view, index, zoom, sel!(ejectSite:), "Disconnect");
                }
                view
            }
            Row::SmartFolder { name, .. } => {
                let icon = symbol("folder.badge.gearshape", name).unwrap_or_else(super::util::folder_icon);
                cell(self.mtm(), name, &icon, Some(accent()), Some("Search again and show what is found"), zoom)
            }
            Row::Synclet { name, .. } => {
                // Scheduled: a clock; its last run failed: a warning.
                let schedule = super::current_settings()
                    .and_then(|s| s.synclets.iter().find(|x| &x.name == name).and_then(|x| x.schedule));
                let run = schedule.and(crate::schedule::runs().remove(name.as_str()));
                let failed = run.as_ref().is_some_and(|r| !r.ok);
                let (glyph, tint) = match (schedule, failed) {
                    (_, true) => ("exclamationmark.triangle", objc2_app_kit::NSColor::systemOrangeColor()),
                    (Some(_), false) => ("clock.arrow.2.circlepath", accent()),
                    (None, false) => ("arrow.triangle.2.circlepath", accent()),
                };
                let icon = symbol(glyph, name).unwrap_or_else(super::util::folder_icon);
                let mut tip = "Open this sync".to_string();
                if let Some(schedule) = schedule {
                    tip.push_str(&format!("\nRuns {} by itself.", schedule.describe()));
                    match &run {
                        Some(run) => {
                            let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(run.when);
                            tip.push_str(&format!(
                                "\nLast run {}: {}.",
                                super::util::format_date(Some(when)),
                                run.summary
                            ));
                        }
                        None => tip.push_str("\nNot run yet."),
                    }
                }
                cell(self.mtm(), name, &icon, Some(tint), Some(&tip), zoom)
            }
            Row::Preset { name, .. } => {
                let icon = symbol("character.cursor.ibeam", name).unwrap_or_else(super::util::folder_icon);
                cell(
                    self.mtm(),
                    name,
                    &icon,
                    Some(accent()),
                    Some("Drop items here to rename them with this preset, or click to rename the selection"),
                    zoom,
                )
            }
            Row::Network => {
                let icon = symbol("network", "Network").unwrap_or_else(super::util::folder_icon);
                cell(self.mtm(), "Network", &icon, None, Some("File servers on your network"), zoom)
            }
            Row::Tag { name, color } => {
                let icon = symbol("circle.fill", name).unwrap_or_else(super::util::folder_icon);
                cell(self.mtm(), name, &icon, super::util::tag_color(*color), None, zoom)
            }
        })
    }

    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SidebarIvars {
            default_background: OnceCell::new(),
            rows: RefCell::new(Vec::new()),
            table: OnceCell::new(),
            scroll: OnceCell::new(),
            updating: Cell::new(false),
            menu_row: Cell::new(None),
            zoom: Cell::new(1.0),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };

        let table = NSTableView::new(mtm);
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns("place"));
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setStyle(NSTableViewStyle::SourceList);
        let _ = this.ivars().default_background.set(table.backgroundColor());
        table.setRowHeight(24.0);
        table.registerForDraggedTypes(&NSArray::from_slice(&[
            unsafe { NSPasteboardTypeFileURL },
            &*ns(super::pane_view::ITEMS_TYPE),
            &*ns(ROW_TYPE),
        ]));
        table.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move, true);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*this)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        }
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        unsafe { table.setMenu(Some(&menu)) };
        // Clicking never moves focus away from the file panes.
        table.setRefusesFirstResponder(true);

        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&table));
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);

        let _ = this.ivars().table.set(table);
        let _ = this.ivars().scroll.set(scroll);
        this
    }

    pub fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.ivars().scroll.get().expect("built").clone())
    }

    fn table(&self) -> &NSTableView {
        self.ivars().table.get().expect("built")
    }

    /// Rebuilds the rows from the favorites and mounted volumes.
    pub fn reload(
        &self,
        favorites: &[PathBuf],
        remote_favorites: &[crate::settings::RemoteFavorite],
        sites: &[crate::sites::Site],
        connected: &[String],
        saved: Saved,
        current: Current,
    ) {
        let Saved { synclets, presets, smart_folders, order } = saved;
        let mut rows = vec![Row::Header("Favorites")];
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let standard = [
            (dirs::home_dir(), "house"),
            (dirs::desktop_dir(), "menubar.dock.rectangle"),
            (dirs::document_dir(), "doc"),
            (dirs::download_dir(), "arrow.down.circle"),
            (Some(PathBuf::from("/Applications")), "square.grid.2x2"),
        ];
        for (path, name) in standard {
            if let Some(path) = path {
                let title = if path == home { title_of(&home) } else { title_of(&path) };
                rows.push(Row::Place { title, path, symbol: Some(name), favorite: false, volume: None });
            }
        }
        for path in favorites {
            rows.push(Row::Place {
                title: title_of(path),
                path: path.clone(),
                symbol: None,
                favorite: true,
                volume: None,
            });
        }
        for favorite in remote_favorites {
            // Bookmarks of deleted sites are left out.
            let Some(site) = sites.iter().find(|s| s.id == favorite.site_id) else { continue };
            let folder = if favorite.path.parent().is_none() { "/".to_string() } else { title_of(&favorite.path) };
            rows.push(Row::RemoteFavorite {
                site_id: favorite.site_id.clone(),
                path: favorite.path.clone(),
                title: format!("{folder} ({})", site.name),
                detail: format!("{}{}", site.address(), favorite.path.display()),
                connected: connected.contains(&favorite.site_id),
            });
        }
        if !smart_folders.is_empty() {
            rows.push(Row::Header("Smart Folders"));
            for (index, name) in smart_folders.iter().enumerate() {
                rows.push(Row::SmartFolder { index, name: name.clone() });
            }
        }
        rows.push(Row::Header("Locations"));
        if let Some(icloud) = crate::pane::icloud_drive() {
            rows.push(Row::Place {
                title: "iCloud Drive".into(),
                path: icloud,
                symbol: Some("icloud"),
                favorite: false,
                volume: None,
            });
        }
        for (title, path, volume) in volumes() {
            rows.push(Row::Place { title, path, symbol: None, favorite: false, volume });
        }
        rows.push(Row::Network);
        rows.push(Row::Header("Sites"));
        for site in sites {
            let title = if site.folder.is_empty() {
                site.name.clone()
            } else {
                format!("{} \u{203a} {}", site.folder, site.name)
            };
            rows.push(Row::Site {
                id: site.id.clone(),
                title,
                detail: site.address(),
                connected: connected.contains(&site.id),
            });
        }
        if !synclets.is_empty() {
            rows.push(Row::Header("Synclets"));
            for (index, name) in synclets.iter().enumerate() {
                rows.push(Row::Synclet { index, name: name.clone() });
            }
        }
        if !presets.is_empty() {
            rows.push(Row::Header("Rename Presets"));
            for (index, name) in presets.iter().enumerate() {
                rows.push(Row::Preset { index, name: name.clone() });
            }
        }
        rows.push(Row::Header("Tags"));
        for (name, color) in crate::fs::tags::COLORS {
            rows.push(Row::Tag { name, color });
        }
        *self.ivars().rows.borrow_mut() = arrange(rows, order);
        self.table().reloadData();
        self.highlight(current);
    }

    /// An eject button at the right of a row's cell.
    fn add_eject(&self, view: &NSView, row: usize, zoom: f64, action: objc2::runtime::Sel, tip: &str) {
        let mtm = self.mtm();
        let side = (16.0 * zoom).round();
        let frame = view.frame();
        let button = objc2_app_kit::NSButton::initWithFrame(
            objc2_app_kit::NSButton::alloc(mtm),
            NSRect::new(
                NSPoint::new(frame.size.width - side - 6.0, ((frame.size.height - side) / 2.0).floor()),
                NSSize::new(side, side),
            ),
        );
        button.setBordered(false);
        if let Some(image) = symbol("eject.fill", tip) {
            button.setImage(Some(&image));
        }
        button.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyDown);
        button.setContentTintColor(Some(&objc2_app_kit::NSColor::secondaryLabelColor()));
        button.setToolTip(Some(&ns(tip)));
        button.setTag(row as isize);
        button.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);
        unsafe {
            button.setTarget(Some(self));
            button.setAction(Some(action));
        }
        view.addSubview(&button);
        // The title makes room for it.
        if let Some(field) = view.subviews().iter().find_map(|v| v.downcast::<NSTextField>().ok()) {
            let mut text = field.frame();
            text.size.width -= side + 6.0;
            field.setFrame(text);
        }
    }

    /// Clicking a synclet opens it; its row does not stay selected.
    fn deselect_soon(&self) {
        dispatch2::DispatchQueue::main().exec_async(super::refresh_sidebar_highlight);
    }

    /// The theme's sidebar and text colors (or macOS's).
    pub fn apply_theme(&self) {
        let scroll = self.ivars().scroll.get().expect("built");
        match super::themed::colors() {
            Some(colors) => {
                self.table().setBackgroundColor(&colors.sidebar);
                scroll.setBackgroundColor(&colors.sidebar);
                scroll.setDrawsBackground(true);
            }
            None => {
                if let Some(color) = self.ivars().default_background.get() {
                    self.table().setBackgroundColor(color);
                }
                scroll.setDrawsBackground(false);
            }
        }
        self.table().reloadData();
    }

    /// Scales the rows and their text (1 is normal).
    pub fn set_zoom(&self, zoom: f64) {
        if (self.ivars().zoom.get() - zoom).abs() < 0.01 {
            return;
        }
        self.ivars().zoom.set(zoom);
        self.table().setRowHeight((24.0 * zoom).round());
        self.table().reloadData();
    }

    /// Selects the row of the active pane's folder or site, if there is one.
    pub fn highlight(&self, current: Current) {
        let row = self.ivars().rows.borrow().iter().position(|r| match (r, &current) {
            (Row::Place { path, .. }, Current::Local(current)) => path == current,
            (Row::RemoteFavorite { site_id, path, .. }, Current::Site(current, location)) => {
                site_id == current && path == location
            }
            (Row::Site { id, .. }, Current::Site(current, _)) => id == current,
            (Row::Network, Current::Network) => true,
            _ => false,
        });
        self.ivars().updating.set(true);
        match row {
            Some(row) => self.table().selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false),
            None => unsafe { self.table().deselectAll(None) },
        }
        self.ivars().updating.set(false);
    }
}

/// Names of saved synclets and rename presets, in order.
pub struct Saved<'a> {
    pub synclets: &'a [String],
    pub presets: &'a [String],
    pub smart_folders: &'a [String],
    /// The order you dragged each section's items into (by section title).
    pub order: &'a std::collections::BTreeMap<String, Vec<String>>,
}

/// The pasteboard type of a sidebar row being dragged (its row number).
const ROW_TYPE: &str = "io.github.houseofmackee.forkz.sidebar-row";

/// The row being dragged within the sidebar, if that is what is dragged.
fn dragged_row(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<usize> {
    info.draggingPasteboard().stringForType(&ns(ROW_TYPE))?.to_string().parse().ok()
}

/// What identifies a row across launches, for its place in the order.
fn key(row: &Row) -> String {
    match row {
        Row::Header(title) => format!("header:{title}"),
        Row::Place { path, .. } => format!("place:{}", path.display()),
        Row::Site { id, .. } => format!("site:{id}"),
        Row::RemoteFavorite { site_id, path, .. } => format!("remote:{site_id}:{}", path.display()),
        Row::SmartFolder { name, .. } => format!("smart:{name}"),
        Row::Synclet { name, .. } => format!("synclet:{name}"),
        Row::Preset { name, .. } => format!("preset:{name}"),
        Row::Network => "network".into(),
        Row::Tag { name, .. } => format!("tag:{name}"),
    }
}

/// Each section's items in the order you dragged them into; items not in
/// it (new ones) keep their place after those.
fn arrange(rows: Vec<Row>, order: &std::collections::BTreeMap<String, Vec<String>>) -> Vec<Row> {
    let mut arranged = Vec::with_capacity(rows.len());
    let mut section: Vec<Row> = Vec::new();
    let mut title: Option<&str> = None;
    let flush = |section: &mut Vec<Row>, title: Option<&str>, arranged: &mut Vec<Row>| {
        if let Some(keys) = title.and_then(|t| order.get(t)) {
            section.sort_by_key(|row| keys.iter().position(|k| *k == key(row)).unwrap_or(usize::MAX));
        }
        arranged.append(section);
    };
    for row in rows {
        if let Row::Header(name) = row {
            flush(&mut section, title, &mut arranged);
            title = Some(name);
            arranged.push(row);
        } else {
            section.push(row);
        }
    }
    flush(&mut section, title, &mut arranged);
    arranged
}

/// What the active pane shows, to highlight it in the sidebar.
pub enum Current {
    Local(PathBuf),
    /// A folder on a connection opened from this site (by id).
    Site(String, PathBuf),
    /// Network (the servers on the local network).
    Network,
    Other,
}

/// The theme's accent color, or macOS's.
fn accent() -> Retained<objc2_app_kit::NSColor> {
    super::themed::colors().map_or_else(objc2_app_kit::NSColor::controlAccentColor, |c| c.accent)
}

/// A share's address from what it was mounted from ("//me@server/Share"
/// as "smb://server/Share"; NFS's "server:/export" as it is).
fn share_address(source: &str) -> String {
    match source.strip_prefix("//") {
        Some(rest) => {
            let rest = rest.split_once('@').map_or(rest, |(_, host)| host);
            format!("smb://{rest}")
        }
        None => source.to_string(),
    }
}

/// Mounted volumes: the startup disk first, then /Volumes (with what can
/// be ejected).
fn volumes() -> Vec<(String, PathBuf, Option<crate::fs::Volume>)> {
    let mut found = Vec::new();
    let mut startup = "Macintosh HD".to_string();
    // The startup disk appears in /Volumes as a link to "/".
    if let Ok(entries) = std::fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            if std::fs::read_link(entry.path()).is_ok_and(|t| t == Path::new("/")) {
                startup = entry.file_name().to_string_lossy().into_owned();
            }
        }
    }
    // Mounted volumes only, as Finder shows them (not Time Machine's
    // snapshots and backups, nor folders left behind in /Volumes).
    let mut others: Vec<(String, PathBuf, Option<crate::fs::Volume>)> = crate::fs::browsable_volumes()
        .into_iter()
        .filter_map(|v| Some((v.path.file_name()?.to_string_lossy().into_owned(), v.path.clone(), Some(v))))
        .filter(|(name, _, _)| !name.starts_with('.'))
        .collect();
    others.sort_by(|a, b| crate::fs::natural_cmp(&a.0, &b.0));
    found.push((startup, PathBuf::from("/"), None));
    found.extend(others);
    found
}

/// A row: an icon (tinted if asked) and a title, scaled by `zoom`.
fn cell(
    mtm: MainThreadMarker,
    title: &str,
    icon: &objc2_app_kit::NSImage,
    tint: Option<Retained<objc2_app_kit::NSColor>>,
    tooltip: Option<&str>,
    zoom: f64,
) -> Retained<NSView> {
    let height = (24.0 * zoom).round();
    let side = (16.0 * zoom).round();
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(180.0, height));
    let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(mtm), frame);
    let image = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(NSPoint::new(2.0, ((height - side) / 2.0).floor()), NSSize::new(side, side)),
    );
    image.setImage(Some(icon));
    image.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(tint) = &tint {
        image.setContentTintColor(Some(tint));
    }
    let field = NSTextField::labelWithString(&ns(title), mtm);
    let size = (13.0 * zoom).round();
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    let text_height = (size * 1.25).ceil() + 1.0;
    field.setFrame(NSRect::new(
        NSPoint::new(side + 8.0, ((height - text_height) / 2.0).floor()),
        NSSize::new(180.0 - side - 12.0, text_height),
    ));
    field.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
    if let Some(tooltip) = tooltip {
        field.setToolTip(Some(&ns(tooltip)));
    }
    if let Some(colors) = super::themed::colors() {
        field.setTextColor(Some(&colors.text));
    }
    cell.addSubview(&image);
    cell.addSubview(&field);
    unsafe {
        cell.setImageView(Some(&image));
        cell.setTextField(Some(&field));
    }
    Retained::into_super(cell)
}
