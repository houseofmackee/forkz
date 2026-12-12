//! Looking names up: TV episodes on TVmaze (free, no key) and movies on
//! TheMovieDB (forkz's API key, built in). Each series or movie is asked
//! for once, however many files belong to it.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::format::{self, Fields};
use super::parse::Release;
use crate::vfs::http::{self, Agent};

/// Where names are looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Database {
    /// No lookup: what the file name says.
    #[default]
    FileName,
    /// TV episodes, on TVmaze.
    TvMaze,
    /// Movies, on TheMovieDB.
    Tmdb,
}

impl Database {
    pub fn label(self) -> &'static str {
        match self {
            Database::FileName => "the file name",
            Database::TvMaze => "TVmaze",
            Database::Tmdb => "TheMovieDB",
        }
    }

    /// The credit the database asks for, shown where its data is.
    pub fn credit(self) -> Option<&'static str> {
        match self {
            Database::FileName => None,
            Database::TvMaze => Some("Episode data from TVmaze (tvmaze.com), CC BY-SA."),
            Database::Tmdb => Some("This product uses the TMDB API but is not endorsed or certified by TMDB."),
        }
    }
}

pub fn user_agent() -> String {
    format!("forkz v{}", env!("CARGO_PKG_VERSION"))
}

/// forkz's TheMovieDB key (an API key, or a read access token).
pub fn tmdb_key() -> Option<String> {
    crate::vfs::oauth::app_setting("FORKZ_TMDB_API_KEY", option_env!("FORKZ_TMDB_API_KEY"))
}

fn agent() -> Agent {
    http::agent(Duration::from_secs(20))
}

/// GETs JSON, waiting and trying again when asked to slow down.
fn get_json(agent: &Agent, url: &str, bearer: Option<&str>) -> io::Result<(u16, Value)> {
    for attempt in 0..4 {
        let mut request = agent.get(url).header("User-Agent", &user_agent()).header("Accept", "application/json");
        if let Some(token) = bearer {
            request = request.header("Authorization", &format!("Bearer {token}"));
        }
        let mut response = request.call().map_err(|e| io::Error::other(e.to_string()))?;
        let status = response.status().as_u16();
        if status == 429 && attempt < 3 {
            std::thread::sleep(Duration::from_millis(1500 * (attempt + 1)));
            continue;
        }
        let body = response.body_mut().read_to_string().map_err(|e| io::Error::other(e.to_string()))?;
        let value = serde_json::from_str(&body).unwrap_or(Value::Null);
        return Ok((status, value));
    }
    Err(io::Error::other("The server asked to slow down; try again in a moment."))
}

/// One show's episodes: (season, number) and air date to (title, date).
#[derive(Debug, Clone, Default)]
pub struct Show {
    pub id: u64,
    pub name: String,
    pub year: Option<String>,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub season: u32,
    pub number: Option<u32>,
    pub title: String,
    pub airdate: String,
}

/// TVmaze's search results: the show with the year asked for, or the best.
fn pick_show(results: &Value, year: Option<u32>) -> Option<(u64, String, Option<String>)> {
    let shows: Vec<&Value> = results.as_array()?.iter().filter_map(|r| r.get("show")).collect();
    let year_of = |show: &Value| show.get("premiered").and_then(Value::as_str).map(|d| d[..4.min(d.len())].to_string());
    let chosen =
        year.and_then(|y| shows.iter().find(|s| year_of(s).as_deref() == Some(&y.to_string()))).or(shows.first())?;
    Some((chosen.get("id")?.as_u64()?, chosen.get("name")?.as_str()?.to_string(), year_of(chosen)))
}

fn read_episodes(value: &Value) -> Vec<Episode> {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|e| {
                    Some(Episode {
                        season: e.get("season")?.as_u64()? as u32,
                        number: e.get("number").and_then(Value::as_u64).map(|n| n as u32),
                        title: e.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                        airdate: e.get("airdate").and_then(Value::as_str).unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tvmaze_show(agent: &Agent, title: &str, year: Option<u32>) -> Result<Show, String> {
    let url = format!("https://api.tvmaze.com/search/shows?q={}", http::encode_value(title));
    let (status, results) = get_json(agent, &url, None).map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("TVmaze answered {status}."));
    }
    let Some((id, name, premiered)) = pick_show(&results, year) else {
        return Err(format!("TVmaze has no series called \u{201c}{title}\u{201d}."));
    };
    let url = format!("https://api.tvmaze.com/shows/{id}/episodes?specials=1");
    let (status, list) = get_json(agent, &url, None).map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("TVmaze answered {status}."));
    }
    Ok(Show { id, name, year: premiered, episodes: read_episodes(&list) })
}

