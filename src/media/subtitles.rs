//! Subtitle downloads from OpenSubtitles (opensubtitles.com): each video is
//! found by its hash (which matches the exact release) and by its name,
//! and the best subtitle in the language asked for is saved next to it as
//! "Video.en.srt". forkz's API key is built in; signing in to an
//! OpenSubtitles account is optional and raises the daily limit.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::online::user_agent;
use super::parse::{self, Release};
use crate::vfs::http::{self, Agent};

const API: &str = "https://api.opensubtitles.com/api/v1";

/// forkz's OpenSubtitles API key.
pub fn api_key() -> Option<String> {
    crate::vfs::oauth::app_setting("FORKZ_OPENSUBTITLES_API_KEY", option_env!("FORKZ_OPENSUBTITLES_API_KEY"))
}

/// The OpenSubtitles hash: the file's size plus the 64-bit little-endian
/// words of its first and last 64 KB, as 16 hex digits.
pub fn movie_hash(path: &Path) -> io::Result<String> {
    const CHUNK: u64 = 64 * 1024;
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size < CHUNK {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "The file is too small to be a video."));
    }
    let mut hash = size;
    let mut sum = |file: &mut File| -> io::Result<()> {
        let mut buffer = vec![0u8; CHUNK as usize];
        file.read_exact(&mut buffer)?;
        for word in buffer.as_chunks::<8>().0 {
            hash = hash.wrapping_add(u64::from_le_bytes(*word));
        }
        Ok(())
    };
    sum(&mut file)?;
    file.seek(SeekFrom::Start(size - CHUNK))?;
    sum(&mut file)?;
    Ok(format!("{hash:016x}"))
}

/// A subtitle found for a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub file_id: u64,
    pub release: String,
    pub downloads: u64,
    /// Made for this exact file (its hash matched).
    pub hash_match: bool,
}

