//! What the module's page sends its backend.

use serde::{Deserialize, Serialize};

/// `create`: a new Horizon build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateArgs {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A picture on this computer for its card.
    #[serde(default)]
    pub image_path: Option<String>,
    /// Its Minecraft version, one of `versions`.
    #[serde(default)]
    pub minecraft: String,
}

/// One of `versions`: a Minecraft version a Horizon build can be made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDto {
    pub minecraft: String,
    /// The newest nightly's: the one Horizon keeps updating.
    pub newest: bool,
    /// Its build is downloaded.
    pub installed: bool,
}

/// `upgrade`: the build to move to the newest version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArgs {
    pub key: String,
}
