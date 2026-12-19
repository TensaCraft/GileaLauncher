//! In-browser mock of the Tauri backend (only used when `window.__TAURI__` is absent).

use std::cell::RefCell;
use std::rc::Rc;

use launcher_shared::recent::{Activity, RecentBuild, ServerStatus, parse_motd};
use launcher_shared::{
    AccountKind, ActivityEntry, ActivityEvent, AppError, AppInfo, AuthState, ClickSound, ErrorCode, Level,
    LogEntry, LogLevel, LogView, ModuleInfo, PathsInfo, ProfileDto, ProfilesSnapshot, SettingUpdate,
    SettingsSnapshot, SetupPreview, SetupState, Text, UpdateChannel, UpdateInfo, UpdateState, UpdateStatus,
    names, sort_profiles,
};
use serde_json::{Value, json};
use ui_kit::ipc;

pub fn apply_update(s: &mut SettingsSnapshot, update: &SettingUpdate) {
    match update.clone() {
        SettingUpdate::Lang(v) => s.lang = v,
        SettingUpdate::AutoUpdate(v) => s.auto_update = v,
        SettingUpdate::IncludeBetaUpdates(v) => s.include_beta_updates = v,
        SettingUpdate::OnGameStart(v) => s.on_game_start = v,
        SettingUpdate::AskProfileOnLaunch(v) => s.ask_profile_on_launch = v,
        SettingUpdate::CompactSidebar(v) => s.compact_sidebar = v,
        SettingUpdate::UiFont(v) => s.ui_font = v,
        SettingUpdate::Accent(v) => s.accent = v,
        SettingUpdate::ClickSoundEnabled(v) => s.click_sound_enabled = v,
        SettingUpdate::ClickSound(v) => s.click_sound = v,
        SettingUpdate::DefaultMaxRamGb(v) => s.default_max_ram_gb = v,
        SettingUpdate::GpuModeDefault(v) => s.gpu_mode_default = v,
        SettingUpdate::WindowSize(v) => s.window_size = v,
        SettingUpdate::HomeRecentBuilds(v) => s.home_recent_builds = v,
        SettingUpdate::ItemsPerPage(v) => s.items_per_page = v,
        SettingUpdate::GameFullscreen(v) => s.game_fullscreen = v,
        SettingUpdate::CardPlay(play) => s.card_play = play,
        SettingUpdate::HomeRecentClear(clear) => {
            s.home_recent_cleared_ms = clear.then(|| js_sys::Date::now() as u64);
        }
        SettingUpdate::Hints(v) => s.hints = v,
        SettingUpdate::HintLearned(id) => {
            if !s.hints_done.contains(&id) {
                s.hints_done.push(id);
            }
        }
        SettingUpdate::HintsReset => s.hints_done.clear(),
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, AppError> {
    serde_json::to_value(v).map_err(|e| AppError::internal(e.to_string()))
}

fn query_flag(name: &str) -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .map(|s| s.contains(&format!("{name}=1")))
        .unwrap_or(false)
}

pub fn query_value(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    search.trim_start_matches('?').split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

fn mock_update_info() -> UpdateInfo {
    UpdateInfo {
        version: "0.2.0".into(),
        channel: UpdateChannel::Stable,
        // As `cargo xtask release-notes` writes them.
        notes: "# v0.2.0\n\nChanges since `v0.1.0`.\n\n## New Features\n\n- **Updates:** the launcher updates itself\n\n## Fixes\n\n- **Downloads:** a broken download resumes\n- stability fixes\n"
            .into(),
        asset_name: "Launcher.exe".into(),
        size: 13_000_000,
        published_at: Some("2026-09-26T12:00:00Z".into()),
    }
}

fn mock_update_status(mode: &str) -> UpdateStatus {
    let mut status = UpdateStatus::idle(
        mode != "off",
        env!("CARGO_PKG_VERSION").into(),
        Some("http://127.0.0.1:1430".into()),
        mode != "dev",
        (mode == "updated").then(|| "0.0.9".to_string()),
    );
    if mode == "ready" {
        status.state = UpdateState::Ready { info: mock_update_info() };
    }
    status
}

/// A full rotated log (`?log=big`): the viewer's limit of records, older ones left out.
pub fn mock_big_log_view() -> LogView {
    let levels =
        [LogLevel::Info, LogLevel::Info, LogLevel::Debug, LogLevel::Warn, LogLevel::Info, LogLevel::Trace];
    let entries = (0..5000)
        .map(|i| {
            let (level, message) = if i % 97 == 0 {
                (LogLevel::Error, format!("Launch {i} failed: the game exited with code 1\nCaused by:\n    0: mixin apply failed"))
            } else {
                (levels[i % levels.len()], format!("Operation {i}: downloading library {} of 212", i % 212))
            };
            let time = format!("2026-09-27 {:02}:{:02}:{:02}", 8 + i / 3600, i / 60 % 60, i % 60);
            LogEntry { time, level: Some(level), message }
        })
        .collect();
    LogView { file: mock_log_view().file, entries, skipped: 11000 }
}

/// A launcher log for the browser preview.
pub fn mock_log_view() -> LogView {
    let rows: [(&str, LogLevel, &str); 12] = [
        ("2026-09-27 12:00:00", LogLevel::Info, "Logging initialised"),
        ("2026-09-27 12:00:00", LogLevel::Info, "Launcher 0.1.0 (full) on windows"),
        ("2026-09-27 12:00:01", LogLevel::Debug, "config.json loaded (24 keys)"),
        ("2026-09-27 12:00:01", LogLevel::Info, "Modules: modrinth, backups, reports"),
        ("2026-09-27 12:00:02", LogLevel::Trace, "java scan: 3 roots"),
        ("2026-09-27 12:00:03", LogLevel::Warn, "Modrinth answered slowly (2.4 s)"),
        ("2026-09-27 12:00:05", LogLevel::Info, "Build aeronautics: launching with Java 21"),
        (
            "2026-09-27 12:00:09",
            LogLevel::Error,
            "Launch failed: the game exited with code 1\nCaused by:\n    0: mixin apply failed for sodium\n    1: java.lang.NoSuchMethodError",
        ),
        ("2026-09-27 12:00:10", LogLevel::Info, "Crash report saved"),
        ("2026-09-27 12:00:12", LogLevel::Debug, "update check skipped: checked 10 min ago"),
        ("2026-09-27 12:00:15", LogLevel::Warn, "Low free space on D: (1.2 GB)"),
        ("2026-09-27 12:00:20", LogLevel::Info, "Settings saved"),
    ];
    LogView {
        file: "C:\\Users\\Player\\AppData\\Local\\Launcher\\app.log".into(),
        entries: rows
            .into_iter()
            .map(|(time, level, message)| LogEntry {
                time: time.into(),
                level: Some(level),
                message: message.into(),
            })
            .collect(),
        skipped: 0,
    }
}

fn mock_profile(name: &str, kind: AccountKind, is_default: bool) -> ProfileDto {
    let id = match kind {
        AccountKind::Microsoft => "0123456789abcdef0123456789abcdef",
        AccountKind::Offline | AccountKind::Module => "00000000-0000-0000-0000-000000000000",
        AccountKind::Yggdrasil => "7c0d1a2b3c4d5e6f708192a3b4c5d6e7",
    };
    ProfileDto {
        key: name.into(),
        name: name.into(),
        id: id.into(),
        kind,
        is_default,
        reauth_required: false,
        reauth_reason: None,
        server: None,
        server_name: None,
    }
}

fn mock_snapshot(list: &[ProfileDto]) -> ProfilesSnapshot {
    let mut profiles = list.to_vec();
    sort_profiles(&mut profiles);
    ProfilesSnapshot { profiles }
}

/// The core's offline rules, close enough for the browser preview.
pub fn mock_add_offline(list: &mut Vec<ProfileDto>, raw: &str) -> Result<(), AppError> {
    let name = raw.trim();
    let count = name.chars().count();
    if count == 0 || count > 16 || name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AppError::new(ErrorCode::ProfileNameInvalid, "mock"));
    }
    if list.iter().any(|p| p.key == name) {
        return Err(AppError::new(ErrorCode::ProfileExists, "mock").with_param("name", name));
    }
    list.iter_mut().for_each(|p| p.is_default = false);
    list.push(mock_profile(name, AccountKind::Offline, true));
    Ok(())
}

