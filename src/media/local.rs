//! What files say about themselves, for naming: a video's resolution,
//! codecs, channels, and length (read from MP4/MOV and Matroska headers,
//! not guessed from the name), a song's tags (ID3, MP4, FLAC, and Ogg),
//! a photo's camera, lens, settings, and place (EXIF, and the town its GPS
//! position is in), and checksums.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::format::Fields;

pub const AUDIO: &[&str] = &["mp3", "m4a", "m4b", "aac", "flac", "ogg", "oga", "opus", "alac"];
pub const PHOTOS: &[&str] = &[
    "jpg", "jpeg", "heic", "heif", "png", "tif", "tiff", "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "webp",
];

pub fn is_audio(extension: &str) -> bool {
    AUDIO.contains(&extension.to_ascii_lowercase().as_str())
}

pub fn is_photo(extension: &str) -> bool {
    PHOTOS.contains(&extension.to_ascii_lowercase().as_str())
}

fn extension_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// What the file says (nothing if it cannot be read).
pub fn read(path: &Path) -> Fields {
    let extension = extension_of(path);
    let result = if super::parse::is_video(&extension) {
        video(path)
    } else if is_audio(&extension) {
        audio(path)
    } else if is_photo(&extension) {
        Ok(photo(path))
    } else {
        Ok(Fields::new())
    };
    result.unwrap_or_default()
}

// ---- Video ----

/// What a video's tracks are.
#[derive(Debug, Default, Clone, PartialEq)]
struct Tracks {
    width: u32,
    height: u32,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    channels: u32,
    seconds: f64,
}

fn video(path: &Path) -> io::Result<Fields> {
    let mut file = File::open(path)?;
    let mut magic = [0u8; 12];
    file.read_exact(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    let size = file.metadata()?.len();
    let tracks = if magic[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        let mut tracks = Tracks::default();
        matroska(&mut file, 0, size, &mut tracks, &mut Track::default(), 0)?;
        tracks
    } else if &magic[4..8] == b"ftyp" || &magic[4..8] == b"moov" || &magic[4..8] == b"mdat" || &magic[4..8] == b"wide" {
        let mut mp4 = Mp4::default();
        mp4_boxes(&mut file, 0, size, &mut mp4, 0)?;
        mp4.tracks
    } else {
        return Ok(Fields::new());
    };
    Ok(video_fields(&tracks))
}

fn video_fields(tracks: &Tracks) -> Fields {
    let mut fields = Fields::new();
    if tracks.width > 0 && tracks.height > 0 {
        fields.insert("vf".into(), resolution(tracks.width, tracks.height));
        fields.insert("width".into(), tracks.width.to_string());
        fields.insert("height".into(), tracks.height.to_string());
    }
    if let Some(codec) = &tracks.video_codec {
        fields.insert("vc".into(), codec.clone());
    }
    if let Some(codec) = &tracks.audio_codec {
        fields.insert("ac".into(), codec.clone());
    }
    if tracks.channels > 0 {
        fields.insert("af".into(), channels(tracks.channels));
    }
    if tracks.seconds > 0.0 {
        fields.insert("duration".into(), duration(tracks.seconds));
        fields.insert("minutes".into(), format!("{}", (tracks.seconds / 60.0).round() as u64));
    }
    fields
}

/// "1080p" from the picture size (wide films are less tall).
pub fn resolution(width: u32, height: u32) -> String {
    match (width, height) {
        (w, h) if w >= 3200 || h >= 1600 => "2160p",
        (w, h) if w >= 1800 || h >= 900 => "1080p",
        (w, h) if w >= 1200 || h >= 650 => "720p",
        (_, h) if h >= 560 => "576p",
        (_, h) if h >= 400 => "480p",
        (_, h) => return format!("{h}p"),
    }
    .to_string()
}

fn channels(count: u32) -> String {
    match count {
        1 => "1.0".into(),
        2 => "2.0".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n}ch"),
    }
}

/// "1:52:03" or "42:10".
fn duration(seconds: f64) -> String {
    let total = seconds.round() as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn read_bytes(file: &mut File, at: u64, len: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut buffer = vec![0; len];
    file.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn be16(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 2).map_or(0, |s| u16::from_be_bytes([s[0], s[1]]) as u32)
}

fn be32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| u64::from_be_bytes(s.try_into().expect("8 bytes")))
}

