//! IPC for builds, the Minecraft catalog, Java and memory. Commands that change the
//! build list announce it on `app://builds`.

use launcher_core::builds::caches;
use launcher_core::core_app::CoreApp;
use launcher_core::java::memory::MemoryLimits;
use launcher_core::java::preferences::now_secs;
use launcher_core::launch::options::game_dir;
use launcher_core::launch::service::LaunchRequest;
use launcher_core::platform::shortcuts;
use launcher_core::storage::versions::Build;
use launcher_shared::recent::{Join, RecentBuild, ServerStatus};
use launcher_shared::{
    AppError, AppResult, BuildDto, BuildSettingsDto, BuildSettingsUpdate, BuildsSnapshot, CacheItem,
    CachesCleared, CatalogVersion, ErrorCode, JavaList, LoaderCatalog, LoaderKind, MemoryInfo, PlannedBuild,
    Text, names,
};
use tauri::{AppHandle, Emitter, State};

use crate::commands::{AppState, blocking};

fn builds_snapshot(core: &CoreApp) -> BuildsSnapshot {
    core.builds.snapshot(|build| core.launcher.runs(build))
}

pub(crate) fn announce_builds(app: &AppHandle, core: &CoreApp) -> BuildsSnapshot {
    let snapshot = builds_snapshot(core);
    let _ = app.emit(names::BUILDS, snapshot.clone());
    snapshot
}

fn find_build(core: &CoreApp, key: &str) -> AppResult<Build> {
    core.versions.get(key).ok_or_else(|| {
        AppError::new(ErrorCode::VersionNotFound, format!("no build {key}")).with_param("version", key)
    })
}

fn dto(core: &CoreApp, build: &Build) -> BuildDto {
    core.builds.dto(build, core.launcher.runs(build))
}

#[tauri::command]
pub async fn builds_list(state: State<'_, AppState>) -> AppResult<BuildsSnapshot> {
    let core = state.core.clone();
    blocking(move || Ok(builds_snapshot(&core))).await
}

