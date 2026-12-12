//! Environment variables (Commands > Environment Variables): what a new
//! terminal window gets, and where each variable comes from. forkz starts
//! the login shell as Terminal does (login and interactive) with tracing
//! on, so every line that runs is reported with its file and line; the
//! assignments among them say who set each variable and, for PATH, who
//! added each folder. Variables nothing traced sets come from the login
//! session (macOS) or from the shell itself.
//!
//! Changes go to the user's own startup files only (never /etc): a value is
//! changed on the line that sets it when that line is a plain assignment,
//! else set again at the end of ~/.zshrc; nothing is deleted, lines are
//! turned into comments. Each file is backed up before it changes, and a
//! line is only changed if it still reads as it did.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How long the shell may take to start.
const STARTUP_WAIT: Duration = Duration::from_secs(20);

/// Separators in the trace: record start, field, and the end of startup.
const RECORD: char = '\u{1e}';
const FIELD: char = '\u{1f}';
const DONE: &str = "\u{1d}";

/// Where an assignment happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub file: PathBuf,
    /// 1-based.
    pub line: usize,
    /// The command as the shell ran it (values expanded).
    pub command: String,
    /// The value assigned (none for a bare `export NAME`).
    pub value: Option<String>,
}

impl Origin {
    /// "~/.zshrc:12".
    pub fn place(&self, home: &Path) -> String {
        format!("{}:{}", tilde(&self.file, home), self.line)
    }
}

/// Who set a variable's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A line in a startup file (or a file it loads).
    File(Origin),
    /// The login session: macOS gives it to every app and terminal.
    Login,
    /// The shell sets it itself (PWD, SHLVL, and the like).
    Shell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    /// Every assignment, in order (the last one with a value won).
    pub origins: Vec<Origin>,
    pub source: Source,
}

impl Variable {
    /// Set in one of the user's own files (under the home folder).
    pub fn is_users(&self, home: &Path) -> bool {
        matches!(&self.source, Source::File(o) if o.file.starts_with(home))
    }

    /// "~/.zshrc:12", "macOS (login session)", or "zsh".
    pub fn set_by(&self, home: &Path, shell: &str) -> String {
        match &self.source {
            Source::File(origin) => origin.place(home),
            Source::Login => "macOS (login session)".into(),
            Source::Shell => shell.into(),
        }
    }
}

/// A folder in PATH, and who put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEntry {
    pub folder: String,
    /// None: the login session's PATH.
    pub origin: Option<Origin>,
    pub exists: bool,
    /// It is in PATH earlier too (this one has no effect).
    pub duplicate: bool,
}

/// What a new terminal window gets.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub shell: PathBuf,
    pub home: PathBuf,
    pub variables: Vec<Variable>,
    pub path: Vec<PathEntry>,
    /// Each change to PATH: where, and the folders it added.
    path_steps: Vec<(Origin, Vec<String>)>,
}

impl Snapshot {
    pub fn shell_name(&self) -> String {
        self.shell.file_name().map_or("shell".into(), |n| n.to_string_lossy().into_owned())
    }

    pub fn get(&self, name: &str) -> Option<&Variable> {
        self.variables.iter().find(|v| v.name == name)
    }
}

/// `path` as "~/…" when it is in the home folder.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The user's login shell (from the system's account record).
pub fn login_shell() -> PathBuf {
    // SAFETY: getpwuid returns a pointer into static storage (or null).
    let shell = unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_shell.is_null() {
            None
        } else {
            Some(std::ffi::CStr::from_ptr((*entry).pw_shell).to_string_lossy().into_owned())
        }
    };
    PathBuf::from(shell.or_else(|| std::env::var("SHELL").ok()).unwrap_or_else(|| "/bin/zsh".into()))
}

