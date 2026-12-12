//! What a release name says: "The.Show.S02E05.Title.1080p.WEB-DL.x264-GRP"
//! is the series "The Show", season 2, episode 5, in 1080p from the web,
//! encoded with x264 by GRP. Movies give a title and a year, daily shows a
//! date, and subtitles a language ("Movie.2019.en.srt").

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

/// Video files (the ones looked up and renamed with their subtitles).
pub const VIDEO: &[&str] =
    &["mkv", "mp4", "m4v", "avi", "mov", "wmv", "mpg", "mpeg", "ts", "m2ts", "webm", "flv", "ogm", "divx", "3gp"];

/// Subtitle files (renamed with their video).
pub const SUBTITLE: &[&str] = &["srt", "ass", "ssa", "sub", "idx", "vtt", "smi", "sup"];

pub fn is_video(extension: &str) -> bool {
    VIDEO.contains(&extension.to_ascii_lowercase().as_str())
}

pub fn is_subtitle(extension: &str) -> bool {
    SUBTITLE.contains(&extension.to_ascii_lowercase().as_str())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Release {
    /// The series or movie name, cleaned up ("The Show").
    pub title: String,
    pub year: Option<u32>,
    pub season: Option<u32>,
    /// One, or more for "S01E01E02".
    pub episodes: Vec<u32>,
    /// A daily show's air date (year, month, day).
    pub date: Option<(u32, u32, u32)>,
    /// "1080p".
    pub resolution: Option<String>,
    /// "BluRay", "WEB-DL".
    pub source: Option<String>,
    /// "x264", "HEVC".
    pub video_codec: Option<String>,
    /// "DDP5.1", "AAC".
    pub audio: Option<String>,
    /// "HDR10", "DV".
    pub hdr: Option<String>,
    /// The release group ("GRP").
    pub group: Option<String>,
    /// A subtitle's language code ("en"), and "forced" or "sdh" if marked.
    pub language: Option<String>,
    pub subtitle_kind: Option<String>,
}

impl Release {
    pub fn is_episode(&self) -> bool {
        !self.episodes.is_empty() || self.date.is_some()
    }
}

fn regex(pattern: &str) -> Regex {
    RegexBuilder::new(pattern).case_insensitive(true).build().expect("a valid pattern")
}

static EPISODE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|[^a-z0-9])s(\d{1,2})[ ._-]?e(\d{1,3})((?:[ ._-]?-?e\d{1,3})*)(?:[^a-z0-9]|$)"));
static CROSS: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^a-z0-9]|$)"));
static WORDS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|[^a-z0-9])season[ ._-]?(\d{1,2})[ ._-]+episode[ ._-]?(\d{1,3})(?:[^a-z0-9]|$)"));
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?:^|[^0-9])((?:19|20)\d{2})[ ._-](0[1-9]|1[0-2])[ ._-](0[1-9]|[12]\d|3[01])(?:[^0-9]|$)")
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|[^0-9])((?:19|20)\d{2})(?:[^0-9]|$)"));
static RESOLUTION: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|[^a-z0-9])(2160p|1080[pi]|720p|576[pi]|480[pi]|4k|uhd)(?:[^a-z0-9]|$)"));
static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:^|[^a-z0-9])(blu-?ray|bdrip|brrip|bdremux|remux|web-?dl|webrip|web|hdtv|pdtv|dvdrip|dvd|hdrip|amzn|nf|dsnp|hmax|atvp)(?:[^a-z0-9]|$)",
    )
});
static CODEC: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?:^|[^a-z0-9])(x\.?264|x\.?265|h\.?264|h\.?265|hevc|avc|av1|xvid|divx|vp9)(?:[^a-z0-9]|$)")
});
static AUDIO: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:^|[^a-z0-9])(ddp?[ .]?[257]\.?[01]|dd\+|e-?ac-?3|ac-?3|aac(?:[ .]?[257]\.?[01])?|dts-?hd(?:[ .-]?ma)?|dts-?x|dts|truehd|atmos|flac|opus|mp3)(?:[^a-z0-9]|$)",
    )
});
static HDR: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|[^a-z0-9])(hdr10\+|hdr10|hdr|dv|dovi|dolby[ .]?vision)(?:[^a-z0-9]|$)"));
/// Words that end the title when nothing else does.
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:^|[^a-z0-9])(proper|repack|internal|extended|unrated|remastered|directors[ .]cut|limited|complete|multi|subbed|dubbed|10bit|8bit)(?:[^a-z0-9]|$)",
    )
});
static GROUP: LazyLock<Regex> = LazyLock::new(|| regex(r"-([a-z0-9]{2,15})(?:\[[^\]]*\])?$"));
/// "[Group] " at the start, as anime releases have.
static LEADING_TAG: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*\[[^\]]*\]\s*"));

