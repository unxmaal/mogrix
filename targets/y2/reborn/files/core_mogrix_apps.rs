//! What the Apps screens ask the application to do (mogrix).
use std::path::PathBuf;

/// A request to the host that runs apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppsRequest {
    /// Read the installed apps again.
    Refresh,
    /// Start the app with this id.
    /// If it opens documents, they are listed instead.
    Launch(String),
    /// Start this app with one of the documents listed for it.
    Open { id: String, document: PathBuf },
    /// Close the running app.
    Close,
    /// Install this `.run` file.
    Install(PathBuf),
    /// Remove this app; `state` also removes what it saved.
    Remove { id: String, state: bool },
}

impl AppsRequest {
    /// Whether this changes which apps are installed.
    pub fn changes_apps(&self) -> bool {
        matches!(self, Self::Install(_) | Self::Remove { .. })
    }
}

#[cfg(test)]
#[path = "core_mogrix_apps_tests.rs"]
mod tests;