#[derive(Debug, Default)]
struct Mp4 {
    tracks: Tracks,
    /// The handler of the track being read: "vide" or "soun".
    handler: [u8; 4],
    /// Song tags (iTunes-style "ilst").
    tags: Fields,
}

fn mp4_video_codec(format: &[u8]) -> Option<&'static str> {
    Some(match format {
        b"avc1" | b"avc3" => "H.264",
        b"hvc1" | b"hev1" => "HEVC",
        b"av01" => "AV1",
        b"vp09" => "VP9",
        b"mp4v" => "MPEG-4",
        b"apcn" | b"apch" | b"apcs" | b"apco" | b"ap4h" => "ProRes",
        _ => return None,
    })
}

fn mp4_audio_codec(format: &[u8]) -> Option<&'static str> {
    Some(match format {
        b"mp4a" => "AAC",
        b"ac-3" => "AC3",
        b"ec-3" => "EAC3",
        b"alac" => "ALAC",
        b"Opus" => "Opus",
        b"fLaC" => "FLAC",
        b".mp3" => "MP3",
        b"dtsc" | b"dtsh" | b"dtsl" => "DTS",
        _ => return None,
    })
}

/// Walks MP4 boxes between `start` and `end`.
fn mp4_boxes(file: &mut File, start: u64, end: u64, mp4: &mut Mp4, depth: u32) -> io::Result<()> {
    let mut at = start;
    while at + 8 <= end && depth < 8 {
        let header = read_bytes(file, at, 8)?;
        let mut size = be32(&header, 0) as u64;
        let kind: [u8; 4] = header[4..8].try_into().expect("4 bytes");
        let mut content = at + 8;
        if size == 1 {
            size = be64(&read_bytes(file, at + 8, 8)?, 0);
            content += 8;
        } else if size == 0 {
            size = end - at;
        }
        if size < 8 || at + size > end {
            break;
        }
        let box_end = at + size;
        let small = |file: &mut File, cap: u64| read_bytes(file, content, (box_end - content).min(cap) as usize);
        match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"udta" | b"ilst" => {
                if &kind == b"trak" {
                    mp4.handler = [0; 4];
                }
                mp4_boxes(file, content, box_end, mp4, depth + 1)?;
            }
            // "meta" has a version and flags first (in "udta").
            b"meta" => mp4_boxes(file, content + 4, box_end, mp4, depth + 1)?,
            b"mvhd" => {
                let b = small(file, 40)?;
                let (scale, length) =
                    if b[0] == 1 { (be32(&b, 20), be64(&b, 24)) } else { (be32(&b, 12), be32(&b, 16) as u64) };
                if scale > 0 {
                    mp4.tracks.seconds = length as f64 / scale as f64;
                }
            }
            b"hdlr" => {
                let b = small(file, 12)?;
                if let Some(handler) = b.get(8..12) {
                    mp4.handler.copy_from_slice(handler);
                }
            }
            b"tkhd" => {
                let b = small(file, 96)?;
                let at = if b[0] == 1 { 88 } else { 76 };
                let (w, h) = (be32(&b, at) >> 16, be32(&b, at + 4) >> 16);
                if w > 0 && h > 0 && w >= mp4.tracks.width {
                    mp4.tracks.width = w;
                    mp4.tracks.height = h;
                }
            }
            b"stsd" => {
                let b = small(file, 64)?;
                let format = b.get(12..16).unwrap_or_default();
                match &mp4.handler {
                    b"vide" if mp4.tracks.video_codec.is_none() => {
                        mp4.tracks.video_codec = mp4_video_codec(format).map(str::to_string);
                    }
                    b"soun" if mp4.tracks.audio_codec.is_none() => {
                        mp4.tracks.audio_codec = mp4_audio_codec(format).map(str::to_string);
                        mp4.tracks.channels = be16(&b, 8 + 24);
                    }
                    _ => {}
                }
            }
            // A tag in "ilst": its value is in a "data" box inside.
            _ if depth >= 2 && size < 1 << 20 => {
                let b = small(file, 4096)?;
                if be32(&b, 0) as usize <= b.len() && b.get(4..8) == Some(b"data") {
                    let value = &b[16..be32(&b, 0) as usize];
                    let text = || String::from_utf8_lossy(value).trim().to_string();
                    let number = |at: usize| be16(value, at);
                    let key = match &kind {
                        [0xA9, b'n', b'a', b'm'] => Some(("title", text())),
                        [0xA9, b'A', b'R', b'T'] => Some(("artist", text())),
                        b"aART" => Some(("albumartist", text())),
                        [0xA9, b'a', b'l', b'b'] => Some(("album", text())),
                        [0xA9, b'd', b'a', b'y'] => Some(("y", text().chars().take(4).collect())),
                        [0xA9, b'g', b'e', b'n'] => Some(("genre", text())),
                        b"trkn" if number(2) > 0 => Some(("track", format!("{:02}", number(2)))),
                        b"disk" if number(2) > 0 => Some(("disc", number(2).to_string())),
                        _ => None,
                    };
                    if let Some((key, value)) = key.filter(|(_, v)| !v.is_empty()) {
                        mp4.tags.insert(key.into(), value);
                    }
                }
            }
            _ => {}
        }
        at = box_end;
    }
    Ok(())
}