/// Languages for subtitle names: the codes and names used, and the code
/// forkz writes (ISO 639-1).
const LANGUAGES: &[(&str, &[&str])] = &[
    ("en", &["en", "eng", "english"]),
    ("de", &["de", "ger", "deu", "german", "deutsch"]),
    ("fr", &["fr", "fre", "fra", "french", "francais"]),
    ("es", &["es", "spa", "spanish", "espanol"]),
    ("it", &["it", "ita", "italian"]),
    ("pt", &["pt", "por", "portuguese"]),
    ("pt-BR", &["pt-br", "pob", "brazilian"]),
    ("nl", &["nl", "dut", "nld", "dutch"]),
    ("sv", &["sv", "swe", "swedish"]),
    ("da", &["da", "dan", "danish"]),
    ("no", &["no", "nor", "norwegian", "nb"]),
    ("fi", &["fi", "fin", "finnish"]),
    ("pl", &["pl", "pol", "polish"]),
    ("cs", &["cs", "cze", "ces", "czech"]),
    ("hu", &["hu", "hun", "hungarian"]),
    ("ro", &["ro", "rum", "ron", "romanian"]),
    ("el", &["el", "gre", "ell", "greek"]),
    ("tr", &["tr", "tur", "turkish"]),
    ("ru", &["ru", "rus", "russian"]),
    ("uk", &["uk", "ukr", "ukrainian"]),
    ("ar", &["ar", "ara", "arabic"]),
    ("he", &["he", "heb", "hebrew"]),
    ("hi", &["hi", "hin", "hindi"]),
    ("ja", &["ja", "jpn", "japanese"]),
    ("ko", &["ko", "kor", "korean"]),
    ("zh", &["zh", "chi", "zho", "chinese"]),
    ("th", &["th", "tha", "thai"]),
    ("vi", &["vi", "vie", "vietnamese"]),
    ("id", &["id", "ind", "indonesian"]),
];

/// The language code for "en", "eng", or "English" (None if unknown).
pub fn language_code(word: &str) -> Option<&'static str> {
    let word = word.to_ascii_lowercase();
    LANGUAGES.iter().find(|(_, names)| names.contains(&word.as_str())).map(|(code, _)| *code)
}

/// The languages offered for subtitle downloads: (code, English name).
pub fn languages() -> Vec<(&'static str, String)> {
    LANGUAGES
        .iter()
        .map(|(code, names)| {
            let name = names.iter().rev().find(|n| n.len() > 3).copied().unwrap_or(code);
            let mut chars = name.chars();
            let name = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
            (*code, if *code == "pt-BR" { "Portuguese (Brazil)".to_string() } else { name })
        })
        .collect()
}

