//! Movies, TV episodes, music, and photos, as FileBot and the batch
//! renamers handle them: what a release name says (parse), what files say
//! about themselves (local), naming patterns (format), looking names up
//! online (online: TVmaze and TheMovieDB, and places), and subtitle
//! downloads (subtitles: OpenSubtitles).

pub mod extras;
pub mod format;
pub mod gather;
pub mod local;
pub mod online;
pub mod parse;
pub mod place;
pub mod subtitles;
