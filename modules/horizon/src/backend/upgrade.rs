//! «Оновити версію гри»: which Horizon builds a newer Minecraft is out for, and moving one there,
//! only ever when the player asks and never back.

use std::collections::BTreeMap;

use launcher_core::core_app::CoreApp;
use launcher_core::launch::alive::game_open;
use launcher_core::launch::engine::engine_of;
use launcher_core::launch::options::game_dir;
use launcher_core::storage::versions::Build;
use launcher_shared::{AppError, AppResult, ErrorCode};

use super::{install, release};
use crate::CLIENT;

/// The Horizon builds older than the newest nightly as last looked at, each with that version.
pub fn updates(core: &CoreApp) -> BTreeMap<String, String> {
    let Some(newest) = install::known_newest(&core.paths.minecraft_dir) else { return BTreeMap::new() };
    core.versions
        .list()
        .into_iter()
        .filter(|b| engine_of(&b.options) == Some(crate::ENGINE))
        .filter(|b| b.version.as_deref().is_some_and(|v| release::newer(&newest, v)))
        .map(|b| (b.key, newest.clone()))
        .collect()
}

/// Build `key`, when it may move to Minecraft `newest` now: a Horizon build behind it, its game
/// not running.
fn movable(core: &CoreApp, key: &str, newest: &str) -> AppResult<Build> {
    let build = core.versions.get(key).ok_or_else(|| {
        AppError::new(ErrorCode::VersionNotFound, format!("no build {key}")).with_param("version", key)
    })?;
    let refused = |why: String| AppError::new(ErrorCode::InvalidInput, why).with_param("version", key);
    if engine_of(&build.options) != Some(crate::ENGINE) {
        return Err(refused(format!("{key} is not a Horizon build")));
    }
    let folder = game_dir(&build, core.versions.minecraft_dir());
    if core.launcher.is_running(&build.key) || game_open(&folder) {
        return Err(AppError::new(ErrorCode::BuildRunning, "the build's game is running")
            .with_param("version", &build.name));
    }
    if !build.version.as_deref().is_some_and(|old| release::newer(newest, old)) {
        return Err(refused(format!("{newest} is no newer than the build's version")));
    }
    Ok(build)
}

