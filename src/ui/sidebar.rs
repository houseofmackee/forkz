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
        /// A share listed under its server's row.
        indent: bool,
    },
    /// A server with several shares mounted: they are listed under it,
    /// and clicking it shows or hides them.
    Server {
        host: String,
        expanded: bool,
        /// Where its shares are mounted (also when they are hidden).
        paths: Vec<PathBuf>,
    },
    /// A server found on the network with nothing mounted: clicking it
    /// connects (mounts a share).
    Found {
        name: String,
        address: String,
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

        /// The eject button of a server: unmounts each of its shares.
        #[unsafe(method(ejectServer:))]
        fn eject_server(&self, sender: &objc2_app_kit::NSButton) {
            let paths = match self.ivars().rows.borrow().get(sender.tag() as usize) {
                Some(Row::Server { paths, .. }) => paths.clone(),
                _ => Vec::new(),
            };
            for path in paths {
                super::eject_volume(&path, true);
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
                Some(Row::Found { address, .. }) => {
                    // Mounting asks for a sign-in; the row does not stay selected.
                    self.deselect_soon();
                    dispatch2::DispatchQueue::main().exec_async(move || super::connect_address(&address));
                }
                Some(Row::Server { host, .. }) => {
                    // Shows or hides its shares; the row does not stay selected.
                    dispatch2::DispatchQueue::main().exec_async(move || super::toggle_server_shares(&host));
                }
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
        drop_slot(&self.ivars().rows.borrow(), items, from, usize::try_from(row).ok()?)
    }

    /// Moves a row (with a server's shares) within its section and keeps
    /// that order.
    fn move_row(&self, from: usize, row: NSInteger) -> bool {
        let Some(to) = self.move_target(from, row) else { return false };
        let Some((header, items)) = self.section_of(from) else { return false };
        let (section, keys) = {
            let rows = self.ivars().rows.borrow();
            let section = match &rows[header] {
                Row::Header(title) => title.to_string(),
                _ => return false,
            };
            let keys = rows[items.clone()].iter().map(key).collect::<Vec<String>>();
            let block = block_of(&rows, from);
            let saved = super::current_settings().and_then(|s| s.sidebar_order.get(&section).cloned());
            let keys = moved_keys(keys, items.start, block, to);
            (section, with_hidden_shares(keys, &rows[items.clone()], saved.as_deref().unwrap_or(&[])))
        };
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
            Row::Place { title, path, symbol: name, volume, indent, .. } => {
                // A network share: a networked drive in the accent color
                // (macOS gives shares a plain drive icon).
                let network = volume.as_ref().filter(|v| v.network);
                let glyph = if network.is_some() { Some("externaldrive.connected.to.line.below") } else { *name };
                let icon = glyph.and_then(|name| symbol(name, title)).unwrap_or_else(|| icon_for_path(path));
                let tint = glyph.is_some().then(accent);
                let tip = network.map(|v| format!("Network volume: {}", share_address(&v.source)));
                let shift = if *indent { 2.0 * INDENT * zoom } else { 0.0 };
                let view = cell_shifted(self.mtm(), title, &icon, tint, tip.as_deref(), zoom, shift);
                if volume.is_some() {
                    let what = if network.is_some() { "Disconnect" } else { "Eject" };
                    self.add_eject(&view, index, zoom, sel!(ejectVolume:), what);
                }
                view
            }
            Row::Server { host, expanded, paths } => {
                let icon = symbol("server.rack", host).unwrap_or_else(super::util::folder_icon);
                let tip = format!(
                    "{host}: {} network volumes (click to {})",
                    paths.len(),
                    if *expanded { "hide" } else { "show" }
                );
                let view = cell_shifted(self.mtm(), host, &icon, Some(accent()), Some(&tip), zoom, INDENT * zoom);
                self.add_chevron(&view, *expanded, zoom);
                self.add_eject(&view, index, zoom, sel!(ejectServer:), "Disconnect all");
                view
            }
            Row::Found { name, address } => {
                let icon = symbol("server.rack", name).unwrap_or_else(super::util::folder_icon);
                let tip = format!("{name}: not connected (click to connect to {address})");
                cell(self.mtm(), name, &icon, Some(objc2_app_kit::NSColor::secondaryLabelColor()), Some(&tip), zoom)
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
        let Saved { synclets, presets, smart_folders, order, collapsed, discovered } = saved;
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
                rows.push(Row::Place { title, path, symbol: Some(name), favorite: false, volume: None, indent: false });
            }
        }
        for path in favorites {
            rows.push(Row::Place {
                title: title_of(path),
                path: path.clone(),
                symbol: None,
                favorite: true,
                volume: None,
                indent: false,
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
                indent: false,
            });
        }
        let volumes = volumes();
        let mut mounted = mounted_hosts(&crate::fs::network_mounts());
        mounted.extend(local_hosts());
        rows.extend(group_volumes(volumes, collapsed));
        rows.extend(
            unmounted_servers(discovered, &mounted).into_iter().map(|(name, address)| Row::Found { name, address }),
        );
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

    /// A small arrow at the left of a server's row: down when its shares
    /// are shown, right when hidden.
    fn add_chevron(&self, view: &NSView, expanded: bool, zoom: f64) {
        let height = view.frame().size.height;
        let side = (10.0 * zoom).round();
        let image = NSImageView::initWithFrame(
            NSImageView::alloc(self.mtm()),
            NSRect::new(NSPoint::new(2.0, ((height - side) / 2.0).floor()), NSSize::new(side, side)),
        );
        let name = if expanded { "chevron.down" } else { "chevron.right" };
        if let Some(glyph) = symbol(name, if expanded { "Hide shares" } else { "Show shares" }) {
            image.setImage(Some(&glyph));
        }
        image.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyUpOrDown);
        image.setContentTintColor(Some(&objc2_app_kit::NSColor::secondaryLabelColor()));
        view.addSubview(&image);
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
    /// Servers (lower case) whose shares are hidden under them.
    pub collapsed: &'a [String],
    /// Servers found on the network (name, address), mounted or not.
    pub discovered: &'a [(String, String)],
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
        Row::Server { host, .. } => format!("server:{}", host.to_lowercase()),
        Row::Found { address, .. } => format!("found:{}", server_of(address).unwrap_or_default().to_lowercase()),
        Row::Site { id, .. } => format!("site:{id}"),
        Row::RemoteFavorite { site_id, path, .. } => format!("remote:{site_id}:{}", path.display()),
        Row::SmartFolder { name, .. } => format!("smart:{name}"),
        Row::Synclet { name, .. } => format!("synclet:{name}"),
        Row::Preset { name, .. } => format!("preset:{name}"),
        Row::Network => "network".into(),
        Row::Tag { name, .. } => format!("tag:{name}"),
    }
}

