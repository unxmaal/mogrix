//! What can be seen and opened on a card, which is a folder here.

use mogrix_apphost::card::{opaque_id, Card, Entry, Kind, Page, Trouble, MAX_ENTRIES};
use std::cell::Cell;
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("card-{}-{n}", std::process::id()));
        fs::create_dir_all(path.join("sd")).unwrap();
        Folder(path)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.join("sd").join(path)
    }

    fn card(&self) -> Card {
        card(self.0.join("sd"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn card(root: PathBuf) -> Card {
    let id = "one".to_owned();
    let mount = None;
    Card { id, root, mount }
}

fn page(card: &Card, path: &str, after: &str) -> Result<Page, Trouble> {
    card.list(path, after, &mut |_| true, &|| true)
}

fn names(page: &Page) -> Vec<&str> {
    page.entries.iter().map(|e| e.name.as_str()).collect()
}

fn pipe(path: &Path) {
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the name is NUL-terminated.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

#[test]
fn a_folder_is_listed_by_the_bytes_of_its_names() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("REC/b")).unwrap();
    for name in ["REC/a", "REC/B", "REC/\u{e9}", "REC/.x", "REC/z\n"] {
        fs::write(folder.at(name), "12345").unwrap();
    }
    let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let file = File::options().write(true).open(folder.at("REC/a"));
    file.unwrap().set_modified(time).unwrap();

    let found = page(&folder.card(), "REC", "").unwrap();
    assert_eq!(names(&found), [".x", "B", "a", "b", "z\n", "\u{e9}"]);
    assert_eq!((found.more, found.left_out), (false, 0));
    let a = Entry {
        name: "a".into(),
        kind: Kind::File,
        size: 5,
        modified: 1_700_000_000,
    };
    assert_eq!(found.entries[2], a);
    let b = &found.entries[3];
    assert_eq!((b.kind, b.size), (Kind::Folder, 0));

    // The top of the card, and an empty folder.
    assert_eq!(names(&page(&folder.card(), "", "").unwrap()), ["REC"]);
    assert_eq!(page(&folder.card(), "REC/b", ""), Ok(Page::default()));
    // Before 1970.
    let file = File::options().write(true).open(folder.at("REC/a"));
    let early = UNIX_EPOCH - Duration::from_secs(5);
    file.unwrap().set_modified(early).unwrap();
    let found = page(&folder.card(), "REC", "B").unwrap();
    assert_eq!(found.entries[0].modified, -5);
}

#[test]
fn a_long_list_comes_in_pages() {
    let folder = Folder::new();
    let all: Vec<String> = (0..2 * MAX_ENTRIES + 1)
        .map(|n| format!("{n:05}"))
        .collect();
    for name in &all {
        File::create(folder.at(name)).unwrap();
    }
    let card = folder.card();
    let (mut found, mut after, mut sizes) = (Vec::new(), String::new(), Vec::new());
    loop {
        let page = page(&card, "", &after).unwrap();
        sizes.push(page.entries.len());
        found.extend(page.entries.into_iter().map(|e| e.name));
        after = found.last().unwrap().clone();
        if !page.more {
            break;
        }
    }
    assert_eq!(found, all);
    assert_eq!(sizes, [MAX_ENTRIES, MAX_ENTRIES, 1]);

    // `fits` ends a page too, and what it refused comes next.
    let taken = Cell::new(0);
    let mut fits = |_: &Entry| taken.replace(taken.get() + 1) < 3;
    let few = card.list("", "00001x", &mut fits, &|| true).unwrap();
    assert_eq!(names(&few), ["00002", "00003", "00004"]);
    assert!(few.more);
    // After the last one there is nothing.
    assert_eq!(page(&card, "", "zzz"), Ok(Page::default()));
}

#[test]
fn a_list_that_nobody_wants_is_given_up() {
    let folder = Folder::new();
    for n in 0..20 {
        File::create(folder.at(&n.to_string())).unwrap();
    }
    let asked = Cell::new(0);
    let wanted = || asked.replace(asked.get() + 1) < 5;
    let given_up = folder.card().list("", "", &mut |_| true, &wanted);
    assert_eq!(given_up, Err(Trouble::NoCard));
    assert!(asked.get() < 10, "it read on");
}

#[test]
fn what_cannot_be_listed_is_counted() {
    let folder = Folder::new();
    fs::write(folder.at("good"), "").unwrap();
    fs::write(folder.0.join("sd").join(OsStr::from_bytes(b"bad\xff")), "").unwrap();
    pipe(&folder.at("pipe"));
    symlink("good", folder.at("link")).unwrap();
    symlink("nowhere", folder.at("broken")).unwrap();
    let found = page(&folder.card(), "", "").unwrap();
    assert_eq!(names(&found), ["good"]);
    assert_eq!((found.more, found.left_out), (false, 4));
    // It is of the whole folder, on every page.
    let found = page(&folder.card(), "", "good").unwrap();
    assert_eq!((found.entries.len(), found.left_out), (0, 4));
}

#[test]
fn voice_memos_are_the_owners_alone() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("Voice Memos/old")).unwrap();
    fs::create_dir_all(folder.at("Album/Voice Memos")).unwrap();
    for name in [
        "Voice Memos/1.wav",
        "Voice Memos/old/2.wav",
        "Album/Voice Memos/3.wav",
    ] {
        fs::write(folder.at(name), "voice").unwrap();
    }
    let card = folder.card();
    let top = page(&card, "", "").unwrap();
    assert_eq!((names(&top), top.left_out), (vec!["Album"], 0));
    for path in ["Voice Memos", "Voice Memos/old"] {
        assert_eq!(page(&card, path, ""), Err(Trouble::NotFound), "{path}");
    }
    for path in ["Voice Memos", "Voice Memos/1.wav", "Voice Memos/old/2.wav"] {
        assert_eq!(card.open(path).unwrap_err(), Trouble::NotFound, "{path}");
    }
    // The player records at the top of the card alone.
    assert!(card.open("Album/Voice Memos/3.wav").is_ok());
}

