//! Multi-rename: rules applied in order to each name, a preview with the
//! problems found (empty or invalid names, two items getting the same name,
//! a name already taken in the folder), and renaming that copes with names
//! swapping places ("a" to "b" while "b" goes to "a").

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

use crate::vfs::FsRef;

/// Where text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    Start,
    #[default]
    End,
    /// After this many characters.
    Index(usize),
    /// Instead of the name.
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Match {
    /// Text, ignoring case.
    #[default]
    Text,
    TextMatchCase,
    /// A regular expression; "$1" in the replacement is the first group.
    Regex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Case {
    #[default]
    Lower,
    Upper,
    Title,
    Sentence,
}

/// Which part of a name a rule changes. Folders have no extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    #[default]
    Name,
    Extension,
    Whole,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "kebab-case")]
pub enum Rule {
    Replace {
        find: String,
        #[serde(default)]
        with: String,
        #[serde(default)]
        matching: Match,
    },
    Insert {
        text: String,
        #[serde(default)]
        at: Place,
    },
    Remove {
        #[serde(default)]
        from: usize,
        count: usize,
        #[serde(default)]
        from_end: bool,
    },
    Case {
        to: Case,
    },
    Counter {
        #[serde(default = "one")]
        start: i64,
        #[serde(default = "one")]
        step: i64,
        #[serde(default)]
        digits: usize,
        #[serde(default)]
        separator: String,
        #[serde(default)]
        at: Place,
    },
    Date {
        #[serde(default = "date_format")]
        format: String,
        /// Which date (the modification date if not set).
        #[serde(default)]
        source: DateSource,
        #[serde(default)]
        separator: String,
        #[serde(default)]
        at: Place,
    },
    /// Movies and TV episodes, as FileBot names them: a pattern such as
    /// "{n} - {s00e00} - {t}" filled in from the file name, or from what
    /// a database has (looked up beforehand, in the item). Subtitles
    /// next to a video follow it.
    Media {
        #[serde(default = "media_format")]
        format: String,
        #[serde(default)]
        database: crate::media::online::Database,
    },
    /// A script (Rhai) that returns the new text: it has `name` (the text),
    /// `ext`, `index` (from 0), `number` (from 1), and `count`.
    Script {
        code: String,
    },
    /// New names from a list, in order (items past its end keep theirs).
    List {
        #[serde(default)]
        names: Vec<String>,
    },
}

/// The most steps a script may take for each name (a loop cannot hang).
const SCRIPT_STEPS: u64 = 200_000;

fn script_engine() -> rhai::Engine {
    let mut engine = rhai::Engine::new();
    engine.set_max_operations(SCRIPT_STEPS);
    engine.set_max_string_size(4096);
    engine.set_max_array_size(10_000);
    engine.set_max_call_levels(32);
    engine
}

fn media_format() -> String {
    "{n} ({y}) - {s00e00}".into()
}

/// Which date a Date rule adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DateSource {
    #[default]
    Modified,
    Created,
    /// Today (when renaming).
    Now,
    /// When a photo or video was taken (else when the item was made).
    Taken,
}

fn one() -> i64 {
    1
}

fn date_format() -> String {
    "YYYY-MM-DD".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(flatten)]
    pub rule: Rule,
    #[serde(default)]
    pub scope: Scope,
    /// Only for items matching these patterns ("*.jpg; *.png"); empty:
    /// every item.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub only: String,
}

/// Saved rules, in settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// An item to rename.
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub modified: Option<SystemTime>,
    /// When it was made (on the Mac); the modification date if unknown.
    pub created: Option<SystemTime>,
    /// When a photo or video was taken (on the Mac), if known.
    pub taken: Option<SystemTime>,
    pub folder: bool,
    /// What a database has for it (Media rules), once looked up: its
    /// fields, or why it was not found.
    pub media: Option<std::sync::Arc<Result<crate::media::format::Fields, String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Empty,
    /// "/" or ":" in the name, or "." or "..".
    Invalid,
    /// Another item in the batch gets this name too.
    Duplicate,
    /// Something else in the folder has this name.
    Taken,
}

