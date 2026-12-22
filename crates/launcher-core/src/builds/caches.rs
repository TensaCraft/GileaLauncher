//! A build's caches: what its game folder holds that mods make again by themselves. The player may
//! clear them (to the Recycle Bin), and a launch repairs the skin caches that were filled with zeros.
//!
//! What may be touched is decided only here, by name and never through a link. The player's own
//! data (worlds, configs, mods, and above all the map data of Xaero's and Voxy's mods, which the
//! mods cannot make again) is never entered, never offered and never deleted.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use launcher_shared::{AppError, AppResult, CacheItem, CachesCleared, ErrorCode};

use crate::safe_path::safe_relative;

/// How deep in the game folder a cache is looked for (the folder's children are level 1).
const MAX_DEPTH: usize = 4;

/// Names that start with one of these (lower case, any case in the folder) are never entered or
/// offered, at any level, files and folders alike: the player's own data and the launcher's.
/// A name is no sign of a cache just because it holds "cache" (a world called «Geocache»), so the
/// rule errs on the side of not offering: a cache that is left costs a few megabytes, a world that
/// goes costs the player's work. `.lss/cache` is Voxy's far chunks per server, not a throw-away cache.
const PROTECTED_PREFIXES: &[&str] = &[
    "saves",
    "world",
    "mods",
    "config",
    "defaultconfig",
    "resourcepack",
    "shaderpack",
    "datapack",
    "schematic",
    "screenshot",
    "journeymap",
    "voxelmap",
    "ftbchunks",
    "distant_horizons",
    "distanthorizons",
    "sablexaeromaps",
    "xaero",
    "voxy",
    ".voxy",
    ".lss",
    ".bobby",
    "kubejs",
    "scripts",
    "replay_",
    ".launcher",
];

/// Protected by the whole name (lower case).
const PROTECTED_NAMES: &[&str] = &["logs", "crash-reports"];

/// Protected when the name holds this (lower case): backups of worlds, whatever they are called.
const PROTECTED_PART: &str = "backup";

/// Folders that hold map data or worlds start with one of these (lower case); a name that holds
/// `backup` is one too. A cache folder with such a folder at any depth is not offered at all: the
/// data inside may not be made again. Only folder names count: `.cache/connector` holds files named
/// `voxy-….jar`.
const MAP_DATA_PREFIXES: &[&str] = &[
    "saves",
    "world",
    "schematic",
    "journeymap",
    "voxelmap",
    "ftbchunks",
    "distant_horizons",
    "distanthorizons",
    "sablexaeromaps",
    "xaero",
    "voxy",
    ".voxy",
    ".lss",
    ".bobby",
];

/// A world's own folders and file: one inside a cache folder says it holds a world.
const WORLD_FOLDERS: &[&str] = &["region", "playerdata"];
const WORLD_FILE: &str = "level.dat";

