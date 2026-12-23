//! Horizon's signed builds on this computer, under `<minecraft>/horizon/`, one for each Minecraft
//! version some build plays (`builds.json`). The newest nightly is looked for at most once a day; a
//! new one takes the place of its version's only once it is downloaded, unpacked and has answered
//! `--launch-api`. When the network fails, the one here plays.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use launcher_core::core_app::CoreApp;
use launcher_core::launch::engine::engine_of;
use launcher_core::net::downloader::{DownloadProgress, DownloadTask, ExpectedHash};
use launcher_core::net::meta::MetaClient;
use launcher_core::storage::json::write_json_file;
use launcher_shared::{AppError, AppResult, ErrorCode};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use super::release::{self, DATED_REFS, DOWNLOAD, NIGHTLY, NIGHTLY_RELEASE};
use super::{args, engine};
use crate::dto::VersionDto;

/// How long a look at the nightly holds.
const DAY: u64 = 24 * 60 * 60;
/// The builds here and when the nightly was last looked at.
const STATE: &str = "builds.json";
/// The one build's record the launcher kept before `builds.json`.
const OLD_STATE: &str = "current.json";
/// The only Minecraft Horizon played while the launcher kept `current.json`: what such a build
/// that cannot tell plays, and whose resources are in `prepared`.
const OLD_MINECRAFT: &str = "26.3";

/// A downloaded archive: which one, by its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Archive {
    sha256: String,
    archive: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// When the nightly was last looked at.
    checked: u64,
    /// The newest nightly's Minecraft version.
    newest: Option<String>,
    /// A build whose programs this launcher cannot start: not downloaded again.
    refused: Option<String>,
    /// The build in use for each Minecraft version.
    builds: BTreeMap<String, Archive>,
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