/// A share listed under its server.
fn is_share(rows: &[Row], i: usize) -> bool {
    matches!(rows.get(i), Some(Row::Place { indent: true, .. }))
}

fn is_header(rows: &[Row], i: usize) -> bool {
    matches!(rows.get(i), Some(Row::Header(_)))
}

/// The rows that move with row `from`: a server with its shares, any
/// other row alone.
fn block_of(rows: &[Row], from: usize) -> std::ops::Range<usize> {
    match rows.get(from) {
        Some(Row::Server { .. }) => from..(from + 1..).find(|&i| !is_share(rows, i)).unwrap_or(rows.len()),
        _ => from..from + 1,
    }
}

/// Where a row dragged from `from` goes when dropped at `to` (between
/// rows) in a section whose items are `items`: within the section only.
/// A share stays among the shares of its server, and anything else lands
/// before a server rather than among its shares.
fn drop_slot(rows: &[Row], items: std::ops::Range<usize>, from: usize, to: usize) -> Option<usize> {
    // A row from before the sidebar changed under the drag may not be one.
    if !(items.start..=items.end).contains(&to) || !items.contains(&from) || is_header(rows, from) {
        return None;
    }
    if is_share(rows, from) {
        // Not before the first share, where the server's row is.
        let first = (items.start..from).rev().take_while(|&i| is_share(rows, i)).last().unwrap_or(from);
        let end = (from + 1..).find(|&i| !is_share(rows, i)).unwrap_or(rows.len());
        return (first..=end).contains(&to).then_some(to);
    }
    let mut to = to;
    while to > items.start && is_share(rows, to) {
        to -= 1;
    }
    Some(to)
}

/// `keys` with the shares hidden under collapsed servers put back right
/// after their server, in the order they were saved in.
fn with_hidden_shares(keys: Vec<String>, rows: &[Row], saved: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(keys.len());
    for k in keys {
        let hidden = rows.iter().find_map(|r| match r {
            Row::Server { paths, expanded: false, .. } if key(r) == k => Some(paths),
            _ => None,
        });
        out.push(k);
        if let Some(paths) = hidden {
            let mut shares: Vec<String> = paths.iter().map(|p| format!("place:{}", p.display())).collect();
            shares.sort_by_key(|s| saved.iter().position(|k| k == s).unwrap_or(usize::MAX));
            out.extend(shares);
        }
    }
    out
}

/// A section's keys with the `block` rows (numbered from `start`) moved to
/// where `to` is (also numbered from `start`).
fn moved_keys(mut keys: Vec<String>, start: usize, block: std::ops::Range<usize>, to: usize) -> Vec<String> {
    let moved: Vec<String> = keys.drain(block.start - start..block.end - start).collect();
    // Dropping below its old place: as many rows up as left.
    let at = if to > block.start { to - block.len() } else { to } - start;
    let at = at.min(keys.len());
    keys.splice(at..at, moved);
    keys
}

