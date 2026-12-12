//! Movies and TV episodes, as FileBot handles them: what a release name
//! says (parse), naming patterns (format), looking names up online
//! (online: TVmaze and TheMovieDB), and subtitle downloads (subtitles:
//! OpenSubtitles).

pub mod format;
pub mod online;
pub mod parse;
pub mod subtitles;