/// Where builds come from: GitHub, or a test's.
trait Source {
    /// The newest nightly.
    async fn nightly(&self) -> AppResult<Release>;
    /// The newest dated nightly of `game` other than `refused`, if Horizon still has one.
    async fn dated(&self, game: &str, refused: Option<&str>) -> AppResult<Option<Release>>;
    /// Downloads `release` and unpacks it into its folder under `root`.
    async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()>;
    /// Whether both programs of `found` answer for its version.
    async fn prove(&self, found: &Installed) -> Result<(), Unproven>;
    /// The versions the launcher's Horizon builds name.
    fn named(&self) -> BTreeSet<String>;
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

/// What to do for `game` when the newest `nightly` plays `newest`, its archive is `sha256`, the
/// build here for `game` is `here` and `refused` was found unstartable before.
fn decide(game: &str, newest: &str, sha256: &str, here: Option<&str>, refused: Option<&str>) -> Step {
    if game != newest {
        return if here.is_some() { Step::Play } else { Step::Dated };
    }
    match here {
        Some(here) if here == sha256 => Step::Play,
        Some(_) if refused == Some(sha256) => Step::Play,
        None if refused == Some(sha256) => Step::Refused,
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

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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
}

/// `builds.json`, only what may safely become a path.
fn read_state(root: &Path) -> Option<State> {
    let mut state: State = serde_json::from_slice(&fs::read(root.join(STATE)).ok()?).ok()?;
    state.builds.retain(|game, b| release::game_version(game) && is_sha256(&b.sha256));
    state.newest = state.newest.filter(|g| release::game_version(g));
    Some(state)
}

/// What `current.json` told, its build under the version its client says it plays (26.3 when it
/// cannot tell); `checked` is 0, so the next start looks.
fn migrated(root: &Path) -> Option<State> {
    let old: Archive = serde_json::from_slice(&fs::read(root.join(OLD_STATE)).ok()?).ok()?;
    let found = is_sha256(&old.sha256).then(|| installed(root, &old.sha256, OLD_MINECRAFT)).flatten()?;
    let game = engine::reply(&found.client)
        .ok()
        .and_then(|(reply, _)| serde_json::from_str::<serde_json::Value>(&reply).ok())
        .and_then(|reply| reply["minecraft"].as_str().map(str::to_string))
        .filter(|game| release::game_version(game))
        .unwrap_or_else(|| OLD_MINECRAFT.into());
    Some(State { builds: BTreeMap::from([(game, old)]), ..State::default() })
}

fn load(root: &Path) -> State {
    read_state(root).or_else(|| migrated(root)).unwrap_or_default()
}

/// Whether the state was written; `current.json` goes once it is.
fn write_state(root: &Path, state: &State) -> bool {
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
    load(&root).installed(&root, game)
}

/// The newest version with a build here; else the newest nightly's, else 26.3.
pub fn newest_here(minecraft: &Path) -> String {
    let root = root(minecraft);
    let state = load(&root);
    state.best(&root).map(|b| b.minecraft).or(state.newest).unwrap_or_else(|| OLD_MINECRAFT.into())
}

/// The newest nightly's version as last looked at, if it ever was; no network.
pub fn known_newest(minecraft: &Path) -> Option<String> {
    read_state(&root(minecraft))?.newest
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

async fn ensure_from<S: Source>(
    source: &S,
    root: &Path,
    asked: Option<&str>,
    now: u64,
) -> AppResult<Installed> {
    if let Some(wrong) = asked.filter(|g| !release::game_version(g)) {
        return Err(AppError::new(ErrorCode::InvalidInput, format!("no Minecraft version {wrong:?}")));
    }
    let mut state = load(root);
    if root.join(OLD_STATE).is_file() {
        write_state(root, &state);
    }
    let here = asked.or(state.newest.as_deref()).and_then(|g| state.installed(root, g));
    if let Some(found) = here.as_ref().filter(|_| now.saturating_sub(state.checked) < DAY) {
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
    let game = asked.unwrap_or(&nightly.game).to_string();
    let here = state.installed(root, &game);
    let have = here.as_ref().and(state.builds.get(&game)).map(|b| b.sha256.as_str());
    let release = match decide(&game, &nightly.game, &nightly.sha256, have, state.refused.as_deref()) {
        Step::Play => {
            state.checked = now;
            settle(root, &mut state, &game, &source.named());
            return fall_back(here, gone(&game, &nightly.game));
        }
        Step::Download => nightly,
        Step::Dated => match source.dated(&game, state.refused.as_deref()).await {
            Ok(Some(release)) => release,
            other => {
                write_state(root, &state);
                return Err(other.err().unwrap_or_else(|| gone(&game, &nightly.game)));
            }
        },
        Step::Refused => {
            write_state(root, &state);
            return Err(AppError::new(
                ErrorCode::LaunchFailed,
                "Horizon's newest build is not one this launcher can start",
            ));
        }
    };
    if installed(root, &release.sha256, &game).is_none()
        && let Err(e) = source.fetch(root, &release).await
    {
        // `checked` stays: the next start tries again.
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
    state.checked = now;
    match proven {
        Ok(found) => {
            state.builds.insert(game.clone(), Archive { sha256: release.sha256, archive: release.archive });
            settle(root, &mut state, &game, &source.named());
            Ok(found)
        }
        Err(why) => {
            if !state.builds.values().any(|b| b.sha256 == release.sha256) {
                drop_folder(&build_dir(root, &release.sha256));
            }
            let e = match why {
                Unproven::Refused(e) => {
                    state.refused = Some(release.sha256);
                    e
                }
                Unproven::Silent(e) => e,
            };
            write_state(root, &state);
            fall_back(here, e)
        }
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

/// Writes the changed state, then removes what no build needs any more.
fn settle(root: &Path, state: &mut State, starting: &str, named: &BTreeSet<String>) {
    if write_state(root, state) && clean(root, state, starting, named) {
        write_state(root, state);
    }
}

/// Drops the versions no build names that are neither started now nor the newest, and the folders
/// no version's entry names; whether an entry went. What a running game holds stays until next time.
fn clean(root: &Path, state: &mut State, starting: &str, named: &BTreeSet<String>) -> bool {
    let unneeded: Vec<String> = state
        .builds
        .keys()
        .filter(|g| g.as_str() != starting && state.newest.as_ref() != Some(*g) && !named.contains(*g))
        .cloned()
        .collect();
    let mut dropped = false;
    for game in unneeded {
        if !drop_folder(&build_dir(root, &state.builds[&game].sha256)) {
            continue;
        }
        state.builds.remove(&game);
        dropped = true;
        if game == OLD_MINECRAFT {
            drop_folder(&root.join("prepared"));
        }
        drop_folder(&root.join(format!("prepared-{game}")));
        let _ = fs::remove_file(server_jar(root, &game));
    }
    let kept: Vec<PathBuf> = state.builds.values().map(|b| build_dir(root, &b.sha256)).collect();
    for entry in fs::read_dir(root.join("builds")).into_iter().flatten().flatten() {
        if !kept.contains(&entry.path()) && entry.path().is_dir() {
            drop_folder(&entry.path());
        }
    }
    dropped
}

/// Removes folder `path`, renamed aside first so that one a running game holds stays whole;
/// whether it is gone.
fn drop_folder(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return false };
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

struct GitHub<'a> {
    core: &'a CoreApp,
    report: &'a (dyn Fn(f64, f64) + Send + Sync),
}

impl Source for GitHub<'_> {
    async fn nightly(&self) -> AppResult<Release> {
        nightly(&self.core.meta).await
    }

    async fn dated(&self, game: &str, refused: Option<&str>) -> AppResult<Option<Release>> {
        let mut failed = None;
        for tag in release::dated_tags(&self.core.meta.get_json(DATED_REFS).await?) {
            match dated_release(&self.core.meta, &tag).await {
                Ok(Some(r)) if r.game == game && Some(r.sha256.as_str()) != refused => return Ok(Some(r)),
                Ok(_) => {}
                Err(e) => failed = Some(e),
            }
        }
        failed.map_or(Ok(None), Err)
    }

    async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()> {
        download(self.core, root, release, self.report).await
    }

    async fn prove(&self, found: &Installed) -> Result<(), Unproven> {
        let found = found.clone();
        tokio::task::spawn_blocking(move || prove(&found))
            .await
            .map_err(|e| Unproven::Silent(AppError::internal(e.to_string())))?
    }

    fn named(&self) -> BTreeSet<String> {
        self.core
            .versions
            .list()
            .into_iter()
            .filter(|b| engine_of(&b.options) == Some(crate::ENGINE))
            .filter_map(|b| b.version)
            .collect()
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
        return Err(unsigned());
    }
    let sums = String::from_utf8_lossy(&sums);
    let sdk = meta.get_bytes(&format!("{NIGHTLY}/sdk.json")).await?;
    let (game, _) = release::sdk_game(&sdk).filter(|_| listed_sdk(&sums, &sdk)).ok_or_else(|| {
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
        return Ok(None);
    };
    let url = format!("{DOWNLOAD}/{tag}/{archive}");
    Ok(Some(Release { game, sha256, archive: archive.into(), url }))
}

/// The versions of the dated nightlies, looked at together; a broken one is left out.
async fn dated_games(meta: &std::sync::Arc<MetaClient>) -> Vec<String> {
    let refs = meta.get_json(DATED_REFS).await.unwrap_or_else(|e| {
        tracing::warn!("Horizon's older nightlies cannot be listed: {}", e.detail);
        serde_json::Value::Null
    });
    let mut looks = tokio::task::JoinSet::new();
    for tag in release::dated_tags(&refs) {
        let meta = meta.clone();
        looks.spawn(async move { dated_release(&meta, &tag).await });
    }
    looks.join_all().await.into_iter().filter_map(|r| r.ok().flatten()).map(|r| r.game).collect()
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

/// The versions a Horizon build can be made for: the newest nightly's, the dated nightlies' and
/// those here. Offline: those here.
pub async fn versions(core: &CoreApp) -> AppResult<Vec<VersionDto>> {
    let root = root(&core.paths.minecraft_dir);
    let (newest, here) = tokio::task::spawn_blocking(move || {
        let state = load(&root);
        let here: Vec<String> =
            state.builds.keys().filter(|g| state.installed(&root, g).is_some()).cloned().collect();
        (state.newest, here)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?;
    match nightly(&core.meta).await {
        Ok(look) => {
            let mut games = dated_games(&core.meta).await;
            games.push(look.game.clone());
            games.extend(here.iter().cloned());
            Ok(listed(games, Some(&look.game), &here))
        }
        Err(e) if here.is_empty() => Err(e),
        Err(e) => {
            tracing::warn!("Horizon's nightly cannot be looked at now: {}", e.detail);
            Ok(listed(here.clone(), newest.as_deref(), &here))
        }
    }
}

/// The newest nightly's version, looked at now.
pub async fn newest_now(core: &CoreApp) -> AppResult<String> {
    Ok(nightly(&core.meta).await?.game)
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
        let _ = fs::remove_dir_all(&dir);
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
        Archive { sha256: sha(digit), archive: "a.zip".into() }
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

    #[derive(Default)]
    struct Fake {
        /// None: offline.
        nightly: Option<Release>,
        dated: Option<Release>,
        download_fails: bool,
        refused: bool,
        silent: bool,
        named: BTreeSet<String>,
        fetched: Mutex<Vec<String>>,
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

        async fn dated(&self, game: &str, _refused: Option<&str>) -> AppResult<Option<Release>> {
            Ok(self.dated.clone().filter(|r| r.game == game))
        }

        async fn fetch(&self, root: &Path, release: &Release) -> AppResult<()> {
            self.fetched.lock().unwrap().push(release.sha256.clone());
            if self.download_fails {
                return Err(offline());
            }
            unpacked(root, &release.sha256);
            Ok(())
        }

        async fn prove(&self, _found: &Installed) -> Result<(), Unproven> {
            let why = AppError::new(ErrorCode::LaunchFailed, "no");
            match (self.refused, self.silent) {
                (true, _) => Err(Unproven::Refused(why)),
                (_, true) => Err(Unproven::Silent(why)),
                _ => Ok(()),
            }
        }

        fn named(&self) -> BTreeSet<String> {
            self.named.clone()
        }
    }

    #[test]
    fn a_look_leaves_one_thing_to_do() {
        use Step::{Dated, Download, Play, Refused};
        let table = [
            ("26.4", "26.4", None, None, Download),
            ("26.4", "26.4", Some("old"), None, Download),
            ("26.4", "26.4", Some("new"), None, Play),
            ("26.4", "26.4", Some("old"), Some("new"), Play),
            ("26.4", "26.4", None, Some("new"), Refused),
            ("26.4", "26.4", Some("old"), Some("other"), Download),
            ("26.3", "26.4", Some("old"), None, Play),
            ("26.3", "26.4", None, None, Dated),
            ("26.3", "26.4", None, Some("new"), Dated),
        ];
        for (game, newest, here, refused, step) in table {
            assert_eq!(
                decide(game, newest, "new", here, refused),
                step,
                "{game} {newest} {here:?} {refused:?}"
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
            let state = load(root.path());
            assert_eq!(state.builds, BTreeMap::from([(game.to_string(), archive('a'))]), "{reply:?}");
            assert_eq!(state.checked, 0, "the next start looks");
            assert!(write_state(root.path(), &state));
            assert!(!root.path().join(OLD_STATE).exists());
            assert_eq!(read_state(root.path()), Some(state));
        }
    }

    #[test]
    fn the_state_names_only_versions_and_checksums() {
        let root = tempfile::tempdir().unwrap();
        let state = serde_json::json!({"newest": "../x", "builds": {
            "../26.3": archive('a'), "26.3": {"sha256": "../../x", "archive": "a.zip"}, "26.4": archive('b')}});
        fs::write(root.path().join(STATE), state.to_string()).unwrap();
        let read = read_state(root.path()).unwrap();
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
        let after = read_state(root.path()).unwrap();
        assert_eq!(after.builds, before.builds);
        assert_eq!(after.refused, Some(sha('b')));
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
        let after = read_state(root.path()).unwrap();
        assert_eq!((after.builds, after.refused), (before.builds, None));
        ensure_from(&source, root.path(), None, 3 * DAY).await.unwrap();
        assert_eq!(source.fetched().len(), 2);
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
        assert_eq!(read_state(root.path()).unwrap().checked, 0, "the next start tries again");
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
}