/// A Matroska track being read.
#[derive(Debug, Default)]
struct Track {
    kind: u64,
    codec: String,
    width: u32,
    height: u32,
    channels: u32,
}

/// An EBML number: its value and length (`id`: with the length bits).
fn vint(file: &mut File, at: u64, id: bool) -> io::Result<(u64, u64)> {
    let first = read_bytes(file, at, 1)?[0];
    let length = first.leading_zeros() as u64 + 1;
    if length > 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not EBML"));
    }
    let rest = read_bytes(file, at + 1, length as usize - 1)?;
    let mut value = if id { first as u64 } else { (first as u16 & (0xFF >> length)) as u64 };
    for byte in rest {
        value = value << 8 | byte as u64;
    }
    // All ones: the size is not known.
    if !id && value == (1u64 << (7 * length)) - 1 {
        value = u64::MAX;
    }
    Ok((value, length))
}

fn matroska_codec(id: &str) -> Option<&'static str> {
    Some(match id {
        "V_MPEG4/ISO/AVC" => "H.264",
        "V_MPEGH/ISO/HEVC" => "HEVC",
        "V_AV1" => "AV1",
        "V_VP9" => "VP9",
        "V_VP8" => "VP8",
        "V_MPEG4/ISO/ASP" => "MPEG-4",
        "V_MPEG2" => "MPEG-2",
        "A_AC3" => "AC3",
        "A_EAC3" => "EAC3",
        "A_DTS" => "DTS",
        "A_TRUEHD" => "TrueHD",
        "A_FLAC" => "FLAC",
        "A_OPUS" => "Opus",
        "A_VORBIS" => "Vorbis",
        "A_MPEG/L3" => "MP3",
        id if id.starts_with("A_AAC") => "AAC",
        id if id.starts_with("A_PCM") => "PCM",
        _ => return None,
    })
}

/// Walks Matroska elements between `start` and `end`, stopping at the
/// first cluster once the tracks are known (the rest is the video).
fn matroska(
    file: &mut File,
    start: u64,
    end: u64,
    tracks: &mut Tracks,
    track: &mut Track,
    depth: u32,
) -> io::Result<bool> {
    let mut at = start;
    let mut scale = 1_000_000u64;
    while at < end && depth < 6 {
        let (id, id_length) = vint(file, at, true)?;
        let (size, size_length) = vint(file, at + id_length, false)?;
        let content = at + id_length + size_length;
        let element_end = if size == u64::MAX { end } else { content.saturating_add(size).min(end) };
        let uint = |file: &mut File| -> io::Result<u64> {
            let b = read_bytes(file, content, size.min(8) as usize)?;
            Ok(b.iter().fold(0u64, |v, x| v << 8 | *x as u64))
        };
        match id {
            // Segment, Info, Tracks, Video, Audio: look inside.
            0x18538067 | 0x1549A966 | 0x1654AE6B | 0xE0 | 0xE1 => {
                if matroska(file, content, element_end, tracks, track, depth + 1)? {
                    return Ok(true);
                }
            }
            0xAE => {
                let mut entry = Track::default();
                matroska(file, content, element_end, tracks, &mut entry, depth + 1)?;
                let codec = matroska_codec(&entry.codec).map(str::to_string);
                match entry.kind {
                    1 if tracks.video_codec.is_none() => {
                        tracks.video_codec = codec;
                        tracks.width = entry.width;
                        tracks.height = entry.height;
                    }
                    2 if tracks.audio_codec.is_none() => {
                        tracks.audio_codec = codec;
                        tracks.channels = entry.channels;
                    }
                    _ => {}
                }
            }
            0x2AD7B1 => scale = uint(file)?,
            0x4489 => {
                let b = read_bytes(file, content, size.min(8) as usize)?;
                let ticks = match b.len() {
                    4 => f32::from_be_bytes(b[..4].try_into().expect("4")) as f64,
                    8 => f64::from_be_bytes(b[..8].try_into().expect("8")),
                    _ => 0.0,
                };
                tracks.seconds = ticks * scale as f64 / 1e9;
            }
            0x83 => track.kind = uint(file)?,
            0x86 => {
                let b = read_bytes(file, content, size.min(64) as usize)?;
                track.codec = String::from_utf8_lossy(&b).trim_end_matches('\0').to_string();
            }
            0xB0 => track.width = uint(file)? as u32,
            0xBA => track.height = uint(file)? as u32,
            0x9F => track.channels = uint(file)? as u32,
            // A cluster: the tracks have been read.
            0x1F43B675 if tracks.video_codec.is_some() || tracks.audio_codec.is_some() => return Ok(true),
            _ => {}
        }
        if size == u64::MAX {
            break;
        }
        at = element_end;
    }
    Ok(false)
}

