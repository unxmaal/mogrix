//! A worker that has ended: it owes no heartbeat, until one of its name starts again.
use super::*;

fn observer(name: &str) -> (Observer, PathBuf) {
    let p = std::env::temp_dir().join(format!(
        "reborn-{}-{}-{name}",
        std::process::id(),
        wall_ms()
    ));
    fs::create_dir_all(&p).unwrap();
    (Observer::new(&p).unwrap(), p)
}

#[test]
fn a_worker_that_ended_owes_no_heartbeat() {
    let (o, p) = observer("ended");
    o.heartbeat("playback", 0);
    o.heartbeat("database", 10);
    assert!(o.owes("playback") && o.failed());
    o.worker_ended("playback");
    assert!(!o.owes("playback"), "its last heartbeat stayed");
    assert!(!o.failed());
    assert_eq!(o.health()["overall"], "ok");
    assert!(o.owes("database"), "another worker's was taken too");
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn a_worker_that_is_started_again_is_watched_again() {
    let (o, p) = observer("again");
    o.heartbeat("playback", 0);
    o.worker_ended("playback");
    assert!(!o.failed(), "its last heartbeat stayed");
    o.heartbeat("playback", 0);
    assert!(o.owes("playback") && o.failed());
    assert_eq!(
        o.health()["subsystems"]["worker_playback"]["state"],
        "failed"
    );
    fs::remove_dir_all(p).unwrap();
}
