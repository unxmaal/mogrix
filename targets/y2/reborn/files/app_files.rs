//! The SD card for an app that may read it (mogrix).
use crate::app_manager::AppManager;
use mogrix_apphost::files::Files;

impl AppManager {
    /// For tests: the running app's side of the card.
    #[cfg(test)]
    pub(crate) fn card_files(&self) -> Option<&Files> {
        None
    }
}