/// Moves build `key` to Minecraft `newest` once `bring` has downloaded and proven that version's
/// Horizon; a failure leaves the build as it was. A build named «Horizon <its version>» is renamed
/// with it while the name is free.
pub async fn upgrade(
    core: &CoreApp,
    key: &str,
    newest: &str,
    bring: impl Future<Output = AppResult<()>>,
) -> AppResult<Build> {
    let folder = game_dir(&movable(core, key, newest)?, core.versions.minecraft_dir());
    bring.await?;
    let _lease = core.instances.try_acquire(&folder, "upgrade")?;
    let mut build = movable(core, key, newest)?;
    let old = build.version.replace(newest.into()).unwrap_or_default();
    let renamed = format!("{CLIENT} {newest}");
    let taken = || {
        core.versions
            .list()
            .iter()
            .any(|b| b.key != build.key && b.name.trim().eq_ignore_ascii_case(&renamed))
    };
    if build.name == format!("{CLIENT} {old}") && !taken() {
        build.name = renamed;
    }
    core.versions.save(&mut build)?;
    Ok(build)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::sync::Arc;

    use launcher_core::auth::NoOpener;
    use launcher_core::core_app::BootstrapOptions;
    use launcher_core::feedback::NullSink;
    use launcher_core::launch::engine::ENGINE_OPTION;
    use launcher_core::launch::ledger::{Entry, LEDGER_FILE, Ledger, process_started};
    use launcher_core::paths::{Os, PathEnv};
    use serde_json::json;

    use super::*;
    use crate::backend::create::create;
    use crate::dto::CreateArgs;

    fn core(home: &tempfile::TempDir, repo: &tempfile::TempDir) -> CoreApp {
        let env = PathEnv {
            os: Os::Windows,
            home: home.path().to_path_buf(),
            dev_root: Some(repo.path().to_path_buf()),
            ..PathEnv::default()
        };
        let opts =
            BootstrapOptions { init_logging: false, system_lang: "en_US".into(), opener: Arc::new(NoOpener) };
        CoreApp::bootstrap(env, Arc::new(NullSink), Vec::new(), opts).unwrap()
    }

    fn horizon(core: &CoreApp, name: &str, minecraft: &str) -> Build {
        let args = CreateArgs { name: name.into(), minecraft: minecraft.into(), ..CreateArgs::default() };
        create(core, &args).unwrap()
    }

    async fn moved(core: &CoreApp, key: &str, newest: &str) -> AppResult<Build> {
        upgrade(core, key, newest, async { Ok(()) }).await
    }

    fn version_of(core: &CoreApp, key: &str) -> String {
        core.versions.get(key).unwrap().version.unwrap()
    }

    #[tokio::test]
    async fn a_build_stays_as_it_was_while_the_new_horizon_is_not_there() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let core = core(&home, &repo);
        let build = horizon(&core, "Horizon 26.3", "26.3");
        let failed = async { Err(AppError::new(ErrorCode::Network, "offline")) };
        let e = upgrade(&core, &build.key, "26.4.1", failed).await.unwrap_err();
        assert_eq!((e.code, version_of(&core, &build.key).as_str()), (ErrorCode::Network, "26.3"));
        assert_eq!(core.versions.get(&build.key).unwrap().name, "Horizon 26.3");
    }

    #[tokio::test]
    async fn an_upgrade_waits_out_the_folder_s_holder_and_a_game_the_launcher_started() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let core = core(&home, &repo);
        let build = horizon(&core, "Horizon 26.3", "26.3");
        let folder = game_dir(&build, core.versions.minecraft_dir());
        let held = core.instances.try_acquire(&folder, "sync").unwrap();
        let e = moved(&core, &build.key, "26.4.1").await.unwrap_err();
        assert_eq!((e.params["kind"].as_str(), version_of(&core, &build.key).as_str()), ("sync", "26.3"));
        drop(held);
        // A game the launcher holds: this very process, noted as that build's.
        let spelled = std::path::absolute(&folder).unwrap().to_string_lossy().into_owned();
        let pid = std::process::id();
        Ledger::new(core.paths.app_state_dir.join(LEDGER_FILE))
            .add(Entry {
                key: if cfg!(windows) { spelled.replace('/', "\\").to_lowercase() } else { spelled },
                build_key: build.key.clone(),
                build_name: build.name.clone(),
                pid,
                started: process_started(pid).unwrap(),
            })
            .unwrap();
        assert_eq!(core.launcher.adopt(), 1);
        let e = upgrade(&core, &build.key, "26.4.1", async { panic!("nothing is downloaded") }).await;
        assert_eq!(e.unwrap_err().code, ErrorCode::BuildRunning);
        assert_eq!(version_of(&core, &build.key), "26.3");
    }

    #[tokio::test]
    async fn a_horizon_build_moves_only_forward_and_only_while_it_is_not_running() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let core = core(&home, &repo);
        let build = horizon(&core, "Horizon 26.3", "26.3");
        for not_newer in ["26.3", "26.2"] {
            let e = moved(&core, &build.key, not_newer).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput, "{not_newer}");
        }
        let world = game_dir(&build, core.versions.minecraft_dir()).join("saves").join("w");
        fs::create_dir_all(&world).unwrap();
        let held = File::create(world.join("session.lock")).unwrap();
        held.lock().unwrap();
        assert_eq!(moved(&core, &build.key, "26.4.1").await.unwrap_err().code, ErrorCode::BuildRunning);
        assert_eq!(core.versions.get(&build.key).unwrap().version.as_deref(), Some("26.3"));
        drop(held);
        let done = moved(&core, &build.key, "26.4.1").await.unwrap();
        assert_eq!((done.name.as_str(), done.version.as_deref()), ("Horizon 26.4.1", Some("26.4.1")));
        assert_eq!(done.key, build.key, "its folder stays");

        let mut java = Build::new("Vanilla");
        java.version = Some("26.3".into());
        core.versions.create(&mut java).unwrap();
        assert!(!java.options.contains_key(ENGINE_OPTION));
        assert_eq!(moved(&core, &java.key, "26.4.1").await.unwrap_err().code, ErrorCode::InvalidInput);
    }

    #[tokio::test]
    async fn only_a_build_named_after_its_version_is_renamed_and_only_to_a_free_name() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let core = core(&home, &repo);
        let own = horizon(&core, "Моя", "26.3");
        assert_eq!(moved(&core, &own.key, "26.4.1").await.unwrap().name, "Моя");
        horizon(&core, "horizon 26.4.1", "26.4.1");
        let old = horizon(&core, "Horizon 26.3", "26.3");
        let done = moved(&core, &old.key, "26.4.1").await.unwrap();
        assert_eq!((done.name.as_str(), done.version.as_deref()), ("Horizon 26.3", Some("26.4.1")), "taken");
    }

    #[test]
    fn builds_behind_the_newest_version_are_told_without_a_network() {
        let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let core = core(&home, &repo);
        let old = horizon(&core, "Old", "26.3");
        horizon(&core, "New", "26.4.1");
        assert!(updates(&core).is_empty(), "never looked");
        let root = install::root(&core.paths.minecraft_dir);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("builds.json"), json!({"newest": "26.4.1"}).to_string()).unwrap();
        assert_eq!(updates(&core), BTreeMap::from([(old.key, "26.4.1".to_string())]));
        let empty = CreateArgs { name: "E".into(), ..CreateArgs::default() };
        assert_eq!(create(&core, &empty).unwrap_err().code, ErrorCode::InvalidInput);
    }
}
