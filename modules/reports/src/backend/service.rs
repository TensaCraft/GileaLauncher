//! The module's work over the launcher's services: reports of the launcher's own problems (a
//! failed operation, a problem the user describes, a crash of the launcher) and the contact the
//! reports carry. A game's files (its crash report, logs, mod list) go only when the user chooses
//! them in a problem report.

use std::path::PathBuf;
use std::sync::Arc;

use launcher_core::core_app::CoreApp;
use launcher_core::crash::{self, Crash};
use launcher_core::feedback::{FeedbackService, ReportKind};
use launcher_core::launch::options::game_dir;
use launcher_core::recent::RecentService;
use launcher_core::storage::config::ConfigStore;
use launcher_core::storage::versions::{Build, VersionStore};
use launcher_shared::branding::VERSION;
use launcher_shared::{AppError, AppResult, ErrorCode};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};

use super::game::{self, APP_LOG, GameFile, MODS};
use super::payload::{Env, ReportInput, build, feedback_snapshot};
use super::send::{client, endpoint, send};

/// The contact reports carry (deleted when empty).
pub const CONTACT_KEY: &str = "report_contact";

pub struct Reports {
    pub http: Client,
    pub endpoint: String,
    pub config: Arc<ConfigStore>,
    pub feedback: Arc<FeedbackService>,
    /// Where the launcher's own crashes wait (`launcher_core::crash`).
    pub crash_dir: PathBuf,
    pub app_log: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// The builds a problem report can be about; none: no build can be chosen.
    pub versions: Option<Arc<VersionStore>>,
    pub recent: Option<Arc<RecentService>>,
}

/// What the user chose to put in a problem report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameChoice {
    /// The build the game's files come from.
    pub build: Option<String>,
    /// The ids of the items to carry: those of [`game`] and `app_log`.
    pub include: Vec<String>,
}

/// The error the user saw when they report a failure: its text, code and detail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ProblemError {
    pub title: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// What a [`GameChoice`] adds to a report.
#[derive(Default)]
struct Picked {
    attachments: Vec<PathBuf>,
    sections: Vec<(String, String)>,
    app_log: bool,
}

/// `windows`, `macos` or `linux`.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    }
}

fn io(e: std::io::Error) -> AppError {
    AppError::new(ErrorCode::Io, e.to_string())
}

impl Reports {
    pub fn of(core: &CoreApp) -> AppResult<Reports> {
        Ok(Reports {
            http: client()?,
            endpoint: endpoint(),
            config: core.config.clone(),
            feedback: core.feedback.clone(),
            crash_dir: core.crash_dir(),
            app_log: Some(core.log_file()),
            home: launcher_core::paths::PathEnv::from_system().home.into(),
            versions: Some(core.versions.clone()),
            recent: Some(core.recent.clone()),
        })
    }

    /// Reports have somewhere to go.
    pub fn enabled(&self) -> bool {
        !self.endpoint.trim().is_empty()
    }

    pub fn contact(&self) -> String {
        self.config.get_str(CONTACT_KEY).map(|c| c.trim().to_string()).unwrap_or_default()
    }

    pub fn set_contact(&self, contact: &str) -> AppResult<()> {
        match contact.trim() {
            "" => self.config.delete(CONTACT_KEY),
            contact => self.config.set(CONTACT_KEY, json!(contact)),
        }
        .map_err(io)
    }

    fn env(&self) -> Env {
        let contact = self.contact();
        Env {
            version: VERSION.into(),
            platform: platform(),
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            home: self.home.clone(),
            app_log: self.app_log.clone(),
            contact: (!contact.is_empty()).then_some(contact),
            feedback: feedback_snapshot(&self.feedback),
        }
    }

    async fn deliver(&self, input: ReportInput) -> AppResult<String> {
        self.deliver_with(input, true).await
    }

    /// `with_app_log` false leaves the launcher's log out.
    async fn deliver_with(&self, input: ReportInput, with_app_log: bool) -> AppResult<String> {
        let mut env = self.env();
        if !with_app_log {
            env.app_log = None;
        }
        // Reading the logs is file work: off the async threads.
        let payload = tokio::task::spawn_blocking(move || build(input, &env))
            .await
            .map_err(|e| AppError::internal(e.to_string()))?;
        send(&self.http, &self.endpoint, &payload).await
    }

    fn build(&self, key: &str) -> AppResult<(Build, PathBuf)> {
        let versions = self
            .versions
            .as_ref()
            .ok_or_else(|| AppError::new(ErrorCode::VersionNotFound, format!("no build {key}")))?;
        let build = versions
            .get(key)
            .ok_or_else(|| AppError::new(ErrorCode::VersionNotFound, format!("no build {key}")))?;
        let dir = game_dir(&build, versions.minecraft_dir());
        Ok((build, dir))
    }

    /// The builds a report can be about, and the one played last.
    pub fn report_builds(&self) -> Value {
        let builds: Vec<Value> = self
            .versions
            .iter()
            .flat_map(|v| v.list())
            .map(|b| json!({"key": b.key, "name": b.name}))
            .collect();
        let last = self
            .recent
            .as_ref()
            .and_then(|r| r.recent(1, None).into_iter().next())
            .map(|r| r.key)
            .filter(|key| builds.iter().any(|b| b["key"] == key.as_str()));
        json!({"builds": builds, "last": last})
    }

    /// What of build `build`'s game folder a report can carry.
    pub fn report_files(&self, build: &str) -> AppResult<Vec<GameFile>> {
        Ok(game::game_files(&self.build(build)?.1))
    }

