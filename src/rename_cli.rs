//! `forkz rename`: renames the files in a folder on the Mac with a saved
//! Rename Multiple Items preset, without a window, as FileBot's automated
//! media center does. With `--watch`, it keeps running and renames files as
//! they arrive (a downloads folder sorted into a library). Lookups that
//! need a choice (several shows with the name) are skipped and said.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::media;
use crate::rename::{self, Item, Rule, Step};
use crate::settings::Settings;

pub const USAGE: &str = "\
  forkz rename --preset NAME FOLDER    Rename the files in FOLDER with a saved
                                       Rename Multiple Items preset
      --only 'PATTERNS'                only names matching (*.mkv;*.mp4)
      --dry-run                        show the new names, rename nothing
      --watch                          keep running: rename files as they
                                       arrive in FOLDER
";

struct Options {
    preset: String,
    folder: PathBuf,
    only: Option<String>,
    dry_run: bool,
    watch: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut preset = None;
    let mut folder = None;
    let mut only = None;
    let mut dry_run = false;
    let mut watch = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--preset" => preset = Some(args.next().ok_or("--preset needs a preset's name")?.clone()),
            "--only" => only = Some(args.next().ok_or("--only needs patterns")?.clone()),
            "--dry-run" => dry_run = true,
            "--watch" => watch = true,
            other if other.starts_with("--") => return Err(format!("rename has no option {other}")),
            other if folder.is_none() => folder = Some(PathBuf::from(other)),
            _ => return Err("rename takes one folder".into()),
        }
    }
    if dry_run && watch {
        return Err("--watch and --dry-run do not go together".into());
    }
    Ok(Options {
        preset: preset.ok_or("rename needs --preset NAME (a preset saved in Rename Multiple Items)")?,
        folder: folder.ok_or("rename needs a folder")?,
        only,
        dry_run,
        watch,
    })
}

/// Runs `forkz rename` (`args` after the command). Returns the exit code.
pub fn run(args: &[String]) -> u8 {
    let options = match parse(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("forkz: {message}\n\n{USAGE}");
            return 2;
        }
    };
    let settings = Settings::load();
    let Some(preset) = settings.rename_presets.iter().find(|p| p.name.eq_ignore_ascii_case(&options.preset)) else {
        let names: Vec<&str> = settings.rename_presets.iter().map(|p| p.name.as_str()).collect();
        eprintln!(
            "forkz: there is no preset called \u{201c}{}\u{201d}{}",
            options.preset,
            if names.is_empty() { String::new() } else { format!(" (presets: {})", names.join(", ")) }
        );
        return 2;
    };
    let folder = match options.folder.canonicalize() {
        Ok(folder) if folder.is_dir() => folder,
        _ => {
            eprintln!("forkz: {} is not a folder on the Mac", options.folder.display());
            return 2;
        }
    };
    let only = options.only.as_deref().map(crate::fs::glob::Patterns::new);
    let steps = preset.steps.clone();
    if !options.watch {
        let names = file_names(&folder, only.as_ref());
        return match rename_once(&folder, &names, &steps, options.dry_run, true) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(message) => {
                eprintln!("forkz: {message}");
                1
            }
        };
    }
    watch(&folder, only.as_ref(), &steps)
}

/// The files in a folder (not hidden, not folders), by name.
fn file_names(folder: &Path, only: Option<&crate::fs::glob::Patterns>) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .filter(|n| only.is_none_or(|p| p.matches(n)))
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| crate::fs::natural_cmp(a, b));
    names
}

