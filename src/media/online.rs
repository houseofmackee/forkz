//! Looking names up: TV episodes on TVmaze (free, no key) or TheMovieDB,
//! and movies on TheMovieDB (forkz's key, built in). Each series or movie
//! is asked for once, however many files belong to it. When several have
//! the name ("Doctor Who", 1963 and 2005), the user is asked which.

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::format::{self, Fields};
use super::parse::Release;
use crate::vfs::http::{self, Agent};

/// Where a Movie or Episode Name rule gets its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Database {
    /// What the file name and the file say (no lookup).
    #[default]
    FileName,
    /// TV episodes, on TVmaze.
    TvMaze,
    /// TV episodes, on TheMovieDB.
    TmdbTv,
    /// Movies, on TheMovieDB.
    Tmdb,
    /// Songs: their tags.
    Music,
    /// Photos: their EXIF (and where they were taken).
    Photos,
}

impl Database {
    pub fn label(self) -> &'static str {
        match self {
            Database::FileName => "the file name",
            Database::TvMaze => "TVmaze",
            Database::TmdbTv | Database::Tmdb => "TheMovieDB",
            Database::Music => "the songs\u{2019} tags",
            Database::Photos => "the photos\u{2019} details",
        }
    }

    /// Looks names up online.
    pub fn is_online(self) -> bool {
        matches!(self, Database::TvMaze | Database::TmdbTv | Database::Tmdb)
    }

    /// The files it names: videos and subtitles, songs, or photos.
    pub fn names(self, extension: &str) -> bool {
        use super::{local, parse};
        match self {
            Database::Music => local::is_audio(extension),
            Database::Photos => local::is_photo(extension),
            _ => parse::is_video(extension) || parse::is_subtitle(extension),
        }
    }

    /// The credit the database asks for, shown where its data is.
    pub fn credit(self) -> Option<&'static str> {
        match self {
            Database::TvMaze => Some("Episode data from TVmaze (tvmaze.com), CC BY-SA."),
            Database::TmdbTv | Database::Tmdb => {
                Some("This product uses the TMDB API but is not endorsed or certified by TMDB.")
            }
            _ => None,
        }
    }
}

/// Asks which of several matches is meant: (question, choices) to the
/// choice, or None to skip.
pub type Chooser<'a> = &'a mut dyn FnMut(&str, &[String]) -> Option<usize>;

/// Choices made before, by title (so each is asked once).
pub type Answers = Mutex<HashMap<String, u64>>;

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

/// A show or movie a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: u64,
    pub name: String,
    pub year: Option<String>,
    /// Told apart by: a country or network.
    pub detail: String,
    /// Its poster, and what it is about (for NFO files).
    pub poster: Option<String>,
    pub plot: Option<String>,
}

impl Candidate {
    fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(year) = &self.year {
            parts.push(year);
        }
        if !self.detail.is_empty() {
            parts.push(&self.detail);
        }
        if parts.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, parts.join(", ")) }
    }
}

/// "The Office!" and "the office" are the same name.
fn same_name(a: &str, b: &str) -> bool {
    let normal = |s: &str| {
        let lower: String = s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect();
        let lower = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        lower.strip_prefix("the ").map(str::to_string).unwrap_or(lower)
    };
    normal(a) == normal(b)
}

/// "series" stays "series"; "movie" becomes "movies".
fn plural(what: &str) -> String {
    if what.ends_with('s') { what.to_string() } else { format!("{what}s") }
}

/// The one meant: the year's when given, the only one with the name, or
/// the user's choice when several have it; else the best match.
fn decide(
    title: &str,
    year: Option<u32>,
    candidates: Vec<Candidate>,
    what: &str,
    source: &str,
    choose: Chooser,
    answers: &Answers,
) -> Result<Candidate, String> {
    if candidates.is_empty() {
        return Err(format!("{source} has no {what} called \u{201c}{title}\u{201d}."));
    }
    // Per title and year ("Doctor Who" and "Doctor Who 2005" can differ).
    let key = format!("{source}:{}:{}", title.to_lowercase(), year.map(|y| y.to_string()).unwrap_or_default());
    if let Some(id) = answers.lock().ok().and_then(|a| a.get(&key).copied())
        && let Some(found) = candidates.iter().find(|c| c.id == id)
    {
        return Ok(found.clone());
    }
    let mut pool: Vec<&Candidate> = candidates.iter().collect();
    if let Some(year) = year {
        let of_year: Vec<&Candidate> =
            pool.iter().copied().filter(|c| c.year.as_deref() == Some(&year.to_string())).collect();
        if !of_year.is_empty() {
            pool = of_year;
        }
    }
    let named: Vec<&Candidate> = pool.iter().copied().filter(|c| same_name(&c.name, title)).collect();
    let chosen = match named.len() {
        1 => named[0].clone(),
        0 if pool.len() == 1 || year.is_some() => pool[0].clone(),
        0 => pool[0].clone(),
        _ => {
            let labels: Vec<String> = named.iter().map(|c| c.label()).collect();
            let question =
                format!("Several {} are called \u{201c}{title}\u{201d} on {source}. Which is it?", plural(what));
            match choose(&question, &labels) {
                Some(i) if i < named.len() => named[i].clone(),
                _ => return Err(format!("Skipped: several {} are called \u{201c}{title}\u{201d}.", plural(what))),
            }
        }
    };
    if let Ok(mut answers) = answers.lock() {
        answers.insert(key, chosen.id);
    }
    Ok(chosen)
}