impl Problem {
    pub fn describe(&self) -> &'static str {
        match self {
            Problem::Empty => "The new name is empty.",
            Problem::Invalid => {
                "Names cannot contain \u{201c}:\u{201d}, and folders in them (\u{201c}/\u{201d}) cannot be empty, \u{201c}.\u{201d}, or \u{201c}..\u{201d}."
            }
            Problem::Duplicate => "Another item gets the same name.",
            Problem::Taken => "An item with this name is already in the folder.",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub old: String,
    pub new: String,
    pub problem: Option<Problem>,
}

impl Planned {
    pub fn changes(&self) -> bool {
        self.old != self.new
    }
}

/// (name, extension without the dot). Folders, ".hidden", and names
/// without a dot have no extension.
fn split_name(name: &str, folder: bool) -> (String, String) {
    if folder {
        return (name.to_string(), String::new());
    }
    // In "Show/Season 1/Episode.mkv", only the last part has the extension.
    let start = name.rfind('/').map_or(0, |slash| slash + 1);
    match name[start..].rfind('.').map(|dot| start + dot) {
        Some(dot) if dot > start && dot + 1 < name.len() => (name[..dot].to_string(), name[dot + 1..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// A new name is valid: no ":", and when it has folders ("Show/Season
/// 1/Episode.mkv"), none of them empty, "." or "..".
fn valid_name(name: &str) -> bool {
    !name.contains(':') && name.split('/').all(|part| !part.trim().is_empty() && part != "." && part != "..")
}

fn join_name(stem: &str, extension: &str) -> String {
    if extension.is_empty() { stem.to_string() } else { format!("{stem}.{extension}") }
}

fn place(text: &str, insert: &str, at: Place) -> String {
    match at {
        Place::Start => format!("{insert}{text}"),
        Place::End => format!("{text}{insert}"),
        Place::Replace => insert.to_string(),
        Place::Index(index) => {
            let split = text.char_indices().nth(index).map_or(text.len(), |(i, _)| i);
            format!("{}{insert}{}", &text[..split], &text[split..])
        }
    }
}

/// Text with a separator on the side facing the name.
fn with_separator(value: &str, separator: &str, at: Place) -> String {
    match at {
        Place::Start => format!("{value}{separator}"),
        Place::End => format!("{separator}{value}"),
        Place::Index(_) | Place::Replace => value.to_string(),
    }
}

fn change_case(text: &str, case: Case) -> String {
    match case {
        Case::Lower => text.to_lowercase(),
        Case::Upper => text.to_uppercase(),
        Case::Title => {
            let mut out = String::with_capacity(text.len());
            let mut start = true;
            for c in text.chars() {
                if start && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    start = false;
                } else {
                    out.extend(c.to_lowercase());
                    if !c.is_alphanumeric() && c != '\'' && c != '\u{2019}' {
                        start = true;
                    } else if c.is_alphanumeric() {
                        start = false;
                    }
                }
            }
            out
        }
        Case::Sentence => {
            let lower = text.to_lowercase();
            let mut out = String::with_capacity(lower.len());
            let mut done = false;
            for c in lower.chars() {
                if !done && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    done = true;
                } else {
                    out.push(c);
                }
            }
            out
        }
    }
}

/// The local date and time of `time` as (year, month, day, hour, minute, second).
fn local_parts(time: SystemTime) -> (i32, u32, u32, u32, u32, u32) {
    let seconds = time.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    // SAFETY: localtime_r only writes the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
}

/// "YYYY-MM-DD hh.mm.ss" style formats: YYYY, YY, MM, DD, hh, mm, ss.
pub fn format_date(format: &str, time: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = local_parts(time);
    let tokens: [(&str, String); 7] = [
        ("YYYY", format!("{year:04}")),
        ("YY", format!("{:02}", year % 100)),
        ("MM", format!("{month:02}")),
        ("DD", format!("{day:02}")),
        ("hh", format!("{hour:02}")),
        ("mm", format!("{minute:02}")),
        ("ss", format!("{second:02}")),
    ];
    let mut out = String::new();
    let mut rest = format;
    'outer: while !rest.is_empty() {
        for (token, value) in &tokens {
            if let Some(after) = rest.strip_prefix(token) {
                out.push_str(value);
                rest = after;
                continue 'outer;
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A rule ready to apply (with its pattern compiled).
enum Ready<'a> {
    Pattern(regex::Regex, &'a str),
    /// A compiled script, and the first error it gave.
    Script(Box<rhai::Engine>, rhai::AST, std::cell::RefCell<Option<String>>),
    Other(&'a Rule),
}

fn prepare(steps: &[Step]) -> Result<Vec<(Ready<'_>, Scope)>, String> {
    steps
        .iter()
        .map(|step| {
            let ready = match &step.rule {
                Rule::Replace { find, .. } if find.is_empty() => Ready::Other(&step.rule),
                Rule::Replace { find, with, matching } => {
                    let pattern = if *matching == Match::Regex { find.clone() } else { regex::escape(find) };
                    let regex = RegexBuilder::new(&pattern)
                        .case_insensitive(*matching == Match::Text)
                        .build()
                        .map_err(|e| format!("The pattern \u{201c}{find}\u{201d} is not valid: {e}"))?;
                    // Literal text: "$" in the replacement is just a dollar.
                    let with: &str = with;
                    Ready::Pattern(regex, with)
                }
                Rule::Media { format, .. } => {
                    // A pattern that cannot work is a bad rule.
                    crate::media::format::render(format, &Default::default())?;
                    Ready::Other(&step.rule)
                }
                Rule::Script { code } if code.trim().is_empty() => Ready::Other(&step.rule),
                Rule::Script { code } => {
                    let engine = script_engine();
                    let ast = engine.compile(code).map_err(|e| format!("The script has a mistake: {e}"))?;
                    Ready::Script(Box::new(engine), ast, std::cell::RefCell::new(None))
                }
                other => Ready::Other(other),
            };
            Ok((ready, step.scope))
        })
        .collect()
}

fn apply_one(ready: &Ready, text: &str, index: usize, item: &Item, literal: bool, count: usize) -> String {
    match ready {
        Ready::Script(engine, ast, error) => {
            let mut scope = rhai::Scope::new();
            let extension = split_name(&item.name, item.folder).1;
            scope.push("name", text.to_string());
            scope.push("ext", extension);
            scope.push("index", index as i64);
            scope.push("number", index as i64 + 1);
            scope.push("count", count as i64);
            scope.push("folder", item.folder);
            match engine.eval_ast_with_scope::<rhai::Dynamic>(&mut scope, ast) {
                Ok(value) if value.is_string() || value.is_char() => value.to_string(),
                Ok(value) if value.is_unit() => text.to_string(),
                Ok(value) => value.to_string(),
                Err(e) => {
                    error
                        .borrow_mut()
                        .get_or_insert_with(|| format!("The script stopped at \u{201c}{}\u{201d}: {e}", item.name));
                    text.to_string()
                }
            }
        }
        Ready::Pattern(regex, with) => {
            if literal {
                regex.replace_all(text, regex::NoExpand(with)).into_owned()
            } else {
                regex.replace_all(text, *with).into_owned()
            }
        }
        Ready::Other(rule) => match rule {
            Rule::Replace { .. } => text.to_string(),
            Rule::Insert { text: insert, at } => place(text, insert, *at),
            Rule::Remove { from, count, from_end } => {
                let chars: Vec<char> = text.chars().collect();
                let (start, end) = if *from_end {
                    let end = chars.len().saturating_sub(*from);
                    (end.saturating_sub(*count), end)
                } else {
                    let start = (*from).min(chars.len());
                    (start, start.saturating_add(*count).min(chars.len()))
                };
                chars[..start].iter().chain(&chars[end..]).collect()
            }
            Rule::Case { to } => change_case(text, *to),
            Rule::Counter { start, step, digits, separator, at } => {
                let value = start.saturating_add(step.saturating_mul(index as i64));
                let number = if value < 0 {
                    format!("-{:0width$}", value.unsigned_abs(), width = *digits)
                } else {
                    format!("{value:0width$}", width = *digits)
                };
                place(text, &with_separator(&number, separator, *at), *at)
            }
            Rule::Date { format, source, separator, at } => {
                let when = match source {
                    DateSource::Modified => item.modified,
                    DateSource::Created => item.created.or(item.modified),
                    DateSource::Taken => item.taken.or(item.created).or(item.modified),
                    DateSource::Now => None,
                };
                let date = format_date(format, when.unwrap_or_else(SystemTime::now));
                place(text, &with_separator(&date, separator, *at), *at)
            }
            Rule::Media { format, database } => media_name(text, item, format, *database),
            Rule::Script { .. } => text.to_string(),
            Rule::List { names } => match names.get(index) {
                Some(name) if !name.trim().is_empty() => name.trim().to_string(),
                _ => text.to_string(),
            },
        },
    }
}

/// A Media rule's new name for `text` (unchanged for files it does not
/// name, and while a lookup is missing or found nothing). The item's
/// looked-up fields (what the file says, and a database) go over what
/// the name says.
fn media_name(text: &str, item: &Item, format: &str, database: crate::media::online::Database) -> String {
    use crate::media::{format as pattern, online::Database, parse};
    let extension = split_name(&item.name, item.folder).1;
    if item.folder || !database.names(&extension) {
        return text.to_string();
    }
    let mut fields = match database {
        Database::Music | Database::Photos => pattern::Fields::new(),
        _ => pattern::from_release(&parse::parse(text)),
    };
    match item.media.as_deref() {
        Some(Ok(found)) => fields.extend(found.clone()),
        // Found nothing (or a CRC that does not match): left as it is.
        Some(Err(_)) => return text.to_string(),
        // Not looked up yet: online sources wait; the rest go by the name.
        None if database.is_online() || matches!(database, Database::Music | Database::Photos) => {
            return text.to_string();
        }
        None => {}
    }
    let Ok(mut name) = pattern::render(format, &fields) else { return text.to_string() };
    if name.is_empty() {
        return text.to_string();
    }
    // A subtitle on its own keeps its language ("Movie (2019).en").
    if parse::is_subtitle(&extension) {
        let (_, language, kind) = parse::split_language(text);
        for part in [language, kind].into_iter().flatten() {
            name.push('.');
            name.push_str(part);
        }
    }
    name
}

/// Files that belong to another ("Movie.en.srt", "Movie.nfo",
/// "Movie-poster.jpg", "IMG_1.xmp", or "IMG_1.JPG" with "IMG_1.CR2"),
/// as the part after the other's name: ".en.srt", "-poster.jpg".
fn companion_suffix<'a>(name: &'a str, stem: &str) -> Option<&'a str> {
    let lower = name.to_lowercase();
    let stem_lower = stem.to_lowercase();
    if !lower.starts_with(&stem_lower) || name.len() <= stem.len() {
        return None;
    }
    let rest = &name[stem.len()..];
    let (rest_stem, extension) = split_name(rest, false);
    let extension = extension.to_lowercase();
    let sidecar = rest_stem.is_empty();
    let subtitle = crate::media::parse::is_subtitle(&extension) && {
        let probe = format!("x{rest_stem}");
        let (base, _, _) = crate::media::parse::split_language(&probe);
        base == "x"
    };
    let artwork = matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "tbn")
        && ["-poster", "-fanart", "-thumb", "-landscape", "-banner", "-clearlogo", "-clearart", "-disc"]
            .iter()
            .any(|tag| rest_stem.eq_ignore_ascii_case(tag));
    (sidecar || subtitle || artwork).then_some(rest)
}

/// Media rules: companion files go with the file they belong to. One in
/// the batch whose name is a renamed file's ("Movie.en.srt" with
/// "Movie.mkv") takes that file's new name and keeps the rest; companions
/// in the folder that were not chosen are added. Returns how many were
/// added.
fn follow_companions(items: &[Item], planned: &mut Vec<Planned>, existing: &[String]) -> usize {
    let stem_of = |name: &str| split_name(name, false).0;
    // Renamed files (not companions themselves): old stem to new stem.
    let mut leaders: Vec<(String, String)> = Vec::new();
    for (item, p) in items.iter().zip(planned.iter()) {
        let (_, extension) = split_name(&item.name, item.folder);
        let media = crate::media::parse::is_video(&extension)
            || crate::media::local::is_audio(&extension)
            || crate::media::local::is_photo(&extension);
        if !item.folder && media && p.changes() {
            leaders.push((stem_of(&item.name), stem_of(&p.new)));
        }
    }
    if leaders.is_empty() {
        return 0;
    }
    // The longest matching name first ("Movie 2" before "Movie").
    leaders.sort_by_key(|(old, _)| std::cmp::Reverse(old.len()));
    let follow = |name: &str| -> Option<String> {
        leaders.iter().find_map(|(old, new)| companion_suffix(name, old).map(|rest| format!("{new}{rest}")))
    };
    let leader_names: HashSet<String> =
        items.iter().zip(planned.iter()).filter(|(_, p)| p.changes()).map(|(i, _)| i.name.to_lowercase()).collect();
    for (item, p) in items.iter().zip(planned.iter_mut()) {
        let (_, extension) = split_name(&item.name, item.folder);
        let is_leader = crate::media::parse::is_video(&extension) || crate::media::local::is_audio(&extension);
        if !item.folder
            && !is_leader
            && let Some(new) = follow(&item.name)
        {
            p.new = new;
        }
    }
    let chosen: HashSet<String> = items.iter().map(|i| i.name.to_lowercase()).collect();
    let mut added = 0;
    for name in existing {
        let lower = name.to_lowercase();
        if chosen.contains(&lower) || leader_names.contains(&lower) {
            continue;
        }
        if let Some(new) = follow(name) {
            planned.push(Planned { old: name.clone(), new, problem: None });
            added += 1;
        }
    }
    added
}

/// The new names for `items` (in order; counters count in this order).
/// `existing` is every name in the folder. Errors are bad rules.
pub fn plan(items: &[Item], steps: &[Step], existing: &[String]) -> Result<Vec<Planned>, String> {
    let ready = prepare(steps)?;
    let only: Vec<Option<crate::fs::glob::Patterns>> = steps
        .iter()
        .map(|s| {
            let patterns = crate::fs::glob::Patterns::new(&s.only);
            (!patterns.is_empty()).then_some(patterns)
        })
        .collect();
    // Names whose part before the extension ends up empty (".txt").
    let mut empty_stems = Vec::with_capacity(items.len());
    let mut planned: Vec<Planned> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let (mut stem, mut extension) = split_name(&item.name, item.folder);
            for (((rule, scope), step), only) in ready.iter().zip(steps).zip(&only) {
                if only.as_ref().is_some_and(|p| !p.matches(&item.name)) {
                    continue;
                }
                let literal = matches!(step.rule, Rule::Replace { matching, .. } if matching != Match::Regex);
                // A media name replaces the name; the extension stays.
                let scope = if matches!(step.rule, Rule::Media { .. }) { &Scope::Name } else { scope };
                match scope {
                    Scope::Name => stem = apply_one(rule, &stem, index, item, literal, items.len()),
                    Scope::Extension if !item.folder => {
                        extension = apply_one(rule, &extension, index, item, literal, items.len())
                    }
                    Scope::Extension => {}
                    Scope::Whole => {
                        let whole = apply_one(rule, &join_name(&stem, &extension), index, item, literal, items.len());
                        (stem, extension) = split_name(&whole, item.folder);
                    }
                }
            }
            empty_stems.push(stem.trim().is_empty());
            Planned { old: item.name.clone(), new: join_name(&stem, &extension), problem: None }
        })
        .collect();
    // A script that failed is a bad rule (its message says where).
    for (rule, _) in &ready {
        if let Ready::Script(_, _, error) = rule
            && let Some(error) = error.borrow_mut().take()
        {
            return Err(error);
        }
    }
    if steps.iter().any(|s| matches!(s.rule, Rule::Media { .. })) {
        let added = follow_companions(items, &mut planned, existing);
        empty_stems.extend(std::iter::repeat_n(false, added));
    }

    // macOS volumes usually ignore case: "A.txt" and "a.txt" clash.
    let key = |name: &str| name.to_lowercase();
    let renamed: HashSet<String> = planned.iter().map(|p| key(&p.old)).collect();
    let others: HashSet<String> = existing.iter().map(|n| key(n)).filter(|n| !renamed.contains(n)).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for p in &planned {
        *counts.entry(key(&p.new)).or_default() += 1;
    }
    for (p, empty_stem) in planned.iter_mut().zip(empty_stems) {
        p.problem = if empty_stem || p.new.trim().is_empty() {
            Some(Problem::Empty)
        } else if !valid_name(&p.new) {
            Some(Problem::Invalid)
        } else if counts.get(&key(&p.new)).copied().unwrap_or(0) > 1 {
            Some(Problem::Duplicate)
        } else if p.changes() && others.contains(&key(&p.new)) {
            Some(Problem::Taken)
        } else {
            None
        };
    }
    Ok(planned)
}

/// The folders a new name puts the item in ("Show/Season 1/…"), made
/// if missing; nothing already there is replaced.
fn make_folders(fs: &FsRef, dir: &Path, new: &str) -> io::Result<()> {
    if !new.contains('/') {
        return Ok(());
    }
    let target = dir.join(new);
    if fs.stat(&target).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "An item with this name is already there."));
    }
    let mut folder = dir.to_path_buf();
    for part in Path::new(new).parent().into_iter().flat_map(Path::components) {
        folder.push(part);
        match fs.stat(&folder) {
            Ok(entry) if entry.is_folder_like() => {}
            Ok(_) => {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "A file has the name of a folder in it."));
            }
            Err(_) => fs.create_dir(&folder)?,
        }
    }
    Ok(())
}