/// Whether `name` is never entered or offered (see `PROTECTED_PREFIXES`).
fn is_protected(name: &str) -> bool {
    let lower = name.to_lowercase();
    PROTECTED_NAMES.contains(&lower.as_str())
        || lower.contains(PROTECTED_PART)
        || PROTECTED_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Whether the folder `name` is map data or a world, or holds one (see `MAP_DATA_PREFIXES`).
fn is_map_data(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains(PROTECTED_PART)
        || MAP_DATA_PREFIXES.iter().any(|p| lower.starts_with(p))
        || WORLD_FOLDERS.contains(&lower.as_str())
}

/// Win32 drops the trailing dots and spaces of a name: `saves.` opens `saves`. No name that ends so
/// is used, on any system.
fn odd_end(name: &str) -> bool {
    name.ends_with(['.', ' '])
}

/// One row per cache known to be made again by itself. A new mod = a new row.
struct Known {
    path: &'static str,
    /// Filled with zeros by a failed write, the mod never rewrites it: repaired before a launch.
    repair: bool,
}

const KNOWN: &[Known] = &[
    Known { path: "CustomSkinLoader/caches", repair: true },
    Known { path: "CustomSkinLoader/ProfileCache", repair: true },
    Known { path: "dynamic-resource-pack-cache", repair: false },
    Known { path: "dynamic-data-pack-cache", repair: false },
    Known { path: ".cache", repair: false },
    Known { path: ".horizon-cache", repair: false },
    Known { path: "local/crash_assistant/mod_data_cache_v4", repair: false },
    Known { path: "local/crash_assistant/mod_data_cache_v5", repair: false },
    Known { path: "usercache.json", repair: false },
    Known { path: "usernamecache.json", repair: false },
];

/// Bytes read at a time while a file is checked for zeros.
const CHUNK: usize = 64 * 1024;

/// A link of any kind: a symlink, a junction, any other reparse point on Windows. Never followed.
fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// The name of `entry` when it is one plain component of a path (and valid text, so that the path
/// `scan` returns names it again).
fn plain_name(entry: &fs::DirEntry) -> Option<String> {
    entry.file_name().into_string().ok().filter(|name| !odd_end(name) && safe_relative(name).is_some())
}

/// `name` below `prefix` (empty at the top), with `/`.
fn below(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") }
}

/// The caches of the game folder `game_dir`, the biggest first, then by path.
pub fn scan(game_dir: &Path) -> Vec<CacheItem> {
    let mut found = Vec::new();
    look(game_dir, "", 1, &mut found);
    found.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    found
}

/// The caches among the children of `dir` (`prefix` from the game folder, `depth` the level of
/// the children), and below the folders that are none.
fn look(dir: &Path, prefix: &str, depth: usize, found: &mut Vec<CacheItem>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Some(name) = plain_name(&entry) else { continue };
        if is_protected(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if is_link(&meta) {
            continue;
        }
        let relative = below(prefix, &name);
        if name.to_lowercase().contains("cache") {
            found.extend(measured(&path, relative, &meta, &|p| fs::read_dir(p)));
        } else if meta.is_dir() && depth < MAX_DEPTH {
            look(&path, &relative, depth + 1, found);
        }
    }
}

/// The cache at `path` (`relative` from the game folder, `meta` its own, not a link's target);
/// `None` when it may hold map data, holds no file, or is neither a file nor a folder.
fn measured(
    path: &Path,
    relative: String,
    meta: &fs::Metadata,
    read: &dyn Fn(&Path) -> io::Result<fs::ReadDir>,
) -> Option<CacheItem> {
    let lower = relative.to_lowercase();
    let known = KNOWN.iter().any(|row| row.path.to_lowercase() == lower);
    if meta.is_file() {
        return Some(CacheItem { path: relative, size: meta.len(), files: 1, folder: false, known });
    }
    if !meta.is_dir() {
        return None;
    }
    let (mut size, mut files) = (0, 0);
    let offered = sum(path, known, read, &mut size, &mut files) && files > 0;
    offered.then_some(CacheItem { path: relative, size, files, folder: true, known })
}

/// Adds the size and the number of the files below `dir` to `size` and `files`, links left out.
/// `false` (the folder is not offered) when it may hold more than a cache: a folder of map data or
/// a world, a `level.dat`, and (unless `known`: `.horizon-cache/resourcepacks` is fine) a folder with
/// any protected name; or when something in it is odd (see `odd_end`) or cannot be read, because then
/// what is in it is unknown.
fn sum(
    dir: &Path,
    known: bool,
    read: &dyn Fn(&Path) -> io::Result<fs::ReadDir>,
    size: &mut u64,
    files: &mut u64,
) -> bool {
    let Ok(entries) = read(dir) else { return false };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = fs::symlink_metadata(entry.path()) else { return false };
        if odd_end(&name) {
            return false;
        }
        // A link may lead to a folder: its name counts like a folder's. It is never followed.
        if meta.is_dir() || is_link(&meta) {
            if is_map_data(&name) || (!known && is_protected(&name)) {
                return false;
            }
        } else if name.eq_ignore_ascii_case(WORLD_FILE) {
            return false;
        }
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            if !sum(&entry.path(), known, read, size, files) {
                return false;
            }
        } else if meta.is_file() {
            *size += meta.len();
            *files += 1;
        }
    }
    true
}