pub fn mock_delete(list: &mut Vec<ProfileDto>, key: &str) {
    list.retain(|p| p.key != key);
    if !list.iter().any(|p| p.is_default)
        && let Some(first) = list.iter_mut().min_by_key(|p| p.name.to_lowercase())
    {
        first.is_default = true;
    }
}

/// The file the preview «picks» for `pick_file`: one of the first kind asked for.
fn mock_pick_file(args: &Value) -> Value {
    match args["extensions"].get(0).and_then(Value::as_str) {
        Some(ext) => json!(format!("C:/mock/skin.{ext}")),
        None => json!("C:/mock/skin"),
    }
}

/// The providers the preview has (the modules compiled in).
// `vec![]` cannot hold `#[cfg]`-gated elements, hence push-after-new.
#[allow(clippy::vec_init_then_push)]
fn preview_providers() -> Vec<launcher_shared::provider::ProviderInfo> {
    #[allow(unused_mut)]
    let mut list = Vec::new();
    #[cfg(feature = "mod-modrinth")]
    list.push(module_modrinth::types::provider_info());
    #[cfg(all(feature = "mod-modrinth", feature = "mod-curseforge"))]
    list.push(module_curseforge::types::provider_info());
    #[cfg(feature = "mod-tensa")]
    list.push(module_tensa::provider_info());
    #[cfg(feature = "mod-horizon")]
    list.push(module_horizon::provider_info());
    list
}