#[test]
fn the_folder_of_the_memos_is_known_by_any_name() {
    // FAT finds a folder by its short name and in any case too. Here a second name for the
    // same thing has to do, and a folder cannot have one.
    let folder = Folder::new();
    fs::write(folder.at("Voice Memos"), "voice").unwrap();
    fs::hard_link(folder.at("Voice Memos"), folder.at("VOICEM~1")).unwrap();
    fs::write(folder.at("other"), "").unwrap();
    let card = folder.card();
    assert_eq!(card.open("VOICEM~1").unwrap_err(), Trouble::NotFound);
    assert_eq!(names(&page(&card, "", "").unwrap()), ["other"]);
}

#[test]
fn a_file_is_open_for_reading_alone() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("1/2/3/4/5/6/7")).unwrap();
    fs::write(folder.at("1/2/3/4/5/6/7/8"), "take").unwrap();
    let mut file = folder.card().open("1/2/3/4/5/6/7/8").unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "take");
    assert!(file.write(b"x").is_err());
    // SAFETY: F_GETFD takes no pointer.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
    assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
    // Each has a place of its own.
    let mut again = folder.card().open("1/2/3/4/5/6/7/8").unwrap();
    assert_eq!(again.stream_position().unwrap(), 0);
}

#[test]
fn a_file_larger_than_4_gib_is_read_beyond_them() {
    let folder = Folder::new();
    let place = (5 << 30) + 7;
    let mut file = File::create(folder.at("long.wav")).unwrap();
    file.seek(SeekFrom::Start(place)).unwrap();
    file.write_all(b"end").unwrap();
    drop(file);
    let listed = page(&folder.card(), "", "").unwrap();
    assert_eq!(listed.entries[0].size, place + 3);
    let mut file = folder.card().open("long.wav").unwrap();
    file.seek(SeekFrom::Start(place)).unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "end");
}