/// Deletes the files of only zeros in the skin caches that are repaired (`KNOWN`, `repair`);
/// returns their paths from `game_dir`. A zero-filled file holds nothing, so it is deleted for
/// good; one that cannot be is warned about only.
pub fn repair(game_dir: &Path) -> Vec<String> {
    let mut gone = Vec::new();
    for row in KNOWN.iter().filter(|row| row.repair) {
        let Some(relative) = safe_relative(row.path) else { continue };
        let mut at = game_dir.to_path_buf();
        let whole = relative.components().all(|part| {
            at.push(part);
            !is_protected(&part.as_os_str().to_string_lossy())
                && fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
        });
        if whole {
            remove_zeros(&at, row.path, &mut gone);
        }
    }
    gone
}

/// Deletes the files of only zeros below `dir` (`prefix` from the game folder), links left alone.
fn remove_zeros(dir: &Path, prefix: &str, gone: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Some(name) = plain_name(&entry) else { continue };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if is_link(&meta) || is_protected(&name) {
            continue;
        }
        let relative = below(prefix, &name);
        if meta.is_dir() {
            remove_zeros(&path, &relative, gone);
        } else if meta.is_file() && meta.len() > 0 && only_zeros(&path) {
            match fs::remove_file(&path) {
                Ok(()) => gone.push(relative),
                Err(e) => tracing::warn!("Unable to remove the damaged cache file {}: {e}", path.display()),
            }
        }
    }
}

/// The file at `path` is not empty and every byte of it is 0 (read in chunks, up to the first
/// other byte). One that cannot be read is not.
fn only_zeros(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else { return false };
    let mut chunk = vec![0u8; CHUNK];
    let mut any = false;
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return any,
            Ok(n) if chunk[..n].iter().all(|b| *b == 0) => any = true,
            _ => return false,
        }
    }
}

/// Moves `paths` (as `scan` returned them) through `remove`. Any other path (one outside the game
/// folder, a protected one, one gone) refuses the whole call before anything is removed. An item
/// that cannot be removed goes to `failed` and the rest go on; nothing is deleted for good.
pub fn clear(
    game_dir: &Path,
    paths: &[String],
    remove: &dyn Fn(&Path) -> io::Result<()>,
) -> AppResult<CachesCleared> {
    let found = scan(game_dir);
    let mut chosen: Vec<&CacheItem> = Vec::new();
    for raw in paths {
        let item = found.iter().find(|item| item.path == *raw).ok_or_else(|| {
            AppError::new(ErrorCode::InvalidInput, format!("{raw} is not a cache of the build"))
        })?;
        if !chosen.iter().any(|c| c.path == item.path) {
            chosen.push(item);
        }
    }
    let mut done = CachesCleared::default();
    for item in chosen {
        match remove_checked(game_dir, item, remove) {
            Ok(()) => {
                done.cleared += 1;
                done.freed += item.size;
            }
            Err(e) => {
                tracing::warn!("Unable to clear the cache {}: {e}", item.path);
                done.failed.push(item.path.clone());
            }
        }
    }
    Ok(done)
}

/// `remove`s `item` once the disk still shows what `scan` saw: nothing on its way from the game
/// folder is a link or protected, and it is still a file or a folder as it was.
fn remove_checked(
    game_dir: &Path,
    item: &CacheItem,
    remove: &dyn Fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let relative = safe_relative(&item.path).ok_or_else(|| io::Error::other("not a plain path"))?;
    let mut at = game_dir.to_path_buf();
    for part in relative.components() {
        let name = part.as_os_str().to_string_lossy();
        if odd_end(&name) || is_protected(&name) {
            return Err(io::Error::other("a protected or odd name on the way"));
        }
        at.push(part);
        if is_link(&fs::symlink_metadata(&at)?) {
            return Err(io::Error::other("a link on the way"));
        }
    }
    if fs::symlink_metadata(&at)?.is_dir() != item.folder {
        return Err(io::Error::other("it is not what it was"));
    }
    remove(&at)
}

/// The real `remove` of `clear`: `path` goes to the system's Recycle Bin or Trash. Never deleted
/// for good: where there is no bin (a network drive), it fails and stays.
pub fn to_trash(path: &Path) -> io::Result<()> {
    trash_it(path)
}