/// Puts the builds in the order of `keys` (dragged on Home or in Builds).
#[tauri::command]
pub async fn builds_reorder(
    app: AppHandle,
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> AppResult<BuildsSnapshot> {
    let core = state.core.clone();
    blocking(move || {
        core.builds.reorder(&keys)?;
        Ok(announce_builds(&app, &core))
    })
    .await
}

#[tauri::command]
pub async fn build_create_vanilla(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    version: String,
) -> AppResult<BuildDto> {
    let core = state.core.clone();
    let build = core.builds.install_vanilla(&name, &version).await?;
    announce_builds(&app, &core);
    Ok(dto(&core, &build))
}

#[tauri::command]
pub async fn build_create_loader(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    loader: LoaderKind,
    mc: String,
    loader_version: String,
) -> AppResult<BuildDto> {
    let core = state.core.clone();
    let build = core.builds.install_loader(&name, loader, &mc, &loader_version).await?;
    announce_builds(&app, &core);
    Ok(dto(&core, &build))
}

/// The build wizard's build: installed, set up and given the picked content.
#[tauri::command]
pub async fn build_create_planned(
    app: AppHandle,
    state: State<'_, AppState>,
    build: PlannedBuild,
) -> AppResult<BuildDto> {
    let core = state.core.clone();
    let announce = {
        let (app, core) = (app.clone(), core.clone());
        move |_: &launcher_core::storage::versions::Build| {
            announce_builds(&app, &core);
        }
    };
    let made = launcher_core::builds::planned::create_planned(&core, build, &announce).await?;
    announce_builds(&app, &core);
    Ok(dto(&core, &made))
}

#[tauri::command]
pub async fn build_settings_get(state: State<'_, AppState>, key: String) -> AppResult<BuildSettingsDto> {
    let core = state.core.clone();
    blocking(move || core.builds.settings(&key)).await
}

#[tauri::command]
pub async fn build_settings_save(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    update: BuildSettingsUpdate,
) -> AppResult<BuildSettingsDto> {
    let core = state.core.clone();
    blocking(move || {
        let result = core.builds.update_settings(&key, update, || core.launcher.is_running(&key));
        announce_builds(&app, &core);
        result
    })
    .await
}

#[tauri::command]
pub async fn build_change_component(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    loader: LoaderKind,
    mc: String,
    loader_version: Option<String>,
) -> AppResult<BuildSettingsDto> {
    let core = state.core.clone();
    let running = || core.launcher.is_running(&key);
    let result = core.builds.change_component(&key, loader, &mc, loader_version.as_deref(), running).await;
    announce_builds(&app, &core);
    result
}

#[tauri::command]
pub async fn build_set_loader(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    loader: LoaderKind,
    loader_version: Option<String>,
) -> AppResult<BuildSettingsDto> {
    let core = state.core.clone();
    let running = || core.launcher.is_running(&key);
    let result = core.builds.set_loader(&key, loader, loader_version.as_deref(), running).await;
    announce_builds(&app, &core);
    result
}

#[tauri::command]
pub async fn build_copy(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    name: String,
) -> AppResult<BuildDto> {
    let core = state.core.clone();
    let build = core.builds.copy(&key, &name, || core.launcher.is_running(&key)).await?;
    announce_builds(&app, &core);
    Ok(dto(&core, &build))
}

#[tauri::command]
pub async fn build_delete(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    delete_files: bool,
) -> AppResult<BuildsSnapshot> {
    let core = state.core.clone();
    blocking(move || {
        let result = core.builds.delete(&key, delete_files, || core.launcher.is_running(&key));
        let snapshot = announce_builds(&app, &core);
        result.map(|()| snapshot)
    })
    .await
}

/// The caches of build `key` that can be cleared.
#[tauri::command]
pub async fn build_caches(state: State<'_, AppState>, key: String) -> AppResult<Vec<CacheItem>> {
    let core = state.core.clone();
    blocking(move || core.builds.caches(&key)).await
}

/// Moves the caches `paths` of build `key` (as `build_caches` listed them) to the Recycle Bin.
#[tauri::command]
pub async fn build_caches_clear(
    state: State<'_, AppState>,
    key: String,
    paths: Vec<String>,
) -> AppResult<CachesCleared> {
    let core = state.core.clone();
    blocking(move || {
        core.builds.clear_caches(&key, &paths, || core.launcher.is_running(&key), &caches::to_trash)
    })
    .await
}

#[tauri::command]
pub async fn build_launch(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    profile_key: Option<String>,
    allow_duplicate: bool,
    allow_low_memory: bool,
    join: Option<Join>,
) -> AppResult<u32> {
    let core = state.core.clone();
    let request = LaunchRequest { build_key: key, profile_key, allow_duplicate, allow_low_memory, join };
    let started = core.launcher.launch(request).await?;
    announce_builds(&app, &core);
    Ok(started.pid)
}

/// Home's «Продовжити гру»: the builds played last, as many as the settings ask.
#[tauri::command]
pub async fn recent_builds(state: State<'_, AppState>) -> AppResult<Vec<RecentBuild>> {
    let core = state.core.clone();
    let settings = core.settings.snapshot();
    let (count, cleared) = (usize::from(settings.home_recent_builds), settings.home_recent_cleared_ms);
    if count == 0 {
        return Ok(Vec::new());
    }
    tauri::async_runtime::spawn_blocking(move || core.recent.recent(count, cleared))
        .await
        .map_err(|e| AppError::internal(e.to_string()))
}

/// A server's status as the game's list shows it; `None` when it does not answer.
#[tauri::command]
pub async fn server_status(host: String, port: u16) -> Option<ServerStatus> {
    launcher_core::net::server_ping::status(&host, port).await
}

#[tauri::command]
pub async fn build_stop(state: State<'_, AppState>, key: String) -> AppResult<usize> {
    let core = state.core.clone();
    blocking(move || Ok(core.launcher.terminate(&key))).await
}

#[tauri::command(async)]
pub fn build_open_dir(app: AppHandle, state: State<'_, AppState>, key: String) -> AppResult<()> {
    let core = &state.core;
    let dir = game_dir(&find_build(core, &key)?, &core.paths.minecraft_dir);
    std::fs::create_dir_all(&dir).map_err(|e| {
        AppError::new(ErrorCode::DirectoryCreateFailed, e.to_string())
            .with_param("path", dir.to_string_lossy())
    })?;
    crate::commands::open_folder(&app, &dir)
}

#[tauri::command]
pub async fn build_shortcut(state: State<'_, AppState>, key: String) -> AppResult<String> {
    let core = state.core.clone();
    let build = find_build(&core, &key)?;
    // The build's own picture is the shortcut's icon (fetched when the record holds an address).
    let picture = shortcuts::build_picture(&core.meta, build.image.as_deref()).await;
    let shortcuts = core.shortcuts.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        shortcuts.create(&build.version_id, &build.name, picture.as_deref())
    })
    .await
    .map_err(|e| AppError::new(ErrorCode::ShortcutFailed, e.to_string()))??;
    core.feedback.success(Text::key("desktop_shortcut_created"));
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn catalog_minecraft(
    state: State<'_, AppState>,
    snapshots: bool,
) -> AppResult<Vec<CatalogVersion>> {
    let core = state.core.clone();
    core.minecraft.catalog(snapshots).await
}

#[tauri::command]
pub async fn catalog_loader(
    state: State<'_, AppState>,
    loader: LoaderKind,
    unstable: bool,
) -> AppResult<LoaderCatalog> {
    let core = state.core.clone();
    core.components.catalog(loader, unstable).await.map(LoaderCatalog::pack)
}

#[tauri::command(async)]
pub fn java_list(state: State<'_, AppState>) -> JavaList {
    state.core.java_settings.list()
}

#[tauri::command(async)]
pub fn java_add(state: State<'_, AppState>, label: String, path: String) -> AppResult<JavaList> {
    let list = state.core.java_settings.add_custom(&label, &path)?;
    state.core.feedback.success(Text::key("custom_java_added"));
    Ok(list)
}

#[tauri::command(async)]
pub fn java_remove(state: State<'_, AppState>, path: String) -> AppResult<JavaList> {
    state.core.java_settings.remove_custom(&path)
}

/// "Scan Java": every Java found on this computer joins the user's list.
#[tauri::command]
pub async fn java_scan(state: State<'_, AppState>) -> AppResult<JavaList> {
    let core = state.core.clone();
    let scanner = core.clone();
    let added =
        tauri::async_runtime::spawn_blocking(move || scanner.java_settings.import_discovered(now_secs()))
            .await
            .map_err(|e| AppError::internal(e.to_string()))??;
    if added == 0 {
        core.feedback.info(Text::key("custom_java_scan_no_new"));
    } else {
        core.feedback.success(Text::key("custom_java_scan_added").param("count", added.to_string()));
    }
    Ok(core.java_settings.list())
}

#[tauri::command(async)]
pub fn memory_info() -> MemoryInfo {
    MemoryInfo::from(MemoryLimits::detect())
}