/// One show's episodes.
#[derive(Debug, Clone, Default)]
pub struct Show {
    pub id: u64,
    pub name: String,
    pub year: Option<String>,
    pub poster: Option<String>,
    pub plot: Option<String>,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub season: u32,
    pub number: Option<u32>,
    pub title: String,
    pub airdate: String,
    pub plot: Option<String>,
}

/// HTML ("<p>A man…</p>") as plain text.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in text.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").trim().to_string()
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string).filter(|s| !s.is_empty())
}

fn tvmaze_candidates(results: &Value) -> Vec<Candidate> {
    results
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|r| r.get("show"))
                .filter_map(|show| {
                    let country = show
                        .pointer("/network/country/code")
                        .or_else(|| show.pointer("/webChannel/country/code"))
                        .and_then(Value::as_str);
                    let network = show
                        .pointer("/network/name")
                        .or_else(|| show.pointer("/webChannel/name"))
                        .and_then(Value::as_str);
                    Some(Candidate {
                        id: show.get("id")?.as_u64()?,
                        name: text(show, "name")?,
                        year: text(show, "premiered").map(|d| d.chars().take(4).collect()),
                        detail: [network, country].into_iter().flatten().collect::<Vec<_>>().join(", "),
                        poster: show.pointer("/image/original").and_then(Value::as_str).map(str::to_string),
                        plot: text(show, "summary").map(|s| plain(&s)),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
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
                        title: text(e, "name").unwrap_or_default(),
                        airdate: text(e, "airdate").unwrap_or_default(),
                        plot: text(e, "summary").map(|s| plain(&s)),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tvmaze_show(agent: &Agent, release: &Release, choose: Chooser, answers: &Answers) -> Result<Show, String> {
    let url = format!("https://api.tvmaze.com/search/shows?q={}", http::encode_value(&release.title));
    let (status, results) = get_json(agent, &url, None).map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("TVmaze answered {status}."));
    }
    let show = decide(&release.title, release.year, tvmaze_candidates(&results), "series", "TVmaze", choose, answers)?;
    let url = format!("https://api.tvmaze.com/shows/{}/episodes?specials=1", show.id);
    let (status, list) = get_json(agent, &url, None).map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("TVmaze answered {status}."));
    }
    Ok(Show {
        id: show.id,
        name: show.name,
        year: show.year,
        poster: show.poster,
        plot: show.plot,
        episodes: read_episodes(&list),
    })
}

/// TheMovieDB: GET with forkz's key (a token as a bearer, a key in the query).
fn tmdb_get(agent: &Agent, key: &str, path_and_query: &str) -> Result<Value, String> {
    let bearer = key.starts_with("eyJ").then_some(key);
    let separator = if path_and_query.contains('?') { '&' } else { '?' };
    let auth = if bearer.is_some() { String::new() } else { format!("{separator}api_key={}", http::encode_value(key)) };
    let url = format!("https://api.themoviedb.org/3{path_and_query}{auth}");
    let (status, value) = get_json(agent, &url, bearer).map_err(|e| e.to_string())?;
    match status {
        200 => Ok(value),
        401 => Err("TheMovieDB did not accept forkz's key.".into()),
        404 => Err("TheMovieDB does not have it.".into()),
        _ => Err(format!("TheMovieDB answered {status}.")),
    }
}

fn tmdb_poster(value: &Value) -> Option<String> {
    text(value, "poster_path").map(|p| format!("https://image.tmdb.org/t/p/original{p}"))
}

