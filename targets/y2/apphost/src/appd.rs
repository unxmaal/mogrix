//! `mogrix-appd`, which starts and ends apps for a player that is not root.
//!
//! `wire` has the messages. One thread waits for everything, without a time
//! limit unless a peer that has connected has yet to ask for something. That
//! thread also starts the apps, as an app is killed when the thread that
//! started it ends.
//!
//! One app runs at a time. It ends with the connection that asked for it, and
//! then every process of its user does. If the launcher itself is killed, the
//! system kills the app but not what the app started; that is ended before the
//! next launcher listens.

use crate::spawn::User;
use std::io::{self, ErrorKind};
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::time::Duration;

/// What `mogrix-appd` has fixed values for.
#[derive(Debug, Clone)]
pub struct Config {
    /// The socket to listen at. Its folder must exist and be root's alone to
    /// write. A lock beside it keeps a second launcher away.
    pub socket: PathBuf,
    /// The group that may connect, besides root.
    pub group: Option<u32>,
    /// The users that are answered.
    pub players: Vec<u32>,
    /// The folder of all apps.
    pub apps: PathBuf,
    /// Whom apps run as, and whose every process is ended with the app. `None`
    /// is for tests without root: apps run as the launcher's own user, and only
    /// their process group is ended.
    pub app_user: Option<User>,
    pub max_processes: Option<u32>,
    /// How long a peer has to ask for something, and the reading of a key to
    /// come to an end.
    pub ask_limit: Duration,
    /// How long killed processes have to be gone.
    pub end_limit: Duration,
}

impl Config {
    /// The values on the player.
    pub fn device() -> Config {
        Config {
            socket: "/run/mogrix/appd.sock".into(),
            group: Some(991),
            // Root while the player still is.
            players: vec![991, 0],
            apps: "/data/apps".into(),
            app_user: Some(User { uid: 990, gid: 990 }),
            max_processes: Some(64),
            ask_limit: Duration::from_secs(2),
            end_limit: Duration::from_secs(2),
        }
    }
}

/// Serves until SIGTERM or SIGINT, then ends the app. Call it before there is
/// any other thread.
pub fn run(_config: Config) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Serves until `stop` can be read, then ends the app.
pub fn serve(_config: Config, _stop: BorrowedFd<'_>) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// What `work` returns, or an error after `limit`.
#[cfg(test)]
fn within<T: Send + 'static>(
    _limit: Duration,
    _work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    Err(ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::path::Path;
    use std::time::Instant;

    #[test]
    fn a_read_that_blocks_is_given_up() {
        let (mut read, write) = io::pipe().unwrap();
        let limit = Duration::from_millis(100);
        let before = Instant::now();
        let result = within(limit, move || read.read(&mut [0]));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(before.elapsed() < Duration::from_secs(5));
        drop(write);
        assert_eq!(within(limit * 50, || 7).unwrap(), 7);
    }

    #[test]
    fn the_player_has_these_values() {
        let config = Config::device();
        assert_eq!(config.socket, Path::new("/run/mogrix/appd.sock"));
        assert_eq!(config.group, Some(991));
        assert_eq!(config.players, [991, 0]);
        assert_eq!(config.apps, Path::new("/data/apps"));
        assert_eq!(config.app_user, Some(User { uid: 990, gid: 990 }));
        assert_eq!(config.max_processes, Some(64));
    }
}