/// macOS: the file manager's own call (the Finder's asks the player for a permission).
#[cfg(target_os = "macos")]
fn trash_it(path: &Path) -> io::Result<()> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut context = trash::TrashContext::default();
    context.set_delete_method(DeleteMethod::NsFileManager);
    context.delete(path).map_err(io::Error::other)
}

#[cfg(not(target_os = "macos"))]
fn trash_it(path: &Path) -> io::Result<()> {
    trash::delete(path).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;

    fn put(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn paths(items: &[CacheItem]) -> Vec<&str> {
        items.iter().map(|i| i.path.as_str()).collect()
    }

    /// A link to the folder `target` at `link`: a symlink, a junction on Windows (needs no rights).
    fn link_dir(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // cmd reads a `/` in a path as a switch.
            let plain = |p: &Path| p.to_string_lossy().replace('/', "\\");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(plain(link))
                .arg(plain(target))
                .output()
                .unwrap();
            assert!(
                made.status.success(),
                "{} {}",
                String::from_utf8_lossy(&made.stdout),
                String::from_utf8_lossy(&made.stderr)
            );
        }
    }

    #[test]
    fn a_cache_folder_without_files_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".cache").join("connector")).unwrap();
        put(dir.path(), "x_cache/a.bin", b"a");
        assert_eq!(paths(&scan(dir.path())), ["x_cache"], "there is nothing to clear in `.cache`");
    }

    /// Every file under `root` with its bytes, by path from `root`.
    fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    walk(&path, root, out);
                } else {
                    let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(relative, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    /// A `remove` that deletes for good (the tests must never fill the real Recycle Bin).
    fn really(path: &Path) -> io::Result<()> {
        if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
    }

    // repair

    #[test]
    fn a_skin_cache_file_of_only_zeros_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "CustomSkinLoader/caches/aa", &[0; 100]);
        put(dir.path(), "CustomSkinLoader/ProfileCache/local/bb.json", &[0; 7]);
        let mut gone = repair(dir.path());
        gone.sort();
        assert_eq!(gone, ["CustomSkinLoader/ProfileCache/local/bb.json", "CustomSkinLoader/caches/aa"]);
        assert!(files_of(dir.path()).is_empty());
    }

    #[test]
    fn healthy_empty_and_nearly_zero_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut late = vec![0u8; CHUNK * 2 + 10];
        *late.last_mut().unwrap() = 1;
        put(dir.path(), "CustomSkinLoader/caches/healthy", b"\x89PNG");
        put(dir.path(), "CustomSkinLoader/caches/empty", b"");
        put(dir.path(), "CustomSkinLoader/caches/late", &late);
        put(dir.path(), "CustomSkinLoader/caches/zeros", &vec![0u8; CHUNK * 2 + 10]);
        assert_eq!(repair(dir.path()), ["CustomSkinLoader/caches/zeros"]);
        let left = files_of(dir.path());
        assert_eq!(
            left.keys().collect::<Vec<_>>(),
            [
                "CustomSkinLoader/caches/empty",
                "CustomSkinLoader/caches/healthy",
                "CustomSkinLoader/caches/late"
            ]
        );
        assert_eq!(left["CustomSkinLoader/caches/late"], late);
    }

    #[test]
    fn zeros_outside_the_repaired_caches_stay() {
        let dir = tempfile::tempdir().unwrap();
        for relative in [
            "usercache.json",
            ".cache/zeros",
            "dynamic-resource-pack-cache/zeros",
            "CustomSkinLoader/zeros",
            "CustomSkinLoader/other/zeros",
            "mods/zeros",
        ] {
            put(dir.path(), relative, &[0; 20]);
        }
        let before = files_of(dir.path());
        assert!(repair(dir.path()).is_empty());
        assert_eq!(files_of(dir.path()), before);
    }

    #[test]
    fn repair_does_not_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "zeros", &[0; 20]);
        put(dir.path(), "CustomSkinLoader/caches/mine", &[0; 20]);
        link_dir(&dir.path().join("CustomSkinLoader/caches/away"), outside.path());
        assert_eq!(repair(dir.path()), ["CustomSkinLoader/caches/mine"]);
        assert_eq!(files_of(outside.path())["zeros"], [0; 20], "what the link points to stays");
        // A repaired folder that is itself a link is not entered.
        let elsewhere = tempfile::tempdir().unwrap();
        put(elsewhere.path(), "caches/zeros", &[0; 20]);
        fs::remove_dir_all(dir.path().join("CustomSkinLoader")).unwrap();
        fs::create_dir_all(dir.path().join("CustomSkinLoader")).unwrap();
        link_dir(&dir.path().join("CustomSkinLoader/caches"), &elsewhere.path().join("caches"));
        assert!(repair(dir.path()).is_empty());
        assert_eq!(files_of(elsewhere.path())["caches/zeros"], [0; 20]);
    }

    // scan

    #[test]
    fn caches_are_found_by_name_up_to_the_fourth_level() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "Cache.bin", b"1");
        put(dir.path(), "a/MyCache/x", b"22");
        put(dir.path(), "a/b/some_cache.json", b"333");
        put(dir.path(), "a/b/c/cache/x", b"4444");
        put(dir.path(), "a/b/c/d/cache/x", b"55555");
        put(dir.path(), "a/b/c/d/e/cache/x", b"666666");
        put(dir.path(), "plain/file.txt", b"7");
        let found = scan(dir.path());
        assert_eq!(paths(&found), ["a/b/c/cache", "a/b/some_cache.json", "a/MyCache", "Cache.bin"]);
    }

    #[test]
    fn a_found_cache_is_one_item_with_its_size() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), ".cache/a", &[1; 10]);
        put(dir.path(), ".cache/nested/cache/b", &[1; 20]);
        put(dir.path(), "usercache.json", &[1; 5]);
        let found = scan(dir.path());
        assert_eq!(
            found,
            [
                CacheItem { path: ".cache".into(), size: 30, files: 2, folder: true, known: true },
                CacheItem { path: "usercache.json".into(), size: 5, files: 1, folder: false, known: true },
            ],
            "nothing inside .cache is an item of its own"
        );
    }

    #[test]
    fn known_caches_are_told_from_the_rest_by_path() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "CUSTOMSKINLOADER/CACHES/x", &[1; 4]);
        put(dir.path(), "data/serilum/cache/x", &[1; 3]);
        put(dir.path(), "caches/x", &[1; 2]);
        put(dir.path(), "local/crash_assistant/mod_data_cache_v5/x", &[1; 1]);
        let known: Vec<(String, bool)> = scan(dir.path()).into_iter().map(|i| (i.path, i.known)).collect();
        assert_eq!(
            known,
            [
                ("CUSTOMSKINLOADER/CACHES".to_string(), true),
                ("data/serilum/cache".to_string(), false),
                ("caches".to_string(), false),
                ("local/crash_assistant/mod_data_cache_v5".to_string(), true),
            ]
        );
    }

    #[test]
    fn biggest_first_then_by_path() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "b_cache", &[1; 5]);
        put(dir.path(), "a_cache", &[1; 5]);
        put(dir.path(), "big_cache", &[1; 50]);
        assert_eq!(paths(&scan(dir.path())), ["big_cache", "a_cache", "b_cache"]);
    }

    #[test]
    fn scan_skips_links_and_what_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "cache/x", &[1; 9]);
        put(outside.path(), "x", &[1; 9]);
        link_dir(&dir.path().join("cache"), &outside.path().join("cache"));
        link_dir(&dir.path().join("through"), outside.path());
        put(dir.path(), "real_cache/x", &[1; 3]);
        link_dir(&dir.path().join("real_cache/inside"), outside.path());
        let found = scan(dir.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].path.as_str(), found[0].size, found[0].files),
            ("real_cache", 3, 1),
            "a link adds nothing"
        );
        assert!(scan(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn a_cache_folder_with_a_map_folder_inside_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "mycache/deep/er/xaero/x.dat", b"map");
        put(dir.path(), "othercache/.voxy/x", b"map");
        put(dir.path(), "third_cache/VoxyWorlds/x", b"map");
        put(dir.path(), "fourth_cache/a/saves/x", b"map");
        put(dir.path(), "jarcache/voxy-1.jar", b"jar");
        put(dir.path(), ".cache/connector/voxy-2.jar", b"jar");
        put(dir.path(), ".horizon-cache/resourcepacks/pack.zip", b"zip");
        assert_eq!(paths(&scan(dir.path())), [".cache", ".horizon-cache", "jarcache"]);
    }

    #[test]
    fn no_known_cache_is_protected_or_unsafe() {
        for row in KNOWN {
            let path = safe_relative(row.path).unwrap_or_else(|| panic!("{} is not a safe path", row.path));
            for part in path.components() {
                let name = part.as_os_str().to_str().unwrap();
                assert!(!is_protected(name) && !is_map_data(name), "{} holds {name}", row.path);
            }
            assert!(row.path.to_lowercase().split('/').any(|part| part.contains("cache")), "{}", row.path);
        }
    }

    /// Every protected name, each holding what a cache scan would take, at the top and one folder in.
    fn untouchable_build(root: &Path) {
        let names = [
            "saves",
            "config",
            "defaultconfigs",
            "mods",
            "resourcepacks",
            "shaderpacks",
            "schematics",
            "screenshots",
            "logs",
            "crash-reports",
            "sablexaeromaps",
            ".voxy",
            ".lss",
            "journeymap",
            "voxelmap",
            "ftbchunks",
            "Distant_Horizons_server_data",
            "XaeroWaypoints_BACKUP240807",
            "XaeroWorldMap",
            "xaero",
            "voxy",
            "Voxy-worlds",
            ".launcher",
            ".launcher-locks",
            "SAVES",
        ];
        for name in names {
            for base in [name.to_string(), format!("local/{name}")] {
                put(root, &format!("{base}/cache/x.bin"), b"data");
                put(root, &format!("{base}/some.cache"), b"data");
                put(root, &format!("{base}/zeros.bin"), &[0; 30]);
                put(root, &format!("{base}/CustomSkinLoader/caches/zeros"), &[0; 30]);
            }
        }
        put(root, ".lss/cache/server/minecraft_overworld.bin", b"far chunks");
        put(root, "local/ftbchunks/data/cache", b"chunks");
        put(root, "xaero/some_cache/x", b"waypoints");
        // What the player keeps under other names, and a world called «Geocache»: a name with
        // "cache" in it is no reason to take it.
        for kept in [
            "saves_old/World/cachedata.dat",
            "saves - Copy/Geocache/level.dat",
            "saves - Copy/Geocache/region/r.0.0.mca",
            "backups/Geocache-2026-12-01.zip",
            "simplebackups/Cache Valley/x.dat",
            "worlds/cache/x.dat",
            "kubejs/server_scripts/cache.js",
            "kubejs/data/x/cache/x.json",
            "scripts/cache_upgrades.zs",
            "datapacks/cache_loot.zip",
            "mods_disabled/recipecache-1.0.jar",
            "config - Copy/entityculling-cache.json",
            "replay_recordings/cache run.mcpr",
            ".bobby/geocache.net",
            "journeymap_cache/x.png",
            "Geocache/level.dat",
            "Geocache/region/r.0.0.mca",
            "Geocache/playerdata/p.dat",
            "tools/Geocache/level.dat",
            "cache_a/mods/x.jar",
            "cache_b/config/x.toml",
            "cache_c/Geocache/level.dat",
            "cache_c/Geocache/region/r.0.0.mca",
            "cache_d/deep/playerdata/p.dat",
            "cache_e/deep/Backup 1/x",
            "cache_f/logs/latest.log",
        ] {
            put(root, kept, b"the player's");
        }
    }

    #[test]
    fn the_players_data_is_never_offered_or_touched() {
        let dir = tempfile::tempdir().unwrap();
        untouchable_build(dir.path());
        // One real cache and one real skin cache beside them: the calls do work.
        put(dir.path(), "dynamic-resource-pack-cache/x", b"cache");
        put(dir.path(), "CustomSkinLoader/caches/zeros", &[0; 30]);
        put(dir.path(), "CustomSkinLoader/caches/skin", b"png");
        let before = files_of(dir.path());
        let found = scan(dir.path());
        assert_eq!(paths(&found), ["CustomSkinLoader/caches", "dynamic-resource-pack-cache"]);
        assert_eq!(repair(dir.path()), ["CustomSkinLoader/caches/zeros"]);
        let all: Vec<String> = found.iter().map(|i| i.path.clone()).collect();
        let done = clear(dir.path(), &all, &really).unwrap();
        assert_eq!((done.cleared, done.failed.len()), (2, 0));
        let mut expected = before;
        expected.retain(|path, _| {
            !path.starts_with("dynamic-resource-pack-cache") && !path.starts_with("CustomSkinLoader/caches")
        });
        assert_eq!(files_of(dir.path()), expected, "every file of the player's is there, with its bytes");
    }

    #[test]
    fn a_cache_with_player_data_inside_is_not_offered_but_known_ones_may_hold_pack_folders() {
        let dir = tempfile::tempdir().unwrap();
        // Not known: any protected folder inside keeps it out.
        put(dir.path(), "x_cache/resourcepacks/pack.zip", b"zip");
        put(dir.path(), "y_cache/a/b/shaderpacks/s.zip", b"zip");
        // Known: pack folders are fine, a world or a level is not.
        put(dir.path(), ".horizon-cache/resourcepacks/pack.zip", b"zip");
        put(dir.path(), ".cache/mods/x.jar", b"jar");
        put(dir.path(), "usercache.json", b"[]");
        put(dir.path(), "dynamic-data-pack-cache/world/x", b"w");
        put(dir.path(), "dynamic-resource-pack-cache/a/level.dat", b"w");
        put(dir.path(), "local/crash_assistant/mod_data_cache_v4/region/r", b"w");
        put(dir.path(), "local/crash_assistant/mod_data_cache_v5/playerdata/p", b"w");
        put(dir.path(), "CustomSkinLoader/caches/Backup/x", b"w");
        assert_eq!(paths(&scan(dir.path())), [".cache", ".horizon-cache", "usercache.json"]);
    }

    #[test]
    fn a_link_named_like_map_data_inside_a_cache_keeps_it_out() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(dir.path(), "a_cache/x", b"1");
        link_dir(&dir.path().join("a_cache/saves"), outside.path());
        put(dir.path(), "b_cache/x", b"1");
        assert_eq!(paths(&scan(dir.path())), ["b_cache"]);
    }

    #[test]
    fn names_that_win32_reads_as_another_name_are_never_used() {
        // Win32 drops trailing dots and spaces: `saves.` would open `saves`. Made through the
        // `\\?\` form, which keeps them.
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for relative in [
            "saves./World/cache/x.dat",
            "mods /cache/x.dat",
            "odd_cache./x",
            "odd_cache /x",
            "inside_cache/saves./x",
            "inside_cache2/fine/odd. /x",
            "CustomSkinLoader/caches/zeros.",
            "CustomSkinLoader/caches/zeros ",
        ] {
            let path = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, if relative.starts_with("Custom") { &[0u8; 8][..] } else { b"data" }).unwrap();
        }
        put(&root, "fine_cache/x", b"ok");
        assert_eq!(paths(&scan(&root)), ["fine_cache"]);
        assert!(repair(&root).is_empty(), "files named so are left alone");
        // A path that is odd is refused by the check right before the removal as well.
        let odd = CacheItem { path: "odd_cache.".into(), size: 4, files: 1, folder: true, known: false };
        assert!(remove_checked(&root, &odd, &|_| panic!("must not be removed")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_read_all_the_way_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "x_cache/fine/a", b"1");
        put(dir.path(), "x_cache/locked/b", b"2");
        let meta = fs::symlink_metadata(dir.path().join("x_cache")).unwrap();
        let measure = |read: &dyn Fn(&Path) -> io::Result<fs::ReadDir>| {
            measured(&dir.path().join("x_cache"), "x_cache".into(), &meta, read)
        };
        assert_eq!(measure(&|p| fs::read_dir(p)).map(|i| (i.size, i.files)), Some((2, 2)));
        let denied = |p: &Path| {
            if p.ends_with("locked") {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                fs::read_dir(p)
            }
        };
        assert_eq!(measure(&denied), None, "what is in it is unknown, so it is not offered");
        assert_eq!(measure(&|_| Err(io::Error::from(io::ErrorKind::PermissionDenied))), None);
    }

    // clear

    #[test]
    fn clear_moves_what_scan_found_and_counts_it() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), ".cache/a", &[1; 10]);
        put(dir.path(), "usercache.json", &[1; 5]);
        put(dir.path(), "keep_cache/a", &[1; 7]);
        let gone = RefCell::new(Vec::new());
        let remove = |path: &Path| {
            gone.borrow_mut().push(path.strip_prefix(dir.path()).unwrap().to_path_buf());
            really(path)
        };
        let done =
            clear(dir.path(), &[".cache".into(), "usercache.json".into(), ".cache".into()], &remove).unwrap();
        assert_eq!(done, CachesCleared { cleared: 2, freed: 15, failed: Vec::new() });
        assert_eq!(gone.borrow().len(), 2, "a path given twice is moved once");
        assert_eq!(files_of(dir.path()).keys().collect::<Vec<_>>(), ["keep_cache/a"]);
    }

    #[test]
    fn a_path_scan_did_not_find_refuses_the_whole_call() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), ".cache/a", &[1; 10]);
        put(dir.path(), "saves/world/level.dat", b"world");
        put(dir.path(), ".voxy/cache/x", b"far");
        put(dir.path(), "plain.txt", b"x");
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "cache/x", b"x");
        let absolute = outside.path().join("cache").to_string_lossy().into_owned();
        let calls = RefCell::new(0);
        let remove = |_: &Path| {
            *calls.borrow_mut() += 1;
            Ok(())
        };
        let before = files_of(dir.path());
        for bad in [
            "../x",
            "..\\x",
            absolute.as_str(),
            "saves",
            ".voxy",
            ".voxy/cache",
            "plain.txt",
            ".cache/a",
            "gone_cache",
            ".CACHE",
            "",
            "./.cache",
        ] {
            let err = clear(dir.path(), &[".cache".into(), bad.into()], &remove).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput, "{bad:?}");
        }
        assert_eq!(*calls.borrow(), 0, "nothing is removed, the valid path beside the bad one included");
        assert_eq!(files_of(dir.path()), before);
    }

    #[test]
    fn one_failure_is_told_and_the_rest_go_on() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "a_cache/x", &[1; 3]);
        put(dir.path(), "b_cache/x", &[1; 4]);
        put(dir.path(), "c_cache/x", &[1; 5]);
        let remove = |path: &Path| {
            if path.ends_with("b_cache") { Err(io::Error::other("in use")) } else { really(path) }
        };
        let all: Vec<String> = scan(dir.path()).into_iter().map(|i| i.path).collect();
        let done = clear(dir.path(), &all, &remove).unwrap();
        assert_eq!(done, CachesCleared { cleared: 2, freed: 8, failed: vec!["b_cache".into()] });
        assert_eq!(files_of(dir.path()).keys().collect::<Vec<_>>(), ["b_cache/x"]);
    }

    #[test]
    fn an_item_that_became_a_link_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "cache/x", b"theirs");
        put(dir.path(), "a_cache/x", &[1; 9]);
        put(dir.path(), "dir/b_cache/x", &[1; 4]);
        put(dir.path(), "c_cache/x", &[1; 1]);
        let calls = RefCell::new(Vec::new());
        // While the first goes, the second's folder and the third itself are swapped for links.
        let remove = |path: &Path| {
            calls.borrow_mut().push(path.file_name().unwrap().to_string_lossy().into_owned());
            if path.ends_with("a_cache") {
                fs::remove_dir_all(dir.path().join("dir")).unwrap();
                link_dir(&dir.path().join("dir"), outside.path());
                fs::remove_dir_all(dir.path().join("c_cache")).unwrap();
                link_dir(&dir.path().join("c_cache"), &outside.path().join("cache"));
            }
            really(path)
        };
        let done =
            clear(dir.path(), &["a_cache".into(), "dir/b_cache".into(), "c_cache".into()], &remove).unwrap();
        assert_eq!(*calls.borrow(), ["a_cache"], "nothing else is handed to remove");
        assert_eq!((done.cleared, done.freed), (1, 9));
        assert_eq!(done.failed, ["dir/b_cache", "c_cache"]);
        assert_eq!(files_of(outside.path())["cache/x"], b"theirs");
    }
}