fn tmdb_candidates(results: &Value, name_key: &str, date_key: &str) -> Vec<Candidate> {
    results
        .get("results")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|r| {
                    let original = text(r, if name_key == "title" { "original_title" } else { "original_name" });
                    let name = text(r, name_key)?;
                    Some(Candidate {
                        id: r.get("id")?.as_u64()?,
                        detail: original.filter(|o| *o != name).unwrap_or_default(),
                        name,
                        year: text(r, date_key).map(|d| d.chars().take(4).collect()),
                        poster: tmdb_poster(r),
                        plot: text(r, "overview"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tmdb_movie(
    agent: &Agent,
    key: &str,
    release: &Release,
    choose: Chooser,
    answers: &Answers,
) -> Result<Fields, String> {
    let query = format!("/search/movie?query={}&include_adult=false", http::encode_value(&release.title));
    let with_year = release.year.map(|y| format!("{query}&year={y}"));
    let mut found =
        tmdb_candidates(&tmdb_get(agent, key, with_year.as_deref().unwrap_or(&query))?, "title", "release_date");
    if found.is_empty() && with_year.is_some() {
        found = tmdb_candidates(&tmdb_get(agent, key, &query)?, "title", "release_date");
    }
    let movie = decide(&release.title, release.year, found, "movie", "TheMovieDB", choose, answers)?;
    let mut fields = Fields::new();
    fields.insert("n".into(), movie.name.clone());
    fields.insert("id".into(), movie.id.to_string());
    if let Some(year) = movie.year {
        fields.insert("y".into(), year);
    }
    if let Some(poster) = movie.poster {
        fields.insert("poster".into(), poster);
    }
    if let Some(plot) = movie.plot {
        fields.insert("plot".into(), plot);
    }
    Ok(fields)
}

/// A show on TheMovieDB, with the seasons asked for.
fn tmdb_show(
    agent: &Agent,
    key: &str,
    release: &Release,
    seasons: &mut HashMap<(u64, u32), Vec<Episode>>,
    choose: Chooser,
    answers: &Answers,
) -> Result<Show, String> {
    let query = format!("/search/tv?query={}&include_adult=false", http::encode_value(&release.title));
    let found = tmdb_candidates(&tmdb_get(agent, key, &query)?, "name", "first_air_date");
    let show = decide(&release.title, release.year, found, "series", "TheMovieDB", choose, answers)?;
    let season = release.season.unwrap_or(1);
    if let std::collections::hash_map::Entry::Vacant(slot) = seasons.entry((show.id, season)) {
        let value = tmdb_get(agent, key, &format!("/tv/{}/season/{season}", show.id))?;
        let episodes = value
            .get("episodes")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|e| Episode {
                        season,
                        number: e.get("episode_number").and_then(Value::as_u64).map(|n| n as u32),
                        title: text(e, "name").unwrap_or_default(),
                        airdate: text(e, "air_date").unwrap_or_default(),
                        plot: text(e, "overview"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        slot.insert(episodes);
    }
    let episodes = seasons.iter().filter(|((id, _), _)| *id == show.id).flat_map(|(_, e)| e.clone()).collect();
    Ok(Show { id: show.id, name: show.name, year: show.year, poster: show.poster, plot: show.plot, episodes })
}

/// A release's fields with a show's: its name, year, and the episodes'
/// titles and air date. A number without a season ("Show - 27", as anime
/// has) counts episodes from the first.
fn episode_fields(release: &Release, show: &Show, source: &str) -> Result<Fields, String> {
    let mut fields = format::from_release(release);
    fields.insert("n".into(), show.name.clone());
    fields.insert("id".into(), show.id.to_string());
    if let Some(year) = &show.year {
        fields.insert("y".into(), year.clone());
    }
    if let Some(poster) = &show.poster {
        fields.insert("poster".into(), poster.clone());
    }
    if let Some(plot) = &show.plot {
        fields.insert("show_plot".into(), plot.clone());
    }
    let absolute = release.season.is_none() && release.date.is_none();
    let found: Vec<&Episode> = if let Some((y, m, d)) = release.date {
        let date = format!("{y:04}-{m:02}-{d:02}");
        show.episodes.iter().filter(|e| e.airdate == date).take(1).collect()
    } else if absolute {
        let mut regular: Vec<&Episode> = show.episodes.iter().filter(|e| e.season > 0 && e.number.is_some()).collect();
        regular.sort_by_key(|e| (e.season, e.number));
        release.episodes.iter().filter_map(|n| regular.get((*n as usize).checked_sub(1)?).copied()).collect()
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
        return Err(format!("{} has no episode {which} on {source}.", show.name));
    };
    let titles: Vec<&str> = found.iter().map(|e| e.title.as_str()).collect();
    fields.insert("t".into(), join_titles(&titles));
    if !first.airdate.is_empty() {
        fields.insert("d".into(), first.airdate.clone());
    }
    if let Some(plot) = &first.plot {
        fields.insert("plot".into(), plot.clone());
    }
    if release.date.is_some() || absolute {
        let numbers: Vec<u32> = found.iter().filter_map(|e| e.number).collect();
        format::episode_fields(&mut fields, Some(first.season), &numbers);
    }
    if absolute {
        let numbers: Vec<String> = release.episodes.iter().map(|n| format!("{n:02}")).collect();
        fields.insert("absolute".into(), numbers.join("-"));
    }
    Ok(fields)
}

/// The titles joined with " & ", once when they are the same.
fn join_titles(titles: &[&str]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for title in titles {
        if !unique.contains(title) {
            unique.push(title);
        }
    }
    unique.join(" & ")
}

/// The online fields for each release (in order), looked up in
/// `database`. `progress` hears how many are done.
pub fn look_up(
    database: Database,
    releases: &[Release],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
    choose: Chooser,
    answers: &Answers,
) -> Vec<Result<Fields, String>> {
    let agent = agent();
    let mut shows: HashMap<(String, Option<u32>), Result<Show, String>> = HashMap::new();
    let mut movies: HashMap<(String, Option<u32>), Result<Fields, String>> = HashMap::new();
    let mut seasons: HashMap<(u64, u32), Vec<Episode>> = HashMap::new();
    let key = tmdb_key();
    let no_key = || {
        Err("This copy of forkz was built without a TheMovieDB key (FORKZ_TMDB_API_KEY), so it cannot look this up."
            .to_string())
    };
    let mut out = Vec::with_capacity(releases.len());
    for (done, release) in releases.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            out.push(Err("Stopped.".into()));
            continue;
        }
        let id = (release.title.to_lowercase(), release.year);
        let result = match database {
            _ if !database.is_online() => Ok(Fields::new()),
            _ if release.title.is_empty() => Err("The name has no title to look up.".into()),
            Database::TvMaze | Database::TmdbTv if !release.is_episode() => {
                Err("The name has no season and episode (S01E02), episode number, or air date.".into())
            }
            Database::TvMaze => {
                let show = shows.entry(id).or_insert_with(|| tvmaze_show(&agent, release, choose, answers));
                show.clone().and_then(|show| episode_fields(release, &show, "TVmaze"))
            }
            Database::TmdbTv => match &key {
                None => no_key(),
                Some(_) if release.date.is_some() || release.season.is_none() => {
                    Err("Names by air date or episode count need TVmaze.".into())
                }
                Some(key) => tmdb_show(&agent, key, release, &mut seasons, choose, answers)
                    .and_then(|show| episode_fields(release, &show, "TheMovieDB")),
            },
            _ => match &key {
                None => no_key(),
                Some(key) => {
                    let found = movies.entry(id).or_insert_with(|| tmdb_movie(&agent, key, release, choose, answers));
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
            {"season": 1, "number": 1, "name": "Pilot", "airdate": "2010-01-01", "summary": "<p>It starts.</p>"},
            {"season": 1, "number": 2, "name": "Second", "airdate": "2010-01-08"},
            {"season": 2, "number": 5, "name": "Who: Me?", "airdate": "2011-02-03"},
            {"season": 2, "number": null, "name": "Special", "airdate": "2011-12-24"},
            {"season": 2, "number": 1, "name": "Back", "airdate": "2011-01-01"}
        ]));
        Show { id: 7, name: "The Show".into(), year: Some("2010".into()), episodes, ..Show::default() }
    }

    #[test]
    fn matches_episodes() {
        let fields = episode_fields(&parse("the.show.s02e05.720p"), &show(), "TVmaze").unwrap();
        assert_eq!(
            format::render("{n} ({y}) - {s00e00} - {t}", &fields).unwrap(),
            "The Show (2010) - S02E05 - Who - Me?"
        );
        assert_eq!(fields["d"], "2011-02-03");
        let double = episode_fields(&parse("show.s01e01e02"), &show(), "TVmaze").unwrap();
        assert_eq!((double["t"].as_str(), double["plot"].as_str()), ("Pilot & Second", "It starts."));
        let dated = episode_fields(&parse("show.2010.01.08"), &show(), "TVmaze").unwrap();
        assert_eq!((dated["t"].as_str(), dated["s00e00"].as_str()), ("Second", "S01E02"));
        assert!(episode_fields(&parse("show.s09e09"), &show(), "TVmaze").unwrap_err().contains("S09E09"));
        // Counted from the first episode: the third is S02E01.
        let absolute = episode_fields(&parse("[Grp] The Show - 03"), &show(), "TVmaze").unwrap();
        assert_eq!(
            (absolute["s00e00"].as_str(), absolute["t"].as_str(), absolute["absolute"].as_str()),
            ("S02E01", "Back", "03")
        );
    }

    #[test]
    fn decides_between_matches() {
        let results = serde_json::json!([
            {"score": 0.9, "show": {"id": 1, "name": "Doctor Who", "premiered": "1963-11-23", "network": {"name": "BBC One", "country": {"code": "GB"}}}},
            {"score": 0.8, "show": {"id": 2, "name": "Doctor Who", "premiered": "2005-03-26"}},
            {"score": 0.5, "show": {"id": 3, "name": "Doctor Who Confidential", "premiered": "2005-03-26"}}
        ]);
        let candidates = tvmaze_candidates(&results);
        assert_eq!(candidates[0].label(), "Doctor Who (1963, BBC One, GB)");
        let answers = Answers::default();
        let mut never = |_: &str, _: &[String]| -> Option<usize> { panic!("not asked when the year says") };
        let pick = decide("Doctor Who", Some(2005), candidates.clone(), "series", "TVmaze", &mut never, &answers);
        assert_eq!(pick.unwrap().id, 2);
        let mut asked = Vec::new();
        let mut second = |q: &str, choices: &[String]| {
            asked.push((q.to_string(), choices.len()));
            Some(1)
        };
        let pick = decide("Doctor Who", None, candidates.clone(), "series", "TVmaze", &mut second, &answers);
        assert_eq!(pick.unwrap().id, 2);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, 2, "only the ones with that name");
        // Asked once: the answer is kept.
        let pick = decide("doctor who", None, candidates.clone(), "series", "TVmaze", &mut never, &answers);
        assert_eq!(pick.unwrap().id, 2);
        let mut skip = |_: &str, _: &[String]| None;
        let fresh = Answers::default();
        assert!(
            decide("Doctor Who", None, candidates, "series", "TVmaze", &mut skip, &fresh)
                .unwrap_err()
                .starts_with("Skipped")
        );
        let movie = tmdb_candidates(
            &serde_json::json!({"results": [{"id": 603, "title": "The Matrix", "original_title": "The Matrix", "release_date": "1999-03-30", "poster_path": "/p.jpg"}]}),
            "title",
            "release_date",
        );
        assert_eq!(
            (movie[0].year.as_deref(), movie[0].poster.as_deref()),
            (Some("1999"), Some("https://image.tmdb.org/t/p/original/p.jpg"))
        );
        assert!(same_name("The Office!", "office"));
    }

    /// TVmaze for real (no key needed): `cargo test -- --ignored tvmaze`.
    #[test]
    #[ignore]
    fn tvmaze_live() {
        let releases = [parse("Breaking.Bad.S01E01.720p"), parse("breaking bad 2x03")];
        let mut first = |_: &str, _: &[String]| Some(0);
        let results =
            look_up(Database::TvMaze, &releases, &AtomicBool::new(false), &mut |_| {}, &mut first, &Answers::default());
        let pilot = results[0].as_ref().unwrap();
        assert_eq!((pilot["n"].as_str(), pilot["t"].as_str()), ("Breaking Bad", "Pilot"));
        assert_eq!(results[1].as_ref().unwrap()["t"], "Bit by a Dead Bee");
    }

    /// TheMovieDB for real: needs FORKZ_TMDB_API_KEY; `cargo test -- --ignored tmdb_live`.
    #[test]
    #[ignore]
    fn tmdb_live() {
        let mut first = |_: &str, _: &[String]| Some(0);
        let answers = Answers::default();
        let movie = look_up(
            Database::Tmdb,
            &[parse("the.matrix.1999.1080p")],
            &AtomicBool::new(false),
            &mut |_| {},
            &mut first,
            &answers,
        );
        let movie = movie[0].as_ref().unwrap();
        assert_eq!((movie["n"].as_str(), movie["y"].as_str()), ("The Matrix", "1999"));
        assert!(movie["poster"].starts_with("https://image.tmdb.org/"));
        let tv = look_up(
            Database::TmdbTv,
            &[parse("Breaking.Bad.S01E01")],
            &AtomicBool::new(false),
            &mut |_| {},
            &mut first,
            &answers,
        );
        assert_eq!(tv[0].as_ref().unwrap()["t"], "Pilot");
    }
}
