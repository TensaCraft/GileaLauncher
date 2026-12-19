//! What of a build's game folder a report can carry. The window names an item by a fixed id; a
//! path never comes from it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use launcher_core::launch::process::launch_log;
use serde::Serialize;

pub const CRASH_REPORT: &str = "crash_report";
pub const HS_ERR: &str = "hs_err";
pub const LATEST_LOG: &str = "latest_log";
pub const LAUNCH_LOG: &str = "launch_log";
pub const MODS: &str = "mods";
/// The launcher's own log: not a file of the game's folder.
pub const APP_LOG: &str = "app_log";

/// One item of a game folder a report can carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameFile {
    pub id: &'static str,
    /// The file's name (not for the mods).
    pub name: Option<String>,
    pub size: Option<u64>,
    pub modified_ms: Option<u64>,
    /// How many mods (only for the mods).
    pub count: Option<usize>,
}

fn newest(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix)))
        .max_by_key(|p| modified(p))
}

/// The path of item `id` in `game_dir`: none for `mods`, `app_log`, an unknown id or a missing file.
pub fn file_path(game_dir: &Path, id: &str) -> Option<PathBuf> {
    match id {
        CRASH_REPORT => newest(&game_dir.join("crash-reports"), ""),
        HS_ERR => newest(game_dir, "hs_err_"),
        LATEST_LOG => Some(game_dir.join("logs").join("latest.log")).filter(|p| p.is_file()),
        LAUNCH_LOG => Some(launch_log(game_dir)).filter(|p| p.is_file()),
        _ => None,
    }
}

/// The mod files of `mods/`: `.jar` and `.jar.disabled`, by the name they show (the second marked).
fn mod_names(game_dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(game_dir.join("mods"))
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".jar") {
                Some(name)
            } else if lower.ends_with(".jar.disabled") {
                Some(format!("{} (disabled)", &name[..name.len() - ".disabled".len()]))
            } else {
                None
            }
        })
        .collect();
    names.sort();
    Some(names)
}

/// `mods/` as text: one file name per line, sorted, a disabled one marked; none without `mods/`.
pub fn mods_listing(game_dir: &Path) -> Option<String> {
    mod_names(game_dir).map(|names| names.join("\n"))
}

/// The items of `game_dir` a report can carry, each that is there: the newest crash report, the
/// newest `hs_err_*`, the game's log, the launch log, the mods (when there are any).
pub fn game_files(game_dir: &Path) -> Vec<GameFile> {
    let files = [CRASH_REPORT, HS_ERR, LATEST_LOG, LAUNCH_LOG].into_iter().filter_map(|id| {
        let path = file_path(game_dir, id)?;
        let meta = fs::metadata(&path).ok()?;
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64);
        Some(GameFile {
            id,
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
            size: Some(meta.len()),
            modified_ms,
            count: None,
        })
    });
    let mods = mod_names(game_dir).filter(|n| !n.is_empty()).map(|names| GameFile {
        id: MODS,
        name: None,
        size: None,
        modified_ms: None,
        count: Some(names.len()),
    });
    files.chain(mods).collect()
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    use super::*;

    fn write(dir: &Path, rel: &str, body: &str, age: u64) -> PathBuf {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        let time = SystemTime::now() - Duration::from_secs(age);
        File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        path
    }

    #[test]
    fn the_files_of_a_game_come_in_order_with_the_newest_crash_report() {
        let dir = tempfile::tempdir().unwrap();
        let g = dir.path();
        write(g, "crash-reports/crash-old.txt", "old", 90_000);
        write(g, "crash-reports/crash-new.txt", "newer", 10);
        write(g, "hs_err_pid1.log", "a", 50);
        write(g, "hs_err_pid2.log", "bb", 5);
        write(g, "logs/latest.log", "log", 1);
        write(g, ".launcher/launch.log", "launch", 1);
        write(g, "mods/a.jar", "", 1);
        write(g, "mods/b.jar.disabled", "", 1);
        write(g, "mods/readme.txt", "", 1);
        let files = game_files(g);
        assert_eq!(
            files.iter().map(|f| (f.id, f.name.as_deref(), f.size, f.count)).collect::<Vec<_>>(),
            [
                (CRASH_REPORT, Some("crash-new.txt"), Some(5), None),
                (HS_ERR, Some("hs_err_pid2.log"), Some(2), None),
                (LATEST_LOG, Some("latest.log"), Some(3), None),
                (LAUNCH_LOG, Some("launch.log"), Some(6), None),
                (MODS, None, None, Some(2)),
            ]
        );
        assert!(files[0].modified_ms.is_some());
    }

    #[test]
    fn an_empty_folder_has_nothing_to_carry() {
        let dir = tempfile::tempdir().unwrap();
        assert!(game_files(dir.path()).is_empty());
        assert!(game_files(&dir.path().join("missing")).is_empty());
        fs::create_dir(dir.path().join("mods")).unwrap();
        assert!(game_files(dir.path()).is_empty(), "no mods, nothing to list");
    }

    #[test]
    fn only_a_fixed_id_names_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = write(dir.path(), "logs/latest.log", "x", 1);
        write(dir.path(), "secret.txt", "x", 1);
        assert_eq!(file_path(dir.path(), LATEST_LOG), Some(log));
        for id in ["../secret.txt", "secret.txt", "logs/latest.log", MODS, APP_LOG, "", CRASH_REPORT] {
            assert_eq!(file_path(dir.path(), id), None, "{id}");
        }
    }

    #[test]
    fn the_mods_are_listed_sorted_with_the_disabled_marked() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(mods_listing(dir.path()), None);
        write(dir.path(), "mods/zeta.jar", "", 1);
        write(dir.path(), "mods/Alpha.jar.disabled", "", 1);
        write(dir.path(), "mods/beta.jar", "", 1);
        write(dir.path(), "mods/config.toml", "", 1);
        assert_eq!(mods_listing(dir.path()).as_deref(), Some("Alpha.jar (disabled)\nbeta.jar\nzeta.jar"));
    }
}