/// What macOS gives a new terminal window before the shell starts (the
/// login session's variables), from forkz's own.
fn login_environment(home: &Path, shell: &Path) -> Vec<(String, String)> {
    let mut base = vec![
        ("HOME".to_string(), home.display().to_string()),
        ("SHELL".to_string(), shell.display().to_string()),
        ("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string()),
        ("TERM".to_string(), "xterm-256color".to_string()),
    ];
    for name in ["USER", "LOGNAME", "TMPDIR", "SSH_AUTH_SOCK", "__CF_USER_TEXT_ENCODING", "LANG"] {
        if let Ok(value) = std::env::var(name) {
            base.push((name.to_string(), value));
        }
    }
    base
}

/// Starts the login shell as a new terminal window would, traced, and
/// reads where everything comes from.
pub fn snapshot() -> io::Result<Snapshot> {
    let home = dirs::home_dir().ok_or_else(|| io::Error::other("no home folder"))?;
    snapshot_with(&login_shell(), &home)
}

pub fn snapshot_with(shell: &Path, home: &Path) -> io::Result<Snapshot> {
    let name = shell.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // A prompt-like prefix for each traced line: its file and line.
    let ps4 = match name.as_str() {
        "zsh" => format!("{RECORD}%x{FIELD}%I{FIELD}"),
        "bash" => format!("{RECORD}${{BASH_SOURCE}}{FIELD}${{LINENO}}{FIELD}"),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("forkz can trace zsh and bash, not {name}."),
            ));
        }
    };
    let base = login_environment(home, shell);
    let mut command = std::process::Command::new(shell);
    command
        .args(["-l", "-i", "-x", "-c"])
        .arg(format!("printf '{DONE}'; env -0"))
        .env_clear()
        .envs(base.iter().cloned())
        .env("PS4", ps4)
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        bytes
    });
    let trace_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = err.read_to_end(&mut bytes);
        bytes
    });
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > STARTUP_WAIT {
            let _ = child.kill();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Your {name} startup files took longer than {} seconds.", STARTUP_WAIT.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let output = reader.join().unwrap_or_default();
    let trace = trace_reader.join().unwrap_or_default();
    let output = String::from_utf8_lossy(&output);
    let Some((_, env)) = output.split_once(DONE) else {
        return Err(io::Error::other(format!("{name} stopped before it finished starting.")));
    };
    let finals: Vec<(String, String)> = env
        .split('\0')
        .filter_map(|pair| pair.split_once('=').map(|(n, v)| (n.to_string(), v.to_string())))
        .filter(|(n, _)| !n.is_empty() && n != "PS4")
        .collect();
    Ok(analyze(&String::from_utf8_lossy(&trace), &finals, &base, shell, home, Path::new("/etc")))
}

/// One traced line: file, line, and command.
fn records(trace: &str) -> Vec<(PathBuf, usize, String)> {
    trace
        .split(RECORD)
        .filter_map(|record| {
            let mut fields = record.splitn(3, FIELD);
            let file = fields.next()?;
            let line = fields.next()?.trim().parse().ok()?;
            let command = fields.next()?.trim_end_matches('\n').to_string();
            (!file.is_empty()).then(|| (PathBuf::from(file), line, command))
        })
        .collect()
}

/// Builds the snapshot from the trace, the final variables, and the
/// login session's.
fn analyze(
    trace: &str,
    finals: &[(String, String)],
    base: &[(String, String)],
    shell: &Path,
    home: &Path,
    etc: &Path,
) -> Snapshot {
    let mut assigned: BTreeMap<String, Vec<Origin>> = BTreeMap::new();
    let base_path = base.iter().find(|(n, _)| n == "PATH").map(|(_, v)| v.clone()).unwrap_or_default();
    let mut current: Vec<String> = split_path(&base_path);
    let mut path_origin: BTreeMap<String, Option<Origin>> = current.iter().map(|f| (f.clone(), None)).collect();
    let mut path_steps = Vec::new();
    for (file, line, command) in records(trace) {
        let Some(assignments) = parse_assignments(&command) else { continue };
        for assignment in assignments {
            let origin = Origin { file: file.clone(), line, command: command.clone(), value: assignment.value.clone() };
            let (name, value) = match (assignment.name.as_str(), &assignment.value) {
                ("path", Some(v)) => ("PATH".to_string(), Some(v.clone())),
                (name, value) => (name.to_string(), value.clone()),
            };
            if name == "PATH"
                && let Some(value) = &value
            {
                let next = split_path(value);
                let added: Vec<String> = next.iter().filter(|f| !current.contains(f)).cloned().collect();
                for folder in &added {
                    path_origin.entry(folder.clone()).or_insert_with(|| Some(origin.clone()));
                }
                path_steps.push((origin.clone(), added));
                current = next;
            }
            assigned.entry(name).or_default().push(origin);
        }
    }
    let base_names: HashSet<&str> = base.iter().map(|(n, _)| n.as_str()).collect();
    let mut variables: Vec<Variable> = finals
        .iter()
        .map(|(name, value)| {
            let origins = assigned.get(name).cloned().unwrap_or_default();
            // The last assignment with a value; else the last export.
            let winner = origins.iter().rev().find(|o| o.value.is_some()).or(origins.last()).cloned();
            let source = match winner {
                Some(origin) => Source::File(origin),
                None if base_names.contains(name.as_str()) => Source::Login,
                None => Source::Shell,
            };
            Variable { name: name.clone(), value: value.clone(), origins, source }
        })
        .collect();
    variables.sort_by(|a, b| a.name.cmp(&b.name));
    let final_path = finals.iter().find(|(n, _)| n == "PATH").map(|(_, v)| v.clone()).unwrap_or(base_path);
    let mut seen = HashSet::new();
    let path = split_path(&final_path)
        .into_iter()
        .map(|folder| PathEntry {
            origin: path_origin.get(&folder).cloned().flatten().map(|o| from_path_helper(o, &folder, etc)),
            exists: Path::new(&folder).is_dir(),
            duplicate: !seen.insert(folder.clone()),
            folder,
        })
        .collect();
    Snapshot { shell: shell.to_path_buf(), home: home.to_path_buf(), variables, path, path_steps }
}

