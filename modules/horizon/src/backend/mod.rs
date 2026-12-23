//! The Horizon module's backend: the signed builds, preparing one from the player's own Minecraft,
//! starting it as a build's game, moving a build to a newer version, and Horizon's registry as its
//! builds' content source.

pub mod args;
pub mod create;
pub mod engine;
pub mod install;
pub mod registry;
pub mod release;
pub mod upgrade;

use std::sync::{Arc, OnceLock, Weak};

use launcher_core::core_app::CoreApp;
use launcher_core::launch::engine::GameEngine;
use launcher_core::modules::{Module, ModuleFuture};
use launcher_core::providers::ContentProvider;
use launcher_shared::provider::ProviderInfo;
use launcher_shared::{AppError, AppResult, ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::dto::BuildArgs;

pub struct HorizonModule {
    core: Arc<OnceLock<Weak<CoreApp>>>,
}

pub fn module() -> Box<dyn Module> {
    Box::new(HorizonModule { core: Arc::default() })
}

impl Module for HorizonModule {
    fn id(&self) -> &'static str {
        crate::ID
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn attach(&self, core: &Arc<CoreApp>) {
        // Weak: the core keeps this module, and through it the engine.
        let _ = self.core.set(Arc::downgrade(core));
    }

    fn game_engine(&self) -> Option<Arc<dyn GameEngine>> {
        Some(Arc::new(engine::HorizonEngine { core: self.core.clone() }))
    }

    fn provider_info(&self) -> Option<ProviderInfo> {
        Some(crate::provider_info())
    }

    fn provider(&self, core: &Arc<CoreApp>) -> AppResult<Arc<dyn ContentProvider>> {
        Ok(Arc::new(registry::Registry::new(core.clone())))
    }

    fn changes_builds(&self, command: &str) -> bool {
        matches!(command, "create" | "upgrade")
    }

    fn call(&self, core: &Arc<CoreApp>, command: &str, args: Value) -> Option<ModuleFuture> {
        let core = core.clone();
        Some(match command {
            "create" => Box::pin(async move {
                let build = create::create(&core, &parse(args)?)?;
                Ok(json!({"key": build.key, "name": build.name}))
            }),
            "versions" => Box::pin(async move { Ok(json!(install::versions(&core).await?)) }),
            "updates" => Box::pin(async move { Ok(json!(upgrade::updates(&core))) }),
            "upgrade" => Box::pin(async move {
                let args: BuildArgs = parse(args)?;
                let newest = install::newest_now(&core).await?;
                let bring = engine::bring(&core, &args.key, &newest);
                let build = upgrade::upgrade(&core, &args.key, &newest, bring).await?;
                Ok(json!({"key": build.key, "name": build.name, "minecraft": build.version}))
            }),
            _ => return None,
        })
    }
}

fn parse<T: DeserializeOwned>(args: Value) -> AppResult<T> {
    serde_json::from_value(args).map_err(|e| AppError::new(ErrorCode::InvalidInput, e.to_string()))
}
