//! Horizon's signed builds on this computer, under `<minecraft>/horizon/`, one for each Minecraft
//! version some build plays (`builds.json`). The newest nightly is looked for at most once a day
//! for each version; a new one takes the place of its version's only once it is downloaded,
//! unpacked and has answered `--launch-api`. When the network fails, the one here plays. Nothing is
//! removed while a Horizon build runs or while some build's version cannot be told.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use launcher_core::core_app::CoreApp;
use launcher_core::launch::engine::engine_of;
use launcher_core::net::downloader::{DownloadProgress, DownloadTask, ExpectedHash};
use launcher_core::net::meta::MetaClient;
use launcher_core::storage::json::{backup_corrupt_file, write_json_file};
use launcher_core::storage::versions::{RECORD_FILE, VersionStore};
use launcher_shared::{AppError, AppResult, ErrorCode};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use super::release::{self, DATED_REFS, DOWNLOAD, NIGHTLY, NIGHTLY_RELEASE};
use super::{args, engine};
use crate::dto::VersionDto;

/// How long a look at the nightly holds.
const DAY: u64 = 24 * 60 * 60;
/// The builds here.
const STATE: &str = "builds.json";
/// The whole SHA-256 of a build, kept in its folder: what a damaged `builds.json` is rebuilt from.
const MARKER: &str = "sha256";
/// How many unstartable builds are remembered.
const MOST_REFUSED: usize = 8;
/// The launcher version that judges a build unstartable: another one judges again.
const JUDGE: &str = env!("CARGO_PKG_VERSION");
/// The one build's record the launcher kept before `builds.json`.
const OLD_STATE: &str = "current.json";
/// The only Minecraft Horizon played while the launcher kept `current.json`: what such a build
/// that cannot tell plays, and whose resources are in `prepared`.
const OLD_MINECRAFT: &str = "26.3";

/// A downloaded archive: which one, by its SHA-256 (a folder's short id when a rebuilt state could
/// not tell the whole one, which no release has).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Archive {
    sha256: String,
    archive: String,
    /// When the nightly was last looked at for this version.
    #[serde(default)]
    checked: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// The newest nightly's Minecraft version and its archive's SHA-256.
    newest: Option<String>,
    newest_sha: Option<String>,
    /// Builds whose programs this launcher cannot start, the latest last: not downloaded again.
    refused: Vec<String>,
    refused_by: String,
    /// The build in use for each Minecraft version.
    builds: BTreeMap<String, Archive>,
    /// Folders a rebuild could not identify: left alone this time.
    #[serde(skip)]
    unidentified: Vec<PathBuf>,
    /// The damaged file could not be put aside: it is not written over.
    #[serde(skip)]
    keep_file: bool,
}

/// A build Horizon offers for this computer, as it signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Release {
    game: String,
    sha256: String,
    archive: String,
    url: String,
}

/// An unpacked Horizon build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Its archive's SHA-256, shortened: which build it is.
    pub id: String,
    /// The Minecraft version it plays.
    pub minecraft: String,
    pub client: PathBuf,
    pub prepare: PathBuf,
}

/// Why an unpacked build's programs did not prove it.
#[derive(Debug)]
enum Unproven {
    /// They answered, and this launcher cannot start them.
    Refused(AppError),
    /// They gave no answer (they could not run here now).
    Silent(AppError),
}

/// Where builds come from and what the launcher's builds are: GitHub and the core, or a test's.
trait Source {
    /// The newest nightly.
    async fn nightly(&self) -> AppResult<Release>;
    /// The newest dated nightly of `game` not among `refused`, if Horizon still has one.
    async fn dated(&self, game: &str, refused: &[String]) -> AppResult<Option<Release>>;
    /// Downloads `release` and unpacks it into its folder under `root`.
    async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()>;
    /// Whether both programs of `found` answer for its version.
    async fn prove(&self, found: &Installed) -> Result<(), Unproven>;
    /// The versions the launcher's Horizon builds name; none when one cannot be told.
    fn named(&self) -> Option<BTreeSet<String>>;
    /// Some Horizon build's game runs.
    fn running(&self) -> bool;
}

/// What a look at the nightly leaves to do for version `game`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The build here plays.
    Play,
    /// The nightly is downloaded.
    Download,
    /// A dated nightly of that version is looked for.
    Dated,
    /// The nightly is one this launcher cannot start, and there is none here.
    Refused,
}

/// What to do for `game` when the newest nightly plays `newest`, its archive is `sha256`, the
/// build here for `game` is `here` and that archive was `refused` before.
fn decide(game: &str, newest: &str, sha256: &str, here: Option<&str>, refused: bool) -> Step {
    if game != newest {
        return if here.is_some() { Step::Play } else { Step::Dated };
    }
    match here {
        Some(here) if here == sha256 || refused => Step::Play,
        None if refused => Step::Refused,
        _ => Step::Download,
    }
}

/// The module's folder in the Minecraft folder `minecraft`.
pub fn root(minecraft: &Path) -> PathBuf {
    minecraft.join("horizon")
}

/// Where the resources of version `game` are prepared (26.3's stay where they were).
pub fn resources_dir(root: &Path, game: &str) -> PathBuf {
    let old = root.join("prepared");
    if game == OLD_MINECRAFT && old.is_dir() { old } else { root.join(format!("prepared-{game}")) }
}

/// Where Minecraft `game`'s server jar is kept.
pub fn server_jar(root: &Path, game: &str) -> PathBuf {
    root.join(format!("server-{game}.jar"))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

fn build_dir(root: &Path, sha256: &str) -> PathBuf {
    root.join("builds").join(&sha256[..12.min(sha256.len())])
}

/// `name` in `dir` or a folder up to two levels under it (an archive keeps its files in one).
fn find(dir: &Path, name: &str, depth: u8) -> Option<PathBuf> {
    let here = dir.join(name);
    if here.is_file() {
        return Some(here);
    }
    if depth == 0 {
        return None;
    }
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .find_map(|e| find(&e.path(), name, depth - 1))
}

fn installed(root: &Path, sha256: &str, game: &str) -> Option<Installed> {
    let client = find(&build_dir(root, sha256), &exe("horizon-client"), 2)?;
    let prepare = client.with_file_name(exe("horizon-prepare"));
    prepare.is_file().then(|| Installed {
        id: sha256[..12.min(sha256.len())].into(),
        minecraft: game.into(),
        client,
        prepare,
    })
}

fn lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && lower_hex(text)
}

/// A build folder's name: the first twelve digits of its archive's SHA-256.
fn is_short_id(text: &str) -> bool {
    text.len() == 12 && lower_hex(text)
}

impl State {
    fn installed(&self, root: &Path, game: &str) -> Option<Installed> {
        installed(root, &self.builds.get(game)?.sha256, game)
    }

    /// The build here of the newest version.
    fn best(&self, root: &Path) -> Option<Installed> {
        let mut games: Vec<&String> = self.builds.keys().collect();
        games.sort_by_key(|g| release::numbers(g));
        games.into_iter().rev().find_map(|g| self.installed(root, g))
    }

    /// Whether `game`'s nightly was looked at less than a day before `now` (a clock set back or
    /// ahead: it was not).
    fn fresh(&self, game: &str, now: u64) -> bool {
        self.builds.get(game).is_some_and(|b| b.checked <= now && now - b.checked < DAY)
    }

    fn looked(&mut self, game: &str, now: u64) {
        if let Some(build) = self.builds.get_mut(game) {
            build.checked = now;
        }
    }

    fn refuse(&mut self, sha256: &str) {
        self.refused_by = JUDGE.into();
        self.refused.retain(|s| s != sha256);
        self.refused.push(sha256.to_string());
        let extra = self.refused.len().saturating_sub(MOST_REFUSED);
        self.refused.drain(..extra);
    }

    /// The entry of `from` goes under `to`, or goes when `to` has its own build.
    fn relabel(&mut self, from: &str, to: &str) {
        if let Some(mut entry) = self.builds.remove(from) {
            entry.checked = 0;
            self.builds.entry(to.to_string()).or_insert(entry);
        }
    }
}

/// What `builds.json` holds.
enum Stored {
    Missing,
    Whole(State),
    /// Bad JSON, a read error or an entry that cannot be used: nothing of it is trusted.
    Damaged,
}

