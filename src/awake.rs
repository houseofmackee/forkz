//! Keeping the Mac awake while forkz works (Settings > Transfers): a copy,
//! move, delete, or sync comparison holds a `KeepAwake` while it runs, so
//! the Mac does not go to sleep for being idle partway through. The screen
//! may still turn off. macOS lists the reason in `pmset -g assertions`, and
//! Activity Monitor shows forkz as preventing sleep.

use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether work keeps the Mac awake (from settings).
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Holds the Mac awake until dropped (nothing, when turned off).
pub struct KeepAwake(Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>);

impl KeepAwake {
    /// Asks macOS to stay awake, saying why (`reason` shows in
    /// `pmset -g assertions`).
    pub fn new(reason: &str) -> KeepAwake {
        if !ENABLED.load(Ordering::Relaxed) {
            return KeepAwake(None);
        }
        // Work the user asked for: idle sleep waits, the display may sleep.
        let activity = NSProcessInfo::processInfo()
            .beginActivityWithOptions_reason(NSActivityOptions::UserInitiated, &NSString::from_str(reason));
        KeepAwake(Some(activity))
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(activity) = self.0.take() {
            // SAFETY: the token beginActivity gave, ended once.
            unsafe { NSProcessInfo::processInfo().endActivity(&activity) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS's list of what keeps the Mac awake.
    fn assertions() -> String {
        let output = std::process::Command::new("/usr/bin/pmset").args(["-g", "assertions"]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn holds_the_mac_awake_while_it_lives() {
        let reason = format!("forkz test {}", std::process::id());
        let awake = KeepAwake::new(&reason);
        assert!(assertions().contains(&reason), "listed while held");
        drop(awake);
        assert!(!assertions().contains(&reason), "gone once dropped");
    }
}
