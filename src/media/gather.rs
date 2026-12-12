//! Everything a Movie or Episode Name rule needs for each file, gathered
//! in the background: what the file says (local), where a photo was taken
//! (place), checksums, and what a database has (online). Used by Rename
//! Multiple Items and by `forkz rename`.

use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use super::format::Fields;
use super::online::{self, Answers, Chooser, Database};
use super::{local, parse, place};

/// A file to gather for: its name, and where it is (on the Mac).
pub struct Wanted {
    pub name: String,
    pub path: Option<PathBuf>,
}

fn md5(path: &std::path::Path) -> std::io::Result<String> {
    use md5::{Digest, Md5};
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The fields for each file, in order. `uses` is the pattern's fields
/// (checksums and places are only worked out when used).
pub fn gather(
    database: Database,
    uses: &[String],
    wanted: &[Wanted],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    choose: Chooser,
    answers: &Answers,
) -> Vec<Result<Fields, String>> {
    let uses_any = |names: &[&str]| uses.iter().any(|u| names.contains(&u.as_str()));
    let total = wanted.len();
    let stem = |name: &str| std::path::Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned());
    // What the files say (and checksums, places).
    let mut results: Vec<Result<Fields, String>> = Vec::with_capacity(total);
    for (done, item) in wanted.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            results.push(Err("Stopped.".into()));
            continue;
        }
        let extension =
            std::path::Path::new(&item.name).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let mut fields = Fields::new();
        let mut problem = None;
        if let Some(path) = &item.path
            && database.names(&extension)
        {
            fields = local::read(path);
            if uses_any(&["city", "region", "country", "place"])
                && let (Some(lat), Some(lon)) = (
                    fields.get("latitude").and_then(|v| v.parse().ok()),
                    fields.get("longitude").and_then(|v| v.parse().ok()),
                )
                && let Some(found) = place::look_up(lat, lon)
            {
                fields.extend(found);
            }
            if uses_any(&["crc32"]) {
                match local::crc32(path) {
                    Ok(crc) => {
                        // A CRC already in the name must match the file.
                        if let Some(named) = local::crc_in_name(&item.name)
                            && named != crc
                        {
                            problem = Some(format!(
                                "The CRC-32 in the name ({named}) does not match the file ({crc}): it may be damaged."
                            ));
                        }
                        fields.insert("crc32".into(), crc);
                    }
                    Err(e) => problem = Some(e.to_string()),
                }
            }
            if uses_any(&["md5"])
                && let Ok(hash) = md5(path)
            {
                fields.insert("md5".into(), hash);
            }
        }
        results.push(match problem {
            Some(problem) => Err(problem),
            None => Ok(fields),
        });
        progress(done + 1, total * if database.is_online() { 2 } else { 1 });
    }
    if !database.is_online() {
        return results;
    }
    // Then the database, for the files it names.
    let named: Vec<usize> = (0..total)
        .filter(|&i| {
            let extension = std::path::Path::new(&wanted[i].name)
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default();
            database.names(&extension) && results[i].is_ok()
        })
        .collect();
    let releases: Vec<parse::Release> =
        named.iter().map(|&i| parse::parse(&stem(&wanted[i].name).unwrap_or_default())).collect();
    let mut report = |done: usize| progress(total + done, total * 2);
    let online = online::look_up(database, &releases, cancel, &mut report, choose, answers);
    for (i, found) in named.into_iter().zip(online) {
        results[i] = match (std::mem::replace(&mut results[i], Ok(Fields::new())), found) {
            // What the file says goes over what the name said.
            (Ok(local), Ok(mut fields)) => {
                fields.extend(local);
                Ok(fields)
            }
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
    }
    results
}
