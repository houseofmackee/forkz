//! File > Rename History: puts back the old names of an earlier batch of
//! renames on the Mac (from Rename Multiple Items or `forkz rename`), days
//! later if need be.

use std::time::{Duration, UNIX_EPOCH};

use dispatch2::DispatchQueue;

use super::dialogs;
use crate::rename;

pub fn show() {
    let mut batches = rename::history();
    if batches.is_empty() {
        dialogs::show_info(
            "No renames to put back.".into(),
            "Renames on the Mac are kept here, the latest 500.".into(),
        );
        return;
    }
    batches.reverse();
    batches.truncate(40);
    let home = dirs::home_dir().unwrap_or_default();
    let labels: Vec<String> = batches
        .iter()
        .map(|b| {
            let when = super::util::format_date(Some(UNIX_EPOCH + Duration::from_secs(b.time)));
            let count = if b.pairs.len() == 1 { "1 item".to_string() } else { format!("{} items", b.pairs.len()) };
            format!("{when}: {count} in {}", crate::env::tilde(&b.folder, &home))
        })
        .collect();
    let names: Vec<&str> = labels.iter().map(String::as_str).collect();
    let Some(choice) = dialogs::choose(
        "Put back names from an earlier rename",
        "Choose a batch, the latest first.",
        "Next",
        &names,
        0,
    ) else {
        return;
    };
    let batch = batches[choice].clone();
    let mut sample: Vec<String> =
        batch.pairs.iter().take(8).map(|(old, new)| format!("{new}  \u{2192}  {old}")).collect();
    if batch.pairs.len() > 8 {
        sample.push(format!("and {} more", batch.pairs.len() - 8));
    }
    if !dialogs::confirm(
        &format!(
            "Put back the old names of {}?",
            if batch.pairs.len() == 1 { "1 item".into() } else { format!("{} items", batch.pairs.len()) }
        ),
        &format!(
            "{}\n\nItems renamed again since, or whose old name is taken now, are left as they are.",
            sample.join("\n")
        ),
        "Put Back",
        false,
    ) {
        return;
    }
    std::thread::spawn(move || {
        let (done, failed) = rename::revert(&batch);
        DispatchQueue::main().exec_async(move || {
            if let Some(app) = super::app() {
                for pane in &app.panes {
                    if pane.is_local() && done.iter().any(|p| p.starts_with(pane.location())) {
                        pane.reload_selecting(&done);
                    }
                }
            }
            let detail = failed.iter().map(|(name, e)| format!("{name}: {e}")).collect::<Vec<_>>().join("\n");
            let kind = if failed.is_empty() { super::oplog::Kind::Change } else { super::oplog::Kind::Problem };
            super::oplog::record(kind, format!("Put back the names of {} items", done.len()), detail.clone());
            if !failed.is_empty() {
                dialogs::show_error(format!("{} names could not be put back.", failed.len()), detail);
            }
        });
    });
}