#[test]
fn a_path_that_is_not_plain_is_refused() {
    let folder = Folder::new();
    fs::create_dir_all(folder.at("1/2/3/4/5/6/7/8/9")).unwrap();
    fs::write(folder.at("a"), "").unwrap();
    let card = folder.card();
    for path in [
        "/",
        "/a",
        "a/",
        "1//2",
        ".",
        "..",
        "./a",
        "1/..",
        "1/../a",
        "1/./2",
        "a\0",
        "../sd/a",
        "1/2/3/4/5/6/7/8/9",
    ] {
        assert_eq!(page(&card, path, ""), Err(Trouble::BadRequest), "{path:?}");
        let opened = card.open(path).unwrap_err();
        assert_eq!(opened, Trouble::BadRequest, "{path:?}");
    }
    assert_eq!(card.open("").unwrap_err(), Trouble::NotAFile);
    assert!(page(&card, "1/2/3/4/5/6/7/8", "").is_ok());
}

#[test]
fn only_what_was_asked_for_is_given() {
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    fs::write(folder.at("file"), "").unwrap();
    pipe(&folder.at("pipe"));
    let card = folder.card();
    let long = "x".repeat(300);
    for path in ["none", "none/a", "dir/none", "file/a", "pipe/a", &long] {
        assert_eq!(card.open(path).unwrap_err(), Trouble::NotFound, "{path}");
        assert_eq!(page(&card, path, ""), Err(Trouble::NotFound), "{path}");
    }
    assert_eq!(card.open("dir").unwrap_err(), Trouble::NotAFile);
    assert_eq!(page(&card, "file", ""), Err(Trouble::NotAFolder));
    assert_eq!(page(&card, "pipe", ""), Err(Trouble::NotAFolder));

    // A pipe is not opened even for a moment: this one writes as soon as there
    // is a reader, and would then be gone.
    let path = folder.at("pipe");
    let mut writer = Command::new("sh")
        .args(["-c", "echo ready; exec echo written >\"$0\""])
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0; 6];
    writer
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(card.open("pipe").unwrap_err(), Trouble::NotAFile);
    std::thread::sleep(Duration::from_millis(100));
    let waits = writer.try_wait().unwrap().is_none();
    writer.kill().unwrap();
    writer.wait().unwrap();
    assert!(waits, "the pipe was opened");
}

#[test]
fn a_file_that_may_not_be_read_is_an_error() {
    let folder = Folder::new();
    fs::write(folder.at("closed"), "").unwrap();
    fs::set_permissions(folder.at("closed"), fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        File::open(folder.at("closed")).is_err(),
        "not to be run as root"
    );
    assert_eq!(folder.card().open("closed").unwrap_err(), Trouble::Io);
}

#[test]
fn no_link_is_followed() {
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    fs::write(folder.at("dir/file"), "").unwrap();
    fs::write(folder.0.join("outside"), "secret").unwrap();
    symlink("dir", folder.at("to_dir")).unwrap();
    symlink("dir/file", folder.at("to_file")).unwrap();
    symlink(folder.0.join("outside"), folder.at("out")).unwrap();
    symlink("..", folder.at("up")).unwrap();
    symlink("/proc/self/root", folder.at("magic")).unwrap();
    let card = folder.card();
    for path in ["to_file", "out", "to_dir", "up"] {
        assert_eq!(card.open(path).unwrap_err(), Trouble::NotAFile, "{path}");
        assert_eq!(page(&card, path, ""), Err(Trouble::NotAFolder), "{path}");
    }
    for path in ["to_dir/file", "up/outside", "magic/etc/passwd"] {
        assert_eq!(card.open(path).unwrap_err(), Trouble::NotFound, "{path}");
    }
    assert_eq!(page(&card, "up/sd", ""), Err(Trouble::NotFound));
    // Nor is one in place of the card.
    symlink("sd", folder.0.join("other")).unwrap();
    let linked = self::card(folder.0.join("other"));
    assert_eq!(page(&linked, "", ""), Err(Trouble::NoCard));
}

/// `/dev` has devices, and other file systems mounted in it.
#[test]
fn devices_and_mounts_below_are_not_the_cards() {
    let dev = card("/dev".into());
    let below = fs::metadata("/dev/shm").unwrap().dev();
    assert_ne!(fs::metadata("/dev").unwrap().dev(), below);
    assert_eq!(page(&dev, "shm", ""), Err(Trouble::NotFound));
    assert_eq!(dev.open("shm").unwrap_err(), Trouble::NotFound);
    // In a container each device is a mount of its own.
    let device = |path| fs::metadata(path).unwrap().dev();
    let refused = if device("/dev/null") == device("/dev") {
        Trouble::NotAFile
    } else {
        Trouble::NotFound
    };
    assert_eq!(dev.open("null").unwrap_err(), refused);
    let found = page(&dev, "", "").unwrap();
    assert!(!names(&found).contains(&"shm"));
    assert!(!names(&found).contains(&"null"));
    assert!(found.left_out > 0);
}

