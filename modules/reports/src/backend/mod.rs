//! The reports module's backend: a report as the original sends it.

pub mod game;
pub mod log;
pub mod payload;
pub mod redact;
pub mod send;
pub mod service;

use std::sync::Arc;

use launcher_core::core_app::CoreApp;
use launcher_core::modules::{Module, ModuleFuture};
use launcher_shared::{AppError, ErrorCode};
use serde_json::{Value, json};

use service::{GameChoice, Reports};

/// `{enabled}`: reports have somewhere to go.
pub const STATUS: &str = "status";
/// `{id, title, message}` → `{report_id}`: reports an alert as the user saw it.
pub const SEND_ALERT: &str = "send_alert";
/// `{message, contact, error?: {title, code?, detail?}, build?, include?: [id]}` → `{report_id}`:
/// reports a problem with the launcher; with `include`, what the user chose of `build`'s files
/// (`report_files`) and of `app_log`.
pub const SEND_PROBLEM: &str = "send_problem";
/// → `{builds: [{key, name}], last: key | null}`: the builds a problem report can be about.
pub const REPORT_BUILDS: &str = "report_builds";
/// `{build}` → the items of that build's folder a report can carry (`game::GameFile`).
pub const REPORT_FILES: &str = "report_files";
/// → the launcher's own crash waiting to be reported (`{version, at, message, location, thread}`)
/// or null.
pub const LAST_CRASH: &str = "last_crash";
/// `{message, contact}` → `{report_id}`: reports that crash.
pub const SEND_CRASH: &str = "send_crash";
/// Forgets that crash.
pub const DISMISS_CRASH: &str = "dismiss_crash";
/// `{contact}`; `set_settings` takes the same.
pub const SETTINGS: &str = "settings";
pub const SET_SETTINGS: &str = "set_settings";

fn text(args: &Value, key: &str) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

pub struct ReportsModule;

impl Module for ReportsModule {
    fn id(&self) -> &'static str {
        crate::ID
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn config_defaults(&self) -> Vec<(&'static str, serde_json::Value)> {
        Vec::new()
    }

    fn call(&self, core: &Arc<CoreApp>, command: &str, args: Value) -> Option<ModuleFuture> {
        let reports = Reports::of(core);
        let future: ModuleFuture = match command {
            STATUS => Box::pin(async move {
                let reports = reports?;
                // Where reports go shows in the log before any is sent (a debug build may point
                // them at a local server).
                tracing::info!(
                    "Reports go to {}",
                    if reports.enabled() { reports.endpoint.as_str() } else { "nowhere" }
                );
                Ok(json!({"enabled": reports.enabled()}))
            }),
            SEND_ALERT => Box::pin(async move {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| {
                    AppError::new(ErrorCode::InvalidInput, "send_alert needs the alert's `id`")
                })?;
                let report_id =
                    reports?.send_alert(id, &text(&args, "title"), &text(&args, "message")).await?;
                Ok(json!({"report_id": report_id}))
            }),
            SEND_PROBLEM => Box::pin(async move {
                let error = args.get("error").cloned().and_then(|e| serde_json::from_value(e).ok());
                // Only fixed ids are taken from the window, never a path.
                let choice = args.get("include").and_then(Value::as_array).map(|ids| GameChoice {
                    build: Some(text(&args, "build")).filter(|b| !b.is_empty()),
                    include: ids.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                });
                let report_id = reports?
                    .send_problem(&text(&args, "message"), &text(&args, "contact"), error, choice)
                    .await?;
                Ok(json!({"report_id": report_id}))
            }),
            REPORT_BUILDS => Box::pin(async move { Ok(reports?.report_builds()) }),
            REPORT_FILES => Box::pin(async move { Ok(json!(reports?.report_files(&text(&args, "build"))?)) }),
            LAST_CRASH => Box::pin(async move { Ok(json!(reports?.last_crash())) }),
            SEND_CRASH => Box::pin(async move {
                let report_id = reports?.send_crash(&text(&args, "message"), &text(&args, "contact")).await?;
                Ok(json!({"report_id": report_id}))
            }),
            DISMISS_CRASH => Box::pin(async move {
                reports?.dismiss_crash();
                Ok(Value::Null)
            }),
            SETTINGS => Box::pin(async move { Ok(json!({"contact": reports?.contact()})) }),
            SET_SETTINGS => Box::pin(async move {
                reports?.set_contact(&text(&args, "contact"))?;
                Ok(Value::Null)
            }),
            _ => return None,
        };
        Some(future)
    }
}

pub fn module() -> Box<dyn Module> {
    Box::new(ReportsModule)
}
