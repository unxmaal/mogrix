use super::*;
use crate::{AppModel, Screen};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn requests_that_change_apps_are_marked() {
    let id = || "lbreakouthd".to_string();
    assert!(AppsRequest::Install(PathBuf::from("/data/game.run")).changes_apps());
    for state in [false, true] {
        assert!(AppsRequest::Remove { id: id(), state }.changes_apps());
    }
    assert!(!AppsRequest::Refresh.changes_apps());
    assert!(!AppsRequest::Launch(id()).changes_apps());
    assert!(!AppsRequest::Close.changes_apps());
    let document = PathBuf::from("/data/Books/Dune.epub");
    assert!(!AppsRequest::Open { id: id(), document }.changes_apps());
}

#[test]
fn restart_after_an_app_opens_home() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("reborn-apps-{nanos}.json"));
    for screen in [Screen::Apps, Screen::AppRunning] {
        let mut model = AppModel {
            screen,
            ..AppModel::default()
        };
        model.checkpoint(&path).unwrap();
        assert_eq!(AppModel::restore(&path).unwrap().screen, Screen::Home);
    }
    fs::remove_file(&path).unwrap();
}