fn read_state(root: &Path) -> Stored {
    let bytes = match fs::read(root.join(STATE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Stored::Missing,
        Err(e) => {
            tracing::warn!("Unable to read Horizon's builds: {e}");
            return Stored::Damaged;
        }
    };
    let Ok(mut state) = serde_json::from_slice::<State>(&bytes) else { return Stored::Damaged };
    let entries = state.builds.len();
    // Only what may safely become a path.
    state
        .builds
        .retain(|game, b| release::game_version(game) && (is_sha256(&b.sha256) || is_short_id(&b.sha256)));
    if state.builds.len() != entries {
        return Stored::Damaged;
    }
    state.newest = state.newest.filter(|g| release::game_version(g));
    if state.refused_by != JUDGE {
        state.refused.clear();
    }
    Stored::Whole(state)
}

/// The version the client says it plays: its kept `--launch-api` reply, else asked now.
fn reply_game(client: &Path) -> Option<String> {
    let (reply, succeeded) = engine::reply(client).ok()?;
    game_in(&reply).filter(|_| succeeded)
}

/// The version a `--launch-api` reply names.
fn game_in(reply: &str) -> Option<String> {
    let reply: serde_json::Value = serde_json::from_str(reply).ok()?;
    reply["minecraft"].as_str().filter(|g| release::game_version(g)).map(str::to_string)
}

/// Whether the client of the build in `dir` has told its version: its kept reply names one.
fn told(dir: &Path) -> bool {
    find(dir, &exe("horizon-client"), 2)
        .and_then(|client| fs::read_to_string(engine::kept_reply(&client)).ok())
        .is_some_and(|reply| game_in(&reply).is_some())
}

/// What `current.json` told, its build under the version its client says it plays (26.3 when it
/// cannot tell); never looked at, so the next start looks.
fn migrated(root: &Path) -> Option<State> {
    #[derive(Deserialize)]
    struct Current {
        sha256: String,
        archive: String,
    }
    let old: Current = serde_json::from_slice(&fs::read(root.join(OLD_STATE)).ok()?).ok()?;
    let found = is_sha256(&old.sha256).then(|| installed(root, &old.sha256, OLD_MINECRAFT)).flatten()?;
    let game = reply_game(&found.client).unwrap_or_else(|| OLD_MINECRAFT.into());
    let entry = Archive { sha256: old.sha256, archive: old.archive, checked: 0 };
    Some(State { builds: BTreeMap::from([(game, entry)]), ..State::default() })
}

/// The builds as their folders tell: the version from each client, the SHA-256 from the folder's
/// marker, else the folder's short id. Of two builds of a version the one with a marker (it was
/// proven), then the later one.
fn rebuilt(root: &Path) -> State {
    let mut state = State::default();
    let mut best: BTreeMap<String, (bool, SystemTime, Archive)> = BTreeMap::new();
    for entry in fs::read_dir(root.join("builds")).into_iter().flatten().flatten() {
        let (dir, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if !dir.is_dir() || name.starts_with('.') {
            continue;
        }
        let marked = fs::read_to_string(dir.join(MARKER))
            .ok()
            .map(|sha| sha.trim().to_string())
            .filter(|sha| is_sha256(sha) && sha.starts_with(&name));
        let found = is_short_id(&name).then(|| installed(root, &name, OLD_MINECRAFT)).flatten();
        let Some(game) = found.and_then(|found| reply_game(&found.client)) else {
            state.unidentified.push(dir);
            continue;
        };
        let at = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let rank = (marked.is_some(), at);
        if best.get(&game).is_none_or(|(marked, at, _)| (*marked, *at) < rank) {
            let archive = archive_name().unwrap_or_default().to_string();
            let entry = Archive { sha256: marked.unwrap_or(name), archive, checked: 0 };
            best.insert(game, (rank.0, rank.1, entry));
        }
    }
    state.builds = best.into_iter().map(|(game, (.., entry))| (game, entry)).collect();
    state
}

/// The builds here, and whether `builds.json` was damaged. Asks the programs that have no kept
/// reply, so never on an async worker.
fn load(root: &Path) -> (State, bool) {
    let (mut state, damaged) = match read_state(root) {
        Stored::Whole(state) => (state, false),
        Stored::Missing => (migrated(root).unwrap_or_else(|| rebuilt(root)), false),
        Stored::Damaged => (rebuilt(root), true),
    };
    // A build filed under a version its client does not play (it could not tell when filed).
    let wrong: Vec<(String, String)> = state
        .builds
        .keys()
        .filter_map(|game| {
            let said = reply_game(&state.installed(root, game)?.client)?;
            (said != *game).then(|| (game.clone(), said))
        })
        .collect();
    for (game, said) in wrong {
        state.relabel(&game, &said);
    }
    (state, damaged)
}

/// Whether the state was written; `current.json` goes once it is.
fn write_state(root: &Path, state: &State) -> bool {
    if state.keep_file {
        return false;
    }
    // Each build's whole SHA-256 beside it first.
    for build in state.builds.values().filter(|b| is_sha256(&b.sha256)) {
        let marker = build_dir(root, &build.sha256).join(MARKER);
        if fs::read_to_string(&marker).ok().as_deref() != Some(build.sha256.as_str()) {
            let _ = fs::write(marker, &build.sha256);
        }
    }
    let written = serde_json::to_value(state).map_err(io::Error::other).and_then(|value| {
        fs::create_dir_all(root)?;
        write_json_file(&root.join(STATE), &value, 4)
    });
    match written {
        Ok(()) => {
            let _ = fs::remove_file(root.join(OLD_STATE));
            true
        }
        Err(e) => {
            tracing::warn!("Unable to note Horizon's builds: {e}");
            false
        }
    }
}

/// The build here for Minecraft `game`, nothing looked at or downloaded.
pub fn present(minecraft: &Path, game: &str) -> Option<Installed> {
    let root = root(minecraft);
    load(&root).0.installed(&root, game)
}

/// The newest version with a build here; else the newest nightly's, else 26.3.
pub fn newest_here(minecraft: &Path) -> String {
    let root = root(minecraft);
    let state = load(&root).0;
    state.best(&root).map(|b| b.minecraft).or(state.newest).unwrap_or_else(|| OLD_MINECRAFT.into())
}

/// The newest nightly's version as last looked at, if a build of it can be started: not one this
/// launcher refused with none of that version here. No network.
pub fn known_newest(minecraft: &Path) -> Option<String> {
    let Stored::Whole(state) = read_state(&root(minecraft)) else { return None };
    let newest = state.newest?;
    let refused = state.newest_sha.is_some_and(|sha| state.refused.contains(&sha));
    (!refused || state.builds.contains_key(&newest)).then_some(newest)
}

fn io_error(path: &Path, e: io::Error) -> AppError {
    AppError::new(ErrorCode::of_io(&e), format!("{}: {e}", path.display()))
        .with_param("path", path.to_string_lossy())
}

/// Horizon's build for this computer of Minecraft `minecraft` (none: the newest nightly's), looked
/// at over a day ago or not here; `report` follows a download.
pub async fn ensure(
    core: &CoreApp,
    minecraft: Option<&str>,
    report: &(dyn Fn(f64, f64) + Send + Sync),
) -> AppResult<Installed> {
    // Builds started together share the state and the folder being unpacked.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let root = root(&core.paths.minecraft_dir);
    // Where 0.1.2 and before kept the checksums.
    let _ = fs::remove_dir_all(root.join("index"));
    ensure_from(&GitHub { core, report }, &root, minecraft, now()).await
}

fn fall_back(here: Option<Installed>, e: AppError) -> AppResult<Installed> {
    match here {
        Some(found) => {
            tracing::warn!("Horizon cannot be updated now; the build here plays: {}", e.detail);
            Ok(found)
        }
        None => Err(e),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| AppError::internal(e.to_string()))
}

async fn ensure_from<S: Source>(
    source: &S,
    root: &Path,
    asked: Option<&str>,
    now: u64,
) -> AppResult<Installed> {
    if let Some(wrong) = asked.filter(|g| !release::game_version(g)) {
        return Err(AppError::new(ErrorCode::InvalidInput, format!("no Minecraft version {wrong:?}")));
    }
    let at = root.to_path_buf();
    let (mut state, damaged) = blocking(move || load(&at)).await?;
    if damaged {
        if let Err(e) = backup_corrupt_file(&root.join(STATE)) {
            tracing::warn!("Unable to put Horizon's damaged builds.json aside: {e}");
            state.keep_file = true;
        }
        write_state(root, &state);
    } else if root.join(OLD_STATE).is_file() {
        write_state(root, &state);
    }
    let wanted = asked.map(str::to_string).or_else(|| state.newest.clone());
    let here = wanted.as_deref().and_then(|g| state.installed(root, g));
    if let Some(found) = here.as_ref().filter(|found| state.fresh(&found.minecraft, now)) {
        return Ok(found.clone());
    }
    let nightly = match source.nightly().await {
        Ok(nightly) => nightly,
        Err(e) => {
            let here = here.or_else(|| asked.is_none().then(|| state.best(root)).flatten());
            return fall_back(here, e);
        }
    };
    state.newest = Some(nightly.game.clone());
    state.newest_sha = Some(nightly.sha256.clone());
    // The signed word on which version this very build plays.
    let misfiled = state.builds.iter().find(|(g, b)| b.sha256 == nightly.sha256 && **g != nightly.game);
    if let Some(game) = misfiled.map(|(g, _)| g.clone()) {
        state.relabel(&game, &nightly.game);
    }
    let game = asked.unwrap_or(&nightly.game).to_string();
    let here = state.installed(root, &game);
    let have = here.as_ref().and(state.builds.get(&game)).map(|b| b.sha256.as_str());
    let refused = state.refused.contains(&nightly.sha256);
    let step = decide(&game, &nightly.game, &nightly.sha256, have, refused);
    let mut from_nightly = step == Step::Download;
    let mut release = match step {
        Step::Play => {
            state.looked(&game, now);
            settle(source, root, &mut state, &game);
            return fall_back(here, gone(&game, &nightly.game));
        }
        Step::Download => nightly.clone(),
        Step::Dated | Step::Refused => match source.dated(&game, &state.refused).await {
            Ok(Some(release)) => release,
            other => {
                write_state(root, &state);
                return Err(other.err().unwrap_or_else(|| match step {
                    Step::Refused => AppError::new(
                        ErrorCode::LaunchFailed,
                        "Horizon's newest build is not one this launcher can start",
                    ),
                    _ => gone(&game, &nightly.game),
                }));
            }
        },
    };
    loop {
        if installed(root, &release.sha256, &game).is_none()
            && let Err(e) = source.fetch(root, &release).await
        {
            // Not noted as looked at: the next start tries again.
            write_state(root, &state);
            return fall_back(here, e);
        }
        let proven = match installed(root, &release.sha256, &game) {
            Some(found) => source.prove(&found).await.map(|()| found),
            None => Err(Unproven::Silent(AppError::new(
                ErrorCode::InvalidInput,
                "Horizon's archive has no game in it",
            ))),
        };
        let why = match proven {
            Ok(found) => {
                let entry = Archive { sha256: release.sha256, archive: release.archive, checked: now };
                state.builds.insert(game.clone(), entry);
                settle(source, root, &mut state, &game);
                return Ok(found);
            }
            Err(why) => why,
        };
        let e = match why {
            Unproven::Refused(e) => {
                let dir = build_dir(root, &release.sha256);
                if !source.running() && !state.builds.values().any(|b| build_dir(root, &b.sha256) == dir) {
                    drop_folder(&dir);
                }
                state.refuse(&release.sha256);
                // None here to fall back on: a dated nightly of the version may start.
                if from_nightly
                    && here.is_none()
                    && let Ok(Some(dated)) = source.dated(&game, &state.refused).await
                {
                    (release, from_nightly) = (dated, false);
                    continue;
                }
                e
            }
            Unproven::Silent(e) => e,
        };
        // The one here plays; the new one is tried again another day.
        state.looked(&game, now);
        write_state(root, &state);
        return fall_back(here, e);
    }
}

/// Horizon has no build of Minecraft `game` to give; its newest plays `newest`.
fn gone(game: &str, newest: &str) -> AppError {
    AppError::new(
        ErrorCode::NoCompatibleVersion,
        format!("Horizon has no build for Minecraft {game}; its newest plays {newest}"),
    )
    .with_param("game", game)
    .with_param("newest", newest)
}

/// Writes the changed state, then removes what no build needs any more: nothing while a Horizon
/// build runs or while some build's version cannot be told.
fn settle<S: Source>(source: &S, root: &Path, state: &mut State, starting: &str) {
    if !write_state(root, state) || source.running() {
        return;
    }
    if let Some(named) = source.named()
        && clean(root, state, starting, &named)
    {
        write_state(root, state);
    }
}

/// The version a file or folder of `horizon/` is for: `prepared-<version>`, `server-<version>.jar`,
/// and 26.3's old `prepared`.
fn version_of(name: &str) -> Option<&str> {
    if name == "prepared" {
        return Some(OLD_MINECRAFT);
    }
    name.strip_prefix("prepared-")
        .or_else(|| name.strip_prefix("server-")?.strip_suffix(".jar"))
        .filter(|g| release::game_version(g))
}

/// Removes version `game`'s resources and server jar; whether they all went.
fn drop_resources(root: &Path, game: &str) -> bool {
    let old = game != OLD_MINECRAFT || drop_folder(&root.join("prepared"));
    let prepared = drop_folder(&root.join(format!("prepared-{game}")));
    let jar = server_jar(root, game);
    let _ = fs::remove_file(&jar);
    old && prepared && !jar.exists()
}

/// Drops the versions no build names that are neither started now nor the newest, with their
/// resources; the folders no version's entry names (but the newest nightly's, which may be waiting
/// to answer); what earlier removals left. Whether an entry went.
fn clean(root: &Path, state: &mut State, starting: &str, named: &BTreeSet<String>) -> bool {
    let newest = state.newest.clone();
    let needed = |game: &str| game == starting || newest.as_deref() == Some(game) || named.contains(game);
    let unneeded: Vec<String> = state.builds.keys().filter(|g| !needed(g)).cloned().collect();
    let mut dropped = false;
    for game in unneeded {
        let dir = build_dir(root, &state.builds[&game].sha256);
        if !busy(&dir) && drop_resources(root, &game) && drop_folder(&dir) {
            state.builds.remove(&game);
            dropped = true;
        }
    }
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".old-") {
            let _ = fs::remove_dir_all(entry.path());
        } else if let Some(game) = version_of(&name).filter(|g| !needed(g) && !state.builds.contains_key(*g))
        {
            drop_resources(root, game);
        }
    }
    let mut kept: Vec<PathBuf> = state.builds.values().map(|b| build_dir(root, &b.sha256)).collect();
    let waiting = state.newest_sha.as_ref().filter(|s| is_sha256(s) && !state.refused.contains(s));
    kept.extend(waiting.map(|s| build_dir(root, s)));
    // A named version has no build here: a folder that has not told its version may be its.
    let lost = named.iter().any(|g| state.installed(root, g).is_none());
    for entry in fs::read_dir(root.join("builds")).into_iter().flatten().flatten() {
        let path = entry.path();
        let may_be_lost = lost && !entry.file_name().to_string_lossy().starts_with('.') && !told(&path);
        if path.is_dir() && !may_be_lost && !kept.contains(&path) && !state.unidentified.contains(&path) {
            drop_folder(&path);
        }
    }
    dropped
}