// ---- Music ----

fn audio(path: &Path) -> io::Result<Fields> {
    let mut file = File::open(path)?;
    let mut magic = [0u8; 12];
    let read = file.read(&mut magic)?;
    let magic = &magic[..read];
    file.seek(SeekFrom::Start(0))?;
    if magic.starts_with(b"ID3") || extension_of(path) == "mp3" {
        let mut tags = id3v2(&mut file).unwrap_or_default();
        if tags.is_empty() {
            tags = id3v1(&mut file).unwrap_or_default();
        }
        Ok(tags)
    } else if magic.starts_with(b"fLaC") {
        flac(&mut file)
    } else if magic.starts_with(b"OggS") {
        ogg(&mut file)
    } else if magic.get(4..8) == Some(b"ftyp") {
        let size = file.metadata()?.len();
        let mut mp4 = Mp4::default();
        mp4_boxes(&mut file, 0, size, &mut mp4, 0)?;
        let mut tags = mp4.tags;
        if mp4.tracks.seconds > 0.0 {
            tags.insert("duration".into(), duration(mp4.tracks.seconds));
        }
        Ok(tags)
    } else {
        Ok(Fields::new())
    }
}

/// A track or disc number ("3/12") as "03" (tracks) or "1" (discs).
fn number(value: &str, pad: bool) -> Option<String> {
    let n: u32 = value.split('/').next()?.trim().parse().ok()?;
    (n > 0).then(|| if pad { format!("{n:02}") } else { n.to_string() })
}

/// Puts a tag in the fields under forkz's name for it.
fn set_tag(fields: &mut Fields, key: &str, value: &str) {
    let value = value.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if value.is_empty() {
        return;
    }
    let (name, value) = match key.to_ascii_uppercase().as_str() {
        "TITLE" | "TIT2" | "TT2" => ("title", value.to_string()),
        "ARTIST" | "TPE1" | "TP1" => ("artist", value.to_string()),
        "ALBUMARTIST" | "ALBUM ARTIST" | "TPE2" | "TP2" => ("albumartist", value.to_string()),
        "ALBUM" | "TALB" | "TAL" => ("album", value.to_string()),
        "TRACKNUMBER" | "TRCK" | "TRK" => match number(value, true) {
            Some(n) => ("track", n),
            None => return,
        },
        "DISCNUMBER" | "TPOS" | "TPA" => match number(value, false) {
            Some(n) => ("disc", n),
            None => return,
        },
        "DATE" | "YEAR" | "TYER" | "TYE" | "TDRC" | "TDOR" => ("y", value.chars().take(4).collect()),
        "GENRE" | "TCON" | "TCO" => {
            // "(17)" alone is an ID3v1 genre number: left out.
            let text = value.trim_start_matches(|c: char| c == '(' || c.is_ascii_digit() || c == ')');
            if text.is_empty() {
                return;
            }
            ("genre", text.to_string())
        }
        _ => return,
    };
    fields.entry(name.to_string()).or_insert(value);
}

fn syncsafe(b: &[u8]) -> usize {
    b.iter().take(4).fold(0usize, |v, x| v << 7 | (*x & 0x7F) as usize)
}