/// The same for a part of the card's own file system that is mounted again. The
/// test runs itself in a mount namespace, if the system lets it have one.
#[test]
fn a_mount_of_the_same_file_system_is_not_the_cards() {
    if let Some(root) = std::env::var_os("CARD_WITH_MOUNT") {
        let card = card(root.into());
        assert_eq!(page(&card, "dir", ""), Err(Trouble::NotFound));
        assert_eq!(card.open("dir/secret").unwrap_err(), Trouble::NotFound);
        assert_eq!(card.open("file").unwrap_err(), Trouble::NotFound);
        assert_eq!(names(&page(&card, "", "").unwrap()), ["own"]);
        return;
    }
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    fs::create_dir(folder.0.join("outside")).unwrap();
    for file in ["sd/own", "sd/file", "outside/secret"] {
        fs::write(folder.0.join(file), "").unwrap();
    }
    let script = "cd \"$1\" && mount --bind outside sd/dir && \
        mount --bind outside/secret sd/file && echo mounted && \
        CARD_WITH_MOUNT=\"$1/sd\" exec \"$0\" --exact \
        a_mount_of_the_same_file_system_is_not_the_cards";
    let done = Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "sh", "-c", script])
        .arg(std::env::current_exe().unwrap())
        .arg(&folder.0)
        .output();
    match done {
        Ok(done) if done.stdout.starts_with(b"mounted") => {
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success(), "{said}");
        }
        _ => eprintln!("not tested: no mount namespace to be had here"),
    }
}

#[test]
fn another_mount_is_no_card() {
    let folder = Folder::new();
    fs::write(folder.at("file"), "").unwrap();
    let open = File::open(folder.at("file")).unwrap();
    let about = fs::read_to_string(format!("/proc/self/fdinfo/{}", open.as_raw_fd())).unwrap();
    let mount = about.lines().find_map(|l| l.strip_prefix("mnt_id:"));
    let mount: u64 = mount.unwrap().trim().parse().unwrap();
    let mut card = folder.card();
    card.mount = Some(mount);
    assert!(card.open("file").is_ok());
    assert_eq!(names(&page(&card, "", "").unwrap()), ["file"]);
    card.mount = Some(mount + 100_000);
    assert_eq!(card.open("file").unwrap_err(), Trouble::NoCard);
    assert_eq!(page(&card, "", ""), Err(Trouble::NoCard));
    // And one that is not there at all.
    let gone = self::card(folder.0.join("gone"));
    assert_eq!(gone.open("file").unwrap_err(), Trouble::NoCard);
}

#[test]
fn nothing_stays_open() {
    let folder = Folder::new();
    fs::create_dir(folder.at("dir")).unwrap();
    fs::write(folder.at("dir/file"), "").unwrap();
    let card = folder.card();
    let held = || {
        let open = fs::read_dir("/proc/self/fd").unwrap().flatten();
        open.filter_map(|fd| fs::read_link(fd.path()).ok())
            .filter(|path| path.starts_with(&folder.0))
            .count()
    };
    let file = card.open("dir/file").unwrap();
    page(&card, "dir", "").unwrap();
    card.open("dir").unwrap_err();
    assert_eq!(held(), 1);
    drop(file);
    assert_eq!(held(), 0);
}

#[test]
fn an_id_is_stable_and_shows_nothing() {
    let name = "uuid:0CDF-1366:cid:aa";
    let id = opaque_id(name);
    // Kept by apps: it must never change.
    assert_eq!(id, "2876a4e988634af87ba5d0736f85bb38");
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(id, opaque_id("uuid:0CDF-1366:cid:ab"));
    assert_ne!(opaque_id(""), opaque_id("\0"));
}