/// Each section's items in the order you dragged them into; items not in
/// it (new ones) keep their place after those. A server's shares stay
/// with it (in their own order), and a server you have not placed yet
/// takes the place of its first share you had.
fn arrange(rows: Vec<Row>, order: &std::collections::BTreeMap<String, Vec<String>>) -> Vec<Row> {
    let mut arranged = Vec::with_capacity(rows.len());
    let mut section: Vec<Row> = Vec::new();
    let mut title: Option<&str> = None;
    let flush = |section: &mut Vec<Row>, title: Option<&str>, arranged: &mut Vec<Row>| {
        let Some(keys) = title.and_then(|t| order.get(t)) else {
            arranged.append(section);
            return;
        };
        let at = |row: &Row| keys.iter().position(|k| *k == key(row));
        // Rows with the shares that follow them.
        let mut units: Vec<Vec<Row>> = Vec::new();
        for row in section.drain(..) {
            match (&row, units.last_mut()) {
                (Row::Place { indent: true, .. }, Some(unit)) => unit.push(row),
                _ => units.push(vec![row]),
            }
        }
        for unit in &mut units {
            if unit.len() > 1 {
                unit[1..].sort_by_key(|row| at(row).unwrap_or(usize::MAX));
            }
        }
        // A collapsed server also has the places its hidden shares had.
        let place_of = |row: &Row| -> Option<usize> {
            let hidden = match row {
                Row::Server { paths, expanded: false, .. } => {
                    paths.iter().filter_map(|p| keys.iter().position(|k| *k == format!("place:{}", p.display()))).min()
                }
                _ => None,
            };
            at(row).into_iter().chain(hidden).min()
        };
        // Where the unit's own row was put; else where its shares were.
        units.sort_by_key(|unit| {
            unit.first().and_then(at).or_else(|| unit.iter().filter_map(place_of).min()).unwrap_or(usize::MAX)
        });
        arranged.extend(units.into_iter().flatten());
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

/// The server a network volume is mounted from, from its source:
/// "//me@server/Share" (SMB, AFP), "server:/export" (NFS) or
/// "http://server/path" (WebDAV). None when it names no server.
fn server_of(source: &str) -> Option<String> {
    let authority = |rest: &str| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        authority.rsplit_once('@').map_or(authority, |(_, host)| host).to_string()
    };
    // A URL's scheme is letters and digits only ("http"); "nas:/export/a://b" is NFS.
    let url = source.split_once("://").filter(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    // Web servers on different ports (a forwarded 127.0.0.1) are different
    // servers; for SMB and the rest a port is another way in to the same one.
    // The port a web URL means when it has none.
    let web = url.and_then(|(scheme, _)| match scheme.to_ascii_lowercase().as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    });
    let host = if let Some((_, rest)) = url {
        authority(rest)
    } else if let Some(rest) = source.strip_prefix("//") {
        authority(rest)
    } else if let Some((host, _)) = source.split_once(":/") {
        // "server:/export" or "user@server:/export"; a local device
        // ("/dev/disk4s1") has no colon.
        host.rsplit_once('@').map_or(host, |(_, host)| host).to_string()
    } else if source.contains('@') {
        // AFP's "afp_token@server/Share".
        authority(source)
    } else {
        return None;
    };
    let host = host.as_str();
    if let Some(default) = web {
        // Web servers keep their port unless it is the scheme's default.
        let (name, port) = match host.strip_prefix('[') {
            Some(v6) => {
                let (name, rest) = v6.split_once(']')?;
                (name, rest.strip_prefix(':').unwrap_or(""))
            }
            None if host.matches(':').count() == 1 => host.split_once(':')?,
            None => (host, ""),
        };
        let name = name.trim_end_matches('.');
        let name = name.parse::<std::net::Ipv6Addr>().map_or_else(|_| name.to_string(), |v6| v6.to_string());
        if name.is_empty() {
            return None;
        }
        // "00443" is 443; a port that is not a number stays as written.
        let port = match port.parse::<u16>() {
            Ok(n) if port.bytes().all(|b| b.is_ascii_digit()) => n.to_string(),
            _ => port.to_string(),
        };
        if port.is_empty() || port == default.to_string() {
            return Some(name);
        }
        let name = if name.contains(':') { format!("[{name}]") } else { name };
        return Some(format!("{name}:{port}"));
    }
    // A port ("server:8080") is not part of the name; an IPv6 address
    // in brackets is kept whole.
    // (more than one colon, without brackets: an IPv6 address, kept whole).
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None if host.matches(':').count() > 1 => host,
        None => host.split(':').next()?,
    };
    // "nas.local." is "nas.local".
    let host = host.trim_end_matches('.');
    // One spelling for an IPv6 address.
    if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
        return Some(v6.to_string());
    }
    (!host.is_empty() && !host.contains('/')).then(|| host.to_string())
}

