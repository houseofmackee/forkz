//! Naming patterns, as FileBot has them: "{n} - {s00e00} - {t}" puts the
//! series name, "S02E05", and the episode title together. A field with no
//! value leaves nothing behind (and no empty "()" or doubled " - ").

use std::collections::BTreeMap;

use super::parse::Release;

/// Field values by name ("n", "s00e00").
pub type Fields = BTreeMap<String, String>;

/// Every field, and what it is (for the help text), by kind.
pub const FIELDS: &[(&str, &str)] = &[
    ("n", "series or movie name"),
    ("y", "year"),
    ("s", "season number"),
    ("e", "episode number (01)"),
    ("s00e00", "S01E02"),
    ("sxe", "1x02"),
    ("absolute", "episode counted from the first (anime)"),
    ("t", "episode title"),
    ("d", "air date (2024-05-01)"),
    ("id", "the database\u{2019}s number for it"),
    ("vf", "resolution (1080p, read from the file when it can be)"),
    ("source", "BluRay, WEB-DL, and so on"),
    ("vc", "video codec"),
    ("ac", "audio codec"),
    ("af", "audio channels (5.1)"),
    ("hdr", "HDR10 or DV"),
    ("duration", "length (1:52:03)"),
    ("minutes", "length in minutes"),
    ("group", "release group"),
    ("lang", "subtitle language (en)"),
    ("artist", "song artist"),
    ("albumartist", "album artist"),
    ("album", "album"),
    ("track", "track number (03)"),
    ("disc", "disc number"),
    ("title", "song title"),
    ("genre", "genre"),
    ("camera", "camera (Canon EOS R5)"),
    ("make", "camera maker"),
    ("lens", "lens"),
    ("iso", "ISO"),
    ("focal", "focal length (35mm)"),
    ("aperture", "aperture (f2.8)"),
    ("date", "when the photo was taken (2026-11-04)"),
    ("time", "and at what time (10.15.30)"),
    ("width", "width in pixels"),
    ("height", "height in pixels"),
    ("city", "town where the photo was taken"),
    ("region", "its state or region"),
    ("country", "its country"),
    ("place", "the town, or the place\u{2019}s name"),
    ("crc32", "CRC-32 of the file (1A2B3C4D)"),
    ("md5", "MD5 of the file"),
];

/// The fields a pattern uses ("{n} - {t}" uses n and t).
pub fn used(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        out.push(after[..close].trim().to_string());
        rest = &after[close + 1..];
    }
    out
}

/// Patterns to start from: (label, pattern).
pub const PRESETS: &[(&str, &str)] = &[
    ("Series - S01E02 - Title", "{n} - {s00e00} - {t}"),
    ("Series 1x02 Title", "{n} {sxe} {t}"),
    ("Series in season folders", "{n}/Season {s}/{n} - {s00e00} - {t}"),
    ("Movie (Year)", "{n} ({y})"),
    ("Movie (Year) [1080p]", "{n} ({y}) [{vf}]"),
    ("Movie in its own folder", "{n} ({y})/{n} ({y})"),
    ("Artist/Album/03 Title", "{artist}/{album}/{track} {title}"),
    ("Date Time Camera", "{date} {time} {camera}"),
];

fn pad(n: u32) -> String {
    format!("{n:02}")
}

/// The fields a release name gives by itself (no lookup).
pub fn from_release(release: &Release) -> Fields {
    let mut fields = Fields::new();
    let mut set = |name: &str, value: Option<String>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            fields.insert(name.to_string(), value);
        }
    };
    set("n", Some(release.title.clone()));
    set("y", release.year.map(|y| y.to_string()));
    set("vf", release.resolution.clone());
    set("source", release.source.clone());
    set("vc", release.video_codec.clone());
    set("ac", release.audio.clone());
    set("hdr", release.hdr.clone());
    set("group", release.group.clone());
    set("lang", release.language.clone());
    if let Some((y, m, d)) = release.date {
        set("d", Some(format!("{y:04}-{m:02}-{d:02}")));
    }
    episode_fields(&mut fields, release.season, &release.episodes);
    fields
}

/// s, e, s00e00, and sxe from a season and its episodes.
pub fn episode_fields(fields: &mut Fields, season: Option<u32>, episodes: &[u32]) {
    let Some(first) = episodes.first() else { return };
    let season = season.unwrap_or(1);
    fields.insert("s".into(), season.to_string());
    fields.insert("e".into(), episodes.iter().map(|e| pad(*e)).collect::<Vec<_>>().join("-"));
    fields.insert(
        "s00e00".into(),
        format!("S{}{}", pad(season), episodes.iter().map(|e| format!("E{}", pad(*e))).collect::<String>()),
    );
    let mut sxe = format!("{season}x{}", pad(*first));
    for e in &episodes[1..] {
        sxe.push_str(&format!("-{}", pad(*e)));
    }
    fields.insert("sxe".into(), sxe);
}

/// A value safe in a file name: "/" and ":" do not belong there.
fn safe(value: &str) -> String {
    value.replace(": ", " - ").replace([':', '/'], "-").replace(['\n', '\r', '\t'], " ")
}

/// Each folder of a name tidied on its own ("Show/Season /x" has an empty
/// season: "Show/Season/x").
fn tidy_path(text: &str) -> String {
    text.split('/').map(tidy).collect::<Vec<_>>().join("/")
}

/// The pattern with the fields filled in. Unknown fields are an error.
pub fn render(pattern: &str, fields: &Fields) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return Err("A \u{201c}{\u{201d} in the pattern has no \u{201c}}\u{201d}.".into());
        };
        let name = after[..close].trim();
        if !FIELDS.iter().any(|(f, _)| *f == name) {
            return Err(format!("The pattern has an unknown field: {{{name}}}."));
        }
        out.push_str(&safe(fields.get(name).map_or("", String::as_str)));
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(tidy_path(&out))
}

/// Removes what empty fields leave: "()", "[]", doubled separators, and
/// separators at either end.
fn tidy(text: &str) -> String {
    let mut text = text.to_string();
    loop {
        let before = text.clone();
        for empty in ["()", "[]", "( )", "[ ]"] {
            text = text.replace(empty, "");
        }
        text = text.replace(" -  - ", " - ").replace(" - - ", " - ").replace("  ", " ").replace("..", ".");
        if text == before {
            break;
        }
    }
    text.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '.' || c == '_').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::parse::parse;

    #[test]
    fn renders_patterns() {
        let mut fields = from_release(&parse("the.show.s02e05.1080p.web-dl.x264-GRP"));
        assert_eq!(render("{n} - {s00e00} - {t}", &fields).unwrap(), "The Show - S02E05");
        fields.insert("t".into(), "Who: Me?".into());
        assert_eq!(render("{n} - {s00e00} - {t}", &fields).unwrap(), "The Show - S02E05 - Who - Me?");
        assert_eq!(render("{n} {sxe} [{vf}] ({y})", &fields).unwrap(), "The Show 2x05 [1080p]");
        assert!(render("{nope}", &fields).is_err());
        assert!(render("{n", &fields).is_err());
        let movie = from_release(&parse("Movie.Name.2019.720p.BluRay"));
        assert_eq!(render("{n} ({y}) [{vf}]", &movie).unwrap(), "Movie Name (2019) [720p]");
        let mut double = Fields::new();
        episode_fields(&mut double, Some(1), &[1, 2]);
        assert_eq!((double["s00e00"].as_str(), double["sxe"].as_str()), ("S01E01E02", "1x01-02"));
    }
}