/// path_helper (run by /etc/zprofile) adds the folders listed in
/// /etc/paths and the files in /etc/paths.d: the file that lists a folder
/// says more than the line that ran path_helper.
fn from_path_helper(origin: Origin, folder: &str, etc: &Path) -> Origin {
    if !origin.file.starts_with(etc) || origin.file.parent().is_some_and(|p| p.ends_with("paths.d")) {
        return origin;
    }
    let mut lists = vec![etc.join("paths")];
    if let Ok(entries) = std::fs::read_dir(etc.join("paths.d")) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        lists.extend(files);
    }
    for list in lists {
        let Ok(text) = std::fs::read_to_string(&list) else { continue };
        if let Some(index) = text.lines().position(|l| l.trim() == folder) {
            return Origin {
                file: list,
                line: index + 1,
                command: format!("{folder}  (added by path_helper, from {})", origin.place(Path::new("/"))),
                value: None,
            };
        }
    }
    origin
}

fn split_path(value: &str) -> Vec<String> {
    value.split(':').filter(|f| !f.is_empty()).map(str::to_string).collect()
}

/// An assignment in a traced command.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Assignment {
    name: String,
    value: Option<String>,
}

pub fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The assignments a command makes, if it is only assignments (with or
/// without `export`, `typeset -x`, and the like). A command that runs a
/// program with variables for it alone (`FOO=1 make`) is not.
fn parse_assignments(command: &str) -> Option<Vec<Assignment>> {
    let words = words(command);
    let mut words = words.iter().peekable();
    let declaring = matches!(
        words.peek().map(|w| w.as_str()),
        Some("export" | "typeset" | "declare" | "local" | "readonly" | "integer" | "float")
    );
    if declaring {
        words.next();
        while words.peek().is_some_and(|w| w.starts_with('-') || w.starts_with('+')) {
            words.next();
        }
    }
    let mut found = Vec::new();
    while let Some(word) = words.next() {
        // A function's `export "$1=$2"` traces as `export 'NAME=value'`.
        let unquoted;
        let word = if declaring && (word.starts_with('\'') || word.starts_with('"')) {
            unquoted = unquote(word);
            match unquoted.split_once('=') {
                Some((name, value)) if is_name(name) => {
                    found.push(Assignment { name: name.to_string(), value: Some(value.to_string()) });
                    continue;
                }
                _ => &unquoted,
            }
        } else {
            word
        };
        match word.split_once('=') {
            Some((name, rest)) if is_name(name) => {
                if rest == "(" {
                    // An array: `path=( /a /b )`, joined as PATH is.
                    let mut items = Vec::new();
                    for item in words.by_ref() {
                        if item == ")" {
                            break;
                        }
                        items.push(unquote(item));
                    }
                    found.push(Assignment { name: name.to_string(), value: Some(items.join(":")) });
                } else {
                    found.push(Assignment { name: name.to_string(), value: Some(unquote(rest)) });
                }
            }
            None if declaring && is_name(word) => found.push(Assignment { name: word.to_string(), value: None }),
            _ => return None,
        }
    }
    (!found.is_empty()).then_some(found)
}

/// A command's words, split at unquoted spaces (quotes kept).
fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = command.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') if c == '\'' => {
                quote = None;
                word.push(c);
            }
            Some('"') if c == '\\' => {
                word.push(c);
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            Some('"') if c == '"' => {
                quote = None;
                word.push(c);
            }
            Some(_) => word.push(c),
            None if c == '\\' => {
                word.push(c);
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.push(c);
            }
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// A word without its shell quoting: 'single', "double", $'escapes', and
/// backslashes.
fn unquote(word: &str) -> String {
    let mut out = String::new();
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    out.push(c);
                }
            }
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(n @ ('"' | '\\' | '$' | '`')) => out.push(n),
                            Some(n) => {
                                out.push('\\');
                                out.push(n);
                            }
                            None => {}
                        },
                        c => out.push(c),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                while let Some(c) = chars.next() {
                    match c {
                        '\'' => break,
                        '\\' => match chars.next() {
                            Some('n') => out.push('\n'),
                            Some('t') => out.push('\t'),
                            Some('e') => out.push('\u{1b}'),
                            Some(n) => out.push(n),
                            None => {}
                        },
                        c => out.push(c),
                    }
                }
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// A change to a startup file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Line `line` (1-based) reads `old`, and becomes `new`.
    Replace { file: PathBuf, line: usize, old: String, new: String },
    /// `text` is added at the end.
    Append { file: PathBuf, text: String },
}

