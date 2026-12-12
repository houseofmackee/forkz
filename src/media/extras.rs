//! Posters and NFO files next to renamed videos, as Kodi, Plex, Emby, and
//! Jellyfin read them: "Movie (1999).nfo" and "Movie (1999)-poster.jpg"
//! for a movie; "Show - S01E02 - Title.nfo" for an episode, and
//! "tvshow.nfo" and "poster.jpg" in the series' folder. Files already
//! there are left alone.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::format::Fields;
use super::online::{Database, user_agent};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn tag(name: &str, value: Option<&String>) -> String {
    value.filter(|v| !v.is_empty()).map(|v| format!("  <{name}>{}</{name}>\n", escape(v))).unwrap_or_default()
}

const HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

/// A movie's NFO.
pub fn movie_nfo(fields: &Fields) -> String {
    let mut out = format!("{HEADER}<movie>\n");
    out += &tag("title", fields.get("n"));
    out += &tag("year", fields.get("y"));
    out += &tag("plot", fields.get("plot"));
    if let Some(id) = fields.get("id") {
        out += &format!("  <uniqueid type=\"tmdb\" default=\"true\">{}</uniqueid>\n", escape(id));
    }
    out + "</movie>\n"
}

/// An episode's NFO.
pub fn episode_nfo(fields: &Fields) -> String {
    let mut out = format!("{HEADER}<episodedetails>\n");
    out += &tag("title", fields.get("t"));
    out += &tag("showtitle", fields.get("n"));
    out += &tag("season", fields.get("s"));
    // "01-02" for two: the first.
    let episode = fields.get("e").map(|e| e.split('-').next().unwrap_or_default().trim_start_matches('0').to_string());
    out += &tag("episode", episode.as_ref().map(|e| if e.is_empty() { "0".to_string() } else { e.clone() }).as_ref());
    out += &tag("aired", fields.get("d"));
    out += &tag("plot", fields.get("plot"));
    out + "</episodedetails>\n"
}

/// A series' NFO.
pub fn show_nfo(fields: &Fields, database: Database) -> String {
    let mut out = format!("{HEADER}<tvshow>\n");
    out += &tag("title", fields.get("n"));
    out += &tag("year", fields.get("y"));
    out += &tag("plot", fields.get("show_plot"));
    if let Some(id) = fields.get("id") {
        let kind = if database == Database::TvMaze { "tvmaze" } else { "tmdb" };
        out += &format!("  <uniqueid type=\"{kind}\" default=\"true\">{}</uniqueid>\n", escape(id));
    }
    out + "</tvshow>\n"
}

/// The series' folder for an episode: above a "Season 1" folder, else the
/// episode's own.
pub fn series_folder(episode: &Path) -> PathBuf {
    let folder = episode.parent().unwrap_or(Path::new("/"));
    let name = folder.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.starts_with("season") || name.starts_with("specials") {
        folder.parent().unwrap_or(folder).to_path_buf()
    } else {
        folder.to_path_buf()
    }
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let agent = crate::vfs::http::agent(Duration::from_secs(30));
    let mut response = agent.get(url).header("User-Agent", &user_agent()).call().map_err(|e| e.to_string())?;
    if response.status().as_u16() != 200 {
        return Err(format!("The poster could not be downloaded ({}).", response.status()));
    }
    let mut bytes = Vec::new();
    response.body_mut().as_reader().take(30 << 20).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Writes `text` to `path` unless something is there. Returns it if written.
fn write_new(path: PathBuf, bytes: &[u8]) -> Result<Option<PathBuf>, String> {
    if path.exists() {
        return Ok(None);
    }
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(path))
}

/// Saves the NFO (and poster) for a renamed video at `video`. Returns the
/// files written.
pub fn save(video: &Path, fields: &Fields, database: Database) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = video.parent().unwrap_or(Path::new("/"));
    match database {
        Database::Tmdb => {
            written.extend(write_new(folder.join(format!("{stem}.nfo")), movie_nfo(fields).as_bytes())?);
            if let Some(url) = fields.get("poster") {
                let target = folder.join(format!("{stem}-poster.jpg"));
                if !target.exists() {
                    written.extend(write_new(target, &download(url)?)?);
                }
            }
        }
        Database::TvMaze | Database::TmdbTv => {
            written.extend(write_new(folder.join(format!("{stem}.nfo")), episode_nfo(fields).as_bytes())?);
            let series = series_folder(video);
            written.extend(write_new(series.join("tvshow.nfo"), show_nfo(fields, database).as_bytes())?);
            if let Some(url) = fields.get("poster") {
                let target = series.join("poster.jpg");
                if !target.exists() {
                    written.extend(write_new(target, &download(url)?)?);
                }
            }
        }
        _ => {}
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_nfo_files() {
        let mut fields = Fields::new();
        for (k, v) in [("n", "Show & Co"), ("y", "2010"), ("s", "1"), ("e", "02-03"), ("t", "Two"), ("id", "7")] {
            fields.insert(k.into(), v.into());
        }
        let episode = episode_nfo(&fields);
        assert!(episode.contains("<showtitle>Show &amp; Co</showtitle>") && episode.contains("<episode>2</episode>"));
        assert!(
            show_nfo(&fields, Database::TvMaze).contains("<uniqueid type=\"tvmaze\" default=\"true\">7</uniqueid>")
        );
        assert!(movie_nfo(&fields).starts_with(HEADER));
        assert_eq!(series_folder(Path::new("/x/Show/Season 1/e.mkv")), Path::new("/x/Show"));
        assert_eq!(series_folder(Path::new("/x/Show/e.mkv")), Path::new("/x/Show"));
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Show/Season 1/Show - S01E02.mkv");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        let written = save(&video, &fields, Database::TvMaze).unwrap();
        assert_eq!(written.len(), 2, "no poster without its address");
        assert!(dir.path().join("Show/tvshow.nfo").exists());
        assert!(save(&video, &fields, Database::TvMaze).unwrap().is_empty(), "files there are left alone");
    }
}