/// Renames in `dir` as planned (only changed names without problems).
/// Names that another item is leaving go through a temporary name first.
/// Returns the new paths and the failures.
pub fn apply(fs: &FsRef, dir: &Path, planned: &[Planned]) -> (Vec<PathBuf>, Vec<(String, io::Error)>) {
    let moves: Vec<&Planned> = planned.iter().filter(|p| p.changes() && p.problem.is_none()).collect();
    let leaving: HashSet<String> = moves.iter().map(|p| p.old.to_lowercase()).collect();
    let mut done = Vec::new();
    let mut failed = Vec::new();
    // First, items whose new name is still in use move aside. (A change
    // of case only also goes through a temporary name, for volumes that
    // ignore case.)
    let mut second: Vec<(PathBuf, &Planned)> = Vec::new();
    // In an archive: written once, after all of them.
    fs.begin_changes();
    for (n, p) in moves.iter().enumerate() {
        let from = dir.join(&p.old);
        if leaving.contains(&p.new.to_lowercase()) {
            let aside = dir.join(format!(".forkz-rename-{}-{n}", std::process::id()));
            match fs.rename(&from, &aside) {
                Ok(()) => second.push((aside, p)),
                Err(e) => failed.push((p.old.clone(), e)),
            }
        } else {
            let to = dir.join(&p.new);
            match make_folders(fs, dir, &p.new).and_then(|()| fs.rename(&from, &to)) {
                Ok(()) => done.push(to),
                Err(e) => failed.push((p.old.clone(), e)),
            }
        }
    }
    for (aside, p) in second {
        let to = dir.join(&p.new);
        match fs.rename(&aside, &to) {
            Ok(()) => done.push(to),
            Err(e) => {
                // Put it back where it was.
                let _ = fs.rename(&aside, &dir.join(&p.old));
                failed.push((p.old.clone(), e));
            }
        }
    }
    if let Err(e) = fs.end_changes() {
        // Nothing was renamed after all.
        failed.extend(done.drain(..).map(|path| {
            (
                path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()),
                io::Error::new(e.kind(), e.to_string()),
            )
        }));
    }
    (done, failed)
}

