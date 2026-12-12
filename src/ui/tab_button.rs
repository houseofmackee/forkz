//! A pane's tab: click to show it; drop files on it to copy or move them
//! into its folder (holding them over it a moment shows it, as Safari and
//! Finder do); drag it to the other pane to move it there.

use std::cell::Cell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBitmapImageRep, NSButton, NSControl, NSDragOperation, NSDraggingContext, NSDraggingInfo, NSDraggingItem,
    NSDraggingSession, NSDraggingSource, NSEvent, NSEventMask, NSEventType, NSImage, NSPasteboardItem,
    NSPasteboardWriting, NSResponder, NSView,
};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSRect};

use super::util::ns;

/// The pasteboard type of a dragged tab: "pane:tab".
pub const TAB_TYPE: &str = "io.github.houseofmackee.forkz.tab";

/// How long files must be held over a tab before it is shown.
const SPRING: std::time::Duration = std::time::Duration::from_millis(600);

pub struct TabIvars {
    pane: usize,
    tab: usize,
}

thread_local! {
    /// Counts drags entering and leaving tabs: a pending switch only
    /// happens if nothing has moved since.
    static HOVER: Cell<u64> = const { Cell::new(0) };
}

fn next_hover() -> u64 {
    HOVER.with(|h| {
        h.set(h.get() + 1);
        h.get()
    })
}

define_class!(
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ForkzTabButton"]
    #[ivars = TabIvars]
    pub struct TabButton;

    impl TabButton {
        /// A click shows the tab; dragging it away starts a tab drag.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let Some(window) = self.window() else { return };
            let start = event.locationInWindow();
            self.highlight(true);
            loop {
                let mask = NSEventMask::LeftMouseUp | NSEventMask::LeftMouseDragged;
                let Some(next) = window.nextEventMatchingMask(mask) else { break };
                if next.r#type() == NSEventType::LeftMouseUp {
                    self.highlight(false);
                    let (action, target) = (self.action(), self.target());
                    unsafe { self.sendAction_to(action, target.as_deref()) };
                    return;
                }
                let at = next.locationInWindow();
                if (at.x - start.x).abs() > 4.0 || (at.y - start.y).abs() > 4.0 {
                    self.highlight(false);
                    self.begin_drag(&next);
                    return;
                }
            }
            self.highlight(false);
        }

        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let operation = self.operation(info);
            if operation != NSDragOperation::None {
                self.highlight(true);
                self.spring(info);
            }
            operation
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.operation(info)
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            next_hover();
            self.highlight(false);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            next_hover();
            self.highlight(false);
            let Some(pane) = super::pane(self.ivars().pane) else { return Bool::NO };
            if let Some((from, tab)) = dragged_tab(info) {
                return Bool::new(move_tab(from, tab, self.ivars().pane));
            }
            if pane.active_tab() != self.ivars().tab {
                pane.select_tab(self.ivars().tab);
            }
            Bool::new(pane.drop_into(info, pane.location()))
        }
    }

    unsafe impl NSObjectProtocol for TabButton {}

    unsafe impl NSDraggingSource for TabButton {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_mask(&self, _session: &NSDraggingSession, context: NSDraggingContext) -> NSDragOperation {
            // Within forkz only.
            if context == NSDraggingContext::WithinApplication { NSDragOperation::Move } else { NSDragOperation::None }
        }
    }
);

/// A tab dragged from a pane: (pane, tab).
pub fn dragged_tab(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<(usize, usize)> {
    let text = info.draggingPasteboard().stringForType(&ns(TAB_TYPE))?.to_string();
    let (pane, tab) = text.split_once(':')?;
    Some((pane.parse().ok()?, tab.parse().ok()?))
}

/// Moves tab `tab` of pane `from` to pane `to` (another pane).
pub fn move_tab(from: usize, tab: usize, to: usize) -> bool {
    if from == to {
        return false;
    }
    let (Some(source), Some(target)) = (super::pane(from), super::pane(to)) else { return false };
    if tab >= source.tab_count() {
        return false;
    }
    source.select_tab(tab);
    super::move_tab_to_other(&source, &target);
    true
}

impl TabButton {
    /// A tab button of `pane`'s tab `tab` (registered for drops).
    pub fn new(
        pane: usize,
        tab: usize,
        title: &str,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<TabButton> {
        let this = TabButton::alloc(mtm).set_ivars(TabIvars { pane, tab });
        let this: Retained<TabButton> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        this.setTitle(&ns(title));
        unsafe {
            this.setTarget(Some(target));
            this.setAction(Some(action));
        }
        let mut types = super::pane_view::drag_types();
        types.push(ns(TAB_TYPE));
        this.registerForDraggedTypes(&NSArray::from_retained_slice(&types));
        this
    }

    fn operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        if let Some((from, _)) = dragged_tab(info) {
            return if from == self.ivars().pane { NSDragOperation::None } else { NSDragOperation::Move };
        }
        let Some(pane) = super::pane(self.ivars().pane) else { return NSDragOperation::None };
        if pane.active_tab() == self.ivars().tab {
            pane.drop_operation(info, &pane.location())
        } else if super::pane_view::dragged_items(info).is_some() {
            // Worked out once the tab shows (or on the drop).
            NSDragOperation::Generic
        } else {
            NSDragOperation::None
        }
    }

    /// Files held over another tab: it shows after a moment.
    fn spring(&self, info: &ProtocolObject<dyn NSDraggingInfo>) {
        if dragged_tab(info).is_some() {
            return;
        }
        let hover = next_hover();
        let (pane, tab) = (self.ivars().pane, self.ivars().tab);
        std::thread::spawn(move || {
            std::thread::sleep(SPRING);
            dispatch2::DispatchQueue::main().exec_async(move || {
                if HOVER.with(Cell::get) != hover {
                    return;
                }
                if let Some(pane) = super::pane(pane)
                    && pane.active_tab() != tab
                {
                    pane.select_tab(tab);
                }
            });
        });
    }

    /// Starts dragging this tab (its picture under the pointer).
    fn begin_drag(&self, event: &NSEvent) {
        let item = NSPasteboardItem::new();
        item.setString_forType(&ns(&format!("{}:{}", self.ivars().pane, self.ivars().tab)), &ns(TAB_TYPE));
        let writer: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*item);
        let dragging = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
        let bounds = self.bounds();
        let image = self.bitmapImageRepForCachingDisplayInRect(bounds).map(|rep: Retained<NSBitmapImageRep>| {
            self.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
            let image = NSImage::initWithSize(NSImage::alloc(), bounds.size);
            image.addRepresentation(&rep);
            image
        });
        unsafe { dragging.setDraggingFrame_contents(bounds, image.as_deref().map(|i| i as &AnyObject)) };
        let items = NSArray::from_retained_slice(&[dragging]);
        let source: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(self);
        self.beginDraggingSessionWithItems_event_source(&items, event, source);
    }
}