/// A subtitle name's language and kind from its last parts:
/// "Movie.en.forced" gives ("Movie", Some("en"), Some("forced")).
pub fn split_language(stem: &str) -> (&str, Option<&'static str>, Option<&'static str>) {
    let mut rest = stem;
    let mut kind = None;
    let mut language = None;
    for _ in 0..2 {
        let Some(dot) = rest.rfind(['.', '_']) else { break };
        let word = &rest[dot + 1..];
        let lower = word.to_ascii_lowercase();
        if kind.is_none() && language.is_none() && matches!(lower.as_str(), "forced" | "sdh" | "cc" | "hi") {
            kind = Some(match lower.as_str() {
                "forced" => "forced",
                "sdh" => "sdh",
                "cc" => "cc",
                _ => "hi",
            });
            rest = &rest[..dot];
        } else if language.is_none()
            && let Some(code) = language_code(word)
        {
            language = Some(code);
            rest = &rest[..dot];
        } else {
            break;
        }
    }
    (rest, language, kind)
}

/// The first match of `pattern` in `text`: (start of the match, group 1).
fn first<'a>(pattern: &Regex, text: &'a str) -> Option<(usize, &'a str)> {
    let captures = pattern.captures(text)?;
    let group = captures.get(1)?;
    Some((captures.get(0)?.start(), group.as_str()))
}

fn normal_resolution(value: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "4k" | "uhd" => "2160p".into(),
        other => other.to_string(),
    }
}

fn normal_source(value: &str) -> String {
    match value.to_ascii_lowercase().replace('-', "").as_str() {
        "bluray" => "BluRay".into(),
        "bdrip" => "BDRip".into(),
        "brrip" => "BRRip".into(),
        "remux" | "bdremux" => "Remux".into(),
        "webdl" => "WEB-DL".into(),
        "webrip" => "WEBRip".into(),
        "web" | "amzn" | "nf" | "dsnp" | "hmax" | "atvp" => "WEB".into(),
        "hdtv" => "HDTV".into(),
        "pdtv" => "PDTV".into(),
        "dvdrip" => "DVDRip".into(),
        "dvd" => "DVD".into(),
        "hdrip" => "HDRip".into(),
        _ => value.to_string(),
    }
}

fn normal_codec(value: &str) -> String {
    match value.to_ascii_lowercase().replace('.', "").as_str() {
        "x264" => "x264".into(),
        "x265" => "x265".into(),
        "h264" | "avc" => "H.264".into(),
        "h265" | "hevc" => "HEVC".into(),
        "av1" => "AV1".into(),
        "xvid" => "XviD".into(),
        "divx" => "DivX".into(),
        "vp9" => "VP9".into(),
        _ => value.to_string(),
    }
}

fn normal_audio(value: &str) -> String {
    let compact = value.to_ascii_uppercase().replace([' ', '-'], "");
    match compact.as_str() {
        "DD+" => "DDP".into(),
        "EAC3" => "EAC3".into(),
        "AC3" => "AC3".into(),
        "TRUEHD" => "TrueHD".into(),
        "ATMOS" => "Atmos".into(),
        "FLAC" => "FLAC".into(),
        "OPUS" => "Opus".into(),
        "DTSX" => "DTS:X".into(),
        _ if compact.starts_with("DTSHD") => "DTS-HD MA".into(),
        // "DDP5.1", "DD5.1", "AAC2.0": the channels with a dot.
        _ => {
            let (name, channels): (String, String) = compact.chars().partition(|c| c.is_ascii_alphabetic());
            let channels = channels.replace('.', "");
            if channels.len() == 2 { format!("{name}{}.{}", &channels[..1], &channels[1..]) } else { name }
        }
    }
}

fn normal_hdr(value: &str) -> String {
    match value.to_ascii_lowercase().replace([' ', '.'], "").as_str() {
        "hdr10+" => "HDR10+".into(),
        "hdr10" => "HDR10".into(),
        "hdr" => "HDR".into(),
        _ => "DV".into(),
    }
}