/// The servers (lower case) that have a network volume mounted.
fn mounted_hosts(volumes: &[crate::fs::Volume]) -> Vec<String> {
    volumes
        .iter()
        .filter(|v| v.network)
        .filter_map(|v| server_of(&v.source))
        .map(|h| without_port(&h).to_lowercase())
        .collect()
}

/// A server key without the port a web mount keeps in it ("nas:8443",
/// "[::1]:8081"): the host is mounted whatever the port.
fn without_port(key: &str) -> &str {
    match key.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None if key.matches(':').count() == 1 => key.split(':').next().unwrap_or(key),
        None => key,
    }
}

/// The Bonjour name (LocalHostName plus ".local") from the latest
/// successful `warm_local_hosts`.
static LOCAL_NAME: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The exact `gethostname()` value, which may be a router-assigned name.
fn host_name() -> Option<String> {
    let mut buffer = [0 as libc::c_char; 256];
    if unsafe { libc::gethostname(buffer.as_mut_ptr(), buffer.len() - 1) } != 0 {
        return None;
    }
    let name = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

/// Looks up the Mac's Bonjour name (runs `scutil`, so not on the main
/// thread); each look replaces the last good one, so a rename is picked up
/// and a failed look keeps what was known.
pub fn warm_local_hosts() {
    let local = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|n| !n.is_empty());
    if let Some(local) = local {
        *LOCAL_NAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{local}.local"));
    }
}

/// This Mac's own names: its host name now, and its Bonjour name once
/// `warm_local_hosts` has run.
fn local_hosts() -> Vec<String> {
    let known = LOCAL_NAME.lock().unwrap_or_else(|e| e.into_inner()).clone();
    host_name().into_iter().chain(known).collect()
}

/// A host name as compared: lower case, without a trailing dot, and a
/// single label without its ".local" ("nas.local" is "nas").
fn host_key(host: &str) -> String {
    let host = host.to_lowercase();
    let host = host.trim_end_matches('.');
    match host.strip_suffix(".local") {
        Some(label) if !label.contains('.') => label.to_string(),
        _ => host.to_string(),
    }
}

/// Whether two host names are the same server: equal ignoring case, a
/// trailing dot, and a single label with ".local" ("nas" and "nas.local",
/// not "nas.office" and "nas.office.local"); an address only when equal.
fn same_host(a: &str, b: &str) -> bool {
    host_key(a) == host_key(b)
}

/// The discovered servers (name, address) with nothing mounted, by name:
/// not those whose host is in `mounted` (or is this Mac), nor a second of
/// the same host.
fn unmounted_servers(found: &[(String, String)], mounted: &[String]) -> Vec<(String, String)> {
    let mut shown: Vec<(String, String)> = Vec::new();
    let mut hosts: Vec<String> = Vec::new();
    let mut sorted: Vec<&(String, String)> = found.iter().collect();
    sorted.sort_by_key(|(name, _)| name.to_lowercase());
    for (name, address) in sorted {
        let Some(host) = server_of(address) else { continue };
        let is_mounted = mounted.iter().chain(&hosts).any(|m| same_host(m, &host));
        if !is_mounted {
            hosts.push(host);
            shown.push((name.clone(), address.clone()));
        }
    }
    shown
}

/// Volumes as sidebar rows: network shares of a server that has several
/// mounted are listed under a row for the server (unless it is in
/// `collapsed`, in lower case); one share alone, and disks, stay as they
/// are, in their order.
fn group_volumes(volumes: Vec<(String, PathBuf, Option<crate::fs::Volume>)>, collapsed: &[String]) -> Vec<Row> {
    let host_of = |volume: &Option<crate::fs::Volume>| {
        volume.as_ref().filter(|v| v.network).and_then(|v| server_of(&v.source)).map(|h| h.to_lowercase())
    };
    let mut count = std::collections::HashMap::<String, usize>::new();
    for (_, _, volume) in &volumes {
        if let Some(host) = host_of(volume) {
            *count.entry(host).or_default() += 1;
        }
    }
    let place = |title: String, path: PathBuf, volume: Option<crate::fs::Volume>, indent: bool| Row::Place {
        title,
        path,
        symbol: None,
        favorite: false,
        volume,
        indent,
    };
    let mut rows = Vec::new();
    let mut done = std::collections::HashSet::<String>::new();
    for (title, path, volume) in &volumes {
        let Some(host) = host_of(volume).filter(|h| count[h] > 1) else {
            rows.push(place(title.clone(), path.clone(), volume.clone(), false));
            continue;
        };
        // The whole server where its first share is.
        if !done.insert(host.clone()) {
            continue;
        }
        let shares: Vec<_> = volumes.iter().filter(|(_, _, v)| host_of(v).as_deref() == Some(host.as_str())).collect();
        let name = volume.as_ref().and_then(|v| server_of(&v.source)).unwrap_or_else(|| host.clone());
        let expanded = !collapsed.contains(&host);
        rows.push(Row::Server { host: name, expanded, paths: shares.iter().map(|(_, p, _)| p.clone()).collect() });
        if expanded {
            rows.extend(shares.into_iter().map(|(t, p, v)| place(t.clone(), p.clone(), v.clone(), true)));
        }
    }
    rows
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
    cell_shifted(mtm, title, icon, tint, tooltip, zoom, 0.0)
}

