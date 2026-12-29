//! Moving the installed apps to a folder of their own, once.

use mogrix_apphost::adopt::adopt;
use mogrix_apphost::fsys::{app_user, app_users};
use mogrix_apphost::spawn::User;
use mogrix_apphost::users::AppUsers;
use std::fs;
use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Player(PathBuf);

impl Player {
    fn new() -> Player {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("adopt-{}-{n}", std::process::id()));
        fs::create_dir_all(root.join("data/apps")).unwrap();
        Player(root)
    }

    fn old(&self) -> PathBuf {
        self.0.join("data/apps")
    }

    fn new_root(&self) -> PathBuf {
        self.0.join("data/mogrix/apps")
    }

    fn put(&self, name: &str, text: &str) {
        let path = self.0.join("data").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// An app as the installer leaves it, with something saved.
    fn app(&self, root: &str, id: &str, saved: &str) {
        self.put(&format!("{root}/{id}/1.0-abcdef01/app.json"), id);
        symlink(
            "1.0-abcdef01",
            self.0.join(format!("data/{root}/{id}/current")),
        )
        .unwrap();
        self.put(&format!("{root}/state/{id}/saved"), saved);
        let state = self.0.join(format!("data/{root}/state/{id}"));
        fs::set_permissions(state, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn adopt(&self) -> io::Result<()> {
        adopt(&self.old(), &self.new_root(), app_users(), &mut || Ok(()))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(path: PathBuf) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// What an app's `current` leads to, and what it has saved.
fn has(root: &Path, id: &str) -> (Option<String>, Option<String>) {
    (
        read(root.join(id).join("current/app.json")),
        read(root.join("state").join(id).join("saved")),
    )
}

fn some(id: &str, saved: &str) -> (Option<String>, Option<String>) {
    (Some(id.to_owned()), Some(saved.to_owned()))
}

#[test]
fn apps_and_what_they_saved_are_moved() {
    let player = Player::new();
    player.app("apps", "clock", "noon");
    player.app("apps", "news", "read");
    // Removed, but what it saved was kept.
    player.put("apps/state/gone/saved", "for later");
    for name in [".lock", ".tmp-clock/half", ".package", ".outcome"] {
        player.put(&format!("apps/{name}"), "x");
    }
    let before = fs::metadata(player.old().join("state/clock")).unwrap();
    player.adopt().unwrap();
    let new = player.new_root();
    assert_eq!(has(&new, "clock"), some("clock", "noon"));
    assert_eq!(has(&new, "news"), some("news", "read"));
    assert_eq!(has(&new, "gone"), (None, Some("for later".into())));
    let state = fs::metadata(new.join("state/clock")).unwrap();
    assert_eq!(state.ino(), before.ino(), "it was copied");
    assert_eq!(state.mode() & 0o7777, 0o700);
    for folder in ["data/mogrix", "data/mogrix/apps", "data/mogrix/apps/state"] {
        let mode = fs::metadata(player.0.join(folder)).unwrap().mode();
        assert_eq!(mode & 0o7777, 0o755, "{folder}");
    }
    assert!(!player.old().exists(), "nothing of ours is left");
    player.adopt().unwrap();
    assert_eq!(has(&new, "clock"), some("clock", "noon"));
}

#[test]
fn nothing_is_made_where_nothing_was() {
    let player = Player::new();
    player.adopt().unwrap();
    assert!(!player.new_root().exists());
    fs::remove_dir_all(player.old()).unwrap();
    player.adopt().unwrap();
    assert!(!player.0.join("data/mogrix").exists());
}

#[test]
fn what_is_not_ours_stays() {
    let player = Player::new();
    player.app("apps", "clock", "noon");
    // Apps of the player's own system, which keeps them in the same folder.
    player.put("apps/snake/app/run", "theirs");
    player.put("apps/snake/data/score", "theirs");
    player.put("apps/state/app/run", "theirs");
    player.put("apps/Not an id/current", "theirs");
    player.put("apps/a-file", "theirs");
    player.put("elsewhere/current", "theirs");
    symlink("../elsewhere", player.old().join("link")).unwrap();
    // One that leads out of its folder was not made by the installer.
    player.put("apps/odd/x", "theirs");
    symlink("../clock", player.old().join("odd/current")).unwrap();
    symlink("../../elsewhere", player.old().join("state/link")).unwrap();
    let theirs = AppUsers::only(User {
        uid: app_user().uid + 1,
        ..app_user()
    });
    adopt(&player.old(), &player.new_root(), theirs, &mut || Ok(())).unwrap();
    assert_eq!(has(&player.old(), "clock").1.as_deref(), Some("noon"));

    let names = |folder: PathBuf| {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let old = names(player.old());
    assert_eq!(
        old,
        [
            "Not an id",
            "a-file",
            "clock",
            "link",
            "odd",
            "snake",
            "state"
        ]
    );
    assert!(
        !player.new_root().join("clock").exists(),
        "without its saves"
    );
    assert_eq!(
        read(player.old().join("snake/data/score")).unwrap(),
        "theirs"
    );
}

#[test]
fn the_app_in_the_new_folder_wins() {
    let player = Player::new();
    player.app("apps", "clock", "old");
    player.app("mogrix/apps", "clock", "new");
    player.app("apps", "news", "read");
    player.put("mogrix/apps/state/news/saved", "newer");
    player.adopt().unwrap();
    assert_eq!(has(&player.new_root(), "clock"), some("clock", "new"));
    assert_eq!(has(&player.old(), "clock"), some("clock", "old"));
    assert_eq!(has(&player.new_root(), "news"), some("news", "newer"));
}

#[test]
fn it_goes_on_after_a_stop_anywhere() {
    for stop in 0.. {
        let player = Player::new();
        for id in ["clock", "news", "puzzles"] {
            player.app("apps", id, "saved");
        }
        player.put("apps/snake/app/run", "theirs");
        let mut left = stop;
        let done = adopt(&player.old(), &player.new_root(), app_users(), &mut || {
            if left == 0 {
                return Err(io::Error::other("power cut"));
            }
            left -= 1;
            Ok(())
        });
        for id in ["clock", "news", "puzzles"] {
            let (app, saved) = has(&player.new_root(), id);
            assert!(
                app.is_none() || saved.is_some(),
                "{id} lost its saves at {stop}"
            );
            let places = [player.old(), player.new_root()];
            let apps = places.iter().filter(|root| has(root, id).0.is_some());
            assert_eq!(apps.count(), 1, "{id} at {stop}");
            let saves = places.iter().filter(|root| has(root, id).1.is_some());
            assert_eq!(saves.count(), 1, "{id} at {stop}");
        }
        if done.is_ok() {
            assert!(stop >= 6, "only {stop} steps");
            return;
        }
        player.adopt().unwrap();
        for id in ["clock", "news", "puzzles"] {
            assert_eq!(has(&player.new_root(), id), some(id, "saved"), "at {stop}");
        }
        assert_eq!(read(player.old().join("snake/app/run")).unwrap(), "theirs");
    }
}

#[test]
fn an_app_whose_saves_cannot_be_moved_stays_with_them() {
    let player = Player::new();
    player.app("apps", "clock", "noon");
    player.put("mogrix/apps/state", "not a folder");
    assert!(player.adopt().is_err());
    assert_eq!(has(&player.old(), "clock"), some("clock", "noon"));
    fs::remove_file(player.new_root().join("state")).unwrap();
    player.adopt().unwrap();
    assert_eq!(has(&player.new_root(), "clock"), some("clock", "noon"));
}

#[test]
fn it_does_not_wait_for_an_installer() {
    let player = Player::new();
    player.app("apps", "clock", "noon");
    let lock = mogrix_apphost::fsys::Lock::take(&player.old().join(".lock"));
    let lock = lock.unwrap().unwrap();
    assert!(player.adopt().is_err());
    assert_eq!(has(&player.old(), "clock"), some("clock", "noon"));
    drop(lock);
    player.adopt().unwrap();
    assert_eq!(has(&player.new_root(), "clock"), some("clock", "noon"));
}