/// Whether a program of the build in `dir` runs: a running program cannot be opened for writing
/// (Windows and Linux; macOS removes a running program's files whole).
fn busy(dir: &Path) -> bool {
    ["horizon-client", "horizon-prepare"].iter().any(|name| {
        find(dir, &exe(name), 2).is_some_and(|program| {
            let opened = fs::OpenOptions::new().write(true).open(program);
            opened.is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
        })
    })
}

/// Removes folder `path`, unless a program of it runs (it stays whole then); renamed aside first, so
/// that what a removal leaves is not taken for a build. Whether it is gone.
fn drop_folder(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return false };
    if busy(path) {
        return false;
    }
    let mut aside = path.to_path_buf();
    if !name.starts_with(".old-") {
        aside.set_file_name(format!(".old-{name}"));
        let _ = fs::remove_dir_all(&aside);
        if fs::rename(path, &aside).is_err() {
            return !path.exists();
        }
    }
    let _ = fs::remove_dir_all(&aside);
    true
}

/// The versions the Horizon builds name; none when some build's record cannot be read (what it
/// plays is unknown then).
fn named_versions(versions: &VersionStore) -> Option<BTreeSet<String>> {
    let builds = versions.list();
    let folders = match fs::read_dir(versions.games_dir()) {
        Ok(folders) => folders,
        Err(e) => return (e.kind() == io::ErrorKind::NotFound).then(BTreeSet::new),
    };
    let unread = folders.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        !name.starts_with('.')
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && entry.path().join(RECORD_FILE).exists()
            && !builds.iter().any(|b| b.key == name)
    });
    (!unread).then(|| {
        builds
            .into_iter()
            .filter(|b| engine_of(&b.options) == Some(crate::ENGINE))
            .filter_map(|b| b.version)
            .collect()
    })
}