/// "the.show_name - " to "The Show Name": separators to spaces, trimmed,
/// and words capitalized when the name is all lowercase.
fn clean_title(raw: &str) -> String {
    let spaced: String = raw.chars().map(|c| if c == '.' || c == '_' { ' ' } else { c }).collect();
    let mut title = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    // Leftover separators and brackets at the end ("Name -", "Name (").
    loop {
        let trimmed = title.trim_end_matches([' ', '-', '(', '[', '{', ',', '+']).to_string();
        if trimmed == title {
            break;
        }
        title = trimmed;
    }
    let title = title.trim_start_matches([' ', '-', ')', ']']).to_string();
    if title.chars().any(char::is_uppercase) {
        return title;
    }
    title
        .split(' ')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Reads a file name without its extension.
pub fn parse(stem: &str) -> Release {
    let mut release = Release::default();
    let (stem, language, kind) = split_language(stem);
    release.language = language.map(str::to_string);
    release.subtitle_kind = kind.map(str::to_string);
    // An anime-style "[Group] " prefix: the group, not part of the title.
    let mut text = stem;
    if let Some(tag) = LEADING_TAG.find(text) {
        let inner = tag.as_str().trim().trim_start_matches('[').trim_end_matches(']');
        release.group = Some(inner.to_string());
        text = &text[tag.end()..];
    }
    // Where the title ends: the first marker found.
    let mut end = text.len();
    if let Some(captures) = EPISODE.captures(text).or_else(|| WORDS.captures(text)).or_else(|| CROSS.captures(text)) {
        let whole = captures.get(0).expect("a match");
        end = end.min(whole.start());
        release.season = captures[1].parse().ok();
        release.episodes.push(captures[2].parse().unwrap_or(0));
        if let Some(more) = captures.get(3) {
            for number in more.as_str().split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()) {
                if let Ok(n) = number.parse::<u32>() {
                    // "E01-E03" is a range.
                    let last = release.episodes.last().copied().unwrap_or(n);
                    if more.as_str().contains('-') && n > last + 1 && n - last < 10 {
                        release.episodes.extend(last + 1..=n);
                    } else if !release.episodes.contains(&n) {
                        release.episodes.push(n);
                    }
                }
            }
        }
    }
    if let Some(captures) = DATE.captures(text) {
        let (y, m, d) = (captures[1].parse().ok(), captures[2].parse().ok(), captures[3].parse().ok());
        if let (Some(y), Some(m), Some(d)) = (y, m, d) {
            if release.episodes.is_empty() {
                release.date = Some((y, m, d));
            }
            end = end.min(captures.get(0).expect("a match").start());
        }
    }
    let mut quality_start = text.len();
    for (pattern, slot) in [(&*RESOLUTION, 0), (&*SOURCE, 1), (&*CODEC, 2), (&*AUDIO, 3), (&*HDR, 4), (&*OTHER, 5)] {
        if let Some((at, value)) = first(pattern, text) {
            // "HDR" or "Web" early in a title ("Web of Lies") is a word.
            if slot != 0 && slot != 2 && at < 3 {
                continue;
            }
            quality_start = quality_start.min(at);
            match slot {
                0 => release.resolution = Some(normal_resolution(value)),
                1 => release.source = Some(normal_source(value)),
                2 => release.video_codec = Some(normal_codec(value)),
                3 => release.audio = Some(normal_audio(value)),
                4 => release.hdr = Some(normal_hdr(value)),
                _ => {}
            }
        }
    }
    end = end.min(quality_start);
    // A year: the last one before the end that leaves a title ("2001 A
    // Space Odyssey 1968" is from 1968).
    let mut year_at = None;
    for captures in YEAR.captures_iter(&text[..end.min(text.len())]) {
        let group = captures.get(1).expect("a group");
        if group.start() > 0 {
            year_at = Some((captures.get(0).expect("a match").start(), group.as_str()));
        }
    }
    if let Some((at, year)) = year_at {
        release.year = year.parse().ok();
        end = end.min(at);
    }
    // "Title (2019)", "Title [1080p]": brackets end the title too.
    if let Some(at) = text[..end].find(['(', '[']).filter(|&at| at > 0) {
        end = end.min(at);
    }
    if release.group.is_none()
        && quality_start < text.len()
        && let Some(captures) = GROUP.captures(text)
    {
        release.group = Some(captures[1].to_string());
    }
    release.title = clean_title(&text[..end]);
    // Anime-style "Title - 01": an episode number after a dash.
    if release.episodes.is_empty()
        && release.date.is_none()
        && let Some((title, number)) = release.title.rsplit_once(" - ")
        && let Ok(n) = number.trim().parse::<u32>()
        && number.trim().len() <= 3
    {
        release.episodes.push(n);
        release.title = title.trim().to_string();
    }
    release
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_episodes() {
        let r = parse("The.Show.S02E05.The.Title.1080p.WEB-DL.DDP5.1.x264-GRP");
        assert_eq!(r.title, "The Show");
        assert_eq!((r.season, r.episodes.clone()), (Some(2), vec![5]));
        assert_eq!(r.resolution.as_deref(), Some("1080p"));
        assert_eq!(r.source.as_deref(), Some("WEB-DL"));
        assert_eq!(r.audio.as_deref(), Some("DDP5.1"));
        assert_eq!(r.video_codec.as_deref(), Some("x264"));
        assert_eq!(r.group.as_deref(), Some("GRP"));

        let r = parse("show name - 1x03 - pilot");
        assert_eq!((r.title.as_str(), r.season, r.episodes.clone()), ("Show Name", Some(1), vec![3]));
        let r = parse("Doctor.Who.2005.S10E01E02.720p.HDTV.HEVC");
        assert_eq!((r.title.as_str(), r.year, r.episodes.clone()), ("Doctor Who", Some(2005), vec![1, 2]));
        assert_eq!(r.video_codec.as_deref(), Some("HEVC"));
        let r = parse("Show S01E01-E03 1080p");
        assert_eq!(r.episodes, [1, 2, 3]);
        let r = parse("Late.Show.2024.05.01.Guest.Name.720p.WEB.h264");
        assert_eq!((r.title.as_str(), r.date), ("Late Show", Some((2024, 5, 1))));
        assert!(r.is_episode());
        let r = parse("[SubGroup] Some Anime - 07 [1080p]");
        assert_eq!(
            (r.title.as_str(), r.episodes.clone(), r.group.as_deref()),
            ("Some Anime", vec![7], Some("SubGroup"))
        );
        let r = parse("Show Season 3 Episode 12");
        assert_eq!((r.title.as_str(), r.season, r.episodes.clone()), ("Show", Some(3), vec![12]));
    }

    #[test]
    fn reads_movies() {
        let r = parse("The.Matrix.1999.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.Atmos-GRP");
        assert_eq!((r.title.as_str(), r.year), ("The Matrix", Some(1999)));
        assert_eq!(r.resolution.as_deref(), Some("2160p"));
        assert_eq!(r.hdr.as_deref(), Some("HDR"));
        assert!(!r.is_episode());
        let r = parse("2001.A.Space.Odyssey.1968.1080p");
        assert_eq!((r.title.as_str(), r.year), ("2001 A Space Odyssey", Some(1968)));
        let r = parse("Blade Runner 2049 (2017)");
        assert_eq!((r.title.as_str(), r.year), ("Blade Runner 2049", Some(2017)));
        let r = parse("my_home_video");
        assert_eq!((r.title.as_str(), r.year), ("My Home Video", None));
        let r = parse("Web of Lies 2020 720p");
        assert_eq!(r.title, "Web of Lies");
    }

    #[test]
    fn reads_subtitle_languages() {
        assert_eq!(split_language("Movie.2019.en"), ("Movie.2019", Some("en"), None));
        assert_eq!(split_language("Movie.2019.English.forced"), ("Movie.2019", Some("en"), Some("forced")));
        assert_eq!(split_language("Movie.2019"), ("Movie.2019", None, None));
        let r = parse("The.Show.S01E01.ger");
        assert_eq!((r.title.as_str(), r.language.as_deref()), ("The Show", Some("de")));
        assert_eq!(language_code("Deutsch"), Some("de"));
        assert!(languages().iter().any(|(c, n)| *c == "en" && n == "English"));
    }
}