/// The candidates in a search's answer, the best first: hash matches,
/// then the most downloaded.
fn read_candidates(value: &Value) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = value
        .get("data")
        .and_then(Value::as_array)
        .map(|data| {
            data.iter()
                .filter_map(|item| {
                    let attributes = item.get("attributes")?;
                    let file = attributes.get("files")?.as_array()?.first()?;
                    Some(Candidate {
                        file_id: file.get("file_id")?.as_u64()?,
                        release: attributes.get("release").and_then(Value::as_str).unwrap_or_default().to_string(),
                        downloads: attributes.get("download_count").and_then(Value::as_u64).unwrap_or(0),
                        hash_match: attributes.get("moviehash_match").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| b.hash_match.cmp(&a.hash_match).then(b.downloads.cmp(&a.downloads)));
    found
}

/// The search's query, its parameters in alphabetical order and lowercase
/// (as OpenSubtitles asks, else it redirects).
fn search_query(hash: Option<&str>, release: &Release, language: &str) -> String {
    let mut parameters: Vec<(&str, String)> = vec![("languages", language.to_lowercase())];
    if let Some(hash) = hash {
        parameters.push(("moviehash", hash.to_string()));
    }
    if !release.title.is_empty() {
        parameters.push(("query", release.title.to_lowercase()));
    }
    if let (Some(season), Some(episode)) = (release.season, release.episodes.first()) {
        parameters.push(("season_number", season.to_string()));
        parameters.push(("episode_number", episode.to_string()));
    } else if let Some(year) = release.year {
        parameters.push(("year", year.to_string()));
    }
    parameters.sort_by_key(|(name, _)| *name);
    // Spaces as "+", as OpenSubtitles writes them (else it redirects).
    parameters
        .iter()
        .map(|(name, value)| format!("{name}={}", http::encode_value(value).replace("%20", "+")))
        .collect::<Vec<_>>()
        .join("&")
}

/// Why a download did not happen.
#[derive(Debug)]
pub enum Problem {
    /// Nothing in that language.
    NotFound,
    /// The daily limit (or the account) stopped it: signing in may help.
    Limit(String),
    Other(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NotFound => f.write_str("No subtitle in that language was found."),
            Problem::Limit(message) | Problem::Other(message) => f.write_str(message),
        }
    }
}

pub struct Client {
    agent: Agent,
    key: String,
    token: Option<String>,
}

impl Client {
    /// None if this copy of forkz has no OpenSubtitles key.
    pub fn new() -> Option<Client> {
        Some(Client { agent: http::agent(Duration::from_secs(30)), key: api_key()?, token: None })
    }

    fn request(&self, method: &str, path: &str, body: Option<String>) -> Result<(u16, Value), Problem> {
        let url = format!("{API}{path}");
        let with_headers = |request: ureq::RequestBuilder<ureq::typestate::WithBody>| {
            let request = request
                .header("Api-Key", &self.key)
                .header("User-Agent", &user_agent())
                .header("Accept", "application/json")
                .header("Content-Type", "application/json");
            match &self.token {
                Some(token) => request.header("Authorization", &format!("Bearer {token}")),
                None => request,
            }
        };
        let response = if method == "POST" {
            with_headers(self.agent.post(&url)).send(body.unwrap_or_default())
        } else {
            let mut request = self
                .agent
                .get(&url)
                .header("Api-Key", &self.key)
                .header("User-Agent", &user_agent())
                .header("Accept", "application/json");
            if let Some(token) = &self.token {
                request = request.header("Authorization", &format!("Bearer {token}"));
            }
            request.call()
        };
        let mut response = response.map_err(|e| Problem::Other(e.to_string()))?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    /// Signs in to an OpenSubtitles account (for a higher daily limit).
    pub fn sign_in(&mut self, user: &str, password: &str) -> Result<(), Problem> {
        let body = serde_json::json!({ "username": user, "password": password }).to_string();
        let (status, value) = self.request("POST", "/login", Some(body))?;
        match (status, value.get("token").and_then(Value::as_str)) {
            (200, Some(token)) => {
                self.token = Some(token.to_string());
                Ok(())
            }
            (401, _) => Err(Problem::Limit("OpenSubtitles did not accept the user name or password.".into())),
            _ => Err(Problem::Other(message_of(&value).unwrap_or_else(|| format!("OpenSubtitles answered {status}.")))),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    /// The subtitles for a video, the best first.
    pub fn search(&self, video: &Path, language: &str) -> Result<Vec<Candidate>, Problem> {
        let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let release = parse::parse(&stem);
        let hash = movie_hash(video).ok();
        let (status, value) =
            self.request("GET", &format!("/subtitles?{}", search_query(hash.as_deref(), &release, language)), None)?;
        match status {
            200 => Ok(read_candidates(&value)),
            401 | 403 => Err(Problem::Other("OpenSubtitles did not accept forkz's key.".into())),
            429 => Err(Problem::Limit("OpenSubtitles asks to slow down; try again in a minute.".into())),
            _ => Err(Problem::Other(message_of(&value).unwrap_or_else(|| format!("OpenSubtitles answered {status}.")))),
        }
    }

    /// Downloads a subtitle: (its contents, its file name on the server).
    pub fn download(&self, file_id: u64) -> Result<(Vec<u8>, String), Problem> {
        let body = serde_json::json!({ "file_id": file_id }).to_string();
        let (status, value) = self.request("POST", "/download", Some(body))?;
        let link = value.get("link").and_then(Value::as_str);
        let Some(link) = link.filter(|_| status == 200) else {
            let message = message_of(&value).unwrap_or_else(|| format!("OpenSubtitles answered {status}."));
            return Err(match status {
                401 | 403 | 406 | 429 => Problem::Limit(message),
                _ => Problem::Other(message),
            });
        };
        let name = value.get("file_name").and_then(Value::as_str).unwrap_or("subtitle.srt").to_string();
        let mut response = self
            .agent
            .get(link)
            .header("User-Agent", &user_agent())
            .call()
            .map_err(|e| Problem::Other(e.to_string()))?;
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(20 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| Problem::Other(e.to_string()))?;
        Ok((bytes, name))
    }

    /// Finds and saves the best subtitle for `video`. Returns where.
    pub fn fetch(&self, video: &Path, language: &str) -> Result<PathBuf, Problem> {
        let best = self.search(video, language)?.into_iter().next().ok_or(Problem::NotFound)?;
        let (bytes, name) = self.download(best.file_id)?;
        let extension = Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .filter(|e| parse::is_subtitle(e))
            .unwrap_or_else(|| "srt".into());
        let target = subtitle_path(video, language, &extension);
        std::fs::write(&target, bytes).map_err(|e| Problem::Other(e.to_string()))?;
        Ok(target)
    }
}

/// "Video.mkv" to "Video.en.srt" (or "Video.en 2.srt" when taken).
pub fn subtitle_path(video: &Path, language: &str, extension: &str) -> PathBuf {
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = video.parent().unwrap_or(Path::new("/"));
    let mut target = folder.join(format!("{stem}.{language}.{extension}"));
    let mut n = 2;
    while target.exists() {
        target = folder.join(format!("{stem}.{language} {n}.{extension}"));
        n += 1;
    }
    target
}

/// A message the API sent with an error.
fn message_of(value: &Value) -> Option<String> {
    value
        .get("message")
        .or_else(|| value.get("errors").and_then(|e| e.get(0)))
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_like_opensubtitles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.mkv");
        // 128 KB of words 1, 2, 3, and so on: size + every word once.
        let words: Vec<u8> = (1..=16384u64).flat_map(|w| w.to_le_bytes()).collect();
        std::fs::write(&path, &words).unwrap();
        let expected = 131_072u64 + (1..=16384u64).sum::<u64>();
        assert_eq!(movie_hash(&path).unwrap(), format!("{expected:016x}"));
        std::fs::write(&path, b"small").unwrap();
        assert!(movie_hash(&path).is_err());
    }

    #[test]
    fn reads_searches() {
        let value = serde_json::json!({"data": [
            {"attributes": {"release": "a", "download_count": 900, "moviehash_match": false, "files": [{"file_id": 1}]}},
            {"attributes": {"release": "b", "download_count": 10, "moviehash_match": true, "files": [{"file_id": 2}]}},
            {"attributes": {"release": "c", "download_count": 50, "files": []}}
        ]});
        let found = read_candidates(&value);
        assert_eq!(found.iter().map(|c| c.file_id).collect::<Vec<_>>(), [2, 1], "the hash match first");
        let query = search_query(Some("abc"), &parse::parse("The.Show.S01E02"), "EN");
        assert_eq!(query, "episode_number=2&languages=en&moviehash=abc&query=the+show&season_number=1");
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.mkv");
        assert_eq!(subtitle_path(&video, "en", "srt"), dir.path().join("Movie.en.srt"));
        std::fs::write(dir.path().join("Movie.en.srt"), "").unwrap();
        assert_eq!(subtitle_path(&video, "en", "srt"), dir.path().join("Movie.en 2.srt"));
    }

    /// OpenSubtitles for real (a search only, no download): needs
    /// FORKZ_OPENSUBTITLES_API_KEY; `cargo test -- --ignored opensubtitles_live`.
    #[test]
    #[ignore]
    fn opensubtitles_live() {
        let client = Client::new().expect("FORKZ_OPENSUBTITLES_API_KEY");
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("The.Matrix.1999.1080p.mkv");
        std::fs::write(&video, b"x").unwrap();
        let found = client.search(&video, "en").unwrap();
        assert!(!found.is_empty());
    }
}