struct GitHub<'a> {
    core: &'a CoreApp,
    report: &'a (dyn Fn(f64, f64) + Send + Sync),
}

impl Source for GitHub<'_> {
    async fn nightly(&self) -> AppResult<Release> {
        nightly(&self.core.meta).await
    }

    async fn dated(&self, game: &str, refused: &[String]) -> AppResult<Option<Release>> {
        let mut failed = None;
        for tag in release::dated_tags(&self.core.meta.get_json(DATED_REFS).await?) {
            match dated_release(&self.core.meta, &tag).await {
                Ok(Some(r)) if r.game == game && !refused.contains(&r.sha256) => return Ok(Some(r)),
                Ok(_) => {}
                Err(e) => failed = Some(e),
            }
        }
        failed.map_or(Ok(None), Err)
    }

    async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()> {
        let fetched = download(self.core, root, release, self.report).await;
        // Not the archive the kept checksums name: another try asks for them again.
        if fetched.as_ref().is_err_and(|e| e.code == ErrorCode::IntegrityMismatch)
            && let Some((base, _)) = release.url.rsplit_once('/')
        {
            forget(&self.core.meta, base);
        }
        fetched
    }

    async fn prove(&self, found: &Installed) -> Result<(), Unproven> {
        let found = found.clone();
        blocking(move || prove(&found)).await.map_err(Unproven::Silent)?
    }

    fn named(&self) -> Option<BTreeSet<String>> {
        named_versions(&self.core.versions)
    }

    fn running(&self) -> bool {
        self.core
            .versions
            .list()
            .iter()
            .filter(|b| engine_of(&b.options) == Some(crate::ENGINE))
            .any(|b| self.core.launcher.is_running(&b.key))
    }
}

/// Drops the kept answers about the release whose files are under `base`, so that another try asks
/// again.
fn forget(meta: &MetaClient, base: &str) {
    for name in ["SHA256SUMS", "SHA256SUMS.v2.sig", "SHA256SUMS.sig", "sdk.json"] {
        meta.forget(&format!("{base}/{name}"));
    }
    if base == NIGHTLY {
        meta.forget(NIGHTLY_RELEASE);
    }
}

/// The client must answer for its version; a preparer older than `--launch-api` answers nothing.
fn prove(found: &Installed) -> Result<(), Unproven> {
    for (program, must_answer) in [(&found.client, true), (&found.prepare, false)] {
        let why = match engine::reply(program) {
            Ok((reply, true)) => {
                args::offered(&reply, &found.minecraft).map_err(Unproven::Refused)?;
                continue;
            }
            Ok((_, false)) => {
                AppError::new(ErrorCode::LaunchFailed, format!("{} --launch-api failed", program.display()))
            }
            Err(e) => e,
        };
        if must_answer {
            return Err(Unproven::Silent(why));
        }
    }
    Ok(())
}

fn archive_name() -> AppResult<&'static str> {
    release::archive_for(std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| AppError::new(ErrorCode::Unsupported, "Horizon has no build for this computer"))
}

/// Whether `sdk` is the `sdk.json` the signed checksums `sums` list.
fn listed_sdk(sums: &str, sdk: &[u8]) -> bool {
    let hash: String = digest(&SHA256, sdk).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    release::checksum(sums, "sdk.json") == Some(hash)
}

fn unsigned() -> AppError {
    AppError::new(ErrorCode::IntegrityMismatch, "Horizon's checksums carry no signature of Horizon's")
}

/// The newest nightly for this computer: checksums Horizon signed, and the version the `sdk.json`
/// they list names.
async fn nightly(meta: &MetaClient) -> AppResult<Release> {
    let archive = archive_name()?;
    let title =
        meta.get_json(NIGHTLY_RELEASE).await.ok().and_then(|r| r["name"].as_str().map(str::to_string));
    let sums = meta.get_bytes(&format!("{NIGHTLY}/SHA256SUMS")).await?;
    let mut signatures = Vec::new();
    for name in ["SHA256SUMS.v2.sig", "SHA256SUMS.sig"] {
        let sig = meta.get_bytes(&format!("{NIGHTLY}/{name}")).await.ok();
        signatures.push(sig.map(|s| String::from_utf8_lossy(&s).into_owned()));
    }
    if !release::nightly_signed(title.as_deref(), &sums, signatures[0].as_deref(), signatures[1].as_deref()) {
        forget(meta, NIGHTLY);
        return Err(unsigned());
    }
    let sums = String::from_utf8_lossy(&sums);
    let sdk = meta.get_bytes(&format!("{NIGHTLY}/sdk.json")).await?;
    let (game, _) = release::sdk_game(&sdk).filter(|_| listed_sdk(&sums, &sdk)).ok_or_else(|| {
        forget(meta, NIGHTLY);
        AppError::new(ErrorCode::IntegrityMismatch, "Horizon's sdk.json is not the one it signed")
    })?;
    let sha256 = release::checksum(&sums, archive).ok_or_else(|| {
        AppError::new(ErrorCode::NoFileFound, format!("Horizon's nightly has no {archive}"))
    })?;
    let url = format!("{NIGHTLY}/{archive}");
    Ok(Release { game, sha256, archive: archive.into(), url })
}