impl Change {
    pub fn file(&self) -> &Path {
        match self {
            Change::Replace { file, .. } | Change::Append { file, .. } => file,
        }
    }

    /// What it does, for the review before saving.
    pub fn describe(&self, home: &Path) -> String {
        match self {
            Change::Replace { file, line, old, new } => {
                format!("{} line {line}:\n  - {old}\n  + {new}", tilde(file, home))
            }
            Change::Append { file, text } => format!("{}, at the end:\n  + {text}", tilde(file, home)),
        }
    }
}

/// A value quoted for the shell: in double quotes when it uses variables
/// ($HOME, $PATH), so they still expand; else in single quotes.
pub fn quote(value: &str) -> String {
    if value.contains('$') {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`");
        format!("\"{escaped}\"")
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// The text of a line that sets `name` and nothing else, in one of the
/// user's own files that can be written: such a line can be changed in
/// place.
pub fn plain_line(origin: &Origin, name: &str, home: &Path) -> Option<String> {
    if !origin.file.starts_with(home) {
        return None;
    }
    let metadata = std::fs::metadata(&origin.file).ok()?;
    if metadata.permissions().readonly() {
        return None;
    }
    let text = std::fs::read_to_string(&origin.file).ok()?;
    let line = text.lines().nth(origin.line.checked_sub(1)?)?.to_string();
    let body = line.trim_start();
    let exported = body.starts_with("export ");
    let body = body.strip_prefix("export ").map_or(body, str::trim_start);
    // `export NAME` alone (it exports the value set before).
    if exported && body.trim_end() == name {
        return Some(line);
    }
    let target = if name == "PATH" && body.starts_with("path=") { "path" } else { name };
    let rest = body.strip_prefix(target)?.strip_prefix('=')?;
    // One statement: no ;, &&, ||, or | outside quotes.
    let mut quote: Option<char> = None;
    let mut previous = ' ';
    for c in rest.chars() {
        match (quote, c) {
            (Some(q), c) if c == q && previous != '\\' => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, ';' | '&' | '|') => return None,
            _ => {}
        }
        previous = c;
    }
    (quote.is_none()).then_some(line)
}

/// `line` with the value of `name` replaced (its indent and `export` kept).
fn with_value(line: &str, name: &str, value: &str) -> String {
    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let export = if line.trim_start().starts_with("export ") { "export " } else { "" };
    format!("{indent}{export}{name}={}", quote(value))
}

/// A line turned into a comment (nothing is deleted).
fn commented(line: &str) -> String {
    format!("# {}  # turned off by forkz", line.trim_end())
}

/// The file new settings go to: ~/.zshrc (or ~/.bashrc for bash).
pub fn default_file(snapshot: &Snapshot) -> PathBuf {
    let name = if snapshot.shell_name() == "bash" { ".bashrc" } else { ".zshrc" };
    snapshot.home.join(name)
}

/// Changes that give `name` the value `value`: on the line that sets it
/// now when it can be changed there, else set again at the end of
/// `file` (where it comes last, and wins).
pub fn set_value(snapshot: &Snapshot, name: &str, value: &str, file: &Path) -> Vec<Change> {
    if let Some(Variable { source: Source::File(origin), .. }) = snapshot.get(name)
        && let Some(old) = plain_line(origin, name, &snapshot.home)
    {
        let new = with_value(&old, name, value);
        if new == old {
            return Vec::new();
        }
        return vec![Change::Replace { file: origin.file.clone(), line: origin.line, old, new }];
    }
    vec![Change::Append { file: file.to_path_buf(), text: format!("export {name}={}", quote(value)) }]
}

/// Changes that remove `name` from new terminals: the user's lines that
/// set it become comments; if anything else would still set it (the login
/// session, a tool's script, /etc), `unset` at the end of `file` too.
pub fn remove(snapshot: &Snapshot, name: &str, file: &Path) -> Vec<Change> {
    let Some(variable) = snapshot.get(name) else { return Vec::new() };
    let mut changes = Vec::new();
    let mut set_elsewhere = matches!(variable.source, Source::Login | Source::Shell);
    let mut done = HashSet::new();
    for origin in &variable.origins {
        match plain_line(origin, name, &snapshot.home) {
            Some(old) if done.insert((origin.file.clone(), origin.line)) => changes.push(Change::Replace {
                file: origin.file.clone(),
                line: origin.line,
                new: commented(&old),
                old,
            }),
            Some(_) => {}
            None if origin.value.is_some() => set_elsewhere = true,
            None => {}
        }
    }
    if set_elsewhere {
        changes.push(Change::Append { file: file.to_path_buf(), text: format!("unset {name}") });
    }
    changes
}

/// Something the cleanup check found, and its fix (none: advice only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub title: String,
    pub detail: String,
    pub fix: Vec<Change>,
}

/// Names that usually hold secrets.
pub fn looks_secret(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "API_KEY", "APIKEY", "PRIVATE_KEY", "ACCESS_KEY"]
        .iter()
        .any(|word| upper.contains(word))
}

/// What could be cleaned up: PATH folders that do not exist or are listed
/// twice, assignments that a later one overwrites, empty variables, and
/// secrets kept in plain text.
pub fn check(snapshot: &Snapshot) -> Vec<Finding> {
    let home = &snapshot.home;
    let mut findings = Vec::new();
    // PATH folders that do not exist.
    // (Only the user's: folders macOS and installers list in /etc are theirs.)
    let users = |e: &&PathEntry| e.origin.as_ref().is_some_and(|o| o.file.starts_with(home));
    for entry in snapshot.path.iter().filter(|e| !e.exists && !e.duplicate).filter(users) {
        let mut fix = Vec::new();
        let mut detail = match &entry.origin {
            Some(origin) => format!("Added by {}.", origin.place(home)),
            None => "In the login session's PATH.".to_string(),
        };
        if let Some(origin) = &entry.origin {
            // The line can go if it added this folder and nothing else.
            let only_this = snapshot
                .path_steps
                .iter()
                .any(|(o, added)| o == origin && added.len() == 1 && added[0] == entry.folder);
            match plain_line(origin, "PATH", home) {
                Some(old) if only_this => fix.push(Change::Replace {
                    file: origin.file.clone(),
                    line: origin.line,
                    new: commented(&old),
                    old,
                }),
                _ => detail.push_str(" That line does more, so change it by hand."),
            }
        }
        findings.push(Finding {
            title: format!("PATH lists a folder that does not exist: {}", tilde(Path::new(&entry.folder), home)),
            detail,
            fix,
        });
    }
    // Folders in PATH twice.
    let duplicates: Vec<&PathEntry> = snapshot.path.iter().filter(|e| e.duplicate).collect();
    if !duplicates.is_empty() {
        let names: Vec<&str> = duplicates.iter().map(|e| e.folder.as_str()).collect();
        let zsh = snapshot.shell_name() == "zsh";
        let file = default_file(snapshot);
        let has_unique = std::fs::read_to_string(&file).is_ok_and(|t| t.contains("typeset -U path"));
        let fix = if zsh && !has_unique {
            vec![Change::Append {
                file,
                text: "typeset -U path PATH  # keep PATH free of duplicates (added by forkz)".into(),
            }]
        } else {
            Vec::new()
        };
        findings.push(Finding {
            title: format!(
                "PATH lists {} folder{} more than once",
                names.len(),
                if names.len() == 1 { "" } else { "s" }
            ),
            detail: format!(
                "{}. Only the first of each is used. {}",
                names.join(", "),
                if zsh {
                    "zsh can drop the later ones by itself (typeset -U), keeping the order."
                } else {
                    "Remove them where PATH is set."
                }
            ),
            fix,
        });
    }
    // Assignments a later one overwrites (without using the old value).
    for variable in &snapshot.variables {
        let with_values: Vec<&Origin> = variable.origins.iter().filter(|o| o.value.is_some()).collect();
        if with_values.len() < 2 || variable.name == "PATH" {
            continue;
        }
        let uses_old = |o: &Origin| {
            o.command.contains(&format!("${}", variable.name)) || o.command.contains(&format!("${{{}", variable.name))
        };
        for (i, earlier) in with_values.iter().enumerate() {
            let Some(later) = with_values[i + 1..].iter().find(|l| !uses_old(l)) else { continue };
            if !earlier.file.starts_with(home) {
                continue;
            }
            let fix = plain_line(earlier, &variable.name, home)
                .map(|old| {
                    vec![Change::Replace { file: earlier.file.clone(), line: earlier.line, new: commented(&old), old }]
                })
                .unwrap_or_default();
            findings.push(Finding {
                title: format!("{} is set at {} but set again later", variable.name, earlier.place(home)),
                detail: format!("{} sets it afterwards, so the first line has no effect.", later.place(home)),
                fix,
            });
        }
    }
    for variable in &snapshot.variables {
        let Source::File(origin) = &variable.source else { continue };
        if !origin.file.starts_with(home) {
            continue;
        }
        // Empty variables (set on a plain line: tools set empty ones on purpose).
        if variable.value.is_empty()
            && let Some(old) = plain_line(origin, &variable.name, home)
        {
            // Every line of the user's that sets or exports it goes.
            let mut fix = remove(snapshot, &variable.name, &default_file(snapshot));
            if fix.is_empty() {
                fix = vec![Change::Replace { file: origin.file.clone(), line: origin.line, new: commented(&old), old }];
            }
            findings.push(Finding {
                title: format!("{} is empty", variable.name),
                detail: format!("Set to nothing at {}. Programs may treat it as set.", origin.place(home)),
                fix,
            });
        }
        // Secrets in plain text.
        if looks_secret(&variable.name) && !variable.value.is_empty() {
            findings.push(Finding {
                title: format!("{} looks like a secret, kept in plain text", variable.name),
                detail: format!(
                    "It is written in {}, which any app you run can read. A password manager or the Keychain is safer.",
                    tilde(&origin.file, home)
                ),
                fix: Vec::new(),
            });
        }
    }
    findings
}

/// Where backups of startup files go.
pub fn backup_folder() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("forkz").join("env-backups"))
}

/// Makes the changes: each file is backed up first, and a line changes
/// only if it still reads as it did (else nothing in that file changes).
/// Returns the backups made.
pub fn apply(changes: &[Change]) -> io::Result<Vec<PathBuf>> {
    let folder = backup_folder().ok_or_else(|| io::Error::other("no folder for backups"))?;
    apply_with_backups_in(changes, &folder)
}

fn apply_with_backups_in(changes: &[Change], folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut by_file: BTreeMap<PathBuf, Vec<&Change>> = BTreeMap::new();
    for change in changes {
        by_file.entry(change.file().to_path_buf()).or_default().push(change);
    }
    std::fs::create_dir_all(folder)?;
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut backups = Vec::new();
    for (file, changes) in by_file {
        let original = match std::fs::read_to_string(&file) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut lines: Vec<String> = original.as_deref().unwrap_or("").lines().map(str::to_string).collect();
        let mut appended = Vec::new();
        for change in changes {
            match change {
                Change::Replace { line, old, new, .. } => {
                    let slot = lines.get_mut(line.saturating_sub(1)).filter(|l| l.as_str() == old);
                    let Some(slot) = slot else {
                        return Err(io::Error::other(format!(
                            "{} changed since it was read (line {line}); nothing was changed in it.",
                            file.display()
                        )));
                    };
                    *slot = new.clone();
                }
                Change::Append { text, .. } => appended.push(text.clone()),
            }
        }
        lines.extend(appended);
        let mut text = lines.join("\n");
        text.push('\n');
        if let Some(original) = &original {
            // Named so it shows in Finder (".zshrc" as "zshrc"), never over another.
            let name =
                file.file_name().map_or("file".into(), |n| n.to_string_lossy().trim_start_matches('.').to_string());
            let mut backup = folder.join(format!("{name}.{stamp}"));
            let mut n = 2;
            while backup.exists() {
                backup = folder.join(format!("{name}.{stamp}-{n}"));
                n += 1;
            }
            std::fs::write(&backup, original)?;
            backups.push(backup);
        }
        // Written whole, then renamed into place, keeping its permissions.
        let temporary = file.with_extension("forkz-new");
        std::fs::write(&temporary, &text)?;
        if let Ok(metadata) = std::fs::metadata(&file) {
            let _ = std::fs::set_permissions(&temporary, metadata.permissions());
        }
        std::fs::rename(&temporary, &file)?;
    }
    Ok(backups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_assignments() {
        let a = |c: &str| parse_assignments(c).map(|v| v.into_iter().map(|a| (a.name, a.value)).collect::<Vec<_>>());
        assert_eq!(a("export EDITOR=vim"), Some(vec![("EDITOR".into(), Some("vim".into()))]));
        assert_eq!(a("export TOKEN='abc 123'"), Some(vec![("TOKEN".into(), Some("abc 123".into()))]));
        assert_eq!(a("EMPTY_ONE=''"), Some(vec![("EMPTY_ONE".into(), Some(String::new()))]));
        assert_eq!(a("export EMPTY_ONE"), Some(vec![("EMPTY_ONE".into(), None)]));
        assert_eq!(
            a("typeset -gx A=1 B=2"),
            Some(vec![("A".into(), Some("1".into())), ("B".into(), Some("2".into()))])
        );
        assert_eq!(
            a("path=( /usr/local/bin /usr/bin )"),
            Some(vec![("path".into(), Some("/usr/local/bin:/usr/bin".into()))])
        );
        assert_eq!(a("X=$'a\\tb'"), Some(vec![("X".into(), Some("a\tb".into()))]));
        assert_eq!(a(r#"Q="say \"hi\"""#), Some(vec![("Q".into(), Some("say \"hi\"".into()))]));
        assert_eq!(a("export 'PAGER=less'"), Some(vec![("PAGER".into(), Some("less".into()))]));
        assert_eq!(a("FOO=1 make all"), None, "a variable for one command");
        assert_eq!(a("echo hi"), None);
        assert_eq!(a("[ -x /usr/libexec/path_helper ']'"), None);
    }

    #[test]
    fn reads_a_trace() {
        let home = Path::new("/Users/me");
        let rec = |file: &str, line: usize, cmd: &str| format!("{RECORD}{file}{FIELD}{line}{FIELD}{cmd}\n");
        let trace = [
            rec("/Users/me/.zshenv", 1, "export EDITOR=vim"),
            rec("/etc/zprofile", 12, "PATH=/usr/local/bin:/usr/bin:/bin"),
            rec("/Users/me/.zprofile", 1, "export PATH=/opt/missing/bin:/usr/local/bin:/usr/bin:/bin"),
            rec("/Users/me/.zshrc", 2, "export EDITOR=nano"),
            rec(
                "/Users/me/tools/init.sh",
                2,
                "export PATH=/Users/me/tools/bin:/opt/missing/bin:/usr/local/bin:/usr/bin:/bin",
            ),
            rec(
                "/Users/me/.zshrc",
                5,
                "path=( /usr/bin /Users/me/tools/bin /opt/missing/bin /usr/local/bin /usr/bin /bin )",
            ),
        ]
        .concat();
        let base =
            vec![("PATH".to_string(), "/usr/bin:/bin".to_string()), ("HOME".to_string(), "/Users/me".to_string())];
        let finals = vec![
            ("EDITOR".to_string(), "nano".to_string()),
            ("HOME".to_string(), "/Users/me".to_string()),
            ("SHLVL".to_string(), "1".to_string()),
            (
                "PATH".to_string(),
                "/usr/bin:/Users/me/tools/bin:/opt/missing/bin:/usr/local/bin:/usr/bin:/bin".to_string(),
            ),
        ];
        let etc = tempfile::tempdir().unwrap();
        std::fs::create_dir(etc.path().join("paths.d")).unwrap();
        std::fs::write(etc.path().join("paths"), "/usr/bin\n/bin\n").unwrap();
        std::fs::write(etc.path().join("paths.d/local"), "/usr/local/bin\n").unwrap();
        let trace = trace.replace("/etc/zprofile", &etc.path().join("zprofile").display().to_string());
        let s = analyze(&trace, &finals, &base, Path::new("/bin/zsh"), home, etc.path());
        let editor = s.get("EDITOR").unwrap();
        assert_eq!(editor.set_by(home, "zsh"), "~/.zshrc:2", "the last assignment wins");
        assert_eq!(editor.origins.len(), 2);
        assert_eq!(s.get("HOME").unwrap().source, Source::Login);
        assert_eq!(s.get("SHLVL").unwrap().source, Source::Shell);
        let origin_of = |f: &str| s.path.iter().find(|e| e.folder == f).unwrap().origin.as_ref().map(|o| o.place(home));
        let listed = s.path.iter().find(|e| e.folder == "/usr/local/bin").unwrap().origin.clone().unwrap();
        assert_eq!((listed.file, listed.line), (etc.path().join("paths.d/local"), 1), "the file path_helper read");
        assert_eq!(origin_of("/opt/missing/bin"), Some("~/.zprofile:1".into()));
        assert_eq!(origin_of("/Users/me/tools/bin"), Some("~/tools/init.sh:2".into()));
        assert_eq!(origin_of("/usr/bin"), None, "the login session's");
        assert_eq!(s.path.iter().filter(|e| e.duplicate).map(|e| e.folder.as_str()).collect::<Vec<_>>(), ["/usr/bin"]);
    }

    #[test]
    fn quotes_values() {
        assert_eq!(quote("plain"), "'plain'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote("$HOME/bin:$PATH"), "\"$HOME/bin:$PATH\"");
        assert_eq!(quote("a\"$b`c"), "\"a\\\"$b\\`c\"");
    }

    /// A real shell, on a home folder made for the test.
    #[test]
    fn traces_a_real_shell_and_changes_files() {
        let Ok(zsh) = std::fs::canonicalize("/bin/zsh") else { return };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join("tools")).unwrap();
        std::fs::write(home.join(".zshenv"), "export EDITOR=vim\n").unwrap();
        std::fs::write(home.join(".zprofile"), "export PATH=\"/opt/forkz-missing/bin:$PATH\"\n").unwrap();
        std::fs::write(
            home.join(".zshrc"),
            "# test\nexport EDITOR=nano\nexport API_TOKEN='abc 123'\nsource ~/tools/init.sh\nEMPTY_ONE=\nexport EMPTY_ONE\nexport GREETING=hello; echo >/dev/null\n",
        )
        .unwrap();
        std::fs::write(home.join("tools/init.sh"), "export TOOL_HOME=\"$HOME/tools\"\n").unwrap();
        let s = snapshot_with(&zsh, &home).unwrap();
        let v = |n: &str| s.get(n).unwrap_or_else(|| panic!("{n} missing"));
        assert_eq!(v("EDITOR").value, "nano");
        assert_eq!(v("EDITOR").set_by(&home, "zsh"), "~/.zshrc:2");
        assert_eq!(v("TOOL_HOME").set_by(&home, "zsh"), "~/tools/init.sh:1");
        assert_eq!(v("API_TOKEN").value, "abc 123");
        assert!(v("HOME").source == Source::Login && v("SHLVL").source == Source::Shell);
        let missing = s.path.iter().find(|e| e.folder == "/opt/forkz-missing/bin").unwrap();
        assert!(!missing.exists);
        assert_eq!(missing.origin.as_ref().unwrap().place(&home), "~/.zprofile:1");
        // The cleanup check.
        let findings = check(&s);
        let titles: Vec<&str> = findings.iter().map(|f| f.title.as_str()).collect();
        assert!(titles.iter().any(|t| t.contains("/opt/forkz-missing/bin")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("EDITOR is set at ~/.zshenv:1")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("EMPTY_ONE is empty")), "{titles:?}");
        assert!(titles.iter().any(|t| t.starts_with("API_TOKEN looks like a secret")), "{titles:?}");
        // Edits: in place on a plain line; at the end otherwise.
        let rc = home.join(".zshrc");
        let change = set_value(&s, "EDITOR", "code -w", &rc);
        assert!(
            matches!(&change[..], [Change::Replace { line: 2, new, .. }] if new == "export EDITOR='code -w'"),
            "{change:?}"
        );
        let greeting = set_value(&s, "GREETING", "hi", &rc);
        assert!(matches!(&greeting[..], [Change::Append { .. }]), "a line that does more is not changed: {greeting:?}");
        let fixes: Vec<Change> = findings.iter().flat_map(|f| f.fix.clone()).collect();
        let mut all = change.clone();
        all.extend(fixes);
        all.extend(set_value(&s, "NEW_ONE", "$HOME/x", &rc));
        let saved = home.join("backups");
        let apply = |changes: &[Change]| apply_with_backups_in(changes, &saved);
        let backups = apply(&all).unwrap();
        assert!(backups.iter().any(|b| b.file_name().unwrap().to_string_lossy().starts_with("zshrc.")));
        let after = snapshot_with(&zsh, &home).unwrap();
        assert_eq!(after.get("EDITOR").unwrap().value, "code -w");
        assert_eq!(after.get("NEW_ONE").unwrap().value, format!("{}/x", home.display()));
        assert!(after.path.iter().all(|e| e.folder != "/opt/forkz-missing/bin"), "the missing folder's line is off");
        assert!(after.get("EMPTY_ONE").is_none(), "both lines are off: {:?}", after.get("EMPTY_ONE"));
        // A line changed since it was read: nothing is changed.
        let stale =
            vec![Change::Replace { file: rc.clone(), line: 2, old: "export EDITOR=nano".into(), new: "x".into() }];
        assert!(apply(&stale).is_err());
        // Removing: the user's lines become comments.
        let removal = remove(&after, "NEW_ONE", &rc);
        apply(&removal).unwrap();
        let gone = snapshot_with(&zsh, &home).unwrap();
        assert!(gone.get("NEW_ONE").is_none(), "{:?}", gone.get("NEW_ONE"));
    }
}