    /// What `choice` puts in a report, and the build's part of its metadata.
    fn pick(&self, choice: &GameChoice) -> AppResult<(Picked, Value)> {
        let chosen = |id: &str| choice.include.iter().any(|c| c == id);
        let mut picked = Picked { app_log: chosen(APP_LOG), ..Picked::default() };
        let mut included: Vec<&str> = Vec::new();
        let mut metadata = json!({});
        if let Some(key) = choice.build.as_deref().filter(|k| !k.is_empty()) {
            let (build, dir) = self.build(key)?;
            for file in game::game_files(&dir) {
                if !chosen(file.id) {
                    continue;
                }
                if file.id == MODS {
                    if let Some(listing) = game::mods_listing(&dir) {
                        picked.sections.push((format!("mods of {}", build.name), listing));
                        included.push(MODS);
                    }
                } else if let Some(path) = game::file_path(&dir, file.id) {
                    picked.attachments.push(path);
                    included.push(file.id);
                }
            }
            metadata["build"] = json!({
                "key": build.key, "name": build.name, "version": build.version,
                "loader": build.loader, "loader_version": build.loader_version, "client": build.client,
            });
        }
        if picked.app_log && self.app_log.is_some() {
            included.push(APP_LOG);
        }
        metadata["included"] = json!(included);
        Ok((picked, metadata))
    }

    /// Reports alert `id` as the user saw it (`title`, `message`), with what its context holds.
    pub async fn send_alert(&self, id: u64, title: &str, message: &str) -> AppResult<String> {
        let report = self.feedback.report_context(id).ok_or_else(|| {
            AppError::new(ErrorCode::NotFound, format!("the report of alert {id} is no longer kept"))
        })?;
        let mut metadata = report.metadata;
        if let Value::Object(fields) = &mut metadata
            && !title.trim().is_empty()
        {
            fields.insert("alert_title".into(), json!(title.trim()));
        }
        self.deliver(ReportInput {
            kind: report.kind,
            title: report.title,
            message: message.trim().to_string(),
            screen: report.screen,
            action: report.action,
            metadata,
            attachments: report.attachments,
            sections: Vec::new(),
        })
        .await
    }

    /// Reports a problem with the launcher: the user's words, the error they saw (from a failed
    /// operation) or both, with the launcher's log. `contact` is kept for next time.
    pub async fn send_problem(
        &self,
        message: &str,
        contact: &str,
        error: Option<ProblemError>,
        choice: Option<GameChoice>,
    ) -> AppResult<String> {
        let error = error.filter(|e| !e.title.trim().is_empty());
        if message.trim().is_empty() && error.is_none() {
            return Err(AppError::new(ErrorCode::InvalidInput, "a report needs a description"));
        }
        let (picked, mut metadata) = match &choice {
            Some(choice) => self.pick(choice)?,
            None => (Picked { app_log: true, ..Picked::default() }, json!({})),
        };
        self.set_contact(contact)?;
        // The chosen build in the title: the list of reports shows what each is about.
        let build = metadata["build"]["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
        let title = match (error.as_ref().and_then(|e| e.code.as_deref()), build) {
            (Some(code), Some(name)) => format!("Launcher error: {code} ({name})"),
            (Some(code), None) => format!("Launcher error: {code}"),
            (None, Some(name)) => format!("Launcher problem: {name}"),
            (None, None) => "Launcher problem".to_string(),
        };
        let message = match (message.trim(), &error) {
            ("", Some(e)) => e.title.trim().to_string(),
            (words, _) => words.to_string(),
        };
        if let (Some(e), Value::Object(fields)) = (&error, &mut metadata) {
            fields.insert("error_title".into(), json!(e.title));
            fields.insert("error_code".into(), json!(e.code));
            fields.insert("error_detail".into(), json!(e.detail));
        }
        self.deliver_with(
            ReportInput {
                kind: ReportKind::Error,
                title,
                message,
                screen: "launcher".into(),
                action: "problem_report".into(),
                metadata,
                attachments: picked.attachments,
                sections: picked.sections,
            },
            picked.app_log,
        )
        .await
    }

    /// The launcher's own crash waiting to be reported, the newest.
    pub fn last_crash(&self) -> Option<Crash> {
        crash::pending(&self.crash_dir)
    }

    /// Reports the waiting crash with the user's words (if any) and the launcher's log; once
    /// sent, no crash waits any more.
    pub async fn send_crash(&self, message: &str, contact: &str) -> AppResult<String> {
        let crash = self.last_crash().ok_or_else(|| {
            AppError::new(ErrorCode::NotFound, "no crash of the launcher waits to be reported")
        })?;
        self.set_contact(contact)?;
        let words = message.trim();
        let id = self
            .deliver(ReportInput {
                kind: ReportKind::Crash,
                title: "Launcher crashed".into(),
                message: if words.is_empty() { crash.message.clone() } else { words.to_string() },
                screen: "launcher".into(),
                action: "panic".into(),
                metadata: json!({
                    "panic_message": crash.message, "panic_location": crash.location,
                    "crashed_version": crash.version, "crashed_at": crash.at, "thread": crash.thread,
                }),
                attachments: Vec::new(),
                sections: Vec::new(),
            })
            .await?;
        crash::clear(&self.crash_dir);
        Ok(id)
    }

    /// Forgets the waiting crash: the user chose not to report it.
    pub fn dismiss_crash(&self) {
        crash::clear(&self.crash_dir);
    }
}
