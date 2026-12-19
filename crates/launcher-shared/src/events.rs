use serde::{Deserialize, Serialize};

use crate::Text;

/// Tauri event channel names (backend -> UI).
pub mod names {
    pub const OPS: &str = "app://ops";
    pub const ACTIVITY: &str = "app://activity";
    pub const TOAST: &str = "app://toast";
    pub const ALERT: &str = "app://alert";
    pub const SETTINGS: &str = "app://settings";
    pub const EXTERNAL_LAUNCH: &str = "app://external-launch";
    pub const UPDATE: &str = "app://update";
    pub const PROFILES: &str = "app://profiles";
    pub const AUTH: &str = "app://auth";
    pub const GAME: &str = "app://game";
    pub const BUILDS: &str = "app://builds";
    /// A close or a quit waits: work is under way (the payload: its titles). The window asks.
    pub const QUIT_HELD: &str = "app://quit-held";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationDto {
    pub id: u64,
    pub parent_id: Option<u64>,
    pub title: Text,
    pub kind: String,
    pub status: Option<Text>,
    pub progress: Option<f64>,
    pub total: Option<f64>,
    pub visible: bool,
    /// The build it works on (its key), when it works on one: that build's settings wait for it.
    #[serde(default)]
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OpsSnapshot {
    pub busy: bool,
    pub operations: Vec<OperationDto>,
    /// How many changes the operations had before this snapshot (this run).
    #[serde(default)]
    pub revision: u64,
}

impl OpsSnapshot {
    /// This snapshot may replace `shown`: it was taken after it (the one asked for at start and
    /// the events may arrive in any order).
    pub fn replaces(&self, shown: &OpsSnapshot) -> bool {
        self.revision >= shown.revision
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityEvent {
    Begin,
    Update,
    Finish,
    Notify,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub seq: u64,
    pub at_ms: u64,
    pub event: ActivityEvent,
    pub level: Level,
    pub message: Text,
    pub operation_id: Option<u64>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToastAction {
    pub label: Text,
    /// UI-side action id, e.g. `route:/builds` or `restart`.
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toast {
    pub id: u64,
    pub level: Level,
    pub title: Text,
    pub message: Option<Text>,
    pub action: Option<ToastAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub id: u64,
    pub title: Text,
    pub message: Text,
    pub allow_report: bool,
    /// Files and folders the alert offers to open (a crash's report and logs).
    #[serde(default)]
    pub files: Vec<AlertFile>,
    /// The build a game's crash alert is about: its report opens on that build.
    #[serde(default)]
    pub build_key: Option<String>,
}

/// A file or folder an alert opens: a text file in its program, a folder in the file manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertFile {
    pub label: Text,
    pub path: String,
    pub folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalLaunch {
    pub version_id: Option<String>,
}

/// What a started game is doing (`app://game`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GameState {
    Started {
        pid: u32,
    },
    /// Still running after the early-exit window; `close_launcher` asks the app to quit.
    Running {
        close_launcher: bool,
    },
    /// Exited normally, or was stopped by the launcher.
    Exited {
        code: Option<i32>,
    },
    /// Exited during startup, or later with a non-zero code; `log` is the file to read.
    Crashed {
        code: Option<i32>,
        early: bool,
        log: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEvent {
    pub build_key: String,
    pub build_name: String,
    pub state: GameState,
}