pub fn install() {
    // `?lang=en_US&recent=0&cards=bar&sidebar=full` start from other settings (the setup wizard's
    // pictures are taken so).
    let settings = Rc::new(RefCell::new(SettingsSnapshot {
        lang: query_value("lang").unwrap_or_else(|| "uk_UA".into()),
        auto_update: true,
        include_beta_updates: false,
        on_game_start: Default::default(),
        ask_profile_on_launch: false,
        compact_sidebar: query_value("sidebar").as_deref() != Some("full"),
        click_sound_enabled: true,
        click_sound: ClickSound::GateLatchClick,
        minecraft_dir: "C:\\Users\\Player\\AppData\\Roaming\\Launcher".into(),
        minecraft_dir_is_default: true,
        default_minecraft_dir: "C:\\Users\\Player\\AppData\\Roaming\\Launcher".into(),
        default_max_ram_gb: None,
        gpu_mode_default: "auto".into(),
        window_size: "1366x800".into(),
        home_recent_builds: query_value("recent").and_then(|n| n.parse().ok()).unwrap_or(5),
        home_recent_cleared_ms: None,
        card_play: launcher_shared::CardPlay::from_config_str(&query_value("cards").unwrap_or_default()),
        // `?hints=off` starts with hints off, `?hints=learned` with both learned already.
        hints: query_value("hints").as_deref() != Some("off"),
        hints_done: if query_value("hints").as_deref() == Some("learned") {
            vec!["build_content".into(), "content_sources".into()]
        } else {
            Vec::new()
        },
        items_per_page: launcher_shared::provider::SEARCH_LIMIT,
        game_fullscreen: false,
        // `?font=minecraft&accent=9b6cf6` starts with that look.
        ui_font: query_value("font")
            .and_then(|f| serde_json::from_value(serde_json::Value::String(f)).ok())
            .unwrap_or_default(),
        accent: query_value("accent")
            .and_then(|a| launcher_shared::appearance::normalize_accent(&format!("#{a}")))
            .unwrap_or_else(|| launcher_shared::appearance::DEFAULT_ACCENT.into()),
        revision: 0,
    }));
    let info = AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        profile: "browser-preview".into(),
        dev_mode: true,
        os: "windows".into(),
        support_url: Some("https://discord.com/invite/mftAjQA4Pp".into()),
        issues_url: Some(launcher_shared::branding::ISSUES_URL.into()),
        // `?media=http://127.0.0.1:…` shows pictures not yet in the repository.
        media_url: Some(query_value("media").unwrap_or_else(|| launcher_shared::branding::MEDIA_URL.into())),
        updates_configured: false,
        update_source: None,
        modules: crate::modules::ui_modules()
            .iter()
            .map(|m| ModuleInfo { id: m.id().into(), version: env!("CARGO_PKG_VERSION").into() })
            .collect(),
        providers: preview_providers(),
        paths: PathsInfo {
            app_state_dir: "C:\\Users\\Player\\AppData\\Local\\Launcher".into(),
            minecraft_dir: "C:\\Users\\Player\\AppData\\Roaming\\Launcher".into(),
            cache_dir: "C:\\Users\\Player\\AppData\\Local\\Launcher\\cache".into(),
            log_dir: "C:\\Users\\Player\\AppData\\Local\\Launcher".into(),
            log_file: "C:\\Users\\Player\\AppData\\Local\\Launcher\\app.log".into(),
        },
    };
    let update_mode = query_value("update").unwrap_or_else(|| "available".into());
    let log_mode = query_value("log").unwrap_or_default();
    let update = Rc::new(RefCell::new(mock_update_status(&update_mode)));
    let auth_mode = query_value("auth").unwrap_or_default();
    let profiles = Rc::new(RefCell::new(if query_value("profiles").as_deref() == Some("none") {
        Vec::new()
    } else {
        vec![
            mock_profile("Notch_UA", AccountKind::Microsoft, true),
            mock_profile("Steve", AccountKind::Offline, false),
        ]
    }));
    let emit_profiles = {
        let profiles = profiles.clone();
        move || -> Result<Value, AppError> {
            let snapshot = mock_snapshot(&profiles.borrow());
            ipc::emit_mock(names::PROFILES, to_value(&snapshot)?);
            to_value(snapshot)
        }
    };
    let builds = Rc::new(RefCell::new(
        crate::mock_builds::MockBuilds::new(
            query_value("builds").as_deref() == Some("none"),
            query_value("catalog").as_deref() == Some("error"),
        )
        .with_failing_loaders(query_value("catalog").as_deref() == Some("loaders"))
        .with_no_profile(query_value("launch").as_deref() == Some("noprofile")),
    ));
    let components = Rc::new(RefCell::new(crate::mock_components::MockComponents::new()));
    let content = Rc::new(RefCell::new(crate::mock_content::MockContent::new()));
    let storage = Rc::new(RefCell::new(crate::mock_storage::MockStorage::new()));
    #[cfg(feature = "mod-backups")]
    let backups = Rc::new(RefCell::new(crate::mock_backups::MockBackups::default()));
    #[cfg(feature = "mod-sync")]
    let sync = Rc::new(RefCell::new(crate::mock_sync::MockSync::new()));
    #[cfg(feature = "mod-skins")]
    // No profiles: no official account for the skins page either.
    let skins = Rc::new(RefCell::new(crate::mock_skins::MockSkins::new(
        query_value("skins").as_deref() == Some("none") || query_value("profiles").as_deref() == Some("none"),
    )));
    #[cfg(feature = "mod-diagnostics")]
    let diagnostics =
        Rc::new(RefCell::new(crate::mock_diagnostics::MockDiagnostics::new(query_flag("crash"))));
    #[cfg(feature = "mod-reports")]
    let reports = Rc::new(RefCell::new(crate::mock_reports::MockReports::new(
        query_value("reports").is_some_and(|v| v.contains("fail")),
        query_value("reports").is_some_and(|v| v.contains("crash")),
    )));
    #[cfg(feature = "mod-tensa")]
    let tensa = Rc::new(RefCell::new(crate::mock_tensa::MockTensa::new(
        query_value("tensa").as_deref() != Some("off"),
        query_value("tensa").as_deref() == Some("error"),
        builds.clone(),
    )));
    #[cfg(feature = "mod-horizon")]
    let horizon = Rc::new(RefCell::new(crate::mock_horizon::MockHorizon::new(content.clone())));
    #[cfg(feature = "mod-modrinth")]
    let modrinth = Rc::new(RefCell::new(crate::mock_modrinth::MockModrinth::new(
        query_value("modrinth").as_deref() == Some("error"),
        builds.clone(),
    )));
    let handler: ipc::MockHandler = Rc::new(move |cmd, args| match cmd {
        "app_info" => to_value(&info),
        "settings_get" => to_value(settings.borrow().clone()),
        "settings_set" => {
            let update: SettingUpdate = serde_json::from_value(args["update"].clone())
                .map_err(|e| AppError::internal(e.to_string()))?;
            apply_update(&mut settings.borrow_mut(), &update);
            settings.borrow_mut().revision += 1;
            let snap = settings.borrow().clone();
            ipc::emit_mock(names::SETTINGS, to_value(&snap)?);
            to_value(snap)
        }
        "settings_save_minecraft_dir" => {
            settings.borrow_mut().minecraft_dir = args["path"].as_str().unwrap_or_default().to_string();
            to_value(true)
        }
        "setup_state" => to_value(SetupState {
            should_open: query_flag("setup"),
            lang: settings.borrow().lang.clone(),
            app_state_dir: info.paths.app_state_dir.clone(),
            default_app_state_dir: info.paths.app_state_dir.clone(),
            derived_minecraft_dir: info.paths.minecraft_dir.clone(),
            derived_backups_dir: format!("{}\\backups\\worlds", info.paths.minecraft_dir),
            issues: Vec::new(),
        }),
        "setup_preview" => {
            let dir = args["dir"].as_str().unwrap_or_default().trim_end_matches(['\\', '/']).to_string();
            let minecraft = if dir == info.paths.app_state_dir {
                info.paths.minecraft_dir.clone()
            } else {
                format!("{dir}\\minecraft")
            };
            // A folder under `C:\Windows` shows how one that cannot be used looks.
            let issue = dir
                .to_lowercase()
                .starts_with("c:\\windows")
                .then(|| Text::key("setup_issue_app_state_protected").param("path", dir.clone()));
            to_value(SetupPreview {
                app_state_dir: dir,
                backups_dir: format!("{minecraft}\\backups\\worlds"),
                minecraft_dir: minecraft,
                issue,
            })
        }
        "setup_apply" => to_value(false),
        "startup_warnings" => to_value(Vec::<Text>::new()),
        "take_pending_launch" => Ok(Value::Null),
        // Cleared: every mock build was played before.
        "recent_builds" if settings.borrow().home_recent_cleared_ms.is_some() => Ok(Value::Array(Vec::new())),
        "recent_builds" => {
            let now = js_sys::Date::now() as u64;
            to_value(vec![
                RecentBuild {
                    key: "aeronautics".into(),
                    played_ms: now - 40 * 60_000,
                    activity: Some(Activity::Server { host: "play.example.net".into(), port: 25565 }),
                },
                RecentBuild {
                    key: "vanilna_1_20_1".into(),
                    played_ms: now - 26 * 3_600_000,
                    activity: Some(Activity::World {
                        folder: "Test".into(),
                        name: "Мій світ".into(),
                        mode: "survival".into(),
                        difficulty: "hard".into(),
                        hardcore: false,
                        icon: None,
                        quick_play: true,
                    }),
                },
            ])
        }
        "server_status" if args["host"] == "play.example.net" => to_value(Some(ServerStatus {
            // The first line padded to the middle, as servers do.
            motd: parse_motd(&serde_json::json!(
                "          §b✦ BlockCraft ✦\n§fMinecraft 1.21.1 | §eсезон 3 §f| §aласкаво просимо"
            )),
            online: 42,
            max: 200,
            version: "Velocity 1.7.2-1.21.4".into(),
            favicon: None,
            ping_ms: 31,
        })),
        "server_status" => Ok(Value::Null),
        // The launcher plays clicks; the browser preview stays quiet.
        "play_click" => Ok(Value::Null),
        "ops_snapshot" => {
            // The server builds' mock runs operations (a full sync); without it none runs.
            #[cfg(feature = "mod-tensa")]
            let snapshot = crate::mock_ops::snapshot();
            #[cfg(not(feature = "mod-tensa"))]
            let snapshot = launcher_shared::OpsSnapshot::default();
            to_value(snapshot)
        }
        "activity_recent" => to_value(vec![
            ActivityEntry {
                seq: 2,
                at_ms: js_sys::Date::now() as u64,
                event: ActivityEvent::Notify,
                level: Level::Success,
                message: Text::key("settings_saved"),
                operation_id: None,
                kind: None,
            },
            ActivityEntry {
                seq: 1,
                at_ms: js_sys::Date::now() as u64 - 60_000,
                event: ActivityEvent::Begin,
                level: Level::Info,
                message: Text::key("installation_started"),
                operation_id: Some(1),
                kind: Some("install".into()),
            },
        ]),
        "pick_directory" => Ok(json!("D:\\Games\\Launcher")),
        "pick_file" => Ok(mock_pick_file(&args)),
        "drop_stage" => {
            Ok(json!(format!(r"C:\cache\drops\mock\{}", args["name"].as_str().unwrap_or("file"))))
        }
        #[cfg(feature = "mod-tensa")]
        cmd if cmd.starts_with("provider_") && args["provider"] == module_tensa::ID => {
            tensa.borrow_mut().handle_provider(cmd, &args)
        }
        #[cfg(feature = "mod-horizon")]
        cmd if cmd.starts_with("provider_") && args["provider"] == module_horizon::ID => {
            horizon.borrow_mut().handle(cmd, &args)
        }
        #[cfg(feature = "mod-modrinth")]
        cmd if cmd.starts_with("provider_") => modrinth.borrow_mut().handle(cmd, &args),
        #[cfg(feature = "mod-skins")]
        "module_invoke" if args["module"] == module_skins::ID => {
            let command = args["command"].as_str().unwrap_or_default();
            let answer = skins.borrow_mut().handle(command, &args["args"]);
            // What the backend says after a change, so the page and the avatars follow.
            if answer.is_ok() && !["accounts", "state", "library", "skin"].contains(&command) {
                ipc::emit_mock(module_skins::dto::CHANGED_EVENT, Value::Null);
            }
            answer
        }
        #[cfg(feature = "mod-sync")]
        "module_invoke" if args["module"] == "sync" => {
            sync.borrow_mut().handle(args["command"].as_str().unwrap_or_default(), &args["args"])
        }
        #[cfg(feature = "mod-horizon")]
        "module_invoke" if args["module"] == "horizon" && args["command"] == "create" => {
            let name = args["args"]["name"].as_str().unwrap_or_default();
            let mut builds = builds.borrow_mut();
            let build =
                builds.create_engine(name, module_horizon::CLIENT, module_horizon::MINECRAFT, "horizon")?;
            content.borrow_mut().set_engine(&build.key, module_horizon::CLIENT);
            builds.emit_builds();
            Ok(json!({"key": build.key, "name": build.name}))
        }
        #[cfg(feature = "mod-backups")]
        "module_invoke" if args["module"] == "backups" => {
            backups.borrow_mut().handle(args["command"].as_str().unwrap_or_default(), &args["args"])
        }
        #[cfg(feature = "mod-diagnostics")]
        "build_launch" if diagnostics.borrow().crashes() => {
            let key = args["key"].as_str().unwrap_or_default().to_string();
            let name = builds.borrow().snapshot().builds.into_iter().find(|b| b.key == key).map(|b| b.name);
            match name {
                Some(name) => diagnostics.borrow_mut().crash(&key, &name),
                None => Err(AppError::new(ErrorCode::VersionNotFound, "mock").with_param("version", &key)),
            }
        }
        #[cfg(feature = "mod-reports")]
        "module_invoke" if args["module"] == "reports" => {
            reports.borrow_mut().handle(args["command"].as_str().unwrap_or_default(), &args["args"])
        }
        // `?installfail=1`: a new build's files cannot be downloaded (a failure the launcher reports).
        "build_create_vanilla" | "build_create_loader" if query_flag("installfail") => {
            Err(AppError::new(ErrorCode::DownloadFailed, "HTTP 503 from piston-data.mojang.com")
                .with_param("error", "HTTP 503"))
        }
        // `?gamecrash=1`: the game crashes right after its launch.
        "build_launch" if query_flag("gamecrash") => {
            let logs = r"C:\Users\Player\AppData\Roaming\Launcher\games\aero\logs";
            let file = |label: &str, path: String, folder: bool| launcher_shared::AlertFile {
                label: Text::key(label),
                path,
                folder,
            };
            let alert = launcher_shared::Alert {
                id: 7,
                title: Text::key("warning"),
                message: Text::key("version_crashed_open_logs").param("path", format!(r"{logs}\latest.log")),
                allow_report: true,
                files: vec![
                    file(
                        "open_crash_report",
                        r"C:\Users\Player\AppData\Roaming\Launcher\games\aero\crash-reports\crash-client.txt"
                            .into(),
                        false,
                    ),
                    file("open_latest_log", format!(r"{logs}\latest.log"), false),
                    file("open_version_logs", logs.into(), true),
                ],
                build_key: Some("aeronautics".into()),
            };
            // The launch goes as usual; the alert follows.
            let answer = builds.borrow_mut().handle(cmd, &args).unwrap_or(Ok(Value::Null));
            ipc::emit_mock(names::ALERT, to_value(&alert)?);
            answer
        }
        // An optional mod the server builds' preview put in goes as any file of the build does.
        #[cfg(feature = "mod-tensa")]
        "content_delete"
            if tensa.borrow().has_optional(
                args["key"].as_str().unwrap_or_default(),
                args["file"].as_str().unwrap_or_default(),
            ) =>
        {
            let (key, file) =
                (args["key"].as_str().unwrap_or_default(), args["file"].as_str().unwrap_or_default());
            tensa.borrow_mut().forget_optional(key, file);
            content.borrow_mut().handle("content_list", &args).unwrap_or(Ok(Value::Null))
        }
        #[cfg(feature = "mod-tensa")]
        "module_invoke" if args["module"] == "tensa" => {
            tensa.borrow_mut().handle(args["command"].as_str().unwrap_or_default(), &args["args"])
        }
        #[cfg(feature = "mod-diagnostics")]
        "module_invoke" if args["module"] == "diagnostics" => {
            diagnostics.borrow_mut().handle(args["command"].as_str().unwrap_or_default(), &args["args"])
        }
        // `?lowmem=1`: Play asks before a game that may not fit beside the running one.
        "build_launch" if query_flag("lowmem") && args["allowLowMemory"] != Value::Bool(true) => {
            let key = args["key"].as_str().unwrap_or_default().to_string();
            let name = builds.borrow().snapshot().builds.into_iter().find(|b| b.key == key).map(|b| b.name);
            Err(AppError::new(ErrorCode::LowMemory, "mock")
                .with_param("version", name.unwrap_or(key))
                .with_param("heap", "16")
                .with_param("available", "9"))
        }
        "open_path" | "open_url" | "open_text_file" => Ok(Value::Null),
        "downloads_folder" => to_value(Some("C:\\Users\\Player\\Downloads")),
        "window_control" => Ok(Value::Bool(false)),
        "app_quit" => Ok(Value::Null),
        #[cfg(feature = "mod-modrinth")]
        "held_files_found" => {
            to_value(modrinth.borrow_mut().held_found(args["files"].as_array().map_or(0, Vec::len)))
        }
        #[cfg(not(feature = "mod-modrinth"))]
        "held_files_found" => to_value(vec![false; args["files"].as_array().map_or(0, Vec::len)]),
        "log_view" => to_value(if log_mode == "big" { mock_big_log_view() } else { mock_log_view() }),
        "reveal_path" => Ok(Value::Null),
        "app_restart" => {
            if let Some(w) = web_sys::window() {
                let _ = w.location().reload();
            }
            Ok(Value::Null)
        }
        "update_status" => to_value(update.borrow().clone()),
        "update_check" => {
            let state = match update_mode.as_str() {
                "off" => UpdateState::Idle,
                "none" => UpdateState::UpToDate,
                "error" => UpdateState::Failed {
                    error: AppError::new(ErrorCode::RateLimited, "mock").with_param("minutes", "12"),
                },
                _ => UpdateState::Available { info: mock_update_info() },
            };
            {
                let mut s = update.borrow_mut();
                s.state = state;
                s.last_checked_ms = Some(js_sys::Date::now() as u64);
            }
            let snapshot = update.borrow().clone();
            ipc::emit_mock(names::UPDATE, to_value(&snapshot)?);
            to_value(snapshot)
        }
        "update_download" => {
            update.borrow_mut().state = UpdateState::Ready { info: mock_update_info() };
            let snapshot = update.borrow().clone();
            ipc::emit_mock(names::UPDATE, to_value(&snapshot)?);
            to_value(snapshot)
        }
        "update_apply" => {
            if let Some(w) = web_sys::window() {
                let _ = w.location().reload();
            }
            Ok(Value::Null)
        }
        "profiles_list" => to_value(mock_snapshot(&profiles.borrow())),
        "profile_create_offline" => {
            mock_add_offline(&mut profiles.borrow_mut(), args["name"].as_str().unwrap_or_default())?;
            emit_profiles()
        }
        "profile_delete" => {
            mock_delete(&mut profiles.borrow_mut(), args["key"].as_str().unwrap_or_default());
            emit_profiles()
        }
        "profile_set_default" => {
            let key = args["key"].as_str().unwrap_or_default().to_string();
            profiles.borrow_mut().iter_mut().for_each(|p| p.is_default = p.key == key);
            emit_profiles()
        }
        "auth_sign_in" => {
            {
                let mut list = profiles.borrow_mut();
                list.retain(|p| p.key != "Notch_UA");
                list.iter_mut().for_each(|p| p.is_default = false);
                list.push(mock_profile("Notch_UA", AccountKind::Microsoft, true));
            }
            emit_profiles()?;
            to_value(mock_profile("Notch_UA", AccountKind::Microsoft, true))
        }
        "auth_sign_in_server" => {
            // The password `2fa` asks for a second factor, as Ely.by does for such accounts.
            if args["password"] == "2fa" && args["code"].as_str().is_none_or(str::is_empty) {
                return Err(AppError::new(
                    ErrorCode::AuthCodeRequired,
                    "Account protected with two factor auth.",
                ));
            }
            if args["password"] == "wrong" {
                return Err(AppError::new(ErrorCode::AuthCredentialsInvalid, "Invalid credentials."));
            }
            let server = args["server"].as_str().unwrap_or("elyby").to_string();
            let name = "Alex_UA";
            let mut profile = mock_profile(&format!("{server}:{name}"), AccountKind::Yggdrasil, true);
            profile.name = name.into();
            if server != "elyby" {
                return Err(AppError::new(ErrorCode::NotFound, format!("no auth server {server}")));
            }
            profile.server_name = Some("Ely.by".into());
            profile.server = Some(server);
            {
                let mut list = profiles.borrow_mut();
                list.retain(|p| p.key != profile.key);
                list.iter_mut().for_each(|p| p.is_default = false);
                list.push(profile.clone());
            }
            emit_profiles()?;
            to_value(profile)
        }
        "auth_state" => to_value(if auth_mode == "device" {
            AuthState::DeviceCode {
                user_code: "ABCD-1234".into(),
                verification_uri: "https://www.microsoft.com/link".into(),
                open_url: "https://www.microsoft.com/link?otc=ABCD-1234".into(),
            }
        } else if auth_mode == "browser" {
            AuthState::Browser
        } else {
            AuthState::Idle
        }),
        "auth_cancel" => {
            ipc::emit_mock(names::AUTH, to_value(AuthState::Idle)?);
            Ok(Value::Null)
        }
        "profile_avatar" => {
            let key = args["key"].as_str().unwrap_or("Steve");
            to_value(Some(format!("https://mc-heads.net/avatar/{key}/64")))
        }
        "profile_body" => {
            let key = args["key"].as_str().unwrap_or("Steve");
            to_value(Some(format!("https://mc-heads.net/player/{key}/128")))
        }
        // The content follows the build's new loader.
        "build_set_loader" | "build_change_component" => {
            let answer = builds.borrow_mut().handle(cmd, &args).unwrap_or(Ok(Value::Null));
            let key = args["key"].as_str().unwrap_or_default();
            let client =
                builds.borrow().snapshot().builds.into_iter().find(|b| b.key == key).and_then(|b| b.client);
            if let Some(client) = client {
                content.borrow_mut().set_client(key, &client);
            }
            answer
        }
        other => builds
            .borrow_mut()
            .handle(other, &args)
            .or_else(|| components.borrow_mut().handle(other, &args))
            .or_else(|| content.borrow_mut().handle(other, &args))
            .or_else(|| storage.borrow_mut().handle(other, &args))
            .unwrap_or_else(|| Err(AppError::internal(format!("mock: unknown command {other}")))),
    });
    ipc::set_mock(handler);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mock_applies_font_and_accent() {
        let mut s = SettingsSnapshot::default();
        apply_update(&mut s, &SettingUpdate::UiFont(launcher_shared::appearance::UiFont::Minecraft));
        apply_update(&mut s, &SettingUpdate::Accent("#9b6cf6".into()));
        assert_eq!(s.ui_font, launcher_shared::appearance::UiFont::Minecraft);
        assert_eq!(s.accent, "#9b6cf6");
    }

    #[test]
    fn apply_update_changes_only_target_field() {
        let mut s = SettingsSnapshot::default();
        apply_update(&mut s, &SettingUpdate::CompactSidebar(true));
        apply_update(&mut s, &SettingUpdate::ClickSound(ClickSound::TypewriterSoftClick));
        assert!(s.compact_sidebar);
        assert_eq!(s.click_sound, ClickSound::TypewriterSoftClick);
        assert!(!s.auto_update);
    }

    #[test]
    fn the_mock_learns_hints_once_and_forgets_them_on_reset() {
        let mut s = SettingsSnapshot { hints: true, ..Default::default() };
        apply_update(&mut s, &SettingUpdate::HintLearned("build_content".into()));
        apply_update(&mut s, &SettingUpdate::HintLearned("build_content".into()));
        assert_eq!(s.hints_done, ["build_content"]);
        apply_update(&mut s, &SettingUpdate::Hints(false));
        assert!(!s.hints);
        apply_update(&mut s, &SettingUpdate::HintsReset);
        assert!(s.hints_done.is_empty());
    }

    #[test]
    fn the_big_mock_log_fills_the_viewer() {
        let view = mock_big_log_view();
        assert_eq!((view.entries.len(), view.skipped), (5000, 11000));
        let errors = view.entries.iter().filter(|e| e.level == Some(LogLevel::Error)).count();
        assert!(errors > 10 && view.entries.iter().any(|e| e.message.lines().count() > 2));
    }

    #[test]
    fn the_mock_log_has_every_level_and_a_multiline_error() {
        let view = mock_log_view();
        for level in [LogLevel::Error, LogLevel::Warn, LogLevel::Info, LogLevel::Debug, LogLevel::Trace] {
            assert!(view.entries.iter().any(|e| e.level == Some(level)), "{level:?}");
        }
        assert!(view.entries.iter().any(|e| e.level == Some(LogLevel::Error) && e.message.contains('\n')));
    }

    #[test]
    fn the_mock_picks_a_file_of_the_asked_kind() {
        let args = json!({"start": null, "filter": "PNG", "extensions": ["png"]});
        assert_eq!(mock_pick_file(&args), json!("C:/mock/skin.png"));
        assert_eq!(mock_pick_file(&json!({"filter": "All", "extensions": []})), json!("C:/mock/skin"));
    }

    #[test]
    fn mock_offline_rules() {
        let mut list = vec![mock_profile("Notch_UA", AccountKind::Microsoft, true)];
        assert_eq!(mock_add_offline(&mut list, "Notch_UA").unwrap_err().code, ErrorCode::ProfileExists);
        assert_eq!(mock_add_offline(&mut list, "two words").unwrap_err().code, ErrorCode::ProfileNameInvalid);
        assert_eq!(
            mock_add_offline(&mut list, &"x".repeat(17)).unwrap_err().code,
            ErrorCode::ProfileNameInvalid
        );
        mock_add_offline(&mut list, " Steve ").unwrap();
        assert!(list.iter().find(|p| p.key == "Steve").unwrap().is_default);
        assert!(!list.iter().find(|p| p.key == "Notch_UA").unwrap().is_default);
        mock_delete(&mut list, "Steve");
        assert_eq!(list.len(), 1);
        assert!(list[0].is_default);
    }
}