/// An ID3 text frame's value (its first, for several).
fn id3_text(data: &[u8]) -> String {
    let Some((&encoding, rest)) = data.split_first() else { return String::new() };
    let text = match encoding {
        1 | 2 => {
            let (big_endian, rest) = match rest {
                [0xFE, 0xFF, rest @ ..] => (true, rest),
                [0xFF, 0xFE, rest @ ..] => (false, rest),
                rest => (encoding == 2, rest),
            };
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| if big_endian { u16::from_be_bytes(*c) } else { u16::from_le_bytes(*c) })
                .collect();
            String::from_utf16_lossy(&units)
        }
        3 => String::from_utf8_lossy(rest).into_owned(),
        _ => rest.iter().map(|&b| b as char).collect(),
    };
    text.split('\0').next().unwrap_or_default().to_string()
}

fn id3v2(file: &mut File) -> io::Result<Fields> {
    let header = read_bytes(file, 0, 10)?;
    if &header[..3] != b"ID3" {
        return Ok(Fields::new());
    }
    let version = header[3];
    let flags = header[5];
    let size = syncsafe(&header[6..10]).min(16 << 20);
    let mut tag = read_bytes(file, 10, size)?;
    // Unsynchronised (v2.3): FF 00 stands for FF.
    if flags & 0x80 != 0 && version < 4 {
        let mut clean = Vec::with_capacity(tag.len());
        let mut i = 0;
        while i < tag.len() {
            clean.push(tag[i]);
            if tag[i] == 0xFF && tag.get(i + 1) == Some(&0) {
                i += 1;
            }
            i += 1;
        }
        tag = clean;
    }
    let mut at = 0;
    if flags & 0x40 != 0 && version >= 3 {
        let extended = if version == 4 { syncsafe(&tag[..4]) } else { be32(&tag, 0) as usize + 4 };
        at += extended;
    }
    let mut fields = Fields::new();
    let (id_length, header_length) = if version == 2 { (3, 6) } else { (4, 10) };
    while at + header_length <= tag.len() {
        let id = &tag[at..at + id_length];
        if id[0] == 0 {
            break;
        }
        let length = match version {
            2 => (be32(&[0, tag[at + 3], tag[at + 4], tag[at + 5]], 0)) as usize,
            3 => be32(&tag, at + 4) as usize,
            _ => syncsafe(&tag[at + 4..at + 8]),
        };
        let start = at + header_length;
        let Some(data) = tag.get(start..start + length) else { break };
        if id[0] == b'T' {
            set_tag(&mut fields, &String::from_utf8_lossy(id), &id3_text(data));
        }
        at = start + length;
    }
    Ok(fields)
}

fn id3v1(file: &mut File) -> io::Result<Fields> {
    let size = file.metadata()?.len();
    if size < 128 {
        return Ok(Fields::new());
    }
    let tag = read_bytes(file, size - 128, 128)?;
    let mut fields = Fields::new();
    if &tag[..3] != b"TAG" {
        return Ok(fields);
    }
    let text = |range: std::ops::Range<usize>| tag[range].iter().map(|&b| b as char).collect::<String>();
    set_tag(&mut fields, "TITLE", &text(3..33));
    set_tag(&mut fields, "ARTIST", &text(33..63));
    set_tag(&mut fields, "ALBUM", &text(63..93));
    set_tag(&mut fields, "YEAR", &text(93..97));
    if tag[125] == 0 && tag[126] > 0 {
        set_tag(&mut fields, "TRACKNUMBER", &tag[126].to_string());
    }
    Ok(fields)
}

/// Vorbis comments ("ARTIST=Name"), as FLAC and Ogg keep them.
fn vorbis_comments(data: &[u8], fields: &mut Fields) {
    let le32 = |at: usize| data.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().expect("4")) as usize);
    let Some(vendor) = le32(0) else { return };
    let mut at = 4 + vendor;
    let Some(count) = le32(at) else { return };
    at += 4;
    for _ in 0..count.min(1000) {
        let Some(length) = le32(at) else { return };
        let Some(entry) = data.get(at + 4..at + 4 + length) else { return };
        if let Some((key, value)) = String::from_utf8_lossy(entry).split_once('=') {
            set_tag(fields, key, value);
        }
        at += 4 + length;
    }
}