/// The dated nightly `tag` for this computer; none when it is not there any more, is not signed as
/// that tag's or has no archive for this computer.
async fn dated_release(meta: &MetaClient, tag: &str) -> AppResult<Option<Release>> {
    let archive = archive_name()?;
    let mut files = Vec::new();
    for name in ["SHA256SUMS", "SHA256SUMS.v2.sig", "sdk.json"] {
        match meta.get_bytes(&format!("{DOWNLOAD}/{tag}/{name}")).await {
            Ok(file) => files.push(file),
            // A tag whose release is gone.
            Err(e) if e.detail.contains("HTTP 404") => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    let (sums, sig, sdk) = (&files[0], String::from_utf8_lossy(&files[1]), &files[2]);
    let text = String::from_utf8_lossy(sums);
    let signed = release::sdk_game(sdk)
        .filter(|(_, commit)| release::dated_signed(tag, commit, sums, &sig) && listed_sdk(&text, sdk));
    let (Some((game, _)), Some(sha256)) = (signed, release::checksum(&text, archive)) else {
        tracing::warn!("Horizon's release {tag} is not used: it is not as Horizon signed it");
        forget(meta, &format!("{DOWNLOAD}/{tag}"));
        return Ok(None);
    };
    let url = format!("{DOWNLOAD}/{tag}/{archive}");
    Ok(Some(Release { game, sha256, archive: archive.into(), url }))
}

/// The version and archive of each dated nightly, looked at together; a broken one is left out.
async fn dated_games(meta: &std::sync::Arc<MetaClient>) -> Vec<(String, String)> {
    let refs = meta.get_json(DATED_REFS).await.unwrap_or_else(|e| {
        tracing::warn!("Horizon's older nightlies cannot be listed: {}", e.detail);
        serde_json::Value::Null
    });
    let mut looks = tokio::task::JoinSet::new();
    for tag in release::dated_tags(&refs) {
        let meta = meta.clone();
        looks.spawn(async move { dated_release(&meta, &tag).await });
    }
    looks.join_all().await.into_iter().filter_map(|r| r.ok().flatten()).map(|r| (r.game, r.sha256)).collect()
}

/// `games` newest first and once each, marked as the newest nightly's and as here.
fn listed(mut games: Vec<String>, newest: Option<&str>, here: &[String]) -> Vec<VersionDto> {
    games.sort_by_key(|g| std::cmp::Reverse(release::numbers(g)));
    games.dedup();
    games
        .into_iter()
        .map(|minecraft| VersionDto {
            newest: newest == Some(minecraft.as_str()),
            installed: here.contains(&minecraft),
            minecraft,
        })
        .collect()
}

/// Which version of the list is the newest a build can move to: the newest nightly's (`nightly`),
/// unless this launcher `refused` it and no other build of that version is among `others`; then the
/// highest of those.
fn newest_of(nightly: &str, refused: bool, others: &[String]) -> Option<String> {
    if !refused || others.iter().any(|g| g == nightly) {
        return Some(nightly.to_string());
    }
    others.iter().max_by_key(|g| release::numbers(g)).cloned()
}

/// The versions a Horizon build can be made for: the newest nightly's, the dated nightlies' and
/// those here. Offline: those here.
pub async fn versions(core: &CoreApp) -> AppResult<Vec<VersionDto>> {
    let root = root(&core.paths.minecraft_dir);
    let (state, here) = blocking(move || {
        let state = load(&root).0;
        let here: Vec<String> =
            state.builds.keys().filter(|g| state.installed(&root, g).is_some()).cloned().collect();
        (state, here)
    })
    .await?;
    match nightly(&core.meta).await {
        Ok(look) => {
            let dated = dated_games(&core.meta).await;
            let mut games: Vec<String> = dated
                .into_iter()
                .filter(|(_, sha)| !state.refused.contains(sha))
                .map(|(game, _)| game)
                .collect();
            games.extend(here.iter().cloned());
            let refused = state.refused.contains(&look.sha256);
            let newest = newest_of(&look.game, refused, &games);
            games.extend(newest.clone());
            Ok(listed(games, newest.as_deref(), &here))
        }
        Err(e) if here.is_empty() => Err(e),
        Err(e) => {
            tracing::warn!("Horizon's nightly cannot be looked at now: {}", e.detail);
            Ok(listed(here.clone(), state.newest.as_deref(), &here))
        }
    }
}

/// The version a build can be moved to now: the one `versions` marks as the newest.
pub async fn newest_now(core: &CoreApp) -> AppResult<String> {
    let listed = versions(core).await?;
    listed
        .into_iter()
        .find(|v| v.newest)
        .map(|v| v.minecraft)
        .ok_or_else(|| AppError::new(ErrorCode::Network, "Horizon's newest version cannot be told now"))
}

/// Downloads `release`'s archive (checked by its SHA-256) and unpacks it beside its folder first.
async fn download(
    core: &CoreApp,
    root: &Path,
    release: &Release,
    report: &(dyn Fn(f64, f64) + Send + Sync),
) -> AppResult<()> {
    let file = root.join("downloads").join(&release.archive);
    let task = DownloadTask::new(release.url.clone(), &file).hash(ExpectedHash::sha256(&release.sha256));
    let progress = |p: DownloadProgress| report(p.bytes_done as f64, p.bytes_total.max(1) as f64);
    core.downloader.download_one(task, &progress).await?;
    let (dir, part) = (build_dir(root, &release.sha256), root.join("builds").join(".unpacking"));
    tokio::task::spawn_blocking(move || {
        let _ = fs::remove_dir_all(&part);
        fs::create_dir_all(&part).map_err(|e| io_error(&part, e))?;
        unpack(&file, &part).map_err(|e| io_error(&file, e))?;
        // A broken build of this archive makes way; one whose program runs stays, and the
        // rename fails.
        drop_folder(&dir);
        fs::rename(&part, &dir).map_err(|e| io_error(&dir, e))?;
        let _ = fs::remove_file(&file);
        Ok(())
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

/// Unpacks `archive` into `into`: a zip entry by entry (none outside `into`), a `.tar.gz` by the
/// system's `tar`, which refuses such entries itself.
fn unpack(archive: &Path, into: &Path) -> io::Result<()> {
    if archive.to_string_lossy().ends_with(".tar.gz") {
        let status =
            std::process::Command::new("tar").arg("-xzf").arg(archive).arg("-C").arg(into).status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("tar ended with {status}")))
        };
    }
    let mut zip =
        zip::ZipArchive::new(io::BufReader::new(fs::File::open(archive)?)).map_err(io::Error::other)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(io::Error::other)?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(io::Error::other(format!("{:?} lies outside the archive", entry.name_raw())));
        };
        let path = into.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        io::copy(&mut entry, &mut fs::File::create(&path)?)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Mutex;

    use super::*;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn sha(digit: char) -> String {
        digit.to_string().repeat(64)
    }

    fn archive(digit: char) -> Archive {
        Archive { sha256: sha(digit), archive: "a.zip".into(), checked: 0 }
    }

    fn release(game: &str, digit: char) -> Release {
        Release { game: game.into(), sha256: sha(digit), archive: "a.zip".into(), url: String::new() }
    }

    /// Programs that are no programs: they cannot be run.
    fn unpacked(root: &Path, sha256: &str) {
        let dir = build_dir(root, sha256).join("horizon");
        fs::create_dir_all(&dir).unwrap();
        for name in ["horizon-client", "horizon-prepare"] {
            fs::write(dir.join(exe(name)), b"not a program").unwrap();
        }
    }

    fn state_of(builds: &[(&str, char)], newest: Option<&str>, root: &Path) -> State {
        for (_, digit) in builds {
            unpacked(root, &sha(*digit));
        }
        let state = State {
            newest: newest.map(str::to_string),
            builds: builds.iter().map(|(g, d)| (g.to_string(), archive(*d))).collect(),
            ..State::default()
        };
        assert!(write_state(root, &state));
        state
    }

    /// `builds.json`, which must be whole.
    fn stored(root: &Path) -> State {
        match read_state(root) {
            Stored::Whole(state) => state,
            _ => panic!("builds.json is not whole"),
        }
    }

    #[derive(Default)]
    struct Fake {
        /// None: offline.
        nightly: Option<Release>,
        dated: Option<Release>,
        download_fails: bool,
        refused: bool,
        silent: bool,
        refused_sha: Option<String>,
        named: BTreeSet<String>,
        /// Some build's record cannot be read.
        unknown: bool,
        running: bool,
        fetched: Mutex<Vec<String>>,
        proofs: Mutex<usize>,
    }

    impl Fake {
        fn fetched(&self) -> Vec<String> {
            self.fetched.lock().unwrap().clone()
        }
    }

    fn offline() -> AppError {
        AppError::new(ErrorCode::Network, "offline")
    }

    impl Source for Fake {
        async fn nightly(&self) -> AppResult<Release> {
            self.nightly.clone().ok_or_else(offline)
        }

        async fn dated(&self, game: &str, refused: &[String]) -> AppResult<Option<Release>> {
            Ok(self.dated.clone().filter(|r| r.game == game && !refused.contains(&r.sha256)))
        }

        async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()> {
            self.fetched.lock().unwrap().push(release.sha256.clone());
            if self.download_fails {
                return Err(offline());
            }
            unpacked(root, &release.sha256);
            Ok(())
        }

        async fn prove(&self, found: &Installed) -> Result<(), Unproven> {
            *self.proofs.lock().unwrap() += 1;
            let why = AppError::new(ErrorCode::LaunchFailed, "no");
            let one = self.refused_sha.as_ref().is_some_and(|sha| sha.starts_with(&found.id));
            match (self.refused || one, self.silent) {
                (true, _) => Err(Unproven::Refused(why)),
                (_, true) => Err(Unproven::Silent(why)),
                _ => Ok(()),
            }
        }

        fn named(&self) -> Option<BTreeSet<String>> {
            (!self.unknown).then(|| self.named.clone())
        }

        fn running(&self) -> bool {
            self.running
        }
    }

    #[test]
    fn a_look_leaves_one_thing_to_do() {
        use Step::{Dated, Download, Play, Refused};
        // Game, newest, the build here, whether the newest archive was refused.
        let table = [
            ("26.4", "26.4", None, false, Download),
            ("26.4", "26.4", Some("old"), false, Download),
            ("26.4", "26.4", Some("new"), false, Play),
            ("26.4", "26.4", Some("old"), true, Play),
            ("26.4", "26.4", None, true, Refused),
            ("26.3", "26.4", Some("old"), false, Play),
            ("26.3", "26.4", None, false, Dated),
            ("26.3", "26.4", None, true, Dated),
        ];
        for (game, newest, here, refused, step) in table {
            assert_eq!(
                decide(game, newest, "new", here, refused),
                step,
                "{game} {newest} {here:?} {refused}"
            );
        }
    }

    #[test]
    fn current_json_s_build_keeps_the_version_it_plays() {
        for (reply, game) in [
            (Some(r#"{"minecraft":"26.3"}"#), "26.3"),
            (Some(r#"{"minecraft":"26.4.1"}"#), "26.4.1"),
            (Some(r#"{"minecraft":"../x"}"#), "26.3"),
            // No kept reply, and a program that cannot answer.
            (None, "26.3"),
        ] {
            let root = tempfile::tempdir().unwrap();
            unpacked(root.path(), &sha('a'));
            let old = serde_json::json!({"sha256": sha('a'), "archive": "a.zip", "checked": 99});
            fs::write(root.path().join(OLD_STATE), old.to_string()).unwrap();
            if let Some(reply) = reply {
                let client = installed(root.path(), &sha('a'), game).unwrap().client;
                fs::write(engine::kept_reply(&client), reply).unwrap();
            }
            let (state, damaged) = load(root.path());
            assert!(!damaged);
            assert_eq!(state.builds, BTreeMap::from([(game.to_string(), archive('a'))]), "{reply:?}");
            assert!(!state.fresh(game, 2 * DAY), "the next start looks");
            assert!(write_state(root.path(), &state));
            assert!(!root.path().join(OLD_STATE).exists());
            assert_eq!(stored(root.path()), state);
        }
    }

    #[test]
    fn the_state_names_only_versions_and_checksums() {
        let root = tempfile::tempdir().unwrap();
        let state = serde_json::json!({"newest": "../x", "builds": {
            "../26.3": archive('a'), "26.3": {"sha256": "../../x", "archive": "a.zip"}, "26.4": archive('b')}});
        fs::write(root.path().join(STATE), state.to_string()).unwrap();
        assert!(matches!(read_state(root.path()), Stored::Damaged), "an entry it must drop");
        let state = serde_json::json!({"newest": "../x", "builds": {"26.4": archive('b')}});
        fs::write(root.path().join(STATE), state.to_string()).unwrap();
        let read = stored(root.path());
        assert_eq!(read.builds.keys().collect::<Vec<_>>(), ["26.4"]);
        assert_eq!(read.newest, None);
    }

    #[tokio::test]
    async fn a_refused_new_build_leaves_the_old_one_untouched() {
        let root = tempfile::tempdir().unwrap();
        let before = state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        let source = Fake { nightly: Some(release("26.3", 'b')), refused: true, ..Fake::default() };
        let played = ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        assert_eq!(played.id, &sha('a')[..12]);
        let after = stored(root.path());
        assert_eq!(after.builds["26.3"].sha256, before.builds["26.3"].sha256);
        assert_eq!(after.refused, [sha('b')]);
        assert!(installed(root.path(), &sha('a'), "26.3").is_some());
        assert!(!build_dir(root.path(), &sha('b')).exists(), "the unproven folder goes");
        ensure_from(&source, root.path(), Some("26.3"), 3 * DAY).await.unwrap();
        assert_eq!(source.fetched().len(), 1, "not downloaded again");
    }

    #[tokio::test]
    async fn a_new_build_that_does_not_answer_is_tried_again_another_day() {
        let root = tempfile::tempdir().unwrap();
        let before = state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        let source = Fake { nightly: Some(release("26.3", 'b')), silent: true, ..Fake::default() };
        assert_eq!(ensure_from(&source, root.path(), None, DAY).await.unwrap().id, &sha('a')[..12]);
        let after = stored(root.path());
        assert_eq!(after.builds["26.3"].sha256, before.builds["26.3"].sha256);
        assert!(after.refused.is_empty());
        assert!(build_dir(root.path(), &sha('b')).exists(), "kept to be asked again");
        ensure_from(&source, root.path(), None, 3 * DAY).await.unwrap();
        assert_eq!((source.fetched().len(), *source.proofs.lock().unwrap()), (1, 2));
    }

    #[tokio::test]
    async fn offline_or_a_failed_download_the_one_here_plays() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        let gone = Fake::default();
        for asked in [Some("26.3"), None] {
            assert_eq!(ensure_from(&gone, root.path(), asked, DAY).await.unwrap().minecraft, "26.3");
        }
        let e = ensure_from(&gone, root.path(), Some("26.4"), DAY).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Network, "none here for that version");
        let failing = Fake { nightly: Some(release("26.3", 'b')), download_fails: true, ..Fake::default() };
        assert_eq!(ensure_from(&failing, root.path(), None, DAY).await.unwrap().id, &sha('a')[..12]);
        assert_eq!(stored(root.path()).builds["26.3"].checked, 0, "the next start tries again");
    }

    #[tokio::test]
    async fn a_new_build_of_the_same_version_replaces_the_old_once_proven() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        let source = Fake { nightly: Some(release("26.3", 'b')), ..Fake::default() };
        let played = ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        assert_eq!(played.id, &sha('b')[..12]);
        assert!(!build_dir(root.path(), &sha('a')).exists());
        // Looked at less than a day ago: no network.
        let again = ensure_from(&Fake::default(), root.path(), Some("26.3"), DAY + 1).await.unwrap();
        assert_eq!(again, played);
    }

    #[tokio::test]
    async fn another_version_than_the_nightly_s_stays_or_comes_from_a_dated_one() {
        let root = tempfile::tempdir().unwrap();
        // As the bug left it: only 26.4.1 here, the build on 26.3.
        state_of(&[("26.4.1", 'b')], Some("26.4.1"), root.path());
        let source = Fake {
            nightly: Some(release("26.4.1", 'c')),
            dated: Some(release("26.3", 'a')),
            ..Fake::default()
        };
        let played = ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        assert_eq!((played.minecraft.as_str(), source.fetched()), ("26.3", vec![sha('a')]));
        assert!(build_dir(root.path(), &sha('b')).exists(), "the newest version's stays");
        ensure_from(&source, root.path(), Some("26.3"), 3 * DAY).await.unwrap();
        assert_eq!(source.fetched().len(), 1, "here: it plays, nothing downloaded");
        let none = ensure_from(&source, root.path(), Some("26.2"), 3 * DAY).await.unwrap_err();
        assert_eq!(none.code, ErrorCode::NoCompatibleVersion);
        assert_eq!((none.params["game"].as_str(), none.params["newest"].as_str()), ("26.2", "26.4.1"));
        let wrong = ensure_from(&source, root.path(), Some("../x"), 3 * DAY).await.unwrap_err();
        assert_eq!(wrong.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn only_versions_no_build_needs_are_cleaned_away() {
        let root = tempfile::tempdir().unwrap();
        let games = [("26.1", 'a'), ("26.2", 'b'), ("26.3", 'c'), ("26.4", 'd'), ("26.5", 'e')];
        let mut state = state_of(&games, Some("26.5"), root.path());
        for folder in ["prepared", "prepared-26.1", "prepared-26.2", "builds/leftover"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        for game in ["26.1", "26.2"] {
            fs::write(server_jar(root.path(), game), b"jar").unwrap();
        }
        let named = BTreeSet::from(["26.2".to_string()]);
        assert!(clean(root.path(), &mut state, "26.4", &named));
        assert_eq!(state.builds.keys().collect::<Vec<_>>(), ["26.2", "26.4", "26.5"]);
        for (_, digit) in [games[0], games[2]] {
            assert!(!build_dir(root.path(), &sha(digit)).exists());
        }
        assert!(build_dir(root.path(), &sha('b')).exists());
        assert!(!root.path().join("prepared").exists(), "26.3's, under its old name");
        assert!(!root.path().join("prepared-26.1").exists() && !server_jar(root.path(), "26.1").exists());
        assert!(root.path().join("prepared-26.2").exists() && server_jar(root.path(), "26.2").exists());
        assert_eq!(fs::read_dir(root.path().join("builds")).unwrap().count(), 3, "nothing left over");
    }

    #[test]
    fn leftovers_of_versions_without_a_build_go_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let mut state = state_of(&[("26.4", 'a')], Some("26.4"), root.path());
        let gone = ["prepared", "prepared-26.1", ".old-prepared-26.1", ".old-x"];
        let kept = ["prepared-26.2", "prepared-26.4", "prepared-old", "preparedness", "downloads"];
        for folder in gone.iter().chain(&kept) {
            fs::create_dir_all(root.path().join(folder).join("in")).unwrap();
        }
        for jar in ["server-26.1.jar", "server-26.2.jar", "server-26.1.jar.part", "server-x.jar"] {
            fs::write(root.path().join(jar), b"jar").unwrap();
        }
        clean(root.path(), &mut state, "26.4", &BTreeSet::from(["26.2".to_string()]));
        for folder in gone {
            assert!(!root.path().join(folder).exists(), "{folder}");
        }
        for folder in kept {
            assert!(root.path().join(folder).exists(), "{folder}");
        }
        assert!(!server_jar(root.path(), "26.1").exists());
        for jar in ["server-26.2.jar", "server-26.1.jar.part", "server-x.jar"] {
            assert!(root.path().join(jar).exists(), "{jar}");
        }
    }

    #[test]
    fn the_old_prepared_folder_serves_26_3_only() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(resources_dir(root.path(), "26.3"), root.path().join("prepared-26.3"));
        fs::create_dir_all(root.path().join("prepared")).unwrap();
        assert_eq!(resources_dir(root.path(), "26.3"), root.path().join("prepared"));
        assert_eq!(resources_dir(root.path(), "26.4.1"), root.path().join("prepared-26.4.1"));
    }

    #[test]
    fn versions_are_listed_newest_first_and_once() {
        let games = ["26.3", "26.10", "26.3", "26.4.1"].map(str::to_string).to_vec();
        let list = listed(games, Some("26.10"), &["26.3".to_string()]);
        let seen: Vec<(&str, bool, bool)> =
            list.iter().map(|v| (v.minecraft.as_str(), v.newest, v.installed)).collect();
        assert_eq!(seen, [("26.10", true, false), ("26.4.1", false, false), ("26.3", false, true)]);
    }

    #[test]
    fn an_sdk_is_taken_only_as_the_signed_checksums_list_it() {
        let sdk = b"{}";
        let hash = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
        assert!(listed_sdk(&format!("{hash}  sdk.json"), sdk));
        assert!(!listed_sdk(&format!("{}  sdk.json", sha('a')), sdk));
        assert!(!listed_sdk("", sdk));
    }

    #[test]
    fn an_unpacked_build_is_found_by_its_programs() {
        let root = tempfile::tempdir().unwrap();
        let sha256 = "b942cd4c5ea42065a3fe";
        assert_eq!(installed(root.path(), sha256, "26.3"), None);
        let archive = root.path().join("a.zip");
        let (client, prepare) = (exe("horizon-client"), exe("horizon-prepare"));
        let entries = [
            (format!("horizon-windows-x64/{client}"), b"c" as &[u8]),
            (format!("horizon-windows-x64/{prepare}"), b"p"),
        ];
        let refs: Vec<(&str, &[u8])> = entries.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        fs::write(&archive, zip_of(&refs)).unwrap();
        let dir = build_dir(root.path(), sha256);
        fs::create_dir_all(&dir).unwrap();
        unpack(&archive, &dir).unwrap();
        let found = installed(root.path(), sha256, "26.3").unwrap();
        assert_eq!(found.id, "b942cd4c5ea4");
        assert_eq!(found.client, dir.join("horizon-windows-x64").join(&client));
        assert_eq!(fs::read(&found.prepare).unwrap(), b"p");
    }

    #[test]
    fn an_entry_outside_the_archive_stops_the_unpacking() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("evil.zip");
        fs::write(&archive, zip_of(&[("../outside.txt", b"x")])).unwrap();
        let into = root.path().join("into");
        fs::create_dir_all(&into).unwrap();
        assert!(unpack(&archive, &into).is_err());
        assert!(!root.path().join("outside.txt").exists());
    }

    fn answers(root: &Path, digit: char, game: &str) {
        let client = installed(root, &sha(digit), game).unwrap().client;
        fs::write(engine::kept_reply(&client), format!(r#"{{"minecraft":"{game}"}}"#)).unwrap();
    }

    #[tokio::test]
    async fn rv1_a_damaged_state_is_rebuilt_from_the_folders() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a'), ("26.4.1", 'b')], Some("26.4.1"), root.path());
        answers(root.path(), 'a', "26.3");
        answers(root.path(), 'b', "26.4.1");
        fs::write(root.path().join(STATE), b"\0\0\0\0").unwrap();
        let aside = || {
            fs::read_dir(root.path())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("builds.json.corrupt-"))
                .count()
        };
        let played = ensure_from(&Fake::default(), root.path(), Some("26.3"), DAY).await;
        assert_eq!(played.unwrap().minecraft, "26.3", "offline, the rebuilt version plays");
        let named = BTreeSet::from(["26.3".into(), "26.4.1".into()]);
        let source = Fake { nightly: Some(release("26.4.1", 'b')), named, ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.4.1"), DAY).await.unwrap();
        assert!(build_dir(root.path(), &sha('a')).exists());
        assert_eq!(source.fetched().len(), 0);
        assert_eq!(aside(), 1, "the damaged file is kept aside");
        assert_eq!(stored(root.path()).builds["26.3"].sha256, sha('a'), "whole, from its folder");
    }

    #[tokio::test]
    async fn a_rebuilt_build_without_its_checksum_is_replaced_by_the_next_look() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        answers(root.path(), 'a', "26.3");
        fs::remove_file(build_dir(root.path(), &sha('a')).join(MARKER)).unwrap();
        fs::remove_file(root.path().join(STATE)).unwrap();
        assert_eq!(load(root.path()).0.builds["26.3"].sha256, sha('a')[..12]);
        let source = Fake { nightly: Some(release("26.3", 'a')), ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        assert_eq!(stored(root.path()).builds["26.3"].sha256, sha('a'));
        assert_eq!(source.fetched().len(), 0, "the same folder serves");
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_identified_is_left_alone_while_rebuilding() {
        let root = tempfile::tempdir().unwrap();
        // No kept reply, and programs that cannot answer.
        unpacked(root.path(), &sha('a'));
        fs::write(root.path().join(STATE), b"{").unwrap();
        let source = Fake { nightly: Some(release("26.3", 'b')), ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        assert!(build_dir(root.path(), &sha('a')).exists());
        ensure_from(&source, root.path(), Some("26.3"), 3 * DAY).await.unwrap();
        assert!(!build_dir(root.path(), &sha('a')).exists(), "the state is whole now: a leftover");
    }

    #[tokio::test]
    async fn nothing_is_removed_while_a_game_runs_or_a_build_s_version_is_unknown() {
        for (running, unknown) in [(true, false), (false, true)] {
            let root = tempfile::tempdir().unwrap();
            state_of(&[("26.2", 'a'), ("26.3", 'b')], Some("26.3"), root.path());
            fs::create_dir_all(root.path().join("prepared-26.2")).unwrap();
            let source = Fake { nightly: Some(release("26.3", 'c')), running, unknown, ..Fake::default() };
            let played = ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
            assert_eq!(played.id, &sha('c')[..12], "the new one still comes");
            for digit in ['a', 'b'] {
                assert!(build_dir(root.path(), &sha(digit)).exists(), "{running} {unknown}");
            }
            assert!(root.path().join("prepared-26.2").exists());
        }
    }

    #[test]
    fn a_build_s_record_that_cannot_be_read_hides_what_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let versions = VersionStore::open(&dir.path().join("state"), &dir.path().join("minecraft"));
        assert_eq!(named_versions(&versions), Some(BTreeSet::new()), "no builds yet");
        let mut build = launcher_core::storage::versions::Build::new("H");
        build.version = Some("26.3".into());
        build.options.insert("engine".into(), crate::ENGINE.into());
        versions.create(&mut build).unwrap();
        assert_eq!(named_versions(&versions), Some(BTreeSet::from(["26.3".into()])));
        fs::write(versions.games_dir().join(&build.key).join(RECORD_FILE), b"{").unwrap();
        assert_eq!(named_versions(&versions), None);
    }

    #[tokio::test]
    async fn every_refused_build_is_remembered_up_to_eight() {
        let mut state = State::default();
        for digit in "0123456789".chars() {
            state.refuse(&sha(digit));
        }
        state.refuse(&sha('2'));
        assert_eq!(state.refused.len(), MOST_REFUSED);
        assert_eq!(state.refused.last(), Some(&sha('2')));
        assert!(!state.refused.contains(&sha('0')) && state.refused.contains(&sha('3')));

        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a'), ("26.4", 'b')], Some("26.4"), root.path());
        let named = BTreeSet::from(["26.3".into(), "26.4".into()]);
        let refusing = |digit| Fake {
            nightly: Some(release("26.4", digit)),
            refused: true,
            named: named.clone(),
            ..Fake::default()
        };
        for (day, digit) in [(1, 'c'), (3, 'd'), (5, 'c')] {
            let source = refusing(digit);
            ensure_from(&source, root.path(), Some("26.4"), day * DAY).await.unwrap();
            assert_eq!(source.fetched().len(), usize::from(day < 5), "day {day}");
        }
    }

    #[tokio::test]
    async fn a_look_noted_in_the_future_does_not_count() {
        let root = tempfile::tempdir().unwrap();
        let mut state = state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        state.looked("26.3", 9 * DAY);
        assert!(write_state(root.path(), &state));
        let source = Fake { nightly: Some(release("26.3", 'b')), ..Fake::default() };
        let played = ensure_from(&source, root.path(), Some("26.3"), 2 * DAY).await.unwrap();
        assert_eq!(played.id, &sha('b')[..12]);
    }

    #[test]
    fn a_refused_nightly_is_the_newest_only_with_another_build_of_its_version() {
        let others = ["26.4.1", "26.3"].map(str::to_string);
        assert_eq!(newest_of("26.5", false, &[]), Some("26.5".into()));
        assert_eq!(newest_of("26.5", true, &others), Some("26.4.1".into()));
        assert_eq!(newest_of("26.4.1", true, &others), Some("26.4.1".into()));
        assert_eq!(newest_of("26.5", true, &[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn rv4_a_running_program_s_folder_stays_whole() {
        let root = tempfile::tempdir().unwrap();
        let dir = build_dir(root.path(), &sha('a'));
        let inner = dir.join("horizon");
        fs::create_dir_all(&inner).unwrap();
        fs::copy("C:/Windows/System32/PING.EXE", inner.join("horizon-client.exe")).unwrap();
        fs::write(inner.join("horizon-prepare.exe"), b"x").unwrap();
        fs::write(inner.join("horizon-wasm-std.wasm"), b"x").unwrap();
        let mut child = std::process::Command::new(inner.join("horizon-client.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let gone = drop_folder(&dir);
        let left = fs::read_dir(&inner).map(|files| files.count()).unwrap_or(0);
        let _ = child.kill();
        let _ = child.wait();
        assert!(!gone);
        assert_eq!(left, 3, "nothing half deleted");
    }

    #[tokio::test]
    async fn rv2_one_version_s_look_does_not_delay_another_s() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a'), ("26.4.1", 'b')], Some("26.4.1"), root.path());
        let named = BTreeSet::from(["26.3".into(), "26.4.1".into()]);
        let source = Fake { nightly: Some(release("26.4.1", 'c')), named, ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.3"), 2 * DAY).await.unwrap();
        let played = ensure_from(&source, root.path(), Some("26.4.1"), 2 * DAY + 60).await.unwrap();
        assert_eq!(played.id, &sha('c')[..12]);
    }

    #[tokio::test]
    async fn rv3_a_mislabelled_build_moves_to_its_version() {
        let root = tempfile::tempdir().unwrap();
        unpacked(root.path(), &sha('b'));
        let old = serde_json::json!({"sha256": sha('b'), "archive": "a.zip", "checked": 9});
        fs::write(root.path().join(OLD_STATE), old.to_string()).unwrap();
        // The client cannot answer while migrated; it is a 26.4.1 one.
        let source = Fake {
            nightly: Some(release("26.4.1", 'b')),
            dated: Some(release("26.3", 'a')),
            named: BTreeSet::from(["26.3".into()]),
            ..Fake::default()
        };
        ensure_from(&source, root.path(), Some("26.3"), 2 * DAY).await.unwrap();
        let played = ensure_from(&source, root.path(), Some("26.3"), 4 * DAY).await.unwrap();
        assert_eq!(played.id, &sha('a')[..12], "a real 26.3");
    }

    #[tokio::test]
    async fn rv5_a_refused_nightly_is_no_upgrade_target() {
        let mc = tempfile::tempdir().unwrap();
        let root = super::root(mc.path());
        state_of(&[("26.4.1", 'b')], Some("26.4.1"), &root);
        let source = Fake { nightly: Some(release("26.5", 'c')), refused: true, ..Fake::default() };
        ensure_from(&source, &root, Some("26.5"), DAY).await.unwrap_err();
        assert_eq!(known_newest(mc.path()), None);
    }

    #[tokio::test]
    async fn rv5_a_refused_nightly_leaves_the_dated_ones_of_its_version() {
        let root = tempfile::tempdir().unwrap();
        // The nightly is refused, a dated one of the version starts.
        let source = Fake {
            nightly: Some(release("26.5", 'c')),
            dated: Some(release("26.5", 'd')),
            refused_sha: Some(sha('c')),
            ..Fake::default()
        };
        let played = ensure_from(&source, root.path(), Some("26.5"), DAY).await.unwrap();
        assert_eq!(played.id, &sha('d')[..12]);
    }

    #[tokio::test]
    async fn z1_a_silent_build_with_none_here_is_downloaded_once() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        let named = BTreeSet::from(["26.3".into()]);
        let slow = Fake { nightly: Some(release("26.4.1", 'b')), silent: true, named, ..Fake::default() };
        for _ in 0..3 {
            ensure_from(&slow, root.path(), Some("26.4.1"), DAY).await.unwrap_err();
        }
        assert_eq!((slow.fetched().len(), *slow.proofs.lock().unwrap()), (1, 3), "asked at once");
        // Another version's start cleans up: the newest nightly's folder waits for its next try.
        ensure_from(&slow, root.path(), Some("26.3"), DAY).await.unwrap();
        assert!(build_dir(root.path(), &sha('b')).exists());
    }

    #[test]
    fn z2_a_kept_reply_that_is_garbage_is_asked_again() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.4.1"), root.path());
        let found = installed(root.path(), &sha('a'), "26.3").unwrap();
        for garbage in [&[0u8; 200][..], b"", b"[1]", b"{\"minecraft\""] {
            fs::write(engine::kept_reply(&found.client), garbage).unwrap();
            // "not a program" cannot answer: asking it gives Err, trusting the bytes gives Ok.
            assert!(engine::reply(&found.client).is_err(), "{garbage:?}");
        }
    }

    #[tokio::test]
    async fn z3_a_named_version_s_unidentified_folder_is_not_removed() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a'), ("26.4.1", 'b')], Some("26.4.1"), root.path());
        answers(root.path(), 'b', "26.4.1");
        let client = installed(root.path(), &sha('a'), "26.3").unwrap().client;
        fs::write(engine::kept_reply(&client), [0u8; 200]).unwrap();
        fs::write(root.path().join(STATE), [0u8; 64]).unwrap();
        let named = BTreeSet::from(["26.3".into(), "26.4.1".into()]);
        let source = Fake { nightly: Some(release("26.4.1", 'b')), named, ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.4.1"), DAY).await.unwrap();
        assert!(build_dir(root.path(), &sha('a')).exists(), "first round");
        ensure_from(&source, root.path(), Some("26.4.1"), 3 * DAY).await.unwrap();
        assert!(build_dir(root.path(), &sha('a')).exists(), "a build still names 26.3");
    }

    #[cfg(windows)]
    #[test]
    fn z4_a_running_preparer_s_folder_stays_whole() {
        let root = tempfile::tempdir().unwrap();
        let dir = build_dir(root.path(), &sha('a'));
        let inner = dir.join("horizon");
        fs::create_dir_all(&inner).unwrap();
        fs::copy("C:/Windows/System32/PING.EXE", inner.join("horizon-prepare.exe")).unwrap();
        fs::write(inner.join("horizon-client.exe"), b"x").unwrap();
        let mut child = std::process::Command::new(inner.join("horizon-prepare.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let gone = drop_folder(&dir);
        let client = inner.join("horizon-client.exe").exists();
        let _ = child.kill();
        let _ = child.wait();
        assert!(!gone && client, "gone={gone} client still there={client}");
    }

    #[tokio::test]
    async fn z5_a_refused_folder_left_behind_does_not_win_a_rebuild() {
        let root = tempfile::tempdir().unwrap();
        state_of(&[("26.3", 'a')], Some("26.3"), root.path());
        answers(root.path(), 'a', "26.3");
        // A refused newer build whose folder stayed as a game ran.
        let source =
            Fake { nightly: Some(release("26.3", 'b')), refused: true, running: true, ..Fake::default() };
        ensure_from(&source, root.path(), Some("26.3"), DAY).await.unwrap();
        answers(root.path(), 'b', "26.3");
        fs::write(root.path().join(STATE), b"{").unwrap();
        let played = ensure_from(&source, root.path(), Some("26.3"), 3 * DAY).await.unwrap();
        assert_eq!(played.id, &sha('a')[..12]);
    }

    #[test]
    fn refusals_of_another_launcher_version_are_forgotten() {
        let root = tempfile::tempdir().unwrap();
        let mut state = State::default();
        state.refuse(&sha('a'));
        assert!(write_state(root.path(), &state));
        assert_eq!(stored(root.path()).refused, [sha('a')], "its own stay");
        for judged_by in [serde_json::json!("0.0.1"), serde_json::Value::Null] {
            let mut old = serde_json::json!({"refused": [sha('a')]});
            if !judged_by.is_null() {
                old["refused_by"] = judged_by;
            }
            fs::write(root.path().join(STATE), old.to_string()).unwrap();
            assert!(stored(root.path()).refused.is_empty(), "{old}");
        }
    }
}
