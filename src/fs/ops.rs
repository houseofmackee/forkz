//! File operations (copy, move, trash, delete) run as jobs on a worker
//! thread, between any two file systems (local or remote). The job reports
//! progress and asks about name conflicts through an [`Observer`], so the
//! same code runs under the UI and under tests.

use std::ffi::{CString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::fs::{Entry, EntryKind};
use crate::vfs::{self, FsRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    /// Local only: to the Trash, so it can be put back.
    Trash,
    /// Permanently (remote servers have no Trash).
    Delete,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub kind: JobKind,
    pub source_fs: FsRef,
    pub sources: Vec<PathBuf>,
    pub dest_fs: FsRef,
    /// The folder to copy or move into; unused for Trash and Delete.
    pub destination: PathBuf,
    /// Used for conflicts instead of asking (for example "Replace" when
    /// downloading a file to open it).
    pub on_conflict: Option<Resolution>,
    /// Open what was copied when done (a downloaded remote file).
    pub open_when_done: bool,
    /// The app to open it with (None: its default app).
    pub open_with: Option<PathBuf>,
    /// Started by Undo or Redo (which registers what comes next itself).
    pub from_undo: bool,
    /// Keep modification dates on streamed copies (uploads, downloads).
    pub keep_dates: bool,
    /// Items inside the folders copied that the filename filters leave out
    /// (copies only: a move always takes everything, so nothing is lost).
    pub exclude: Option<crate::fs::filters::Exclusions>,
}

impl Job {
    /// A job on one file system (both ends the same).
    pub fn local(kind: JobKind, sources: Vec<PathBuf>, destination: PathBuf) -> Job {
        Job::between(kind, vfs::local(), sources, vfs::local(), destination)
    }

    pub fn between(
        kind: JobKind,
        source_fs: FsRef,
        sources: Vec<PathBuf>,
        dest_fs: FsRef,
        destination: PathBuf,
    ) -> Job {
        Job {
            kind,
            source_fs,
            sources,
            dest_fs,
            destination,
            on_conflict: None,
            open_when_done: false,
            open_with: None,
            from_undo: false,
            exclude: None,
            keep_dates: true,
        }
    }

    /// "Copying 3 items to Documents" and similar, for the activity view.
    pub fn title(&self) -> String {
        let what = match self.sources.as_slice() {
            [one] => format!("\u{201c}{}\u{201d}", file_name(one)),
            many => format!("{} items", many.len()),
        };
        let mut to = format!("\u{201c}{}\u{201d}", file_name(&self.destination));
        if !self.dest_fs.is_local() {
            to.push_str(&format!(" on {}", self.dest_fs.label()));
        }
        match self.kind {
            JobKind::Copy if !self.source_fs.is_local() && self.dest_fs.is_local() => {
                format!("Downloading {what} to {to}")
            }
            JobKind::Copy if self.source_fs.is_local() && !self.dest_fs.is_local() => {
                format!("Uploading {what} to {to}")
            }
            JobKind::Copy => format!("Copying {what} to {to}"),
            JobKind::Move => format!("Moving {what} to {to}"),
            JobKind::Trash => format!("Moving {what} to the Trash"),
            JobKind::Delete => format!("Deleting {what}"),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub done_items: usize,
    pub total_items: usize,
    /// The name of the item being worked on.
    pub current: String,
}

impl Progress {
    /// From 0 to 1; by bytes when there are any, otherwise by items.
    pub fn fraction(&self) -> f64 {
        if self.total_bytes > 0 {
            (self.done_bytes as f64 / self.total_bytes as f64).min(1.0)
        } else if self.total_items > 0 {
            (self.done_items as f64 / self.total_items as f64).min(1.0)
        } else {
            0.0
        }
    }
}

/// An item that already exists at the destination.
#[derive(Debug, Clone)]
pub struct Conflict {
    pub source: PathBuf,
    pub existing: PathBuf,
    pub source_is_folder: bool,
    pub existing_is_folder: bool,
    pub source_modified: Option<SystemTime>,
    pub existing_modified: Option<SystemTime>,
}

impl Conflict {
    /// Merge is only offered when both are folders.
    pub fn can_merge(&self) -> bool {
        self.source_is_folder && self.existing_is_folder
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Resolution {
    Replace,
    /// Replace only if the existing item is older; otherwise skip.
    ReplaceOlder,
    KeepBoth,
    Skip,
    /// Folders only: copy the contents into the existing folder, asking
    /// again about conflicts inside it.
    Merge,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub resolution: Resolution,
    /// Use the same answer for later conflicts of the same kind (file or
    /// folder) in this job.
    pub apply_to_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorAnswer {
    Skip,
    Retry,
    Stop,
}

pub trait Observer {
    fn progress(&mut self, progress: &Progress);
    fn conflict(&mut self, conflict: &Conflict) -> Answer;
    fn error(&mut self, path: &Path, error: &io::Error) -> ErrorAnswer;
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// What was made at the top level of the destination (to select it).
    pub created: Vec<PathBuf>,
    /// Where each top-level item went: (source, where it is now). For the
    /// Trash, where in the Trash (items Finder moved are not listed).
    pub placed: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    pub failed: Vec<(PathBuf, String)>,
    pub cancelled: bool,
    /// Trash only: items on a volume without a Trash (network shares,
    /// often). Finder offers to delete them immediately; so does forkz.
    pub no_trash: Vec<PathBuf>,
}

impl Outcome {
    /// The sources a job of this kind took away, so lists can drop them
    /// before they are read again. None for a move that skipped or failed
    /// something: a merged folder may still be there.
    pub fn gone(&self, kind: JobKind) -> Vec<PathBuf> {
        match kind {
            JobKind::Trash | JobKind::Delete => self.created.clone(),
            JobKind::Move if self.skipped == 0 && self.failed.is_empty() => {
                self.placed.iter().map(|(source, _)| source.clone()).collect()
            }
            JobKind::Move | JobKind::Copy => Vec::new(),
        }
    }
}

/// Cancels (or pauses) a running job from another thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Pauses (true) or resumes (false) at the next chunk or item.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Waits while paused (and not cancelled).
    pub fn wait_while_paused(&self) {
        while self.is_paused() && !self.is_cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// A shared speed limit: callers wait their turn so that all of them
/// together stay under it.
struct Limiter {
    /// Bytes a second; 0 for no limit.
    rate: std::sync::atomic::AtomicU64,
    next: std::sync::Mutex<Option<std::time::Instant>>,
}

impl Limiter {
    const fn new() -> Limiter {
        Limiter { rate: std::sync::atomic::AtomicU64::new(0), next: std::sync::Mutex::new(None) }
    }

    /// Waits until `bytes` more may go.
    fn take(&self, bytes: usize) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let now = std::time::Instant::now();
        let start = {
            let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
            let start = next.map_or(now, |t| t.max(now));
            *next = Some(start + std::time::Duration::from_secs_f64(bytes as f64 / rate as f64));
            start
        };
        if start > now {
            std::thread::sleep(start - now);
        }
    }
}

static UPLOADS: Limiter = Limiter::new();
static DOWNLOADS: Limiter = Limiter::new();

/// Speed limits for uploads and downloads, in bytes a second (0: none),
/// shared by all transfers.
pub fn set_speed_limits(upload: u64, download: u64) {
    UPLOADS.rate.store(upload, Ordering::Relaxed);
    DOWNLOADS.rate.store(download, Ordering::Relaxed);
}

/// Checking copies against the server's checksum, and connecting again
/// when a connection drops (Settings > Transfers).
static VERIFY: AtomicBool = AtomicBool::new(true);
static RECONNECT: AtomicBool = AtomicBool::new(true);

pub fn set_reliability(verify: bool, reconnect: bool) {
    VERIFY.store(verify, Ordering::Relaxed);
    RECONNECT.store(reconnect, Ordering::Relaxed);
}

/// Tries after a dropped connection, waiting 1, 2, 4, 8, then 16 seconds
/// first (a server restarting, Wi-Fi coming back).
const RECONNECT_TRIES: u32 = 5;
#[cfg(not(test))]
const FIRST_WAIT: Duration = Duration::from_secs(1);
#[cfg(test)]
const FIRST_WAIT: Duration = Duration::from_millis(5);

/// A copy that does not match the original's checksum is made again this
/// many times before it counts as an error.
const MISMATCH_TRIES: u32 = 2;

const MISMATCH: &str = "The copy does not match the original";

/// Whether an error looks like a dropped connection or a busy server:
/// another try may work. (Errors from servers that are not I/O errors
/// arrive as text.)
pub fn is_dropped(error: &io::Error) -> bool {
    use io::ErrorKind::*;
    match error.kind() {
        ConnectionReset | ConnectionAborted | ConnectionRefused | NotConnected | BrokenPipe | TimedOut
        | UnexpectedEof | HostUnreachable | NetworkUnreachable | NetworkDown | ResourceBusy => true,
        Other => {
            let text = error.to_string().to_lowercase();
            ["timed out", "timeout", "connection", "broken pipe", "socket", "network", "disconnect", "reset by peer"]
                .iter()
                .any(|word| text.contains(word))
        }
        _ => false,
    }
}

fn is_mismatch(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData && error.to_string().starts_with(MISMATCH)
}

/// The end of a copy that can check it: the server (the destination of
/// an upload, the source of a download), and its kind of checksum.
/// `true` means the destination.
fn checking_end(src: &FsRef, dst: &FsRef) -> Option<(bool, crate::fs::checksum::Kind)> {
    if !VERIFY.load(Ordering::Relaxed) {
        return None;
    }
    if !dst.is_local() {
        dst.checksum_kind().map(|kind| (true, kind))
    } else if !src.is_local() {
        src.checksum_kind().map(|kind| (false, kind))
    } else {
        None
    }
}

/// Compares the checksum of what was copied with the server's. A server
/// that cannot say (no checksum for this file, or the question failed)
/// leaves the copy unchecked, not failed.
fn verify(fs: &FsRef, path: &Path, kind: crate::fs::checksum::Kind, ours: String, name: &str) -> io::Result<()> {
    match fs.server_checksum(path) {
        Ok(Some(theirs)) if theirs == ours => {
            tracing::debug!("{name}: {} checked", kind.name());
            Ok(())
        }
        Ok(Some(theirs)) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{MISMATCH} (the {} is {theirs} on the server, {ours} here).", kind.name()),
        )),
        Ok(None) => Ok(()),
        Err(e) => {
            tracing::info!("{name}: could not ask for its checksum ({e}); not checked");
            Ok(())
        }
    }
}

/// The checksum of the start of a file (a resumed copy's first part).
fn hash_start(
    fs: &FsRef,
    path: &Path,
    length: u64,
    kind: crate::fs::checksum::Kind,
) -> Option<crate::fs::checksum::StreamHasher> {
    let mut hasher = crate::fs::checksum::StreamHasher::new(kind);
    let mut reader = fs.open_read(path).ok()?.take(length);
    let mut buffer = vec![0u8; 256 * 1024];
    let mut read = 0u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buffer[..n]);
                read += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    (read == length).then_some(hasher)
}

/// A connection to a server for a job, trying again (and waiting longer
/// each time) when the server cannot be reached.
fn connect_patiently(fs: &FsRef, observer: &mut dyn Observer, cancel: &CancelToken) -> io::Result<FsRef> {
    if fs.is_local() {
        return Ok(fs.clone());
    }
    let mut tries = 0;
    loop {
        match fs.connect_another() {
            Ok(fs) => return Ok(fs),
            Err(e) if RECONNECT.load(Ordering::Relaxed) && tries < RECONNECT_TRIES && is_dropped(&e) => {
                tries += 1;
                tracing::info!("could not connect to {} ({e}); trying again", fs.label());
                let mut progress = Progress::default();
                let until = Instant::now() + FIRST_WAIT * 2u32.pow(tries - 1);
                while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
                    if cancel.is_cancelled() {
                        return Err(e);
                    }
                    progress.current = format!(
                        "Could not connect; trying again in {} s ({tries} of {RECONNECT_TRIES})",
                        left.as_secs() + 1
                    );
                    observer.progress(&progress);
                    std::thread::sleep(left.min(Duration::from_millis(250)));
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Stops the job: cancelled, or "Stop" chosen.
struct Stopped;

struct Runner<'a> {
    src: FsRef,
    dst: FsRef,
    /// Both ends are the Mac: clones, renames across folders, and
    /// copyfile(3) keep everything (links, metadata).
    both_local: bool,
    keep_dates: bool,
    observer: &'a mut dyn Observer,
    cancel: CancelToken,
    progress: Progress,
    file_answer: Option<Resolution>,
    folder_answer: Option<Resolution>,
    outcome: Outcome,
    fxp: Fxp,
    /// What the filename filters leave out of this copy.
    exclude: Option<crate::fs::filters::Exclusions>,
}

/// Copying straight from one FTP server to another (FXP), for this job.
enum Fxp {
    /// Both ends are FTP servers; not tried yet.
    Untried(Box<(vfs::fxp::Endpoint, vfs::fxp::Endpoint)>),
    Ready(Box<vfs::fxp::Pair>),
    /// Not FTP to FTP, refused, or failed: files stream through the Mac.
    Off,
}

/// Runs a job to the end (or until cancelled or stopped). Remote ends get
/// their own connection for the job.
pub fn run(job: &Job, observer: &mut dyn Observer, cancel: CancelToken) -> Outcome {
    // The Mac stays awake until the job is done (Settings > Transfers).
    let _awake = crate::awake::KeepAwake::new(&format!("forkz: {}", job.title()));
    let ends = connect_patiently(&job.source_fs, observer, &cancel).and_then(|src| {
        // Copies within one server read and write at once, which an FTP
        // connection cannot do: they get a second connection.
        let shared = vfs::same(&job.source_fs, &job.dest_fs) && (job.kind != JobKind::Copy || src.is_local());
        let dst = if shared { src.clone() } else { connect_patiently(&job.dest_fs, observer, &cancel)? };
        Ok((src, dst))
    });
    let (src, dst) = match ends {
        Ok(ends) => ends,
        Err(e) => {
            let mut outcome = Outcome::default();
            outcome.failed.push((job.destination.clone(), format!("Could not connect: {e}")));
            return outcome;
        }
    };
    let both_local = src.is_local() && dst.is_local();
    let fxp = match (src.fxp_endpoint(), dst.fxp_endpoint()) {
        (Some(from), Some(to)) => Fxp::Untried(Box::new((from, to))),
        _ => Fxp::Off,
    };
    let mut runner = Runner {
        src,
        dst,
        both_local,
        keep_dates: job.keep_dates,
        observer,
        cancel,
        progress: Progress::default(),
        file_answer: job.on_conflict,
        folder_answer: job.on_conflict,
        outcome: Outcome::default(),
        fxp,
        exclude: if job.kind == JobKind::Copy { job.exclude.clone() } else { None },
    };
    // Archives write their changes once, when the job is done.
    let (src, dst) = (runner.src.clone(), runner.dst.clone());
    let both = !vfs::same(&src, &dst);
    src.begin_changes();
    if both {
        dst.begin_changes();
    }
    let result = match job.kind {
        JobKind::Trash => runner.trash_all(&job.sources),
        JobKind::Delete => runner.delete_all(&job.sources),
        JobKind::Copy | JobKind::Move => runner.transfer_all(job),
    };
    if result.is_err() {
        runner.outcome.cancelled = true;
    }
    for (fs, ends) in [(&src, true), (&dst, both)] {
        if ends && let Err(e) = fs.end_changes() {
            runner.outcome.failed.push((job.destination.clone(), format!("The changes could not be saved: {e}")));
        }
    }
    runner.outcome
}

impl Runner<'_> {
    fn check_cancel(&self) -> Result<(), Stopped> {
        self.cancel.wait_while_paused();
        if self.cancel.is_cancelled() { Err(Stopped) } else { Ok(()) }
    }

    /// The speed limit that applies: downloads (from a server) or uploads.
    fn limiter(&self) -> Option<&'static Limiter> {
        if !self.src.is_local() {
            Some(&DOWNLOADS)
        } else if !self.dst.is_local() {
            Some(&UPLOADS)
        } else {
            None
        }
    }

    fn report(&mut self) {
        self.observer.progress(&self.progress);
    }

    /// Runs `f` until it works, the user skips (Ok(false)), or stops. A
    /// dropped connection is made again and `f` tried again (waiting
    /// longer each time), and a copy that does not match its checksum is
    /// made again, before the error is reported.
    fn attempt(&mut self, path: &Path, mut f: impl FnMut(&mut Self) -> io::Result<()>) -> Result<bool, Stopped> {
        let (mut drops, mut mismatches) = (0, 0);
        loop {
            self.check_cancel()?;
            match f(self) {
                Ok(()) => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::Interrupted && self.cancel.is_cancelled() => return Err(Stopped),
                Err(e) if is_mismatch(&e) && mismatches < MISMATCH_TRIES => {
                    mismatches += 1;
                    tracing::warn!("{}: {e} Copying it again.", path.display());
                }
                Err(e)
                    if RECONNECT.load(Ordering::Relaxed)
                        && !self.both_local
                        && drops < RECONNECT_TRIES
                        && is_dropped(&e) =>
                {
                    drops += 1;
                    tracing::info!("{}: {e}; connecting again ({drops} of {RECONNECT_TRIES})", path.display());
                    self.wait_to_try_again(path, drops)?;
                    self.reconnect();
                }
                Err(e) => match self.observer.error(path, &e) {
                    ErrorAnswer::Retry => continue,
                    ErrorAnswer::Skip => {
                        self.outcome.failed.push((path.to_path_buf(), e.to_string()));
                        return Ok(false);
                    }
                    ErrorAnswer::Stop => return Err(Stopped),
                },
            }
        }
    }

    /// Waits before try number `tries` after a dropped connection (1, 2,
    /// 4, 8, then 16 seconds), saying so in the progress.
    fn wait_to_try_again(&mut self, path: &Path, tries: u32) -> Result<(), Stopped> {
        let name = file_name(path);
        let until = Instant::now() + FIRST_WAIT * 2u32.pow(tries.saturating_sub(1));
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            self.progress.current = format!(
                "{name}: the connection dropped; trying again in {} s ({tries} of {RECONNECT_TRIES})",
                left.as_secs() + 1
            );
            self.report();
            self.check_cancel()?;
            std::thread::sleep(left.min(Duration::from_millis(250)));
        }
        self.progress.current = name;
        self.report();
        Ok(())
    }

    /// New connections to the servers (an old one may be dead). One that
    /// cannot be made yet keeps the old one: the next try reports it.
    fn reconnect(&mut self) {
        let shared = Arc::ptr_eq(&self.src, &self.dst);
        let again = |fs: &FsRef| {
            if fs.is_local() {
                return fs.clone();
            }
            fs.connect_another().unwrap_or_else(|e| {
                tracing::info!("could not connect to {} again yet: {e}", fs.label());
                fs.clone()
            })
        };
        self.src = again(&self.src);
        self.dst = if shared { self.src.clone() } else { again(&self.dst) };
    }

    fn trash_all(&mut self, sources: &[PathBuf]) -> Result<(), Stopped> {
        self.progress.total_items = sources.len();
        // Items that need an administrator's permission go together at the
        // end (one password, not one for each).
        let mut need_permission = Vec::new();
        for source in sources {
            self.progress.current = file_name(source);
            self.report();
            match trash_plainly(source) {
                Ok(location) => {
                    self.outcome.created.push(source.clone());
                    if let Some(location) = location {
                        self.outcome.placed.push((source.clone(), location));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    self.outcome.no_trash.push(source.clone());
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && TRASH_WITH_PERMISSION.get().is_some() => {
                    need_permission.push(source.clone());
                    continue;
                }
                Err(_) => {
                    let mut location = None;
                    if self.attempt(source, |_| trash_plainly(source).map(|l| location = l))? {
                        self.outcome.created.push(source.clone());
                        if let Some(location) = location {
                            self.outcome.placed.push((source.clone(), location));
                        }
                    }
                }
            }
            self.progress.done_items += 1;
            self.report();
        }
        if let (false, Some(trash)) = (need_permission.is_empty(), TRASH_WITH_PERMISSION.get()) {
            self.check_cancel()?;
            self.progress.current = "Asking for permission\u{2026}".into();
            self.report();
            let result = trash(&need_permission);
            // What went is what is no longer there (a cancelled password
            // prompt moves nothing).
            for source in need_permission {
                if source.symlink_metadata().is_err() {
                    self.outcome.created.push(source);
                } else {
                    let why = result.as_ref().err().map_or_else(|| "It is still there.".to_string(), |e| e.to_string());
                    if !matches!(&result, Err(e) if e.kind() == io::ErrorKind::Interrupted) {
                        self.outcome.failed.push((source, why));
                    }
                }
                self.progress.done_items += 1;
            }
            self.report();
        }
        Ok(())
    }

    fn delete_all(&mut self, sources: &[PathBuf]) -> Result<(), Stopped> {
        // Where folders go whole, counting what is in them would take as
        // long as deleting item by item.
        let whole = self.src.removes_folders_whole();
        for source in sources {
            self.progress.total_items += if whole { 1 } else { measure(&self.src, source).1 };
        }
        self.report();
        for source in sources {
            if self.delete_tree(source)? {
                self.outcome.created.push(source.clone());
            }
        }
        Ok(())
    }

    /// Deletes an item and everything in it, counting items as it goes.
    fn delete_tree(&mut self, path: &Path) -> Result<bool, Stopped> {
        self.check_cancel()?;
        let src = self.src.clone();
        let Ok(entry) = src.stat(path) else { return Ok(true) };
        self.progress.current = entry.name.clone();
        let mut complete = true;
        if entry.kind == EntryKind::Folder && src.removes_folders_whole() {
            complete = self.attempt(path, |_| src.remove_dir(path))?;
        } else if entry.kind == EntryKind::Folder {
            let children = match src.list(path) {
                Ok(children) => children,
                Err(e) => {
                    self.outcome.failed.push((path.to_path_buf(), e.to_string()));
                    return Ok(false);
                }
            };
            for child in children {
                complete &= self.delete_tree(&child.path)?;
            }
            if complete {
                complete = self.attempt(path, |_| src.remove_dir(path))?;
            }
        } else {
            complete = self.attempt(path, |_| src.remove_file(path))?;
        }
        self.progress.done_items += 1;
        self.report();
        Ok(complete)
    }

    /// A move is a rename: on one volume of the Mac, or on one server (a
    /// folder in object storage, which cannot be renamed, is copied on the
    /// server and deleted).
    fn renames(&self, source: &Path, destination: &Path) -> bool {
        if !vfs::same(&self.src, &self.dst) {
            return false;
        }
        if !self.src.renames_folders() && self.src.stat(source).is_ok_and(|e| e.kind == EntryKind::Folder) {
            return false;
        }
        // The destination usually does not exist yet: its folder's volume.
        let volume = destination.ancestors().find_map(super::device_of);
        !self.both_local || (super::device_of(source).is_some() && super::device_of(source) == volume)
    }

    fn transfer_all(&mut self, job: &Job) -> Result<(), Stopped> {
        let moving = job.kind == JobKind::Move;
        // Totals first, for a meaningful progress bar. Renames count as
        // items, not bytes.
        for source in &job.sources {
            let (bytes, items) = if moving && self.renames(source, &job.destination) {
                (0, 1)
            } else {
                measure_excluding(&self.src, source, self.exclude.as_ref())
            };
            self.progress.total_bytes += bytes;
            self.progress.total_items += items;
        }
        self.report();

        let same_fs = vfs::same(&self.src, &self.dst);
        for source in &job.sources {
            self.check_cancel()?;
            let Some(name) = source.file_name() else { continue };
            let is_folder = self.src.stat(source).is_ok_and(|e| e.kind == EntryKind::Folder);
            if same_fs && is_folder && job.destination.starts_with(source) {
                let error = io::Error::other("A folder cannot be copied or moved into itself.");
                self.outcome.failed.push((source.clone(), error.to_string()));
                continue;
            }
            let target = job.destination.join(name);
            if moving && same_fs && source.parent() == Some(job.destination.as_path()) {
                // Moving to where it already is.
                self.outcome.skipped += 1;
                continue;
            }
            if !moving && same_fs && target == *source {
                // Copying into its own folder: a duplicate next to it.
                let target = unique_name(&self.dst, &target);
                if self.copy_item(source, &target)? {
                    self.outcome.placed.push((source.clone(), target.clone()));
                    self.outcome.created.push(target);
                }
                continue;
            }
            if let Some(target) = self.place(source, &target, moving)? {
                self.outcome.placed.push((source.clone(), target.clone()));
                self.outcome.created.push(target);
            }
        }
        Ok(())
    }

    /// Copies or moves `source` to `target`, resolving a conflict if there
    /// is one. Returns where it ended up, or None if skipped.
    fn place(&mut self, source: &Path, target: &Path, moving: bool) -> Result<Option<PathBuf>, Stopped> {
        let mut target = target.to_path_buf();
        if let Ok(existing) = self.dst.stat(&target) {
            let conflict = self.conflict_for(source, &existing);
            let resolution = self.resolve(&conflict)?;
            match resolution {
                Resolution::Skip => {
                    self.skip(source);
                    return Ok(None);
                }
                Resolution::ReplaceOlder if !is_older(&conflict) => {
                    self.skip(source);
                    return Ok(None);
                }
                Resolution::Replace | Resolution::ReplaceOlder => {
                    // Files are replaced once the new copy is complete;
                    // folders (or a file replaced by a folder) go first.
                    if conflict.source_is_folder || conflict.existing_is_folder {
                        let dst = self.dst.clone();
                        let existing = target.clone();
                        if !self.attempt(&existing, |_| remove_tree(&dst, &existing))? {
                            return Ok(None);
                        }
                    }
                }
                Resolution::KeepBoth => target = unique_name(&self.dst, &target),
                Resolution::Merge => {
                    self.merge(source, &target, moving)?;
                    return Ok(Some(target));
                }
                Resolution::Stop => return Err(Stopped),
            }
        }
        let placed = if moving && self.renames(source, &target) {
            self.progress.current = file_name(source);
            self.report();
            let fs = self.src.clone();
            let done = self.attempt(source, |_| fs.rename(source, &target))?;
            self.progress.done_items += 1;
            self.report();
            done
        } else {
            let copied = self.copy_item(source, &target)?;
            if copied && moving {
                let src = self.src.clone();
                self.attempt(source, |_| remove_tree(&src, source))?
            } else {
                copied
            }
        };
        Ok(placed.then_some(target))
    }

    fn merge(&mut self, source: &Path, target: &Path, moving: bool) -> Result<(), Stopped> {
        let children = match self.src.list(source) {
            Ok(children) => children,
            Err(e) => {
                self.outcome.failed.push((source.to_path_buf(), e.to_string()));
                return Ok(());
            }
        };
        let children: Vec<Entry> = children.into_iter().filter(|c| moving || !self.excluded(c)).collect();
        for child in children {
            self.check_cancel()?;
            self.place(&child.path, &target.join(&child.name), moving)?;
        }
        if moving {
            // Only removed if everything inside was moved.
            let _ = self.src.remove_dir(source);
        }
        Ok(())
    }

    /// Whether the filename filters leave an item out of this copy.
    fn excluded(&self, entry: &Entry) -> bool {
        self.exclude.as_ref().is_some_and(|x| x.excludes(&entry.name, entry.is_folder_like()))
    }

    fn skip(&mut self, source: &Path) {
        let (bytes, items) = measure(&self.src, source);
        self.progress.done_bytes += bytes;
        self.progress.done_items += items;
        self.outcome.skipped += 1;
        self.report();
    }

    fn conflict_for(&self, source: &Path, existing: &Entry) -> Conflict {
        let source_entry = self.src.stat(source).ok();
        Conflict {
            source: source.to_path_buf(),
            existing: existing.path.clone(),
            source_is_folder: source_entry.as_ref().is_some_and(|e| e.kind == EntryKind::Folder),
            existing_is_folder: existing.kind == EntryKind::Folder,
            source_modified: source_entry.and_then(|e| e.modified),
            existing_modified: existing.modified,
        }
    }

    fn resolve(&mut self, conflict: &Conflict) -> Result<Resolution, Stopped> {
        let remembered = if conflict.source_is_folder { self.folder_answer } else { self.file_answer };
        if let Some(resolution) = remembered {
            // A remembered Merge cannot apply to a file.
            if resolution != Resolution::Merge || conflict.can_merge() {
                return Ok(resolution);
            }
        }
        self.check_cancel()?;
        let answer = self.observer.conflict(conflict);
        if answer.resolution == Resolution::Merge && !conflict.can_merge() {
            return Ok(Resolution::KeepBoth);
        }
        if answer.apply_to_all {
            if conflict.source_is_folder {
                self.folder_answer = Some(answer.resolution);
            } else {
                self.file_answer = Some(answer.resolution);
            }
        }
        Ok(answer.resolution)
    }

    /// Copies a file, link, or whole folder to `target` (which does not
    /// exist, or is a file to be replaced). Returns false if skipped.
    fn copy_item(&mut self, source: &Path, target: &Path) -> Result<bool, Stopped> {
        let Ok(entry) = self.src.stat(source) else {
            let error = io::Error::new(io::ErrorKind::NotFound, "The item no longer exists.");
            self.outcome.failed.push((source.to_path_buf(), error.to_string()));
            return Ok(false);
        };
        self.copy_entry(&entry, target)
    }

    /// Copies an item as a listing describes it (inside a folder: no
    /// request to look each item up again, which on a server is one per
    /// item).
    fn copy_entry(&mut self, entry: &Entry, target: &Path) -> Result<bool, Stopped> {
        let source = entry.path.as_path();
        match entry.kind {
            EntryKind::Folder => self.copy_folder(entry, target),
            EntryKind::Symlink { target_is_folder: true } if !self.both_local => {
                // Following links to folders across file systems risks
                // endless loops; they are left out.
                self.outcome.failed.push((source.to_path_buf(), "Links to folders are not copied.".into()));
                Ok(false)
            }
            _ => self.copy_file(entry, target),
        }
    }

    fn copy_folder(&mut self, entry: &Entry, target: &Path) -> Result<bool, Stopped> {
        // To or from a server: the files several at a time (FXP keeps its
        // own way, one file after another).
        if !self.both_local && matches!(self.fxp, Fxp::Off) {
            return self.copy_folder_together(entry, target);
        }
        let dst = self.dst.clone();
        if !self.attempt(&entry.path, |_| dst.create_dir(target))? {
            return Ok(false);
        }
        self.progress.done_items += 1;
        let children = match self.src.list(&entry.path) {
            Ok(children) => children,
            Err(e) => {
                self.outcome.failed.push((entry.path.clone(), e.to_string()));
                return Ok(false);
            }
        };
        let mut complete = true;
        let children: Vec<Entry> = children.into_iter().filter(|c| !self.excluded(c)).collect();
        for child in children {
            complete &= self.copy_entry(&child, &target.join(&child.name))?;
        }
        // Dates (and on the Mac, permissions and extended attributes) of
        // the folder, after its contents (which change its date).
        if self.both_local {
            let _ = copyfile(&entry.path, target, libc::COPYFILE_METADATA, None);
        } else if self.keep_dates {
            let _ = self.dst.set_attributes(target, entry.modified, None);
        }
        Ok(complete)
    }

    /// Copies a folder to or from a server: its folders first (made one
    /// by one), then its files several at a time. Files that fail are
    /// tried again one by one, the usual way (which asks what to do, and
    /// resumes partial files).
    fn copy_folder_together(&mut self, entry: &Entry, target: &Path) -> Result<bool, Stopped> {
        let mut complete = true;
        let mut files: Vec<(Entry, PathBuf)> = Vec::new();
        let mut made: Vec<(Entry, PathBuf)> = Vec::new();
        let mut pending = vec![(entry.clone(), target.to_path_buf())];
        while let Some((folder, into)) = pending.pop() {
            self.check_cancel()?;
            self.progress.current = folder.name.clone();
            self.report();
            let dst = self.dst.clone();
            if !self.attempt(&folder.path, |_| dst.create_dir(&into))? {
                complete = false;
                continue;
            }
            self.progress.done_items += 1;
            let children = match self.src.list(&folder.path) {
                Ok(children) => children,
                Err(e) => {
                    self.outcome.failed.push((folder.path.clone(), e.to_string()));
                    complete = false;
                    continue;
                }
            };
            let children: Vec<Entry> = children.into_iter().filter(|c| !self.excluded(c)).collect();
            for child in children {
                let to = into.join(&child.name);
                match child.kind {
                    EntryKind::Folder => pending.push((child, to)),
                    // Following links to folders across file systems risks
                    // endless loops; they are left out.
                    EntryKind::Symlink { target_is_folder: true } => {
                        self.outcome.failed.push((child.path.clone(), "Links to folders are not copied.".into()));
                        complete = false;
                    }
                    _ => files.push((child, to)),
                }
            }
            made.push((folder, into));
        }
        for (file, to) in self.copy_files_together(files)? {
            complete &= self.copy_file(&file, &to)?;
        }
        // Folders' dates after their contents (which change them),
        // deepest first.
        if self.keep_dates {
            for (folder, into) in made.iter().rev() {
                let _ = self.dst.set_attributes(into, folder.modified, None);
            }
        }
        Ok(complete)
    }

    /// Copies files with several connections at once. Returns those that
    /// were not copied (failed, or never reached), for the usual way.
    fn copy_files_together(&mut self, files: Vec<(Entry, PathBuf)>) -> Result<Vec<(Entry, PathBuf)>, Stopped> {
        if files.len() < 2 {
            return Ok(files);
        }
        let workers = TOGETHER.min(files.len());
        let next = AtomicUsize::new(0);
        let bytes = AtomicU64::new(0);
        let start = self.progress.done_bytes;
        let (sender, results) = std::sync::mpsc::channel::<(usize, io::Result<()>)>();
        let mut done = vec![false; files.len()];
        let (src, dst) = (self.src.clone(), self.dst.clone());
        let same = vfs::same(&src, &dst);
        let (limiter, keep_dates, cancel) = (self.limiter(), self.keep_dates, self.cancel.clone());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let sender = sender.clone();
                let (src, dst, cancel, files, next, bytes) =
                    (src.clone(), dst.clone(), cancel.clone(), &files, &next, &bytes);
                scope.spawn(move || {
                    // Each its own connection (a worker that cannot get one
                    // leaves its share to the others).
                    let connect = |fs: &FsRef| if fs.is_local() { Ok(fs.clone()) } else { fs.connect_another() };
                    let (Ok(src), Ok(dst)) = (connect(&src), connect(&dst)) else { return };
                    loop {
                        if cancel.is_cancelled() {
                            return;
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((entry, target)) = files.get(index) else { return };
                        let result = transfer_one(&src, &dst, entry, target, same, limiter, keep_dates, &cancel, bytes);
                        if sender.send((index, result)).is_err() {
                            return;
                        }
                    }
                });
            }
            drop(sender);
            loop {
                match results.recv_timeout(std::time::Duration::from_millis(150)) {
                    Ok((index, Ok(()))) => {
                        done[index] = true;
                        self.progress.done_items += 1;
                        self.progress.current = files[index].0.name.clone();
                    }
                    Ok(_) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
                self.progress.done_bytes = start + bytes.load(Ordering::Relaxed);
                self.report();
            }
        });
        self.check_cancel()?;
        Ok(files.into_iter().zip(done).filter(|(_, done)| !done).map(|(file, _)| file).collect())
    }

    fn copy_file(&mut self, entry: &Entry, target: &Path) -> Result<bool, Stopped> {
        self.progress.current = entry.name.clone();
        self.report();
        let start = self.progress.done_bytes;
        let size = entry.size;
        // Into a temporary name, then renamed: an existing file is only
        // replaced once the copy is complete. Cloud storage only shows a
        // file once it is complete: written straight to its name there
        // (a rename would be a copy, and would lose the date on Drive).
        let direct = !self.both_local && self.dst.writes_whole();
        let temporary = if direct { target.to_path_buf() } else { temporary_name(target) };
        let source = entry.path.clone();
        let done = self.attempt(&source, |runner| {
            runner.progress.done_bytes = start;
            if runner.both_local {
                let result = runner.copy_local(&source, &temporary, target, start, size);
                if result.is_err() {
                    let _ = runner.dst.remove_file(&temporary);
                }
                result
            } else {
                // On one server: copied there, when it can (straight to the
                // name: object storage only shows a copy once it is whole).
                if vfs::same(&runner.src, &runner.dst) {
                    match runner.src.copy_on_server(&source, target) {
                        Some(Err(e)) if e.kind() == io::ErrorKind::Unsupported => {}
                        Some(result) => return result,
                        None => {}
                    }
                }
                // A streamed copy keeps its partial file when it fails or is
                // stopped: the next attempt resumes it.
                match runner.copy_fxp(entry, &temporary, target, start, size) {
                    Some(result) => result,
                    None => runner.copy_stream(entry, &temporary, target, start, size),
                }
            }
        })?;
        self.progress.done_bytes = start + size;
        self.progress.done_items += 1;
        self.report();
        Ok(done)
    }

    fn copy_local(&mut self, source: &Path, temporary: &Path, target: &Path, start: u64, size: u64) -> io::Result<()> {
        let _ = std::fs::remove_file(temporary);
        let cancel = self.cancel.clone();
        let progress = &mut self.progress;
        let observer = &mut *self.observer;
        let mut on_bytes = |copied: u64| {
            progress.done_bytes = start + copied.min(size);
            observer.progress(progress);
            !cancel.is_cancelled()
        };
        copyfile(source, temporary, libc::COPYFILE_CLONE, Some(&mut on_bytes))?;
        std::fs::rename(temporary, target)
    }

    /// Streams a file between file systems (upload, download, or server to
    /// server), keeping its modification date.
    fn copy_stream(&mut self, entry: &Entry, temporary: &Path, target: &Path, start: u64, size: u64) -> io::Result<()> {
        // Written straight to its name (cloud storage): nothing to resume.
        let resume = if temporary == target { None } else { self.resumable(entry, temporary) };
        let (mut reader, mut writer, mut copied) = match resume {
            Some(offset) => {
                match (self.src.open_read_from(&entry.path, offset), self.dst.open_write_from(temporary, offset)) {
                    (Ok(reader), Ok(writer)) => {
                        tracing::info!("resuming {} at {offset} of {size} bytes", entry.name);
                        (reader, writer, offset)
                    }
                    // Cannot resume here: start over.
                    _ => (self.src.open_read(&entry.path)?, self.dst.open_write_sized(temporary, Some(entry.size))?, 0),
                }
            }
            None => (self.src.open_read(&entry.path)?, self.dst.open_write_sized(temporary, Some(entry.size))?, 0),
        };
        self.progress.done_bytes = start + copied.min(size);
        self.observer.progress(&self.progress);
        // Checked against the server's checksum when done (a resumed copy
        // only when its first part can be read again here).
        let check = checking_end(&self.src, &self.dst);
        let mut hasher = match check {
            Some((_, kind)) if copied == 0 => Some(crate::fs::checksum::StreamHasher::new(kind)),
            Some((_, kind)) if self.src.is_local() => hash_start(&self.src, &entry.path, copied, kind),
            _ => None,
        };
        let limiter = self.limiter();
        // Smaller chunks under a speed limit, for steady progress.
        let chunk = if limiter.is_some_and(|l| l.rate.load(Ordering::Relaxed) > 0) { 32 * 1024 } else { 256 * 1024 };
        let mut buffer = vec![0u8; chunk];
        loop {
            self.cancel.wait_while_paused();
            if self.cancel.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
            }
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if let Some(limiter) = limiter {
                limiter.take(n);
            }
            writer.write_all(&buffer[..n])?;
            if let Some(hasher) = &mut hasher {
                hasher.update(&buffer[..n]);
            }
            copied += n as u64;
            self.progress.done_bytes = start + copied.min(size);
            self.observer.progress(&self.progress);
        }
        writer.flush()?;
        drop(writer);
        drop(reader);
        self.finish_transfer(entry, temporary, target)?;
        if let (Some((on_destination, kind)), Some(hasher)) = (check, hasher) {
            let (fs, path) = if on_destination { (&self.dst, target) } else { (&self.src, entry.path.as_path()) };
            verify(fs, path, kind, hasher.finish(), &entry.name)?;
        }
        Ok(())
    }

    /// Copies a file from one FTP server straight to another, if they
    /// allow it (FXP). None when they do not, or it failed: the file is
    /// then streamed through the Mac (resuming what FXP copied).
    fn copy_fxp(
        &mut self,
        entry: &Entry,
        temporary: &Path,
        target: &Path,
        start: u64,
        size: u64,
    ) -> Option<io::Result<()>> {
        let mut pair = match std::mem::replace(&mut self.fxp, Fxp::Off) {
            Fxp::Off => return None,
            Fxp::Ready(pair) => pair,
            Fxp::Untried(ends) => match vfs::fxp::Pair::connect(&ends.0, &ends.1) {
                Ok(pair) => {
                    tracing::info!("FXP: {} to {} directly", ends.0.params.host, ends.1.params.host);
                    Box::new(pair)
                }
                Err(e) => {
                    tracing::info!("FXP not used: {e}");
                    return None;
                }
            },
        };
        let offset = self.resumable(entry, temporary).unwrap_or(0);
        let label = format!("{} (server to server)", entry.name);
        let cancel = self.cancel.clone();
        let dst = self.dst.clone();
        let progress = &mut self.progress;
        let observer = &mut *self.observer;
        // The servers do not report progress: the target file's size does.
        let mut tick = || {
            progress.current.clone_from(&label);
            if let Ok(partial) = dst.stat(temporary) {
                progress.done_bytes = start + partial.size.min(size);
                observer.progress(progress);
            }
        };
        let result = pair.copy(&entry.path, temporary, offset, &|| cancel.is_cancelled(), &mut tick);
        self.progress.current = entry.name.clone();
        match result {
            Ok(()) => {
                self.fxp = Fxp::Ready(pair);
                Some(self.finish_transfer(entry, temporary, target))
            }
            Err(vfs::fxp::Error::Cancelled) => Some(Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"))),
            Err(e) => {
                tracing::info!("FXP stopped for this job ({e}); streaming {} instead", entry.name);
                None
            }
        }
    }

    /// A copied file's last steps: its date, then the temporary name
    /// becomes the real one.
    fn finish_transfer(&mut self, entry: &Entry, temporary: &Path, target: &Path) -> io::Result<()> {
        if self.keep_dates {
            let _ = self.dst.set_attributes(temporary, entry.modified, None);
        }
        // Written straight to its name.
        if temporary == target {
            return Ok(());
        }
        // SFTP servers may refuse to rename over an existing file.
        if self.dst.stat(target).is_ok() {
            self.dst.remove_file(target)?;
        }
        self.dst.rename(temporary, target)
    }
}

impl Runner<'_> {
    /// How much of a partial file from an earlier attempt can be kept: it is
    /// smaller than the source, and was written after the source last
    /// changed (so it holds the start of this version of the file).
    fn resumable(&self, entry: &Entry, temporary: &Path) -> Option<u64> {
        let partial = self.dst.stat(temporary).ok().filter(|p| p.kind == EntryKind::File)?;
        let fresh = match (partial.modified, entry.modified) {
            (Some(partial), Some(source)) => partial >= source,
            _ => false,
        };
        (fresh && partial.size > 0 && partial.size < entry.size).then_some(partial.size)
    }
}

fn is_older(conflict: &Conflict) -> bool {
    match (conflict.existing_modified, conflict.source_modified) {
        (Some(existing), Some(source)) => existing < source,
        _ => false,
    }
}

/// Total bytes and items under `path` (links are not followed).
pub fn measure(fs: &FsRef, path: &Path) -> (u64, usize) {
    measure_excluding(fs, path, None)
}

/// Like `measure`, leaving out what `exclude` names inside `path`.
pub fn measure_excluding(fs: &FsRef, path: &Path, exclude: Option<&crate::fs::filters::Exclusions>) -> (u64, usize) {
    let Ok(entry) = fs.stat(path) else { return (0, 0) };
    if entry.kind != EntryKind::Folder {
        return (entry.size, 1);
    }
    // Object storage lists the whole tree at once.
    if let Some(Ok(all)) = fs.list_tree(path) {
        return measure_listed(path, &all, exclude);
    }
    measure_folder(fs, path, exclude)
}

/// A folder's bytes and items, from its listings (what a listing says of
/// an item is all it takes: no request for each).
fn measure_folder(fs: &FsRef, folder: &Path, exclude: Option<&crate::fs::filters::Exclusions>) -> (u64, usize) {
    let mut total = (0, 1);
    for child in fs.list(folder).unwrap_or_default() {
        if exclude.is_some_and(|x| x.excludes(&child.name, child.is_folder_like())) {
            continue;
        }
        let (bytes, items) =
            if child.kind == EntryKind::Folder { measure_folder(fs, &child.path, exclude) } else { (child.size, 1) };
        total.0 += bytes;
        total.1 += items;
    }
    total
}

/// A folder's bytes and items from a listing of everything in it (as
/// `measure_folder` counts them: the folder, each folder in it, each file).
fn measure_listed(root: &Path, all: &[Entry], exclude: Option<&crate::fs::filters::Exclusions>) -> (u64, usize) {
    let mut folders: std::collections::HashSet<&Path> = std::collections::HashSet::new();
    let (mut bytes, mut files) = (0u64, 0usize);
    'entries: for entry in all {
        let Ok(inside) = entry.path.strip_prefix(root) else { continue };
        let names: Vec<String> = inside.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if names.is_empty() {
            continue;
        }
        // Left out if it, or a folder it is in, is.
        for (index, name) in names.iter().enumerate() {
            let is_folder = index + 1 < names.len() || entry.kind == EntryKind::Folder;
            if exclude.is_some_and(|x| x.excludes(name, is_folder)) {
                continue 'entries;
            }
        }
        let mut folder = entry.path.parent();
        while let Some(dir) = folder.filter(|d| *d != root && d.starts_with(root)) {
            folders.insert(dir);
            folder = dir.parent();
        }
        if entry.kind == EntryKind::Folder {
            folders.insert(&entry.path);
        } else {
            bytes += entry.size;
            files += 1;
        }
    }
    (bytes, 1 + folders.len() + files)
}

/// "name 2.ext", "name 3.ext", and so on: the first that does not exist.
pub fn unique_name(fs: &FsRef, path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new("/"));
    let name = file_name(path);
    let is_folder = fs.stat(path).is_ok_and(|e| e.kind == EntryKind::Folder);
    // Folders and dotfiles keep the whole name as the stem.
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_folder => (&name[..dot], &name[dot..]),
        _ => (name.as_str(), ""),
    };
    // "report 2" becomes "report 3", not "report 2 2".
    let (base, mut number) = match stem.rsplit_once(' ') {
        Some((base, n)) if !base.is_empty() && n.parse::<u32>().is_ok_and(|n| n >= 2) => {
            (base, n.parse::<u32>().unwrap_or(1))
        }
        _ => (stem, 1),
    };
    loop {
        number += 1;
        let candidate = parent.join(format!("{base} {number}{extension}"));
        if fs.stat(&candidate).is_err() {
            return candidate;
        }
    }
}