fn flac(file: &mut File) -> io::Result<Fields> {
    let mut fields = Fields::new();
    let mut at = 4;
    loop {
        let header = read_bytes(file, at, 4)?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7F;
        let length = be32(&[0, header[1], header[2], header[3]], 0) as usize;
        if kind == 0 && length >= 18 {
            let b = read_bytes(file, at + 4, 18)?;
            let rate = (b[10] as u64) << 12 | (b[11] as u64) << 4 | (b[12] as u64) >> 4;
            let samples = ((b[13] & 0x0F) as u64) << 32 | be32(&b, 14) as u64;
            if rate > 0 && samples > 0 {
                fields.insert("duration".into(), duration(samples as f64 / rate as f64));
            }
        }
        if kind == 4 {
            vorbis_comments(&read_bytes(file, at + 4, length.min(1 << 20))?, &mut fields);
        }
        at += 4 + length as u64;
        if last {
            break;
        }
    }
    Ok(fields)
}

fn ogg(file: &mut File) -> io::Result<Fields> {
    // The comment header is in the first pages: their contents joined.
    let mut head = vec![0; 256 * 1024];
    let read = file.read(&mut head)?;
    head.truncate(read);
    let mut packets = Vec::new();
    let mut at = 0;
    while at + 27 <= head.len() && &head[at..at + 4] == b"OggS" {
        let segments = head[at + 26] as usize;
        let table = at + 27;
        let Some(lacing) = head.get(table..table + segments) else { break };
        let length: usize = lacing.iter().map(|&l| l as usize).sum();
        let start = table + segments;
        let Some(data) = head.get(start..start + length) else { break };
        packets.extend_from_slice(data);
        at = start + length;
    }
    let mut fields = Fields::new();
    for marker in [&b"\x03vorbis"[..], b"OpusTags"] {
        if let Some(found) = packets.windows(marker.len()).position(|w| w == marker) {
            vorbis_comments(&packets[found + marker.len()..], &mut fields);
            break;
        }
    }
    Ok(fields)
}

// ---- Photos ----

/// A photo's EXIF: camera, lens, settings, when, and where.
fn photo(path: &Path) -> Fields {
    let mut fields = Fields::new();
    let Some(properties) = crate::fs::taken::image_properties(path) else { return fields };
    let get = |group: &str, key: &str| properties.get(&format!("{group}.{key}")).cloned();
    let make = get("{TIFF}", "Make").unwrap_or_default();
    let model = get("{TIFF}", "Model").unwrap_or_default();
    if !make.is_empty() {
        fields.insert("make".into(), make.clone());
    }
    if !model.is_empty() {
        // "Canon EOS R5", not "Canon Canon EOS R5".
        let camera = if model
            .to_lowercase()
            .starts_with(&make.to_lowercase().split(' ').next().unwrap_or_default().to_lowercase())
        {
            model.clone()
        } else {
            format!("{make} {model}").trim().to_string()
        };
        fields.insert("camera".into(), camera);
    }
    if let Some(lens) = get("{Exif}", "LensModel") {
        fields.insert("lens".into(), lens);
    }
    if let Some(iso) = get("{Exif}", "ISOSpeedRatings") {
        fields.insert("iso".into(), iso);
    }
    if let Some(focal) = get("{Exif}", "FocalLength").and_then(|f| f.parse::<f64>().ok()) {
        fields.insert("focal".into(), format!("{}mm", focal.round()));
    }
    if let Some(f) = get("{Exif}", "FNumber").and_then(|f| f.parse::<f64>().ok()) {
        fields.insert("aperture".into(), format!("f{}", (f * 10.0).round() / 10.0));
    }
    if let Some(when) = get("{Exif}", "DateTimeOriginal") {
        // "2026:11:04 10:15:30"
        if when.len() >= 19 {
            fields.insert("date".into(), when[..10].replace(':', "-"));
            fields.insert("time".into(), when[11..19].replace(':', "."));
        }
    }
    for (name, key) in [("width", "PixelWidth"), ("height", "PixelHeight")] {
        if let Some(value) = properties.get(key) {
            fields.insert(name.into(), value.clone());
        }
    }
    let coordinate = |value: &str, reference: &str, negative: &str| {
        let number: f64 = get("{GPS}", value)?.parse().ok()?;
        Some(if get("{GPS}", reference).as_deref() == Some(negative) { -number } else { number })
    };
    if let (Some(latitude), Some(longitude)) =
        (coordinate("Latitude", "LatitudeRef", "S"), coordinate("Longitude", "LongitudeRef", "W"))
    {
        fields.insert("latitude".into(), format!("{latitude:.5}"));
        fields.insert("longitude".into(), format!("{longitude:.5}"));
    }
    fields
}

