//! Download Subtitles (File menu): for the chosen videos on the Mac, the
//! best subtitle in a language from OpenSubtitles, saved next to each as
//! "Video.en.srt". Signing in to an OpenSubtitles account is offered when
//! the daily limit stops downloads.

use std::path::{Path, PathBuf};

use dispatch2::DispatchQueue;

use super::dialogs;
use crate::media::parse;
use crate::media::subtitles::{Client, Problem};
use crate::sites::keychain;

/// The Keychain item for an OpenSubtitles account's password.
fn keychain_id(user: &str) -> String {
    format!("opensubtitles:{user}")
}

fn is_video(path: &Path) -> bool {
    path.extension().is_some_and(|e| parse::is_video(&e.to_string_lossy()))
}

/// The Mac's language as a code forkz knows ("en"), else English.
fn mac_language() -> String {
    let preferred = objc2_foundation::NSLocale::preferredLanguages();
    preferred
        .iter()
        .find_map(|tag| {
            let tag = tag.to_string();
            if tag.to_lowercase().starts_with("pt-br") {
                return Some("pt-BR".to_string());
            }
            parse::language_code(tag.split('-').next().unwrap_or_default()).map(str::to_string)
        })
        .unwrap_or_else(|| "en".into())
}

/// Asks for the language, then downloads in the background.
pub fn download(paths: Vec<PathBuf>) {
    let videos: Vec<PathBuf> = paths.into_iter().filter(|p| is_video(p)).collect();
    if videos.is_empty() {
        dialogs::show_info(
            "Select video files first.".into(),
            "Subtitles are found for videos (MKV, MP4, and the like).".into(),
        );
        return;
    }
    if Client::new().is_none() {
        dialogs::show_error(
            "This copy of forkz cannot download subtitles.".into(),
            "It was built without an OpenSubtitles key (FORKZ_OPENSUBTITLES_API_KEY).".into(),
        );
        return;
    }
    let settings = super::current_settings().map(|s| s.subtitles).unwrap_or_default();
    let languages = parse::languages();
    let current = if settings.language.is_empty() { mac_language() } else { settings.language.clone() };
    let names: Vec<&str> = languages.iter().map(|(_, name)| name.as_str()).collect();
    let selected = languages.iter().position(|(code, _)| *code == current).unwrap_or(0);
    let what = if videos.len() == 1 { "1 video".to_string() } else { format!("{} videos", videos.len()) };
    let Some(choice) = dialogs::choose(
        &format!("Download subtitles for {what}"),
        "The best match from OpenSubtitles is saved next to each video, as \u{201c}Video.en.srt\u{201d}.",
        "Download",
        &names,
        selected,
    ) else {
        return;
    };
    let language = languages[choice].0.to_string();
    super::update_settings(|s| s.subtitles.language = language.clone());
    run(videos, language, settings.user, None);
}

/// Downloads on a thread; reports when done. Signs in as `user` (if
/// any) with `password`, or the one in the Keychain.
fn run(videos: Vec<PathBuf>, language: String, user: String, password: Option<String>) {
    let count = videos.len();
    super::oplog::record(
        super::oplog::Kind::Change,
        format!("Downloading subtitles for {count} {}\u{2026}", if count == 1 { "video" } else { "videos" }),
        "",
    );
    std::thread::spawn(move || {
        let Some(mut client) = Client::new() else { return };
        let mut sign_in_problem = None;
        if !user.is_empty() {
            match password.or_else(|| keychain::password(&keychain_id(&user))) {
                Some(password) => {
                    if let Err(e) = client.sign_in(&user, &password) {
                        sign_in_problem = Some(e.to_string());
                    }
                }
                None => sign_in_problem = Some("Its password is not in the Keychain.".into()),
            }
        }
        let mut saved = Vec::new();
        let mut failed = Vec::new();
        let mut limited: Option<String> = None;
        for video in &videos {
            if limited.is_some() {
                failed.push((video.clone(), "Not tried: the daily limit was reached.".to_string()));
                continue;
            }
            match client.fetch(video, &language) {
                Ok(path) => saved.push(path),
                Err(Problem::Limit(message)) => {
                    limited = Some(message.clone());
                    failed.push((video.clone(), message));
                }
                Err(e) => failed.push((video.clone(), e.to_string())),
            }
        }
        let signed_in = client.signed_in();
        DispatchQueue::main().exec_async(move || {
            finished(&videos, &language, saved, failed, limited, signed_in, sign_in_problem);
        });
    });
}