/// A release's fields with a show's: its name, year, and the episodes'
/// titles and air date.
fn episode_fields(release: &Release, show: &Show) -> Result<Fields, String> {
    let mut fields = format::from_release(release);
    fields.insert("n".into(), show.name.clone());
    fields.insert("id".into(), show.id.to_string());
    if let Some(year) = &show.year {
        fields.insert("y".into(), year.clone());
    }
    let found: Vec<&Episode> = if let Some((y, m, d)) = release.date {
        let date = format!("{y:04}-{m:02}-{d:02}");
        show.episodes.iter().filter(|e| e.airdate == date).take(1).collect()
    } else {
        let season = release.season.unwrap_or(1);
        release
            .episodes
            .iter()
            .filter_map(|n| show.episodes.iter().find(|e| e.season == season && e.number == Some(*n)))
            .collect()
    };
    let Some(first) = found.first() else {
        let which = fields.get("s00e00").or(fields.get("d")).cloned().unwrap_or_default();
        return Err(format!("{} has no episode {which} on TVmaze.", show.name));
    };
    let titles: Vec<&str> = found.iter().map(|e| e.title.as_str()).collect();
    fields.insert("t".into(), join_titles(&titles));
    if !first.airdate.is_empty() {
        fields.insert("d".into(), first.airdate.clone());
    }
    if release.date.is_some() {
        format::episode_fields(&mut fields, Some(first.season), &first.number.into_iter().collect::<Vec<_>>());
    }
    Ok(fields)
}

/// "Pilot (1)" and "Pilot (2)" as "Pilot (1-2)"... kept simple: the
/// titles joined with " & ", and once when they are all the same.
fn join_titles(titles: &[&str]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for title in titles {
        if !unique.contains(title) {
            unique.push(title);
        }
    }
    unique.join(" & ")
}

fn tmdb_movie(agent: &Agent, key: &str, title: &str, year: Option<u32>) -> Result<Fields, String> {
    // An API key goes in the query; a read access token (a JWT) as a bearer.
    let bearer = key.starts_with("eyJ").then_some(key);
    let auth = if bearer.is_some() { String::new() } else { format!("&api_key={}", http::encode_value(key)) };
    let search = |year: Option<u32>| -> Result<Value, String> {
        let year = year.map(|y| format!("&year={y}")).unwrap_or_default();
        let url = format!(
            "https://api.themoviedb.org/3/search/movie?query={}&include_adult=false{year}{auth}",
            http::encode_value(title)
        );
        let (status, value) = get_json(agent, &url, bearer).map_err(|e| e.to_string())?;
        match status {
            200 => Ok(value),
            401 => Err("TheMovieDB did not accept forkz's key.".into()),
            _ => Err(format!("TheMovieDB answered {status}.")),
        }
    };
    let mut results = search(year)?;
    if year.is_some() && results["results"].as_array().is_none_or(Vec::is_empty) {
        results = search(None)?;
    }
    read_movie(&results).ok_or_else(|| format!("TheMovieDB has no movie called \u{201c}{title}\u{201d}."))
}

/// The first result: its title, year, and number.
fn read_movie(results: &Value) -> Option<Fields> {
    let movie = results.get("results")?.as_array()?.first()?;
    let mut fields = Fields::new();
    fields.insert("n".into(), movie.get("title")?.as_str()?.to_string());
    if let Some(date) = movie.get("release_date").and_then(Value::as_str).filter(|d| d.len() >= 4) {
        fields.insert("y".into(), date[..4].to_string());
    }
    if let Some(id) = movie.get("id").and_then(Value::as_u64) {
        fields.insert("id".into(), id.to_string());
    }
    Some(fields)
}