// ---- Checksums ----

fn crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    table
}

/// The CRC-32 of a file, as 8 uppercase hex digits (as anime names have it).
pub fn crc32(path: &Path) -> io::Result<String> {
    let table = crc32_table();
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut crc = 0xFFFF_FFFFu32;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for &byte in &buffer[..read] {
            crc = table[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
    }
    Ok(format!("{:08X}", crc ^ 0xFFFF_FFFF))
}

/// A CRC-32 in a name, as releases put it: "[1A2B3C4D]".
pub fn crc_in_name(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    (0..bytes.len().saturating_sub(9)).rev().find_map(|i| {
        let inner = name.get(i + 1..i + 9)?;
        (bytes[i] == b'[' && bytes.get(i + 9) == Some(&b']') && inner.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| inner.to_ascii_uppercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8], content: &[u8]) -> Vec<u8> {
        let mut out = ((content.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(content);
        out
    }

    #[test]
    fn reads_mp4_videos_and_songs() {
        // A 1920x800 H.264 film with 5.1 AAC, 90 minutes long.
        let mut mvhd = vec![0u8; 20];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&5_400_000u32.to_be_bytes());
        let mut tkhd = vec![0u8; 84];
        tkhd[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(800u32 << 16).to_be_bytes());
        let hdlr = |kind: &[u8]| boxed(b"hdlr", &[&[0u8; 8][..], kind, &[0u8; 12]].concat());
        let stsd = |format: &[u8], channels: u16| {
            let mut entry = vec![0u8; 8];
            entry.extend_from_slice(&36u32.to_be_bytes());
            entry.extend_from_slice(format);
            let mut rest = vec![0u8; 28];
            rest[16..18].copy_from_slice(&channels.to_be_bytes());
            entry.extend_from_slice(&rest);
            boxed(b"stsd", &entry)
        };
        let video_track = boxed(
            b"trak",
            &[
                boxed(b"tkhd", &tkhd),
                boxed(b"mdia", &[hdlr(b"vide"), boxed(b"minf", &boxed(b"stbl", &stsd(b"avc1", 0)))].concat()),
            ]
            .concat(),
        );
        let audio_track = boxed(
            b"trak",
            &boxed(b"mdia", &[hdlr(b"soun"), boxed(b"minf", &boxed(b"stbl", &stsd(b"mp4a", 6)))].concat()),
        );
        let data = |value: &[u8]| boxed(b"data", &[&[0u8; 8][..], value].concat());
        let tags = boxed(
            b"udta",
            &boxed(
                b"meta",
                &[
                    &[0u8; 4][..],
                    &boxed(
                        b"ilst",
                        &[
                            boxed(&[0xA9, b'n', b'a', b'm'], &data(b"Song")),
                            boxed(&[0xA9, b'A', b'R', b'T'], &data(b"Band")),
                            boxed(b"trkn", &data(&[0, 0, 0, 7, 0, 12, 0, 0])),
                        ]
                        .concat(),
                    ),
                ]
                .concat(),
            ),
        );
        let file = [
            boxed(b"ftyp", b"isom\0\0\0\0"),
            boxed(b"moov", &[boxed(b"mvhd", &mvhd), video_track, audio_track, tags].concat()),
        ]
        .concat();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film.mp4");
        std::fs::write(&path, &file).unwrap();
        let fields = read(&path);
        assert_eq!(fields["vf"], "1080p", "wide films are less tall");
        assert_eq!((fields["vc"].as_str(), fields["ac"].as_str(), fields["af"].as_str()), ("H.264", "AAC", "5.1"));
        assert_eq!((fields["duration"].as_str(), fields["minutes"].as_str()), ("1:30:00", "90"));
        let song = dir.path().join("song.m4a");
        std::fs::write(&song, &file).unwrap();
        let tags = read(&song);
        assert_eq!((tags["title"].as_str(), tags["artist"].as_str(), tags["track"].as_str()), ("Song", "Band", "07"));
    }

    /// An EBML element.
    fn element(id: &[u8], content: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.push(0x80 | content.len() as u8);
        out.extend_from_slice(content);
        out
    }

    #[test]
    fn reads_matroska() {
        let video = element(
            &[0xAE],
            &[
                element(&[0x83], &[1]),
                element(&[0x86], b"V_MPEGH/ISO/HEVC"),
                element(&[0xE0], &[element(&[0xB0], &[0x0F, 0x00]), element(&[0xBA], &[0x08, 0x70])].concat()),
            ]
            .concat(),
        );
        let audio = element(
            &[0xAE],
            &[element(&[0x83], &[2]), element(&[0x86], b"A_EAC3"), element(&[0xE1], &element(&[0x9F], &[8]))].concat(),
        );
        let info = element(
            &[0x15, 0x49, 0xA9, 0x66],
            &[element(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]), element(&[0x44, 0x89], &2_520_000.0f64.to_be_bytes())]
                .concat(),
        );
        let tracks = element(&[0x16, 0x54, 0xAE, 0x6B], &[video, audio].concat());
        let mut segment = vec![0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        segment.extend_from_slice(&info);
        segment.extend_from_slice(&tracks);
        segment.extend_from_slice(&element(&[0x1F, 0x43, 0xB6, 0x75], &[0; 20]));
        let file = [element(&[0x1A, 0x45, 0xDF, 0xA3], &[0x42, 0x86, 0x81, 0x01]), segment].concat();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("show.mkv");
        std::fs::write(&path, &file).unwrap();
        let fields = read(&path);
        assert_eq!((fields["vf"].as_str(), fields["vc"].as_str()), ("2160p", "HEVC"));
        assert_eq!((fields["ac"].as_str(), fields["af"].as_str()), ("EAC3", "7.1"));
        assert_eq!(fields["duration"], "42:00");
    }

    #[test]
    fn reads_song_tags() {
        let dir = tempfile::tempdir().unwrap();
        // ID3v2.3 with UTF-16 and Latin-1 frames.
        let frame = |id: &[u8], data: &[u8]| [id, &(data.len() as u32).to_be_bytes()[..], &[0, 0], data].concat();
        let utf16: Vec<u8> =
            [0x01, 0xFF, 0xFE].into_iter().chain("Caf\u{e9}".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let frames = [
            frame(b"TIT2", &utf16),
            frame(b"TPE1", b"\x00Band"),
            frame(b"TRCK", b"\x003/12"),
            frame(b"TYER", b"\x002001"),
            frame(b"TCON", b"\x00(17)Rock"),
        ]
        .concat();
        let size = frames.len();
        let syncsafe =
            [(size >> 21) as u8 & 0x7F, (size >> 14) as u8 & 0x7F, (size >> 7) as u8 & 0x7F, size as u8 & 0x7F];
        let mp3 = [&b"ID3\x03\x00\x00"[..], &syncsafe, &frames, &[0u8; 64]].concat();
        let path = dir.path().join("a.mp3");
        std::fs::write(&path, &mp3).unwrap();
        let tags = read(&path);
        assert_eq!(
            (
                tags["title"].as_str(),
                tags["artist"].as_str(),
                tags["track"].as_str(),
                tags["y"].as_str(),
                tags["genre"].as_str()
            ),
            ("Caf\u{e9}", "Band", "03", "2001", "Rock")
        );
        // FLAC with a Vorbis comment.
        let comment = |text: &str| [&(text.len() as u32).to_le_bytes()[..], text.as_bytes()].concat();
        let block =
            [&3u32.to_le_bytes()[..], b"lib", &2u32.to_le_bytes(), &comment("ARTIST=Other"), &comment("ALBUM=Record")]
                .concat();
        let length = block.len() as u32;
        let flac = [&b"fLaC"[..], &[0x84, (length >> 16) as u8, (length >> 8) as u8, length as u8], &block].concat();
        let path = dir.path().join("b.flac");
        std::fs::write(&path, &flac).unwrap();
        let tags = read(&path);
        assert_eq!((tags["artist"].as_str(), tags["album"].as_str()), ("Other", "Record"));
    }

    #[test]
    fn checksums_and_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.bin");
        std::fs::write(&path, b"123456789").unwrap();
        assert_eq!(crc32(&path).unwrap(), "CBF43926", "the standard check value");
        assert_eq!(crc_in_name("[Grp] Show - 01 [1a2b3c4d].mkv").as_deref(), Some("1A2B3C4D"));
        assert_eq!(crc_in_name("Show [1080p].mkv"), None);
        assert_eq!(resolution(1280, 534), "720p");
        assert_eq!(resolution(720, 480), "480p");
        assert_eq!(channels(6), "5.1");
    }
}