/// A batch of renames, kept so it can be put back later (File > Rename
/// History): when, in which folder on the Mac, and each (old, new) name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub time: u64,
    pub folder: PathBuf,
    pub pairs: Vec<(String, String)>,
}

/// Where the history is: one batch a line, the newest last.
fn history_file() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("forkz").join("rename-history.jsonl"))
}

/// The most batches kept.
const HISTORY_LIMIT: usize = 500;

/// Adds a batch to the history (renames on the Mac only).
pub fn remember(folder: &Path, planned: &[Planned], done: &[PathBuf]) {
    let Some(file) = history_file() else { return };
    remember_in(&file, folder, planned, done);
}

fn remember_in(file: &Path, folder: &Path, planned: &[Planned], done: &[PathBuf]) {
    let pairs: Vec<(String, String)> = planned
        .iter()
        .filter(|p| p.changes() && done.contains(&folder.join(&p.new)))
        .map(|p| (p.old.clone(), p.new.clone()))
        .collect();
    if pairs.is_empty() {
        return;
    }
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut batches = history_in(file);
    batches.push(Batch { time, folder: folder.to_path_buf(), pairs });
    let start = batches.len().saturating_sub(HISTORY_LIMIT);
    write_history(file, &batches[start..]);
}

fn write_history(file: &Path, batches: &[Batch]) {
    let text: String = batches.iter().filter_map(|b| serde_json::to_string(b).ok()).map(|l| l + "\n").collect();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(file, text) {
        tracing::warn!("could not keep the rename history: {e}");
    }
}