/// The path itself if nothing has that name, else `unique_name`'s.
pub fn free_name(fs: &FsRef, path: &Path) -> PathBuf {
    if fs.stat(path).is_err() { path.to_path_buf() } else { unique_name(fs, path) }
}

fn temporary_name(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or(Path::new("/"));
    parent.join(format!(".{}.forkz-partial", file_name(target)))
}

/// Removes a file, link, or folder with its contents.
pub fn remove_tree(fs: &FsRef, path: &Path) -> io::Result<()> {
    if fs.is_local() {
        let meta = std::fs::symlink_metadata(path)?;
        return if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    }
    let entry = fs.stat(path)?;
    if entry.kind == EntryKind::Folder && fs.removes_folders_whole() {
        fs.remove_dir(path)
    } else if entry.kind == EntryKind::Folder {
        for child in fs.list(path)? {
            remove_tree(fs, &child.path)?;
        }
        fs.remove_dir(path)
    } else {
        fs.remove_file(path)
    }
}

/// How to move items to the Trash when the plain way is not allowed (an
/// app installed for all users belongs to the system): the app sets one
/// that lets macOS ask for an administrator's password, as Finder does.
pub type TrashWithPermission = fn(&[PathBuf]) -> io::Result<()>;

static TRASH_WITH_PERMISSION: std::sync::OnceLock<TrashWithPermission> = std::sync::OnceLock::new();