/// How far a share is indented under its server (points, before zoom).
const INDENT: f64 = 14.0;

/// A row as `cell`, its icon and title moved `shift` points to the right.
fn cell_shifted(
    mtm: MainThreadMarker,
    title: &str,
    icon: &objc2_app_kit::NSImage,
    tint: Option<Retained<objc2_app_kit::NSColor>>,
    tooltip: Option<&str>,
    zoom: f64,
    shift: f64,
) -> Retained<NSView> {
    let height = (24.0 * zoom).round();
    let side = (16.0 * zoom).round();
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(180.0, height));
    let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(mtm), frame);
    let image = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(NSPoint::new(2.0 + shift, ((height - side) / 2.0).floor()), NSSize::new(side, side)),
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
        NSPoint::new(side + 8.0 + shift, ((height - text_height) / 2.0).floor()),
        NSSize::new(180.0 - side - 12.0 - shift, text_height),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn share(name: &str, source: &str) -> (String, PathBuf, Option<crate::fs::Volume>) {
        let path = PathBuf::from("/Volumes").join(name);
        (name.into(), path.clone(), Some(crate::fs::Volume { path, network: true, source: source.into() }))
    }

    fn disk(name: &str) -> (String, PathBuf, Option<crate::fs::Volume>) {
        let path = PathBuf::from("/Volumes").join(name);
        (name.into(), path.clone(), Some(crate::fs::Volume { path, network: false, source: "/dev/disk4s1".into() }))
    }

    /// "Title" for a place (indented with a leading "  "), "[host]" or
    /// "[host]-" (hidden shares) for a server.
    fn shape(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Place { title, indent, .. } => format!("{}{title}", if *indent { "  " } else { "" }),
                Row::Server { host, expanded, .. } => format!("[{host}]{}", if *expanded { "" } else { "-" }),
                Row::Found { name, .. } => format!("~{name}"),
                _ => "?".into(),
            })
            .collect()
    }

    fn tre(volumes: Vec<(String, PathBuf, Option<crate::fs::Volume>)>) -> Vec<String> {
        shape(&group_volumes(volumes, &[]))
    }

    #[test]
    fn server_names_from_sources() {
        for (source, host) in [
            ("//user@192.0.2.10/Alpha", Some("192.0.2.10")),
            ("//GUEST:@nas.local/Share", Some("nas.local")),
            ("//user:p%40ss@nas/Docs", Some("nas")),
            ("//nas/Share", Some("nas")),
            ("//user@nas:445/Share", Some("nas")),
            ("//user@[fe80::1]/Share", Some("fe80::1")),
            ("nas.local:/export/data", Some("nas.local")),
            ("fe80::1:/export", Some("fe80::1")),
            ("user@nas:/export", Some("nas")),
            ("nas-a:/exports/team://archive", Some("nas-a")),
            ("2001:db8:::/export", Some("2001:db8::")),
            ("fe80::2:/export", Some("fe80::2")),
            ("//user@nas.local./A", Some("nas.local")),
            ("afp_token@nas.local/A", Some("nas.local")),
            ("//[2001:0db8:0:0:0:0:0:1]/B", Some("2001:db8::1")),
            ("//[2001:db8::1]/A", Some("2001:db8::1")),
            ("http://nas?x=1", Some("nas")),
            ("http://127.0.0.1:8081/dav", Some("127.0.0.1:8081")),
            ("https://127.0.0.1:8082/dav", Some("127.0.0.1:8082")),
            ("//user@127.0.0.1:8081/Share", Some("127.0.0.1")),
            ("s3://bucket-a", Some("bucket-a")),
            ("sftp://h/a", Some("h")),
            ("http://[::1]:8081/a", Some("[::1]:8081")),
            ("http://[::1]:8082/b", Some("[::1]:8082")),
            ("http://[::1]/b", Some("::1")),
            ("https://nas:443/a", Some("nas")),
            ("https://nas.local:00443/a", Some("nas.local")),
            ("http://nas:+80/x", Some("nas:+80")),
            ("http://127.0.0.1/a", Some("127.0.0.1")),
            ("http://127.0.0.1:443/b", Some("127.0.0.1:443")),
            ("https://127.0.0.1:80/b", Some("127.0.0.1:80")),
            ("https://127.0.0.1/b", Some("127.0.0.1")),
            ("http://[fd00::10]/dav", Some("fd00::10")),
            ("//user@[fd00::10]/Share", Some("fd00::10")),
            ("https://nas/b", Some("nas")),
            ("http://nas.local.:8080/", Some("nas.local:8080")),
            ("https://:8080/", None),
            ("http://nas.local/dav", Some("nas.local")),
            ("https://user@nas.local:8443/dav", Some("nas.local:8443")),
            ("/dev/disk4s1", None),
            ("map auto_home", None),
            ("//", None),
            ("", None),
        ] {
            assert_eq!(server_of(source).as_deref(), host, "{source}");
        }
    }

    #[test]
    fn a_single_share_stays_flat() {
        let rows = tre(vec![
            ("Macintosh HD".into(), "/".into(), None),
            share("Alpha", "//user@192.0.2.10/Alpha"),
            share("Backup", "//user@other/Backup"),
        ]);
        assert_eq!(rows, ["Macintosh HD", "Alpha", "Backup"]);
    }

    #[test]
    fn shares_of_a_server_go_under_it() {
        let rows = tre(vec![
            ("Macintosh HD".into(), "/".into(), None),
            share("Alpha", "//user@192.0.2.10/Alpha"),
            disk("32GB"),
            share("Delta", "//user@192.0.2.10/Delta"),
            share("Foxtrot", "//user@192.0.2.10/Foxtrot"),
            share("Photos", "//user@other/Photos"),
        ]);
        assert_eq!(rows, ["Macintosh HD", "[192.0.2.10]", "  Alpha", "  Delta", "  Foxtrot", "32GB", "Photos"]);
    }

    #[test]
    fn grouping_real_mount_sources() {
        // As macOS reports them: a port on one share, a trailing dot on a
        // Bonjour name.
        let rows = tre(vec![
            share("Delta", "//user@192.0.2.10/Delta"),
            share("Foxtrot", "//user@192.0.2.10:139/Foxtrot"),
            share("shared", "//user@Pine.local./shared"),
            share("Alpha", "//user@192.0.2.10/Alpha"),
        ]);
        assert_eq!(rows, ["[192.0.2.10]", "  Delta", "  Foxtrot", "  Alpha", "shared"]);
    }

    #[test]
    fn two_servers_and_host_case() {
        let rows = tre(vec![
            share("A", "//user@NAS/A"),
            share("X", "//user@zeta/X"),
            share("B", "//user@nas/B"),
            share("Y", "//user@zeta/Y"),
        ]);
        assert_eq!(rows, ["[NAS]", "  A", "  B", "[zeta]", "  X", "  Y"]);
    }

    #[test]
    fn disks_and_unnamed_sources_are_never_grouped() {
        let rows = tre(vec![disk("one"), disk("two"), share("a", "afp_token"), share("b", "afp_token")]);
        assert_eq!(rows, ["one", "two", "a", "b"]);
    }

    #[test]
    fn collapsed_servers_hide_their_shares() {
        let volumes = vec![share("A", "//user@nas/A"), share("B", "//user@nas/B")];
        let rows = group_volumes(volumes, &["nas".to_string()]);
        assert_eq!(shape(&rows), ["[nas]-"]);
        // Its eject button still reaches both.
        assert!(matches!(&rows[0], Row::Server { paths, .. } if paths.len() == 2));
    }

    fn arranged(rows: Vec<Row>, keys: &[&str]) -> Vec<String> {
        let mut all = vec![Row::Header("Locations")];
        all.extend(rows);
        let order =
            std::collections::BTreeMap::from([("Locations".to_string(), keys.iter().map(|k| k.to_string()).collect())]);
        shape(&arrange(all, &order)[1..])
    }

    fn grouped() -> Vec<Row> {
        group_volumes(
            vec![
                ("Macintosh HD".into(), "/".into(), None),
                share("A", "//user@nas/A"),
                share("B", "//user@nas/B"),
                disk("32GB"),
            ],
            &[],
        )
    }

    #[test]
    fn an_order_saved_before_grouping_keeps_the_server_in_place() {
        // The shares first: the server takes its first share's place.
        let rows = arranged(grouped(), &["place:/Volumes/A", "place:/Volumes/B", "place:/", "place:/Volumes/32GB"]);
        assert_eq!(rows, ["[nas]", "  A", "  B", "Macintosh HD", "32GB"]);
    }

    #[test]
    fn a_dragged_server_moves_with_its_shares_and_shares_reorder_within_it() {
        let rows = arranged(
            grouped(),
            &["place:/Volumes/32GB", "server:nas", "place:/Volumes/B", "place:/Volumes/A", "place:/"],
        );
        assert_eq!(rows, ["32GB", "[nas]", "  B", "  A", "Macintosh HD"]);
    }

    #[test]
    fn no_saved_order_leaves_rows_alone() {
        assert_eq!(arranged(grouped(), &[]), ["Macintosh HD", "[nas]", "  A", "  B", "32GB"]);
    }

    fn keys_of(rows: &[Row]) -> Vec<String> {
        rows.iter().map(key).collect()
    }

    /// Locations: HD, [nas] A B, 32GB, Network — rows 1..=6 (row 0 is the header).
    fn section() -> Vec<Row> {
        let mut rows = vec![Row::Header("Locations")];
        rows.extend(grouped());
        rows.push(Row::Network);
        rows
    }

    #[test]
    fn drops_keep_shares_with_their_server() {
        let rows = section();
        // 0 Header, 1 HD, 2 [nas], 3 A, 4 B, 5 32GB, 6 Network
        let items = 1..7;
        assert!(matches!(rows[2], Row::Server { .. }));
        // The server moves as a block, to before or after other rows.
        assert_eq!(block_of(&rows, 2), 2..5);
        assert_eq!(drop_slot(&rows, items.clone(), 2, 6), Some(6));
        assert_eq!(drop_slot(&rows, items.clone(), 2, 1), Some(1));
        // A row dropped among the shares lands before their server.
        assert_eq!(drop_slot(&rows, items.clone(), 5, 4), Some(2));
        assert_eq!(drop_slot(&rows, items.clone(), 1, 3), Some(2));
        // A share moves only among its own server's shares.
        assert_eq!(drop_slot(&rows, items.clone(), 3, 5), Some(5));
        assert_eq!(drop_slot(&rows, items.clone(), 3, 6), None);
        assert_eq!(drop_slot(&rows, items.clone(), 4, 2), None);
        assert_eq!(drop_slot(&rows, items.clone(), 4, 3), Some(3));
        // Not out of the section.
        assert_eq!(drop_slot(&rows, items, 2, 0), None);
    }

    #[test]
    fn moving_rows_reorders_whole_blocks() {
        let rows = section();
        let keys = keys_of(&rows[1..]);
        // The server to the end (below Network).
        let k = moved_keys(keys.clone(), 1, block_of(&rows, 2), 7);
        assert_eq!(
            k,
            ["place:/", "place:/Volumes/32GB", "network", "server:nas", "place:/Volumes/A", "place:/Volumes/B"]
        );
        // The server between 32GB and Network.
        let k = moved_keys(keys.clone(), 1, block_of(&rows, 2), 6);
        assert_eq!(
            k,
            ["place:/", "place:/Volumes/32GB", "server:nas", "place:/Volumes/A", "place:/Volumes/B", "network"]
        );
        // 32GB up above the server.
        let k = moved_keys(keys.clone(), 1, block_of(&rows, 5), 2);
        assert_eq!(
            k,
            ["place:/", "place:/Volumes/32GB", "server:nas", "place:/Volumes/A", "place:/Volumes/B", "network"]
        );
        // Share B above share A.
        let k = moved_keys(keys, 1, block_of(&rows, 4), 3);
        assert_eq!(
            k,
            ["place:/", "server:nas", "place:/Volumes/B", "place:/Volumes/A", "place:/Volumes/32GB", "network"]
        );
    }

    fn found(name: &str, host: &str) -> (String, String) {
        (name.into(), format!("smb://{host}"))
    }

    #[test]
    fn unmounted_servers_skip_mounted_hosts_and_repeats() {
        let all = [
            found("rock", "rock.local"),
            found("Pine", "pine.local"),
            found("Office NAS", "office-nas.local"),
            found("Office NAS 2", "office-nas.local"),
        ];
        let names = |mounted: &[&str]| {
            let mounted: Vec<String> = mounted.iter().map(|m| m.to_string()).collect();
            unmounted_servers(&all, &mounted).into_iter().map(|(n, _)| n).collect::<Vec<_>>()
        };
        // By name, one per host.
        assert_eq!(names(&[]), ["Office NAS", "Pine", "rock"]);
        // Mounted under a short name, the full name, or another case.
        assert_eq!(names(&["pine"]), ["Office NAS", "rock"]);
        assert_eq!(names(&["Rock.local", "office-nas.local"]), ["Pine"]);
        // An address is only itself.
        assert_eq!(names(&["192.0.2.10"]), ["Office NAS", "Pine", "rock"]);
        assert!(same_host("192.168.1.1", "192.168.1.1"));
        assert!(!same_host("192.168.1.1", "192.168.1.2"));
    }

    #[test]
    fn hosts_match_exactly_apart_from_case_dot_and_local() {
        assert!(same_host("NAS.local.", "nas"));
        assert!(same_host("nas", "nas.local"));
        assert!(!same_host("nas.office", "nas.office.local"));
        assert!(same_host("nas.office.local", "NAS.office.local."));
        assert!(!same_host("nas.corp.example", "nas.local"));
        assert!(!same_host("files.corp.example.com", "files.local"));
        assert!(same_host("nas.corp.example", "NAS.corp.example."));
        assert!(!same_host("fe80::1", "fe80::2"));
    }

    #[test]
    fn a_display_name_never_hides_another_server() {
        // backup.local is mounted; files.local is advertised as "Backup".
        let all = [found("Backup", "files.local")];
        assert_eq!(unmounted_servers(&all, &["backup.local".to_string()]).len(), 1);
    }

    #[test]
    fn this_macs_own_names_are_skipped_as_if_mounted() {
        let all = [found("Sams Mac", "Sams-MacBook.local"), found("nas", "nas.local")];
        let skip = vec!["sams-macbook".to_string()];
        let names: Vec<_> = unmounted_servers(&all, &skip).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["nas"]);
    }

    #[test]
    fn a_dotted_host_name_does_not_hide_its_first_label_but_the_bonjour_name_does() {
        let all = [found("Studio", "studio.local"), found("Edit Bay", "edit-bay.local")];
        let skip = vec!["studio.corp.example".to_string(), "edit-bay.local".to_string()];
        let names: Vec<_> = unmounted_servers(&all, &skip).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["Studio"]);
    }

    #[test]
    fn mounted_hosts_come_from_network_volumes_anywhere() {
        let at = |path: &str, network: bool, source: &str| crate::fs::Volume {
            path: PathBuf::from(path),
            network,
            source: source.into(),
        };
        let vols = [
            at("/Volumes/A", true, "//user@NAS.local./A"),
            at("/mnt/nas", true, "//user@other/B"),
            at("/Volumes/32GB", false, "/dev/disk4s1"),
        ];
        assert_eq!(mounted_hosts(&vols), ["nas.local", "other"]);
        let web = [
            at("/Volumes/W", true, "https://nas.local:8443/dav"),
            at("/Volumes/X", true, "http://[fd00::10]:8081/dav"),
        ];
        assert_eq!(mounted_hosts(&web), ["nas.local", "fd00::10"]);
    }

    #[test]
    fn found_rows_have_their_own_key_and_keep_a_saved_order() {
        let row = |n: &str, h: &str| {
            let (name, address) = found(n, h);
            Row::Found { name, address }
        };
        assert_eq!(key(&row("Pine", "Pine.local.")), "found:pine.local");
        let rows = vec![row("a", "a.local"), row("b", "b.local"), Row::Network];
        assert_eq!(arranged(rows, &["network", "found:b.local", "found:a.local"]), ["?", "~b", "~a"]);
    }

    #[test]
    fn a_collapsed_server_keeps_its_place_from_an_old_order() {
        let rows = group_volumes(
            vec![("Macintosh HD".into(), "/".into(), None), share("A", "//user@nas/A"), share("B", "//user@nas/B")],
            &["nas".to_string()],
        );
        let rows = arranged(
            rows.into_iter().chain([Row::Network]).collect(),
            &["place:/Volumes/A", "place:/Volumes/B", "place:/", "network"],
        );
        assert_eq!(rows, ["[nas]-", "Macintosh HD", "?"]);
    }

    #[test]
    fn hidden_shares_stay_after_their_collapsed_server_when_saving() {
        let rows = group_volumes(
            vec![share("A", "//user@nas/A"), share("B", "//user@nas/B"), disk("USB")],
            &["nas".to_string()],
        );
        let saved: Vec<String> =
            ["server:nas", "place:/Volumes/B", "place:/Volumes/A", "place:/Volumes/USB"].map(String::from).into();
        let keys = with_hidden_shares(keys_of(&rows), &rows, &saved);
        assert_eq!(keys, ["server:nas", "place:/Volumes/B", "place:/Volumes/A", "place:/Volumes/USB"]);
    }

    #[test]
    fn a_stale_drag_row_is_refused() {
        let rows = section();
        // The header of the next section was dragged (its row number from before a reload).
        let mut stale = rows.clone();
        stale.push(Row::Header("Sites"));
        assert_eq!(drop_slot(&stale, 1..7, 7, 7), None);
        assert_eq!(drop_slot(&stale, 1..7, 9, 3), None);
    }

    #[test]
    fn a_placed_server_is_not_moved_by_a_reused_mount_point() {
        // /Volumes/A was another server's share and ranked first; now it is
        // nas's, and nas has a place of its own.
        let rows = arranged(grouped(), &["place:/Volumes/A", "place:/", "server:nas", "place:/Volumes/32GB"]);
        assert_eq!(rows, ["Macintosh HD", "[nas]", "  A", "  B", "32GB"]);
    }
}