/// Plans and (unless a dry run) renames `names`. Ok(false) when some
/// failed or could not be named.
/// `record`: keep the batch in the rename history.
fn rename_once(folder: &Path, names: &[String], steps: &[Step], dry_run: bool, record: bool) -> Result<bool, String> {
    if names.is_empty() {
        return Ok(true);
    }
    let existing: Vec<String> = std::fs::read_dir(folder)
        .map(|e| e.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let mut items: Vec<Item> = names
        .iter()
        .map(|name| {
            let path = folder.join(name);
            let metadata = std::fs::metadata(&path).ok();
            Item {
                name: name.clone(),
                modified: metadata.as_ref().and_then(|m| m.modified().ok()),
                created: metadata.as_ref().and_then(|m| m.created().ok()),
                taken: crate::fs::taken::date_taken(&path),
                folder: false,
                media: None,
            }
        })
        .collect();
    // What a Media Name rule needs: gathered first (never asking).
    let mut not_found = 0;
    if let Some((database, format)) = steps.iter().find_map(|s| match &s.rule {
        Rule::Media { database, format } => Some((*database, format.clone())),
        _ => None,
    }) {
        let wanted: Vec<media::gather::Wanted> = items
            .iter()
            .map(|i| media::gather::Wanted { name: i.name.clone(), path: Some(folder.join(&i.name)) })
            .collect();
        let uses = media::format::used(&format);
        let mut never = |_: &str, _: &[String]| None;
        let results = media::gather::gather(
            database,
            &uses,
            &wanted,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut never,
            &Default::default(),
        );
        for (item, result) in items.iter_mut().zip(results) {
            let extension = Path::new(&item.name).extension().map(|e| e.to_string_lossy().into_owned());
            if let Err(why) = &result
                && extension.is_some_and(|e| database.names(&e))
            {
                eprintln!("{}: {why}", item.name);
                not_found += 1;
            }
            item.media = Some(std::sync::Arc::new(result));
        }
    }
    let planned = rename::plan(&items, steps, &existing)?;
    let mut problems = 0;
    for p in planned.iter().filter(|p| p.changes()) {
        match &p.problem {
            Some(problem) => {
                problems += 1;
                eprintln!("{}: not renamed: {}", p.old, problem.describe());
            }
            None => println!("{} \u{2192} {}", p.old, p.new),
        }
    }
    if dry_run {
        return Ok(problems == 0 && not_found == 0);
    }
    let fs = crate::vfs::local();
    let (done, failed) = rename::apply(&fs, folder, &planned);
    if record {
        rename::remember(folder, &planned, &done);
    }
    for (name, e) in &failed {
        eprintln!("{name}: {e}");
    }
    Ok(failed.is_empty() && problems == 0 && not_found == 0)
}

/// Renames what is there, then what arrives, until stopped.
fn watch(folder: &Path, only: Option<&crate::fs::glob::Patterns>, steps: &[Step]) -> u8 {
    use notify::Watcher;
    let (send, changes) = std::sync::mpsc::channel();
    let mut watcher = match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|e| !e.kind.is_access()) {
            let _ = send.send(());
        }
    }) {
        Ok(watcher) => watcher,
        Err(e) => {
            eprintln!("forkz: could not watch for changes: {e}");
            return 1;
        }
    };
    if let Err(e) = watcher.watch(folder, notify::RecursiveMode::NonRecursive) {
        eprintln!("forkz: could not watch {}: {e}", folder.display());
        return 1;
    }
    let mut seen: HashSet<String> = HashSet::new();
    let pass = |seen: &mut HashSet<String>| {
        let names: Vec<String> = file_names(folder, only).into_iter().filter(|n| !seen.contains(n)).collect();
        if let Err(message) = rename_once(folder, &names, steps, false, true) {
            eprintln!("forkz: {message}");
        }
        // What is there now has been seen (new names included).
        seen.extend(file_names(folder, None));
    };
    pass(&mut seen);
    eprintln!("Watching {} for new files", folder.display());
    while changes.recv().is_ok() {
        // Until nothing has changed for a few seconds (a download is many changes).
        loop {
            match changes.recv_timeout(Duration::from_secs(5)) {
                Ok(()) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return 1,
            }
        }
        pass(&mut seen);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_options_and_renames() {
        assert!(parse(&strings(&["--preset", "TV", "/x", "--dry-run"])).unwrap().dry_run);
        assert!(parse(&strings(&["/x"])).is_err(), "a preset is needed");
        assert!(parse(&strings(&["--preset", "TV"])).is_err(), "a folder is needed");
        assert!(parse(&strings(&["--preset", "TV", "/x", "--watch", "--dry-run"])).is_err());
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        for name in ["the.show.s01e02.mkv", "the.show.s01e02.en.srt", "notes.txt"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let steps = vec![Step {
            rule: Rule::Media {
                format: "{n}/Season {s}/{n} - {s00e00}".into(),
                database: media::online::Database::FileName,
            },
            scope: rename::Scope::Name,
            only: String::new(),
        }];
        let names = file_names(&folder, Some(&crate::fs::glob::Patterns::new("*.mkv")));
        assert_eq!(names, ["the.show.s01e02.mkv"]);
        assert!(rename_once(&folder, &names, &steps, true, false).unwrap());
        assert!(folder.join("the.show.s01e02.mkv").exists(), "a dry run renames nothing");
        assert!(rename_once(&folder, &names, &steps, false, false).unwrap());
        assert!(folder.join("The Show/Season 1/The Show - S01E02.mkv").exists());
        assert!(folder.join("The Show/Season 1/The Show - S01E02.en.srt").exists(), "the subtitle went along");
        assert!(folder.join("notes.txt").exists());
    }
}