pub fn set_trash_with_permission(trash: TrashWithPermission) {
    let _ = TRASH_WITH_PERMISSION.set(trash);
}

/// Files copied at once to or from a server, each with its own connection
/// (many small files go far faster; a server rarely minds four).
const TOGETHER: usize = 4;

/// Copies one file for `copy_files_together`: on the server where it can,
/// otherwise streamed (into a temporary name, renamed when complete,
/// unless the server only shows whole files anyway). The bytes go to
/// `bytes` as they are copied (and back out if it fails).
#[allow(clippy::too_many_arguments)]
fn transfer_one(
    src: &FsRef,
    dst: &FsRef,
    entry: &Entry,
    target: &Path,
    same: bool,
    limiter: Option<&'static Limiter>,
    keep_dates: bool,
    cancel: &CancelToken,
    bytes: &AtomicU64,
) -> io::Result<()> {
    if same {
        match src.copy_on_server(&entry.path, target) {
            Some(Err(e)) if e.kind() == io::ErrorKind::Unsupported => {}
            Some(result) => {
                if result.is_ok() {
                    bytes.fetch_add(entry.size, Ordering::Relaxed);
                }
                return result;
            }
            None => {}
        }
    }
    let direct = dst.writes_whole();
    let temporary = if direct { target.to_path_buf() } else { temporary_name(target) };
    let mut copied = 0u64;
    let check = checking_end(src, dst);
    let result = (|| {
        let mut reader = src.open_read(&entry.path)?;
        let mut writer = dst.open_write_sized(&temporary, Some(entry.size))?;
        let mut hasher = check.map(|(_, kind)| crate::fs::checksum::StreamHasher::new(kind));
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            cancel.wait_while_paused();
            if cancel.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
            }
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if let Some(limiter) = limiter {
                limiter.take(n);
            }
            writer.write_all(&buffer[..n])?;
            if let Some(hasher) = &mut hasher {
                hasher.update(&buffer[..n]);
            }
            copied += n as u64;
            bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        writer.flush()?;
        drop(writer);
        if keep_dates {
            let _ = dst.set_attributes(&temporary, entry.modified, None);
        }
        if !direct {
            // SFTP servers may refuse to rename over an existing file.
            if dst.stat(target).is_ok() {
                dst.remove_file(target)?;
            }
            dst.rename(&temporary, target)?;
        }
        if let (Some((on_destination, kind)), Some(hasher)) = (check, hasher) {
            let (fs, path) = if on_destination { (dst, target) } else { (src, entry.path.as_path()) };
            verify(fs, path, kind, hasher.finish(), &entry.name)?;
        }
        Ok(())
    })();
    if result.is_err() {
        bytes.fetch_sub(copied, Ordering::Relaxed);
    }
    result
}