/// The batches kept, the oldest first.
pub fn history() -> Vec<Batch> {
    history_file().map(|f| history_in(&f)).unwrap_or_default()
}

fn history_in(file: &Path) -> Vec<Batch> {
    std::fs::read_to_string(file)
        .map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

/// Puts a batch's old names back (where the new ones still are, and the
/// old ones are free), and forgets it. Returns what was put back and the
/// failures.
pub fn revert(batch: &Batch) -> (Vec<PathBuf>, Vec<(String, io::Error)>) {
    let Some(file) = history_file() else { return (Vec::new(), Vec::new()) };
    revert_in(&file, batch)
}

fn revert_in(file: &Path, batch: &Batch) -> (Vec<PathBuf>, Vec<(String, io::Error)>) {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (old, new) in &batch.pairs {
        let from = batch.folder.join(new);
        let to = batch.folder.join(old);
        let result = if from.symlink_metadata().is_err() {
            Err(io::Error::new(io::ErrorKind::NotFound, "It is no longer there."))
        } else if to.symlink_metadata().is_ok() && !old.eq_ignore_ascii_case(new) {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, "Something else has its old name now."))
        } else {
            std::fs::rename(&from, &to)
        };
        match result {
            Ok(()) => done.push(to),
            Err(e) => failed.push((new.clone(), e)),
        }
    }
    let rest: Vec<Batch> = history_in(file).into_iter().filter(|b| b != batch).collect();
    write_history(file, &rest);
    (done, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(names: &[&str]) -> Vec<Item> {
        names
            .iter()
            .map(|n| Item {
                name: n.to_string(),
                modified: None,
                created: None,
                taken: None,
                folder: !n.contains('.'),
                media: None,
            })
            .collect()
    }

    fn step(rule: Rule) -> Step {
        Step { rule, scope: Scope::Name, only: String::new() }
    }

    fn new_names(names: &[&str], steps: &[Step]) -> Vec<String> {
        plan(&items(names), steps, &[]).unwrap().into_iter().map(|p| p.new).collect()
    }

    #[test]
    fn replace_text_and_patterns() {
        let replace =
            |find: &str, with: &str, matching| step(Rule::Replace { find: find.into(), with: with.into(), matching });
        assert_eq!(
            new_names(&["IMG_001.JPG", "img_002.jpg"], &[replace("img_", "Photo ", Match::Text)]),
            ["Photo 001.JPG", "Photo 002.jpg"]
        );
        assert_eq!(
            new_names(&["IMG_001.JPG", "img_002.jpg"], &[replace("img_", "x", Match::TextMatchCase)]),
            ["IMG_001.JPG", "x002.jpg"]
        );
        // Dots and dollars are just text unless it is a pattern.
        assert_eq!(new_names(&["a.b.c.txt"], &[replace(".", "$1", Match::Text)]), ["a$1b$1c.txt"]);
        assert_eq!(
            new_names(&["2026-11-04 notes.md"], &[replace(r"(\d+)-(\d+)-(\d+)", "$3.$2.$1", Match::Regex)]),
            ["04.11.2026 notes.md"]
        );
        assert!(plan(&items(&["a.txt"]), &[replace("(", "", Match::Regex)], &[]).is_err());
        // An empty search changes nothing.
        assert_eq!(new_names(&["a.txt"], &[replace("", "x", Match::Text)]), ["a.txt"]);
    }

    #[test]
    fn insert_remove_and_case() {
        let insert = |text: &str, at| step(Rule::Insert { text: text.into(), at });
        assert_eq!(new_names(&["report.pdf"], &[insert("2026 ", Place::Start)]), ["2026 report.pdf"]);
        assert_eq!(new_names(&["report.pdf"], &[insert(" final", Place::End)]), ["report final.pdf"]);
        assert_eq!(new_names(&["report.pdf"], &[insert("-", Place::Index(3))]), ["rep-ort.pdf"]);
        assert_eq!(new_names(&["\u{e4}bc.txt"], &[insert("_", Place::Index(1))]), ["\u{e4}_bc.txt"]);
        let remove = |from, count, from_end| step(Rule::Remove { from, count, from_end });
        assert_eq!(new_names(&["IMG_0001.jpg"], &[remove(0, 4, false)]), ["0001.jpg"]);
        assert_eq!(new_names(&["photo copy.jpg"], &[remove(0, 5, true)]), ["photo.jpg"]);
        assert_eq!(new_names(&["ab.txt"], &[remove(5, 3, false)]), ["ab.txt"]);
        let case = |to| step(Rule::Case { to });
        assert_eq!(
            new_names(&["the QUICK-brown fox's den.TXT"], &[case(Case::Title)]),
            ["The Quick-Brown Fox's Den.TXT"]
        );
        assert_eq!(new_names(&["the QUICK brown.txt"], &[case(Case::Sentence)]), ["The quick brown.txt"]);
        let mut upper_extension = case(Case::Lower);
        upper_extension.scope = Scope::Extension;
        assert_eq!(new_names(&["Photo.JPG", "Folder"], &[upper_extension]), ["Photo.jpg", "Folder"]);
    }

    #[test]
    fn counters_and_dates() {
        let counter = |start, step_by, digits, at| {
            step(Rule::Counter { start, step: step_by, digits, separator: " ".into(), at })
        };
        assert_eq!(
            new_names(&["a.jpg", "b.jpg", "c.jpg"], &[counter(1, 1, 3, Place::Start)]),
            ["001 a.jpg", "002 b.jpg", "003 c.jpg"]
        );
        assert_eq!(new_names(&["a.jpg", "b.jpg"], &[counter(10, 5, 0, Place::End)]), ["a 10.jpg", "b 15.jpg"]);
        let mut whole = step(Rule::Insert { text: "Trip".into(), at: Place::Replace });
        whole.scope = Scope::Name;
        assert_eq!(
            new_names(&["x.jpg", "y.png"], &[whole, counter(1, 1, 2, Place::End)]),
            ["Trip 01.jpg", "Trip 02.png"]
        );

        // 2026-11-04 12:00 UTC: the date, in local time, is near it.
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_793_793_600);
        let formatted = format_date("YYYY-MM-DD hh.mm.ss (YY)", time);
        assert!(formatted.starts_with("2026-11-0"), "{formatted}");
        assert!(formatted.ends_with("(26)"), "{formatted}");
        let created = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_420_113_600); // 2015
        let item = Item {
            name: "scan.pdf".into(),
            modified: Some(time),
            created: Some(created),
            taken: None,
            folder: false,
            media: None,
        };
        let date = |source| step(Rule::Date { format: "YYYY".into(), source, separator: "_".into(), at: Place::Start });
        assert_eq!(
            plan(std::slice::from_ref(&item), &[date(DateSource::Modified)], &[]).unwrap()[0].new,
            "2026_scan.pdf"
        );
        assert_eq!(
            plan(std::slice::from_ref(&item), &[date(DateSource::Created)], &[]).unwrap()[0].new,
            "2015_scan.pdf"
        );
        let today = format_date("YYYY", SystemTime::now());
        assert_eq!(plan(&[item], &[date(DateSource::Now)], &[]).unwrap()[0].new, format!("{today}_scan.pdf"));
    }

    #[test]
    fn whole_name_scope_can_change_the_extension() {
        let mut rule = step(Rule::Replace { find: ".jpeg".into(), with: ".jpg".into(), matching: Match::Text });
        rule.scope = Scope::Whole;
        assert_eq!(new_names(&["a.jpeg"], &[rule]), ["a.jpg"]);
    }

    #[test]
    fn problems() {
        let to = |text: &str| step(Rule::Insert { text: text.into(), at: Place::Replace });
        let planned = plan(&items(&["a.txt", "b.txt"]), &[to("same")], &[]).unwrap();
        assert!(planned.iter().all(|p| p.problem == Some(Problem::Duplicate)));
        let planned = plan(&items(&["a.txt"]), &[to("")], &[]).unwrap();
        assert_eq!(planned[0].problem, Some(Problem::Empty));
        for bad in ["x//y", "../y", "x:y"] {
            let planned = plan(&items(&["a.txt"]), &[to(bad)], &[]).unwrap();
            assert_eq!(planned[0].problem, Some(Problem::Invalid), "{bad}");
        }
        // A folder in the name is a folder to put it in.
        let planned = plan(&items(&["a.txt"]), &[to("Folder/b")], &[]).unwrap();
        assert_eq!((planned[0].new.as_str(), planned[0].problem.as_ref()), ("Folder/b.txt", None));
        // Taken by an item that is not being renamed (whatever its case).
        let existing = vec!["a.txt".to_string(), "B.TXT".to_string()];
        let planned = plan(&items(&["a.txt"]), &[to("b")], &existing).unwrap();
        assert_eq!(planned[0].problem, Some(Problem::Taken));
        // Not taken when that item is renamed too (here, a swap).
        let existing = vec!["a.txt".to_string(), "b.txt".to_string()];
        let swap = [
            step(Rule::Replace { find: "^(a|b)$".into(), with: "${1}_".into(), matching: Match::Regex }),
            step(Rule::Replace { find: "^a_$".into(), with: "b".into(), matching: Match::Regex }),
            step(Rule::Replace { find: "^b_$".into(), with: "a".into(), matching: Match::Regex }),
        ];
        let planned = plan(&items(&["a.txt", "b.txt"]), &swap, &existing).unwrap();
        assert_eq!(planned.iter().map(|p| p.new.as_str()).collect::<Vec<_>>(), ["b.txt", "a.txt"]);
        assert!(planned.iter().all(|p| p.problem.is_none()), "{planned:?}");
    }

    #[test]
    fn applying_handles_swaps_and_case_changes() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "Case.txt", "keep.txt"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let planned = vec![
            Planned { old: "a.txt".into(), new: "b.txt".into(), problem: None },
            Planned { old: "b.txt".into(), new: "a.txt".into(), problem: None },
            Planned { old: "Case.txt".into(), new: "case.txt".into(), problem: None },
            Planned { old: "keep.txt".into(), new: "bad".into(), problem: Some(Problem::Taken) },
        ];
        let (done, failed) = apply(&crate::vfs::local(), dir.path(), &planned);
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(done.len(), 3);
        assert_eq!(std::fs::read_to_string(dir.path().join("b.txt")).unwrap(), "a.txt");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "b.txt");
        let mut names: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        names.sort();
        assert_eq!(names, ["a.txt", "b.txt", "case.txt", "keep.txt"]);
    }

    #[test]
    fn presets_round_trip_through_toml() {
        #[derive(Serialize, Deserialize)]
        struct Holder {
            preset: Vec<Preset>,
        }
        let preset = Preset {
            name: "Photos".into(),
            steps: vec![
                Step {
                    rule: Rule::Date {
                        format: "YYYY-MM-DD".into(),
                        source: DateSource::Created,
                        separator: " ".into(),
                        at: Place::Start,
                    },
                    scope: Scope::Name,
                    only: String::new(),
                },
                Step { rule: Rule::Case { to: Case::Lower }, scope: Scope::Extension, only: String::new() },
                Step {
                    rule: Rule::Insert { text: "x".into(), at: Place::Index(2) },
                    scope: Scope::Whole,
                    only: String::new(),
                },
            ],
        };
        let text = toml::to_string(&Holder { preset: vec![preset.clone()] }).unwrap();
        let back: Holder = toml::from_str(&text).unwrap();
        assert_eq!(back.preset[0], preset);
    }

    #[test]
    fn names_movies_and_episodes_with_their_subtitles() {
        let steps = vec![Step {
            rule: Rule::Media { format: "{n} - {s00e00}".into(), database: crate::media::online::Database::FileName },
            scope: Scope::Whole,
            only: String::new(),
        }];
        let chosen = items(&["the.show.s01e02.720p.mkv", "the.show.s01e02.720p.en.srt", "notes.txt", "Folder"]);
        let existing: Vec<String> = [
            "the.show.s01e02.720p.mkv",
            "the.show.s01e02.720p.en.srt",
            "the.show.s01e02.720p.de.forced.srt",
            "other.srt",
            "notes.txt",
            "Folder",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let planned = plan(&chosen, &steps, &existing).unwrap();
        let new: Vec<(&str, &str)> = planned.iter().map(|p| (p.old.as_str(), p.new.as_str())).collect();
        assert_eq!(
            new,
            [
                ("the.show.s01e02.720p.mkv", "The Show - S01E02.mkv"),
                ("the.show.s01e02.720p.en.srt", "The Show - S01E02.en.srt"),
                ("notes.txt", "notes.txt"),
                ("Folder", "Folder"),
                ("the.show.s01e02.720p.de.forced.srt", "The Show - S01E02.de.forced.srt"),
            ]
        );
        assert!(planned.iter().all(|p| p.problem.is_none()));

        // Looked up: the item's fields; nothing found leaves the name.
        let mut fields = crate::media::format::Fields::new();
        fields.insert("n".into(), "Real Name".into());
        fields.insert("y".into(), "1999".into());
        let mut found = items(&["real.name.mkv", "unknown.mkv"]);
        found[0].media = Some(std::sync::Arc::new(Ok(fields)));
        found[1].media = Some(std::sync::Arc::new(Err("not found".into())));
        let steps = vec![Step {
            rule: Rule::Media { format: "{n} ({y})".into(), database: crate::media::online::Database::Tmdb },
            scope: Scope::Name,
            only: String::new(),
        }];
        let planned = plan(&found, &steps, &[]).unwrap();
        assert_eq!((planned[0].new.as_str(), planned[1].new.as_str()), ("Real Name (1999).mkv", "unknown.mkv"));

        let bad = vec![Step {
            rule: Rule::Media { format: "{nope}".into(), database: Default::default() },
            scope: Scope::Name,
            only: String::new(),
        }];
        assert!(plan(&found, &bad, &[]).is_err());
    }

    #[test]
    fn scripts_and_lists() {
        let script = |code: &str| step(Rule::Script { code: code.into() });
        assert_eq!(new_names(&["a.txt", "b.txt"], &[script("`${number}-${name.to_upper()}`")]), ["1-A.txt", "2-B.txt"]);
        assert_eq!(
            new_names(&["photo.JPG"], &[script("if ext == \"JPG\" { \"x\" + name } else { name }")]),
            ["xphoto.JPG"]
        );
        // A mistake, and a loop that would never end, are errors, not hangs.
        assert!(plan(&items(&["a.txt"]), &[script("name +")], &[]).is_err());
        let endless = plan(&items(&["a.txt"]), &[script("loop { }")], &[]);
        assert!(endless.unwrap_err().contains("a.txt"));
        let list = step(Rule::List { names: vec!["One".into(), " Two ".into()] });
        assert_eq!(new_names(&["a.txt", "b.txt", "c.txt"], &[list]), ["One.txt", "Two.txt", "c.txt"]);
    }

    #[test]
    fn keeps_and_reverts_history() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history.jsonl");
        let folder = dir.path().join("photos");
        std::fs::create_dir_all(folder.join("2026")).unwrap();
        std::fs::write(folder.join("2026/b.jpg"), "").unwrap();
        let planned = vec![
            Planned { old: "a.jpg".into(), new: "2026/b.jpg".into(), problem: None },
            Planned { old: "same.jpg".into(), new: "same.jpg".into(), problem: None },
        ];
        remember_in(&file, &folder, &planned, &[folder.join("2026/b.jpg")]);
        let batches = history_in(&file);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].pairs, [("a.jpg".to_string(), "2026/b.jpg".to_string())]);
        let (done, failed) = revert_in(&file, &batches[0]);
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(done, [folder.join("a.jpg")]);
        assert!(folder.join("a.jpg").exists() && history_in(&file).is_empty());
    }
}