/// The fields for each release (in order), looked up in `database`.
/// `progress` hears how many are done.
pub fn look_up(
    database: Database,
    releases: &[Release],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> Vec<Result<Fields, String>> {
    let agent = agent();
    let mut shows: HashMap<(String, Option<u32>), Result<Show, String>> = HashMap::new();
    let mut movies: HashMap<(String, Option<u32>), Result<Fields, String>> = HashMap::new();
    let key = tmdb_key();
    let mut out = Vec::with_capacity(releases.len());
    for (done, release) in releases.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            out.push(Err("Stopped.".into()));
            continue;
        }
        let result = match database {
            Database::FileName => Ok(format::from_release(release)),
            _ if release.title.is_empty() => Err("The name has no title to look up.".into()),
            Database::TvMaze if !release.is_episode() => {
                Err("The name has no season and episode (S01E02) or air date.".into())
            }
            Database::TvMaze => {
                let id = (release.title.to_lowercase(), release.year);
                let show = shows.entry(id).or_insert_with(|| tvmaze_show(&agent, &release.title, release.year));
                show.clone().and_then(|show| episode_fields(release, &show))
            }
            Database::Tmdb => match &key {
                None => Err(
                    "This copy of forkz was built without a TheMovieDB key (FORKZ_TMDB_API_KEY), so it cannot look up movies."
                        .into(),
                ),
                Some(key) => {
                    let id = (release.title.to_lowercase(), release.year);
                    let found =
                        movies.entry(id).or_insert_with(|| tmdb_movie(&agent, key, &release.title, release.year));
                    found.clone().map(|online| {
                        let mut fields = format::from_release(release);
                        fields.extend(online);
                        fields
                    })
                }
            },
        };
        out.push(result);
        progress(done + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::parse::parse;

    fn show() -> Show {
        let episodes = read_episodes(&serde_json::json!([
            {"season": 1, "number": 1, "name": "Pilot", "airdate": "2010-01-01"},
            {"season": 1, "number": 2, "name": "Second", "airdate": "2010-01-08"},
            {"season": 2, "number": 5, "name": "Who: Me?", "airdate": "2011-02-03"},
            {"season": 2, "number": null, "name": "Special", "airdate": "2011-12-24"}
        ]));
        Show { id: 7, name: "The Show".into(), year: Some("2010".into()), episodes }
    }

    #[test]
    fn matches_episodes() {
        let fields = episode_fields(&parse("the.show.s02e05.720p"), &show()).unwrap();
        assert_eq!(
            format::render("{n} ({y}) - {s00e00} - {t}", &fields).unwrap(),
            "The Show (2010) - S02E05 - Who - Me?"
        );
        assert_eq!(fields["d"], "2011-02-03");
        let double = episode_fields(&parse("show.s01e01e02"), &show()).unwrap();
        assert_eq!(double["t"], "Pilot & Second");
        let dated = episode_fields(&parse("show.2010.01.08"), &show()).unwrap();
        assert_eq!((dated["t"].as_str(), dated["s00e00"].as_str()), ("Second", "S01E02"));
        assert!(episode_fields(&parse("show.s09e09"), &show()).unwrap_err().contains("S09E09"));
    }

    #[test]
    fn picks_shows_and_movies() {
        let results = serde_json::json!([
            {"score": 0.9, "show": {"id": 1, "name": "Doctor Who", "premiered": "1963-11-23"}},
            {"score": 0.8, "show": {"id": 2, "name": "Doctor Who", "premiered": "2005-03-26"}}
        ]);
        assert_eq!(pick_show(&results, Some(2005)).map(|s| s.0), Some(2));
        assert_eq!(pick_show(&results, None).map(|s| s.0), Some(1));
        assert_eq!(pick_show(&serde_json::json!([]), None), None);
        let movie = read_movie(
            &serde_json::json!({"results": [{"id": 603, "title": "The Matrix", "release_date": "1999-03-30"}]}),
        )
        .unwrap();
        assert_eq!((movie["n"].as_str(), movie["y"].as_str(), movie["id"].as_str()), ("The Matrix", "1999", "603"));
        assert!(read_movie(&serde_json::json!({"results": []})).is_none());
    }

    /// TVmaze for real (no key needed): `cargo test -- --ignored tvmaze`.
    #[test]
    #[ignore]
    fn tvmaze_live() {
        let releases = [parse("Breaking.Bad.S01E01.720p"), parse("breaking bad 2x03")];
        let results = look_up(Database::TvMaze, &releases, &AtomicBool::new(false), &mut |_| {});
        let first = results[0].as_ref().unwrap();
        assert_eq!((first["n"].as_str(), first["t"].as_str()), ("Breaking Bad", "Pilot"));
        assert_eq!(results[1].as_ref().unwrap()["t"], "Bit by a Dead Bee");
    }

    /// TheMovieDB for real: needs FORKZ_TMDB_API_KEY; `cargo test -- --ignored tmdb_live`.
    #[test]
    #[ignore]
    fn tmdb_live() {
        let results = look_up(Database::Tmdb, &[parse("the.matrix.1999.1080p")], &AtomicBool::new(false), &mut |_| {});
        let movie = results[0].as_ref().unwrap();
        assert_eq!((movie["n"].as_str(), movie["y"].as_str(), movie["vf"].as_str()), ("The Matrix", "1999", "1080p"));
    }
}