/// Moves an item to the Trash (so it can be put back from Finder),
/// asking for permission if it needs it.
pub fn trash(path: &Path) -> io::Result<()> {
    match trash_plainly(path).map(|_| ()) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => match TRASH_WITH_PERMISSION.get() {
            Some(trash) => trash(&[path.to_path_buf()]),
            None => Err(e),
        },
        other => other,
    }
}

/// Moves an item to the Trash as the user (PermissionDenied if that is not
/// allowed): where in the Trash it went.
pub fn trash_plainly(path: &Path) -> io::Result<Option<PathBuf>> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let mut resulting = None;
    match NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting)) {
        Ok(()) => Ok(resulting.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))),
        // NSFileWriteNoPermissionError, NSFileReadNoPermissionError.
        Err(e) if matches!(e.code(), 513 | 257) => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, e.localizedDescription().to_string()))
        }
        // NSFeatureUnsupportedError: the volume has no Trash.
        Err(e) if e.code() == 3328 => {
            Err(io::Error::new(io::ErrorKind::Unsupported, e.localizedDescription().to_string()))
        }
        Err(e) => Err(io::Error::other(e.localizedDescription().to_string())),
    }
}

/// Creates "untitled folder" (or "untitled folder 2", ...) in `parent`.
pub fn new_folder(fs: &FsRef, parent: &Path) -> io::Result<PathBuf> {
    let mut path = parent.join("untitled folder");
    if fs.stat(&path).is_ok() {
        path = unique_name(fs, &path);
    }
    fs.create_dir(&path)?;
    Ok(path)
}