fn finished(
    videos: &[PathBuf],
    language: &str,
    saved: Vec<PathBuf>,
    failed: Vec<(PathBuf, String)>,
    limited: Option<String>,
    signed_in: bool,
    sign_in_problem: Option<String>,
) {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let detail: Vec<String> = failed.iter().map(|(video, why)| format!("{}: {why}", name(video))).collect();
    let kind = if failed.is_empty() { super::oplog::Kind::Change } else { super::oplog::Kind::Problem };
    super::oplog::record(
        kind,
        format!("Downloaded subtitles for {} of {} videos", saved.len(), videos.len()),
        detail.join("\n"),
    );
    if let Some(app) = super::app() {
        for pane in &app.panes {
            if pane.is_local() && saved.iter().any(|p| p.parent() == Some(pane.location().as_path())) {
                pane.reload();
            }
        }
    }
    if let Some(problem) = sign_in_problem {
        dialogs::show_error("forkz could not sign in to OpenSubtitles.".into(), problem);
    }
    // The limit stopped it: signing in may help.
    if let Some(message) = limited
        && !signed_in
    {
        let remaining: Vec<PathBuf> = failed.iter().map(|(v, _)| v.clone()).collect();
        if dialogs::confirm(
            "OpenSubtitles stopped the downloads.",
            &format!(
                "{message}\n\nSigning in to an OpenSubtitles account (free at opensubtitles.com) raises the daily limit. Sign in and try the {} again?",
                if remaining.len() == 1 { "video".to_string() } else { format!("{} videos", remaining.len()) }
            ),
            "Sign In\u{2026}",
            false,
        ) {
            sign_in_and_retry(remaining, language.to_string());
        }
        return;
    }
    if failed.is_empty() {
        return;
    }
    let heading = if saved.is_empty() {
        "No subtitles were downloaded.".to_string()
    } else {
        format!("Subtitles for {} of {} videos were downloaded.", saved.len(), videos.len())
    };
    dialogs::show_info(heading, detail.join("\n"));
}

/// Asks for the account, keeps it (the password in the Keychain if
/// wanted), and tries the videos again.
fn sign_in_and_retry(videos: Vec<PathBuf>, language: String) {
    let user = super::current_settings().map(|s| s.subtitles.user).unwrap_or_default();
    let Some(user) = dialogs::prompt("Sign in to OpenSubtitles", "Your OpenSubtitles user name:", "Next", &user, None)
    else {
        return;
    };
    let user = user.trim().to_string();
    if user.is_empty() {
        return;
    }
    let (reply, answer) = std::sync::mpsc::channel();
    dialogs::ask_secret(
        format!("Password for {user} on OpenSubtitles"),
        "forkz sends it only to opensubtitles.com.".into(),
        true,
        reply,
    );
    std::thread::spawn(move || {
        let Ok(Some((password, save))) = answer.recv() else { return };
        let mut client = match Client::new() {
            Some(client) => client,
            None => return,
        };
        let result = client.sign_in(&user, &password);
        DispatchQueue::main().exec_async(move || match result {
            Ok(()) => {
                if save {
                    keychain::save_password(&keychain_id(&user), &password);
                }
                super::update_settings(|s| s.subtitles.user = user.clone());
                // Not saved: used this time only.
                run(videos, language, user, (!save).then_some(password));
            }
            Err(e) => dialogs::show_error("forkz could not sign in to OpenSubtitles.".into(), e.to_string()),
        });
    });
}