/// Renames an item in place. Fails if the new name is taken or invalid.
pub fn rename(fs: &FsRef, path: &Path, new_name: &str) -> io::Result<PathBuf> {
    if new_name.is_empty() || new_name.contains('/') || new_name == "." || new_name == ".." {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "That name is not allowed."));
    }
    let target = path.with_file_name(new_name);
    if target == path {
        return Ok(target);
    }
    // A change of case only is allowed on case-insensitive volumes.
    let case_only = file_name(path).to_lowercase() == new_name.to_lowercase();
    if !case_only && fs.stat(&target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("The name \u{201c}{new_name}\u{201d} is already taken."),
        ));
    }
    fs.rename(path, &target)?;
    Ok(target)
}

type ProgressFn<'a> = &'a mut dyn FnMut(u64) -> bool;

/// `copyfile(3)`, reporting bytes copied to `on_bytes` (which returns false
/// to cancel). `extra` is COPYFILE_CLONE for files (clone on APFS, or copy
/// data and metadata), or flags such as COPYFILE_METADATA.
fn copyfile(source: &Path, target: &Path, extra: u32, on_bytes: Option<ProgressFn>) -> io::Result<()> {
    extern "C" fn callback(
        what: c_int,
        stage: c_int,
        state: libc::copyfile_state_t,
        _src: *const c_char,
        _dst: *const c_char,
        ctx: *mut c_void,
    ) -> c_int {
        if what == libc::COPYFILE_COPY_DATA && stage == libc::COPYFILE_PROGRESS && !ctx.is_null() {
            let mut copied: libc::off_t = 0;
            // SAFETY: `state` is the live state; COPIED is an off_t.
            unsafe {
                libc::copyfile_state_get(state, libc::COPYFILE_STATE_COPIED as u32, (&raw mut copied).cast());
            }
            // SAFETY: `ctx` is the `&mut ProgressFn` set below, alive for the call.
            let on_bytes = unsafe { &mut *ctx.cast::<ProgressFn>() };
            if !on_bytes(copied as u64) {
                return libc::COPYFILE_QUIT;
            }
        }
        libc::COPYFILE_CONTINUE
    }

    let src = CString::new(source.as_os_str().as_bytes())?;
    let dst = CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: the state is freed below; the callback context outlives the call.
    unsafe {
        let state = libc::copyfile_state_alloc();
        let mut on_bytes = on_bytes;
        if let Some(on_bytes) = on_bytes.as_mut() {
            let cb: libc::copyfile_callback_t = Some(callback);
            libc::copyfile_state_set(
                state,
                libc::COPYFILE_STATE_STATUS_CB as u32,
                cb.map_or(std::ptr::null(), |f| f as *const c_void),
            );
            libc::copyfile_state_set(
                state,
                libc::COPYFILE_STATE_STATUS_CTX as u32,
                (on_bytes as *mut ProgressFn).cast(),
            );
        }
        let flags = extra | libc::COPYFILE_METADATA | libc::COPYFILE_DATA | libc::COPYFILE_NOFOLLOW_SRC;
        let result = libc::copyfile(src.as_ptr(), dst.as_ptr(), state, flags);
        let error = io::Error::last_os_error();
        libc::copyfile_state_free(state);
        if result == 0 {
            Ok(())
        } else if error.raw_os_error() == Some(libc::ECANCELED) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"))
        } else {
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server (the Mac, streamed) that drops the connection while
    /// writing, or reports a wrong checksum, the first so many times.
    #[derive(Debug, Clone, Default)]
    struct Flaky {
        drops: Arc<std::sync::atomic::AtomicU32>,
        wrong_checksums: Arc<std::sync::atomic::AtomicU32>,
        connections: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Flaky {
        fn new(drops: u32, wrong_checksums: u32) -> Flaky {
            let flaky = Flaky::default();
            flaky.drops.store(drops, Ordering::Relaxed);
            flaky.wrong_checksums.store(wrong_checksums, Ordering::Relaxed);
            flaky
        }

        /// Takes one from a count, if any are left.
        fn take(count: &std::sync::atomic::AtomicU32) -> bool {
            count.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok()
        }
    }

    impl vfs::Vfs for Flaky {
        fn key(&self) -> String {
            "flaky".into()
        }
        fn is_local(&self) -> bool {
            false
        }
        fn label(&self) -> String {
            "flaky".into()
        }
        fn home(&self) -> PathBuf {
            PathBuf::from("/")
        }
        fn list(&self, dir: &Path) -> io::Result<Vec<Entry>> {
            vfs::FakeRemote.list(dir)
        }
        fn stat(&self, path: &Path) -> io::Result<Entry> {
            vfs::FakeRemote.stat(path)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            vfs::FakeRemote.create_dir(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            vfs::FakeRemote.rename(from, to)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            vfs::FakeRemote.remove_file(path)
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            vfs::FakeRemote.remove_dir(path)
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            vfs::FakeRemote.open_read(path)
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            if Flaky::take(&self.drops) {
                return Err(io::Error::new(io::ErrorKind::ConnectionReset, "Connection reset by peer"));
            }
            vfs::FakeRemote.open_write(path)
        }
        fn set_attributes(
            &self,
            path: &Path,
            modified: Option<SystemTime>,
            permissions: Option<u32>,
        ) -> io::Result<()> {
            vfs::FakeRemote.set_attributes(path, modified, permissions)
        }
        fn connect_another(&self) -> io::Result<FsRef> {
            self.connections.fetch_add(1, Ordering::Relaxed);
            Ok(Arc::new(self.clone()))
        }
        fn display_path(&self, path: &Path) -> String {
            format!("flaky://{}", path.display())
        }
        fn checksum_kind(&self) -> Option<crate::fs::checksum::Kind> {
            Some(crate::fs::checksum::Kind::Sha256)
        }
        fn server_checksum(&self, path: &Path) -> io::Result<Option<String>> {
            if Flaky::take(&self.wrong_checksums) {
                return Ok(Some("0".repeat(64)));
            }
            let local: FsRef = Arc::new(vfs::FakeRemote);
            crate::fs::checksum::checksum(&local, path, crate::fs::checksum::Algorithm::Sha256).map(Some)
        }
    }

    fn flaky_upload(root: &Path, names: &[&str], flaky: &Flaky) -> Job {
        let remote: FsRef = Arc::new(flaky.clone());
        let sources = names.iter().map(|n| root.join("src").join(n)).collect();
        Job::between(JobKind::Copy, vfs::local(), sources, remote, root.join("dst"))
    }

    #[test]
    fn only_items_that_went_are_gone() {
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let moved = Outcome { placed: vec![("/a/x".into(), "/b/x".into())], ..Outcome::default() };
        assert_eq!(moved.gone(JobKind::Move), paths(&["/a/x"]));
        assert!(moved.gone(JobKind::Copy).is_empty(), "a copy takes nothing away");
        let skipped = Outcome { skipped: 1, ..moved };
        assert!(skipped.gone(JobKind::Move).is_empty());
        let trashed = Outcome { created: paths(&["/a/y"]), no_trash: paths(&["/a/z"]), ..Outcome::default() };
        assert_eq!(trashed.gone(JobKind::Trash), paths(&["/a/y"]));
        assert_eq!(trashed.gone(JobKind::Delete), paths(&["/a/y"]));
    }

    #[test]
    fn dropped_connections_are_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let flaky = Flaky::new(2, 0);
        let mut observer = Scripted::new(Resolution::Replace);
        let outcome = run(&flaky_upload(root, &["a.txt"], &flaky), &mut observer, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(std::fs::read_to_string(root.join("dst/a.txt")).unwrap(), "aaaa");
        // One for the job, then one after each drop.
        assert_eq!(flaky.connections.load(Ordering::Relaxed), 3);
        // More drops than tries: reported (and skipped by this observer).
        std::fs::write(root.join("src/b.txt"), "bb").unwrap();
        let flaky = Flaky::new(RECONNECT_TRIES + 1, 0);
        let outcome = run(&flaky_upload(root, &["b.txt"], &flaky), &mut observer, CancelToken::default());
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(!root.join("dst/b.txt").exists());
    }

    #[test]
    fn copies_are_checked_and_made_again_when_they_differ() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let mut observer = Scripted::new(Resolution::Replace);
        // One wrong checksum: copied again, and fine.
        let flaky = Flaky::new(0, 1);
        let outcome = run(&flaky_upload(root, &["a.txt"], &flaky), &mut observer, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(flaky.wrong_checksums.load(Ordering::Relaxed), 0);
        // Wrong every time: an error that says so.
        std::fs::write(root.join("src/b.txt"), "bb").unwrap();
        let flaky = Flaky::new(0, 10);
        let outcome = run(&flaky_upload(root, &["b.txt"], &flaky), &mut observer, CancelToken::default());
        assert_eq!(outcome.failed.len(), 1);
        assert!(outcome.failed[0].1.starts_with(MISMATCH), "{:?}", outcome.failed);
        assert_eq!(flaky.wrong_checksums.load(Ordering::Relaxed), 10 - (MISMATCH_TRIES + 1));
        // Several files at once (their own connections), one wrong: all fine.
        let flaky = Flaky::new(0, 1);
        let outcome =
            run(&flaky_upload(root, &["a.txt", "b.txt", "folder"], &flaky), &mut observer, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(std::fs::read_to_string(root.join("dst/folder/inner/c.txt")).unwrap(), "c");
    }

    #[test]
    fn tells_dropped_connections_from_other_errors() {
        let error = |kind, text: &str| io::Error::new(kind, text.to_string());
        assert!(is_dropped(&error(io::ErrorKind::ConnectionReset, "reset")));
        assert!(is_dropped(&error(io::ErrorKind::ResourceBusy, "The server answered 503.")));
        assert!(is_dropped(&io::Error::other("Timed out waiting on socket")));
        assert!(is_dropped(&io::Error::other("the connection was lost")));
        assert!(!is_dropped(&error(io::ErrorKind::PermissionDenied, "Access denied.")));
        assert!(!is_dropped(&error(io::ErrorKind::NotFound, "No such file or folder.")));
        assert!(!is_dropped(&io::Error::other("The folder is not empty.")));
    }

    /// Counting from one listing of everything gives what counting folder
    /// by folder gives, filters included.
    #[test]
    fn counts_a_listing_of_everything_as_folder_by_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        for folder in ["a/b", "a/node_modules/x", "empty"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for (file, size) in
            [("one.txt", 3), ("a/two.txt", 5), ("a/b/three.txt", 7), ("a/node_modules/x/dep.js", 11), ("skip.log", 13)]
        {
            std::fs::write(root.join(file), vec![0u8; size]).unwrap();
        }
        let local = vfs::local();
        // Everything at any depth, as object storage lists it.
        let mut all = Vec::new();
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in local.list(&folder).unwrap() {
                if entry.kind == EntryKind::Folder {
                    folders.push(entry.path.clone());
                }
                all.push(entry);
            }
        }
        assert_eq!(measure_listed(&root, &all, None), measure_folder(&local, &root, None));
        assert_eq!(measure_listed(&root, &all, None), (39, 11));
        let filters = [crate::fs::filters::NameFilter {
            patterns: "node_modules;*.log".into(),
            listings: false,
            transfers: true,
            ..Default::default()
        }];
        let exclude = crate::fs::filters::Exclusions::new(&filters, |f| f.transfers).unwrap();
        assert_eq!(measure_listed(&root, &all, Some(&exclude)), measure_folder(&local, &root, Some(&exclude)));
        assert_eq!(measure_listed(&root, &all, Some(&exclude)).0, 15);
    }

    #[test]
    fn limiter_spreads_bytes_over_time() {
        let limiter = Limiter::new();
        limiter.rate.store(10_000_000, Ordering::Relaxed);
        let start = std::time::Instant::now();
        for _ in 0..4 {
            limiter.take(2_500_000);
        }
        // 10 MB at 10 MB/s: the first chunk goes at once, the rest wait.
        let elapsed = start.elapsed().as_secs_f64();
        assert!((0.7..1.5).contains(&elapsed), "{elapsed}");
        limiter.rate.store(0, Ordering::Relaxed);
        let start = std::time::Instant::now();
        limiter.take(100_000_000);
        assert!(start.elapsed().as_millis() < 50);
    }

    #[test]
    fn pause_holds_until_resumed() {
        let token = CancelToken::default();
        token.set_paused(true);
        let waiter = token.clone();
        let handle = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            waiter.wait_while_paused();
            start.elapsed()
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        token.set_paused(false);
        assert!(handle.join().unwrap().as_millis() >= 250);
        // Cancelling also ends the wait.
        token.set_paused(true);
        token.cancel();
        token.wait_while_paused();
    }

    /// Answers every conflict the same way and records what happened.
    struct Scripted {
        answer: Answer,
        conflicts: usize,
        last: Progress,
    }

    impl Scripted {
        fn new(resolution: Resolution) -> Self {
            Scripted { answer: Answer { resolution, apply_to_all: false }, conflicts: 0, last: Progress::default() }
        }
    }

    impl Observer for Scripted {
        fn progress(&mut self, progress: &Progress) {
            self.last = progress.clone();
        }
        fn conflict(&mut self, _conflict: &Conflict) -> Answer {
            self.conflicts += 1;
            self.answer
        }
        fn error(&mut self, _path: &Path, _error: &io::Error) -> ErrorAnswer {
            ErrorAnswer::Skip
        }
    }

    /// Many files to or from a server go several at a time; one that
    /// cannot be read is tried again the usual way, then reported, and the
    /// rest arrive whole.
    #[test]
    fn copies_many_files_together() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut expected = Vec::new();
        for folder in 0..10 {
            for file in 0..20 {
                let path = root.join(format!("src/many/f{folder}/sub/file{file}.txt"));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let content = format!("{folder}-{file}-").repeat(folder * 7 + file + 1);
                std::fs::write(&path, &content).unwrap();
                expected.push((format!("many/f{folder}/sub/file{file}.txt"), content));
            }
        }
        let locked = root.join("src/many/f3/sub/file5.txt");
        std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        std::fs::create_dir(root.join("dst")).unwrap();
        let mut observer = Scripted::new(Resolution::Replace);
        let outcome = run(&download(JobKind::Copy, root, &["many"]), &mut observer, CancelToken::default());
        std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert_eq!(outcome.failed[0].0, locked);
        for (relative, content) in &expected {
            let copied = root.join("dst").join(relative);
            if relative == "many/f3/sub/file5.txt" {
                assert!(!copied.exists());
            } else {
                assert_eq!(&std::fs::read_to_string(&copied).unwrap(), content, "{relative}");
            }
        }
        // No temporary files left, and progress ends at the total (a file
        // given up on counts as dealt with, as always).
        let leftovers: Vec<_> =
            walk(&root.join("dst")).into_iter().filter(|p| p.to_string_lossy().contains("forkz-partial")).collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_eq!(observer.last.done_bytes, observer.last.total_bytes);
        assert_eq!(observer.last.done_items, observer.last.total_items);
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk(&path));
            }
            found.push(path);
        }
        found
    }

    fn tree(root: &Path) {
        std::fs::create_dir_all(root.join("src/folder/inner")).unwrap();
        std::fs::write(root.join("src/a.txt"), "aaaa").unwrap();
        std::fs::write(root.join("src/folder/b.txt"), "bb").unwrap();
        std::fs::write(root.join("src/folder/inner/c.txt"), "c").unwrap();
        std::os::unix::fs::symlink("a.txt", root.join("src/link")).unwrap();
        std::fs::create_dir(root.join("dst")).unwrap();
    }

    fn job(kind: JobKind, root: &Path, names: &[&str]) -> Job {
        Job::local(kind, names.iter().map(|n| root.join("src").join(n)).collect(), root.join("dst"))
    }

    /// The same job, but from a "remote" file system (streamed copies).
    fn download(kind: JobKind, root: &Path, names: &[&str]) -> Job {
        let remote: FsRef = Arc::new(crate::vfs::FakeRemote);
        Job::between(
            kind,
            remote,
            names.iter().map(|n| root.join("src").join(n)).collect(),
            vfs::local(),
            root.join("dst"),
        )
    }

    fn upload(kind: JobKind, root: &Path, names: &[&str]) -> Job {
        let remote: FsRef = Arc::new(crate::vfs::FakeRemote);
        Job::between(
            kind,
            vfs::local(),
            names.iter().map(|n| root.join("src").join(n)).collect(),
            remote,
            root.join("dst"),
        )
    }

    #[test]
    fn copies_folders_files_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let mut observer = Scripted::new(Resolution::Skip);
        let outcome =
            run(&job(JobKind::Copy, root, &["a.txt", "folder", "link"]), &mut observer, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(std::fs::read_to_string(root.join("dst/folder/inner/c.txt")).unwrap(), "c");
        assert_eq!(std::fs::read_link(root.join("dst/link")).unwrap(), Path::new("a.txt"));
        // 7 bytes of files; the link counts as an item, not bytes.
        assert_eq!(observer.last.done_bytes, 7);
        assert_eq!(observer.last.total_bytes, 7);
        assert_eq!(observer.last.fraction(), 1.0);
        assert!(root.join("src/a.txt").exists(), "copy keeps the source");
        // No temporary files left behind.
        let names: Vec<_> = std::fs::read_dir(root.join("dst")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn conflicts_replace_keep_both_skip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        std::fs::write(root.join("dst/a.txt"), "old").unwrap();

        let mut skip = Scripted::new(Resolution::Skip);
        let outcome = run(&job(JobKind::Copy, root, &["a.txt"]), &mut skip, CancelToken::default());
        assert_eq!((skip.conflicts, outcome.skipped), (1, 1));
        assert_eq!(std::fs::read_to_string(root.join("dst/a.txt")).unwrap(), "old");

        let mut keep = Scripted::new(Resolution::KeepBoth);
        let outcome = run(&job(JobKind::Copy, root, &["a.txt"]), &mut keep, CancelToken::default());
        assert_eq!(outcome.created, [root.join("dst/a 2.txt")]);

        let mut replace = Scripted::new(Resolution::Replace);
        run(&job(JobKind::Copy, root, &["a.txt"]), &mut replace, CancelToken::default());
        assert_eq!(std::fs::read_to_string(root.join("dst/a.txt")).unwrap(), "aaaa");
    }

    #[test]
    fn merge_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        std::fs::create_dir_all(root.join("dst/folder")).unwrap();
        std::fs::write(root.join("dst/folder/keep.txt"), "k").unwrap();
        std::fs::write(root.join("dst/folder/b.txt"), "old").unwrap();
        // Merge the folder; inside it, b.txt conflicts and is then replaced
        // (Merge is not possible for a file, so it falls back to Keep Both).
        let mut observer = Scripted::new(Resolution::Merge);
        run(&job(JobKind::Copy, root, &["folder"]), &mut observer, CancelToken::default());
        assert_eq!(observer.conflicts, 2);
        assert!(root.join("dst/folder/keep.txt").exists());
        assert!(root.join("dst/folder/inner/c.txt").exists());
        assert_eq!(std::fs::read_to_string(root.join("dst/folder/b 2.txt")).unwrap(), "bb");
    }

    #[test]
    fn moves_and_skips_moving_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let mut observer = Scripted::new(Resolution::Skip);
        let outcome = run(&job(JobKind::Move, root, &["folder", "a.txt"]), &mut observer, CancelToken::default());
        assert_eq!(outcome.created.len(), 2);
        assert!(!root.join("src/folder").exists());
        assert!(root.join("dst/folder/inner/c.txt").exists());

        let in_place = Job::local(JobKind::Move, vec![root.join("dst/a.txt")], root.join("dst"));
        let outcome = run(&in_place, &mut observer, CancelToken::default());
        assert_eq!(outcome.skipped, 1);
        assert!(root.join("dst/a.txt").exists());
    }

    /// A move on one volume renames (the file stays the same file), never
    /// copies and deletes: on a network share a copy would take long.
    #[test]
    fn moves_on_one_volume_rename() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let inode = |p: &Path| std::fs::metadata(p).unwrap().ino();
        let file = inode(&root.join("src/a.txt"));
        let folder = inode(&root.join("src/folder"));
        let mut observer = Scripted::new(Resolution::Skip);
        let outcome = run(&job(JobKind::Move, root, &["folder", "a.txt"]), &mut observer, CancelToken::default());
        assert_eq!(outcome.created.len(), 2);
        assert_eq!(inode(&root.join("dst/a.txt")), file, "renamed, not copied");
        assert_eq!(inode(&root.join("dst/folder")), folder, "renamed, not copied");
    }

    #[test]
    fn duplicate_in_same_folder_and_not_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let mut observer = Scripted::new(Resolution::Skip);
        let duplicate = Job::local(JobKind::Copy, vec![root.join("src/a.txt")], root.join("src"));
        let outcome = run(&duplicate, &mut observer, CancelToken::default());
        assert_eq!(outcome.created, [root.join("src/a 2.txt")]);

        let into_itself = Job::local(JobKind::Copy, vec![root.join("src")], root.join("src/folder"));
        let outcome = run(&into_itself, &mut observer, CancelToken::default());
        assert_eq!(outcome.failed.len(), 1);
    }

    #[test]
    fn cancelled_before_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let cancel = CancelToken::default();
        cancel.cancel();
        let outcome = run(&job(JobKind::Copy, root, &["a.txt"]), &mut Scripted::new(Resolution::Skip), cancel);
        assert!(outcome.cancelled);
        assert!(!root.join("dst/a.txt").exists());
    }

    #[test]
    fn unique_names() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("report.pdf"), "").unwrap();
        std::fs::write(p.join("report 2.pdf"), "").unwrap();
        let fs = vfs::local();
        assert_eq!(unique_name(&fs, &p.join("report.pdf")), p.join("report 3.pdf"));
        assert_eq!(unique_name(&fs, &p.join("report 2.pdf")), p.join("report 3.pdf"));
        assert_eq!(unique_name(&fs, &p.join(".zshrc")), p.join(".zshrc 2"));
        std::fs::create_dir(p.join("my.folder")).unwrap();
        assert_eq!(unique_name(&fs, &p.join("my.folder")), p.join("my.folder 2"));
    }

    #[test]
    fn renames() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("a"), "").unwrap();
        std::fs::write(p.join("b"), "").unwrap();
        let fs = vfs::local();
        assert!(rename(&fs, &p.join("a"), "b").is_err());
        assert!(rename(&fs, &p.join("a"), "x/y").is_err());
        assert_eq!(rename(&fs, &p.join("a"), "A").unwrap(), p.join("A"));
        assert_eq!(new_folder(&fs, p).unwrap(), p.join("untitled folder"));
        assert_eq!(new_folder(&fs, p).unwrap(), p.join("untitled folder 2"));
    }

    #[test]
    fn downloads_and_uploads_stream_and_keep_dates() {
        for make in [download as fn(JobKind, &Path, &[&str]) -> Job, upload] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            tree(root);
            let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
            std::fs::File::options().write(true).open(root.join("src/a.txt")).unwrap().set_modified(old).unwrap();
            let mut observer = Scripted::new(Resolution::Skip);
            let outcome =
                run(&make(JobKind::Copy, root, &["a.txt", "folder", "link"]), &mut observer, CancelToken::default());
            assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
            assert_eq!(std::fs::read_to_string(root.join("dst/folder/inner/c.txt")).unwrap(), "c");
            // Links to files are copied as files across file systems.
            assert_eq!(std::fs::read_to_string(root.join("dst/link")).unwrap(), "aaaa");
            let modified = std::fs::metadata(root.join("dst/a.txt")).unwrap().modified().unwrap();
            assert_eq!(modified, old);
            assert_eq!(observer.last.fraction(), 1.0);
            let names: Vec<_> = std::fs::read_dir(root.join("dst")).unwrap().flatten().map(|e| e.file_name()).collect();
            assert_eq!(names.len(), 3, "no partial files left: {names:?}");
        }
    }

    #[test]
    fn streamed_replace_and_move_across_file_systems() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        std::fs::write(root.join("dst/a.txt"), "old").unwrap();
        let mut replace = Scripted::new(Resolution::Replace);
        run(&upload(JobKind::Move, root, &["a.txt", "folder"]), &mut replace, CancelToken::default());
        assert_eq!(std::fs::read_to_string(root.join("dst/a.txt")).unwrap(), "aaaa");
        assert!(!root.join("src/a.txt").exists(), "moved, so the source is gone");
        assert!(!root.join("src/folder").exists());
        assert!(root.join("dst/folder/inner/c.txt").exists());
    }

    #[test]
    fn filters_leave_items_out_of_copies_but_not_moves() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        std::fs::create_dir(root.join("src/folder/node_modules")).unwrap();
        std::fs::write(root.join("src/folder/node_modules/big.js"), "0123456789").unwrap();
        std::fs::write(root.join("src/folder/main.o"), "obj").unwrap();
        let filter = crate::fs::filters::NameFilter {
            patterns: "node_modules; *.o".into(),
            transfers: true,
            ..Default::default()
        };
        let exclude = crate::fs::filters::Exclusions::new(&[filter], |f| f.transfers);
        // Copies (streamed too) leave them out, and count without them.
        for mut copy in [job(JobKind::Copy, root, &["folder"]), upload(JobKind::Copy, root, &["folder"])] {
            let _ = std::fs::remove_dir_all(root.join("dst/folder"));
            copy.exclude = exclude.clone();
            let mut observer = Scripted::new(Resolution::Replace);
            let outcome = run(&copy, &mut observer, CancelToken::default());
            assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
            assert!(root.join("dst/folder/inner/c.txt").exists());
            assert!(!root.join("dst/folder/node_modules").exists() && !root.join("dst/folder/main.o").exists());
            assert_eq!(observer.last.total_bytes, 3, "b.txt and c.txt");
        }
        // Chosen directly, a filtered item is copied.
        let mut direct = Job::local(JobKind::Copy, vec![root.join("src/folder/main.o")], root.join("dst"));
        direct.exclude = exclude.clone();
        run(&direct, &mut Scripted::new(Resolution::Replace), CancelToken::default());
        assert!(root.join("dst/main.o").exists());
        // A move takes everything (nothing is left behind to be lost).
        let _ = std::fs::remove_dir_all(root.join("dst/folder"));
        let mut moving = upload(JobKind::Move, root, &["folder"]);
        moving.exclude = exclude;
        run(&moving, &mut Scripted::new(Resolution::Replace), CancelToken::default());
        assert!(root.join("dst/folder/node_modules/big.js").exists() && !root.join("src/folder").exists());
    }

    #[test]
    fn default_resolution_skips_the_question() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        std::fs::write(root.join("dst/a.txt"), "old").unwrap();
        let mut job = download(JobKind::Copy, root, &["a.txt"]);
        job.on_conflict = Some(Resolution::Replace);
        let mut observer = Scripted::new(Resolution::Stop);
        run(&job, &mut observer, CancelToken::default());
        assert_eq!(observer.conflicts, 0);
        assert_eq!(std::fs::read_to_string(root.join("dst/a.txt")).unwrap(), "aaaa");
    }

    #[test]
    fn deletes_trees() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let remote: FsRef = Arc::new(crate::vfs::FakeRemote);
        let job = Job::between(JobKind::Delete, remote.clone(), vec![root.join("src")], remote, PathBuf::new());
        let mut observer = Scripted::new(Resolution::Skip);
        let outcome = run(&job, &mut observer, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert!(!root.join("src").exists());
        assert_eq!(observer.last.done_items, observer.last.total_items);
    }

    /// Records the smallest progress seen, to see where a copy started.
    struct Watching {
        first: Option<u64>,
    }

    impl Observer for Watching {
        fn progress(&mut self, progress: &Progress) {
            if progress.done_bytes > 0 && self.first.is_none() {
                self.first = Some(progress.done_bytes);
            }
        }
        fn conflict(&mut self, _conflict: &Conflict) -> Answer {
            Answer { resolution: Resolution::Replace, apply_to_all: true }
        }
        fn error(&mut self, _path: &Path, _error: &io::Error) -> ErrorAnswer {
            ErrorAnswer::Stop
        }
    }

    #[test]
    fn resumes_a_fresh_partial_file_and_restarts_a_stale_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("dst")).unwrap();
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(root.join("src/big.bin"), &data).unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(root.join("src/big.bin")).unwrap().set_modified(old).unwrap();
        let partial = root.join("dst/.big.bin.forkz-partial");

        // The first 300 000 bytes arrived before the transfer stopped.
        std::fs::write(&partial, &data[..300_000]).unwrap();
        let mut watching = Watching { first: None };
        let outcome = run(&upload(JobKind::Copy, root, &["big.bin"]), &mut watching, CancelToken::default());
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(std::fs::read(root.join("dst/big.bin")).unwrap(), data);
        assert_eq!(watching.first, Some(300_000), "progress starts where the partial file ends");
        assert!(!partial.exists());

        // A partial file older than the source holds another version: start over.
        std::fs::remove_file(root.join("dst/big.bin")).unwrap();
        std::fs::write(&partial, vec![9u8; 300_000]).unwrap();
        let older = old - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&partial).unwrap().set_modified(older).unwrap();
        let mut watching = Watching { first: None };
        run(&upload(JobKind::Copy, root, &["big.bin"]), &mut watching, CancelToken::default());
        assert_eq!(std::fs::read(root.join("dst/big.bin")).unwrap(), data);
        assert!(watching.first.unwrap() < 300_000, "started from the beginning");
    }

    #[test]
    fn a_stopped_streamed_copy_keeps_its_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("dst")).unwrap();
        std::fs::write(root.join("src/big.bin"), vec![1u8; 2_000_000]).unwrap();
        // Stops the job once some bytes are copied.
        struct StopEarly(CancelToken);
        impl Observer for StopEarly {
            fn progress(&mut self, progress: &Progress) {
                if progress.done_bytes > 0 {
                    self.0.cancel();
                }
            }
            fn conflict(&mut self, _conflict: &Conflict) -> Answer {
                Answer { resolution: Resolution::Replace, apply_to_all: true }
            }
            fn error(&mut self, _path: &Path, _error: &io::Error) -> ErrorAnswer {
                ErrorAnswer::Stop
            }
        }
        let cancel = CancelToken::default();
        let outcome = run(&upload(JobKind::Copy, root, &["big.bin"]), &mut StopEarly(cancel.clone()), cancel);
        assert!(outcome.cancelled);
        let partial = std::fs::metadata(root.join("dst/.big.bin.forkz-partial")).unwrap();
        assert!(partial.len() > 0 && partial.len() < 2_000_000);
        assert!(!root.join("dst/big.bin").exists());
    }
}
