//! Requests with their files, good and bad, over real sockets. Alone in its
//! file, and one at a time, because every test counts the open files.

use mogrix_apphost::surface::Surface;
use mogrix_apphost::sys;
use mogrix_apphost::wire::{
    receive, Answer, Asked, End, Outcome, Reason, Refused, Remove, Request, Start, MAX_BYTES,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static ALONE: Mutex<()> = Mutex::new(());

/// Fails if more files are open at its end than at its start.
struct NoLeak {
    before: usize,
    _alone: MutexGuard<'static, ()>,
}

fn open_files() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

impl NoLeak {
    fn new() -> NoLeak {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let before = open_files();
        NoLeak { before, _alone }
    }
}

impl Drop for NoLeak {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            // The test harness itself opens a file for a moment.
            let end = Instant::now() + Duration::from_secs(2);
            while open_files() > self.before {
                assert!(Instant::now() < end, "files were left open");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Everything a good start may be sent with.
struct Kit {
    surface: Surface,
    app: OwnedFd,
    _host: OwnedFd,
    sound: OwnedFd,
    sound_read: OwnedFd,
    key: File,
    document: File,
    /// The app's end of the socket for the card, and the host's.
    card: (OwnedFd, OwnedFd),
    /// The same for what is near.
    near: (OwnedFd, OwnedFd),
    folder: PathBuf,
}

impl Kit {
    fn new() -> Kit {
        let folder = std::env::temp_dir().join(format!("wire-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("key"), "secret").unwrap();
        fs::write(folder.join("book"), "text").unwrap();
        let (host, app) = sys::socket_pair().unwrap();
        let (sound_read, sound) = io::pipe().unwrap();
        Kit {
            surface: Surface::new().unwrap(),
            app,
            _host: host,
            sound: sound.into(),
            sound_read: sound_read.into(),
            key: File::open(folder.join("key")).unwrap(),
            document: File::open(folder.join("book")).unwrap(),
            card: sys::socket_pair().unwrap(),
            near: sys::socket_pair().unwrap(),
            folder,
        }
    }

    /// All but the document and the socket for the card.
    fn all(&self) -> [BorrowedFd<'_>; 4] {
        [
            self.app.as_fd(),
            self.surface.fd(),
            self.sound.as_fd(),
            self.key.as_fd(),
        ]
    }
}

impl Drop for Kit {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn start(sound: bool, key: bool) -> Start {
    let id = "clock".to_owned();
    let document = None;
    let (reads, near) = (false, false);
    Start {
        id,
        sound,
        reads,
        near,
        key,
        document,
    }
}

/// With a document too.
fn with_document(sound: bool, key: bool) -> Start {
    let document = Some("A Book.epub".to_owned());
    Start {
        document,
        ..start(sound, key)
    }
}

/// With a document, and sockets for the card and what is near.
fn with_all(sound: bool, key: bool) -> Start {
    Start {
        reads: true,
        near: true,
        ..with_document(sound, key)
    }
}

fn remove() -> Remove {
    let id = "clock".to_owned();
    Remove { id, state: true }
}

/// What the launcher makes of these files, sent with a request for all four.
fn with_files(files: &[BorrowedFd<'_>]) -> Result<(), Refused> {
    ask(&start(true, true), files)
}

fn ask(start: &Start, files: &[BorrowedFd<'_>]) -> Result<(), Refused> {
    let (player, launcher) = sys::socket_pair().unwrap();
    Request::start(start.clone())
        .send(player.as_fd(), files)
        .unwrap();
    match receive(launcher.as_fd())?.expect("a request") {
        Asked::Start(got, _) => assert_eq!(&got, start),
        other => panic!("{other:?}"),
    }
    Ok(())
}

fn raw(message: &[u8], files: &[BorrowedFd<'_>]) -> Refused {
    let (player, launcher) = sys::socket_pair().unwrap();
    sys::send_with_files(player.as_fd(), message, files).unwrap();
    receive(launcher.as_fd()).expect_err("it was taken")
}

fn refused(result: Result<(), Refused>, reason: Reason, word: &str) {
    let refused = result.expect_err("it was taken");
    assert_eq!(refused.reason, reason, "{refused:?}");
    assert!(refused.why.contains(word), "{word}: {refused:?}");
}

#[test]
fn files_come_through_in_order_and_close_on_exec() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let (player, launcher) = sys::socket_pair().unwrap();
    let asked = with_all(true, true);
    let [socket, frame, sound, key] = kit.all();
    let (document, card) = (kit.document.as_fd(), kit.card.0.as_fd());
    let near = kit.near.0.as_fd();
    let files = [socket, frame, sound, key, document, card, near];
    Request::start(asked.clone())
        .send(player.as_fd(), &files)
        .unwrap();
    let Asked::Start(got, handed) = receive(launcher.as_fd()).unwrap().unwrap() else {
        panic!("not a start");
    };
    assert_eq!(got, asked);
    let sound = handed.sound.unwrap();
    let key = handed.key.unwrap();
    let document = handed.document.unwrap();
    let card = handed.files.unwrap();
    let near = handed.near.unwrap();
    let got = [
        handed.socket.as_fd(),
        handed.frame.as_fd(),
        sound.as_fd(),
        key.as_fd(),
        document.as_fd(),
        card.as_fd(),
        near.as_fd(),
    ];
    for (sent, got) in files.iter().zip(got) {
        let name = |fd: BorrowedFd<'_>| {
            fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())).unwrap()
        };
        assert_eq!(name(*sent), name(got));
        // SAFETY: F_GETFD takes no pointer.
        let flags = unsafe { libc::fcntl(got.as_raw_fd(), libc::F_GETFD) };
        assert_eq!(flags, libc::FD_CLOEXEC);
    }
}

#[test]
fn all_but_socket_and_frame_are_optional() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, key] = kit.all();
    assert_eq!(ask(&start(false, false), &[socket, frame]), Ok(()));
    assert_eq!(ask(&start(true, false), &[socket, frame, sound]), Ok(()));
    assert_eq!(ask(&start(false, true), &[socket, frame, key]), Ok(()));
    let (document, card) = (kit.document.as_fd(), kit.card.0.as_fd());
    let near = kit.near.0.as_fd();
    let mut card_alone = start(false, false);
    card_alone.reads = true;
    let mut near_alone = start(false, false);
    near_alone.near = true;
    for (asked, files) in [
        (with_document(false, false), &[socket, frame, document][..]),
        (
            with_document(true, false),
            &[socket, frame, sound, document],
        ),
        (with_document(false, true), &[socket, frame, key, document]),
        (
            with_all(false, false),
            &[socket, frame, document, card, near],
        ),
        (card_alone, &[socket, frame, card]),
        (near_alone, &[socket, frame, near]),
    ] {
        assert_eq!(ask(&asked, files), Ok(()));
    }
}

#[test]
fn the_messages_are_as_written_down() {
    let _files = NoLeak::new();
    let (player, launcher) = sys::socket_pair().unwrap();
    let mut bytes = [0; MAX_BYTES];
    for (request, text) in [
        (
            Request::start(start(true, false)),
            r#"{"version":1,"ask":{"start":{"id":"clock","sound":true,"key":false}}}"#,
        ),
        (
            Request::start(with_document(false, true)),
            r#"{"version":1,"ask":{"start":{"id":"clock","sound":false,"key":true,"document":"A Book.epub"}}}"#,
        ),
        (
            Request::start(with_all(false, true)),
            r#"{"version":1,"ask":{"start":{"id":"clock","sound":false,"key":true,"document":"A Book.epub","reads":true,"near":true}}}"#,
        ),
        (Request::install(), r#"{"version":1,"ask":"install"}"#),
        (
            Request::last_outcome(),
            r#"{"version":1,"ask":"last_outcome"}"#,
        ),
        (
            Request::remove(remove()),
            r#"{"version":1,"ask":{"remove":{"id":"clock","state":true}}}"#,
        ),
    ] {
        request.send(player.as_fd(), &[]).unwrap();
        let length = sys::receive_now(launcher.as_fd(), &mut bytes).unwrap();
        let got = &bytes[..length.unwrap()];
        assert_eq!(std::str::from_utf8(got).unwrap(), text);
    }
    let why = "an app is running";
    for (answer, text) in [
        (Answer::Preparing, r#""preparing""#),
        (
            Answer::Started { key_error: None },
            r#"{"started":{"key_error":null}}"#,
        ),
        (Answer::Ended(End::Exit(0)), r#"{"ended":{"exit":0}}"#),
        (Answer::Ended(End::Signal(9)), r#"{"ended":{"signal":9}}"#),
        (
            Answer::Refused(Refused::new(Reason::Busy, why)),
            r#"{"refused":{"reason":"busy","why":"an app is running"}}"#,
        ),
        (
            Answer::Refused(Refused::new(Reason::NoSpace { needed: 9, free: 1 }, why)),
            r#"{"refused":{"reason":{"no_space":{"needed":9,"free":1}},"why":"an app is running"}}"#,
        ),
        (
            Answer::Installed {
                name: "Clock".to_owned(),
                left_over: None,
            },
            r#"{"installed":{"name":"Clock","left_over":null}}"#,
        ),
        (Answer::Removed, r#""removed""#),
        (Answer::LastOutcome(None), r#"{"last_outcome":null}"#),
        (
            Answer::LastOutcome(Some(Outcome {
                removed: Some("clock".to_owned()),
                answer: Box::new(Answer::Removed),
            })),
            r#"{"last_outcome":{"removed":"clock","answer":"removed"}}"#,
        ),
    ] {
        answer.send(launcher.as_fd()).unwrap();
        let length = sys::receive_now(player.as_fd(), &mut bytes).unwrap();
        let got = &bytes[..length.unwrap()];
        assert_eq!(std::str::from_utf8(got).unwrap(), text);
        assert_eq!(Answer::decode(got).unwrap(), answer);
    }
}

#[test]
fn bad_messages_are_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let files = &kit.all()[..2];
    let good = r#"{"version":1,"ask":{"start":{"id":"clock","sound":false,"key":false}}}"#;
    let (player, launcher) = sys::socket_pair().unwrap();
    sys::send_with_files(player.as_fd(), good.as_bytes(), files).unwrap();
    assert!(receive(launcher.as_fd()).unwrap().is_some());
    let null = good.replace("}}}", r#","document":null}}}"#);
    sys::send_with_files(player.as_fd(), null.as_bytes(), files).unwrap();
    assert!(receive(launcher.as_fd()).unwrap().is_some());

    let bad = |from: &str, to: &str| {
        let text = good.replacen(from, to, 1);
        assert_ne!(text, good);
        raw(text.as_bytes(), files).reason
    };
    assert_eq!(bad("1", "2"), Reason::Version);
    // Said of a newer request even if nothing else of it is known.
    assert_eq!(
        raw(br#"{"version":2,"new":[]}"#, files).reason,
        Reason::Version
    );
    for (from, to) in [
        ("\"version\":1,", ""),
        ("{", "{\"more\":1,"),
        ("\"id\"", "\"program\":\"/bin/sh\",\"id\""),
        ("\"id\"", "\"id\":\"a\",\"id\""),
        ("\"start\"", "\"stop\""),
        ("\"clock\"", "7"),
        ("}}}", ",\"document\":7}}}"),
        ("}}}", ",\"reads\":\"sd\"}}}"),
        ("}}}", ",\"reads\":true,\"reads\":true}}}"),
        ("}}}", ",\"near\":[\"wifi\"]}}}"),
        ("}}}", ",\"near\":true,\"near\":true}}}"),
        ("}}}", ",\"document\":\"a\",\"document\":\"a\"}}}"),
        ("}}}", "}}"),
        ("}}}", "}}}{}"),
        ("clock", "\u{0}"),
    ] {
        assert_eq!(bad(from, to), Reason::BadRequest, "{from} {to}");
    }
    assert_eq!(raw(b"", files).reason, Reason::BadRequest);
    assert_eq!(raw(&[0xff; 9], files).reason, Reason::BadRequest);
}

#[test]
fn a_message_that_was_cut_off_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let files = &kit.all()[..2];
    let mut text =
        br#"{"version":1,"ask":{"start":{"id":"clock","sound":false,"key":false}}}"#.to_vec();
    text.resize(MAX_BYTES, b' ');
    let (player, launcher) = sys::socket_pair().unwrap();
    sys::send_with_files(player.as_fd(), &text, files).unwrap();
    assert!(receive(launcher.as_fd()).unwrap().is_some(), "4 KiB fit");
    // What is cut off is a space, so that only the length tells.
    text.push(b' ');
    let refused = raw(&text, files);
    assert_eq!(refused.reason, Reason::BadRequest);
    assert!(refused.why.contains("cut off"), "{refused:?}");
}

#[test]
fn too_many_or_too_few_files_are_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, key] = kit.all();
    let document = kit.document.as_fd();
    let card = kit.card.0.as_fd();
    let near = kit.near.0.as_fd();
    let many = [socket, frame, sound, key, document, card, near, near];
    let all = with_all(true, true);
    assert_eq!(ask(&all, &many[..7]), Ok(()));
    refused(ask(&all, &many), Reason::BadFiles, "more than 7");
    refused(with_files(&[socket; 200]), Reason::BadFiles, "more than 7");
    refused(ask(&all, &many[..6]), Reason::BadFiles, "6 files");
    let most = with_document(true, true);
    assert_eq!(ask(&most, &many[..5]), Ok(()));
    refused(ask(&most, &many[..6]), Reason::BadFiles, "6 files");
    refused(ask(&most, &many[..4]), Reason::BadFiles, "4 files");
    refused(with_files(&many[..5]), Reason::BadFiles, "5 files");
    refused(with_files(&many[..3]), Reason::BadFiles, "3");
    refused(with_files(&[]), Reason::BadFiles, "0");
    let two = start(false, false);
    refused(ask(&two, &[socket, frame, key]), Reason::BadFiles, "3");
}

#[test]
fn a_wrong_socket_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [_, frame, sound, key] = kit.all();
    let (stream, _other) = UnixStream::pair().unwrap();
    let (datagram, _other2) = UnixDatagram::pair().unwrap();
    let listener = UnixListener::bind(kit.folder.join("listener")).unwrap();
    let internet = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: socket takes integers, and gives a new descriptor.
    let alone = unsafe {
        OwnedFd::from_raw_fd(libc::socket(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
        ))
    };
    for wrong in [
        stream.as_fd(),
        datagram.as_fd(),
        listener.as_fd(),
        internet.as_fd(),
        alone.as_fd(),
        key,
        frame,
        sound,
    ] {
        refused(
            with_files(&[wrong, frame, sound, key]),
            Reason::BadFiles,
            "socket",
        );
    }
}

/// Else the app would hold the connection whose end is to end it.
#[test]
fn the_players_own_connection_is_no_socket_for_an_app() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [_, frame, sound, key] = kit.all();
    let listener = sys::listen(&kit.folder.join("appd.sock"), 0o600, None).unwrap();
    let player = sys::connect(&kit.folder.join("appd.sock")).unwrap();
    refused(
        with_files(&[player.as_fd(), frame, sound, key]),
        Reason::BadFiles,
        "socket",
    );
    drop(listener);
}

/// A memfd of `len` bytes with these seals.
fn memfd(len: usize, seals: libc::c_int) -> File {
    // SAFETY: the name ends in NUL, and the descriptor is new.
    let file = unsafe {
        File::from_raw_fd(libc::memfd_create(
            c"test".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        ))
    };
    file.set_len(len as u64).unwrap();
    // SAFETY: F_ADD_SEALS takes an integer.
    let done = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    assert_eq!(done, 0);
    file
}

#[test]
fn wrong_frame_memory_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, _, sound, key] = kit.all();
    let size = 480 * 360 * 4 * 2;
    let (shrink, grow, seal) = (libc::F_SEAL_SHRINK, libc::F_SEAL_GROW, libc::F_SEAL_SEAL);
    let good = memfd(size, shrink | grow | seal);
    assert_eq!(with_files(&[socket, good.as_fd(), sound, key]), Ok(()));
    let plain = File::create(kit.folder.join("plain")).unwrap();
    plain.set_len(size as u64).unwrap();
    let read_only = File::open(format!("/proc/self/fd/{}", good.as_raw_fd())).unwrap();
    for wrong in [
        memfd(size, 0),
        memfd(size, grow | seal),
        memfd(size, shrink | seal),
        memfd(size, shrink | grow),
        memfd(size, shrink | grow | seal | libc::F_SEAL_WRITE),
        memfd(size - 1, shrink | grow | seal),
        memfd(size + 1, shrink | grow | seal),
        plain,
        read_only,
    ] {
        refused(
            with_files(&[socket, wrong.as_fd(), sound, key]),
            Reason::BadFiles,
            "frame",
        );
    }
    refused(
        with_files(&[socket, sound, sound, key]),
        Reason::BadFiles,
        "frame",
    );
}

#[test]
fn a_wrong_sound_file_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, _, key] = kit.all();
    let file = File::create(kit.folder.join("sound")).unwrap();
    let null = OpenOptions::new().write(true).open("/dev/null").unwrap();
    let both = OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/proc/self/fd/{}", kit.sound.as_raw_fd()))
        .unwrap();
    for wrong in [
        kit.sound_read.as_fd(),
        file.as_fd(),
        null.as_fd(),
        both.as_fd(),
        socket,
    ] {
        refused(
            with_files(&[socket, frame, wrong, key]),
            Reason::BadFiles,
            "sound",
        );
    }
}

#[test]
fn a_wrong_key_file_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, _] = kit.all();
    let folder = File::open(&kit.folder).unwrap();
    let null = File::open("/dev/null").unwrap();
    let write_only = File::create(kit.folder.join("other")).unwrap();
    let path_only = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(kit.folder.join("key"))
            .unwrap()
    };
    for wrong in [
        folder.as_fd(),
        null.as_fd(),
        write_only.as_fd(),
        path_only.as_fd(),
        kit.sound_read.as_fd(),
        socket,
    ] {
        refused(
            with_files(&[socket, frame, sound, wrong]),
            Reason::BadFiles,
            "key",
        );
    }
}

#[test]
fn a_wrong_document_is_refused() {
    use std::os::unix::fs::OpenOptionsExt;
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, key] = kit.all();
    let book = kit.folder.join("book");
    let folder = File::open(&kit.folder).unwrap();
    let null = File::open("/dev/null").unwrap();
    let write_only = OpenOptions::new().write(true).open(&book).unwrap();
    // A key may be one of these.
    let both = File::options().read(true).write(true).open(&book).unwrap();
    let path_only = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(&book)
        .unwrap();
    for wrong in [
        folder.as_fd(),
        null.as_fd(),
        write_only.as_fd(),
        both.as_fd(),
        path_only.as_fd(),
        kit.sound_read.as_fd(),
        socket,
    ] {
        refused(
            ask(
                &with_document(true, true),
                &[socket, frame, sound, key, wrong],
            ),
            Reason::BadFiles,
            "the document",
        );
    }
}

#[test]
fn a_wrong_socket_for_the_card_or_what_is_near_is_refused() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, key] = kit.all();
    let document = kit.document.as_fd();
    let (stream, _other) = std::os::unix::net::UnixStream::pair().unwrap();
    for wrong in [document, sound, frame, stream.as_fd()] {
        let (card, near) = (kit.card.0.as_fd(), kit.near.0.as_fd());
        for (card, near, what) in [(wrong, near, "the card"), (card, wrong, "what is near")] {
            let files = [socket, frame, sound, key, document, card, near];
            let asked = ask(&with_all(true, true), &files);
            refused(asked, Reason::BadFiles, &format!("socket for {what}"));
        }
    }
}

#[test]
fn a_package_is_one_file_and_a_removal_has_none() {
    let _files = NoLeak::new();
    let kit = Kit::new();
    let [socket, frame, sound, key] = kit.all();
    let (player, launcher) = sys::socket_pair().unwrap();
    let asked = |request: Request, files: &[BorrowedFd<'_>]| {
        request.send(player.as_fd(), files).unwrap();
        receive(launcher.as_fd()).map(|asked| match asked.unwrap() {
            Asked::Install(_) => "install".to_owned(),
            Asked::Remove(got) => format!("remove {got:?}"),
            Asked::Start(..) => "start".to_owned(),
            Asked::LastOutcome => "last outcome".to_owned(),
        })
    };
    assert_eq!(asked(Request::install(), &[key]).unwrap(), "install");
    let removal = asked(Request::remove(remove()), &[]).unwrap();
    assert_eq!(removal, format!("remove {:?}", remove()));
    let outcome = asked(Request::last_outcome(), &[]).unwrap();
    assert_eq!(outcome, "last outcome");
    let refused = asked(Request::last_outcome(), &[key]).unwrap_err();
    assert_eq!(refused.reason, Reason::BadFiles);
    let write_only = File::create(kit.folder.join("other")).unwrap();
    let folder = File::open(&kit.folder).unwrap();
    for wrong in [
        &[][..],
        &[key, key],
        &[socket],
        &[sound],
        &[write_only.as_fd()],
        &[folder.as_fd()],
    ] {
        let refused = asked(Request::install(), wrong).unwrap_err();
        assert_eq!(refused.reason, Reason::BadFiles, "{refused:?}");
    }
    let refused = asked(Request::remove(remove()), &[frame]).unwrap_err();
    assert_eq!(refused.reason, Reason::BadFiles);
    let more = br#"{"version":1,"ask":{"install":{"key":"/tmp/key"}}}"#;
    assert_eq!(raw(more, &[key]).reason, Reason::BadRequest);
    let more = br#"{"version":1,"ask":{"remove":{"id":"clock","state":true,"root":"/"}}}"#;
    assert_eq!(raw(more, &[]).reason, Reason::BadRequest);
}

#[test]
fn a_peer_that_closed_is_not_a_request() {
    let _files = NoLeak::new();
    let (player, launcher) = sys::socket_pair().unwrap();
    drop(player);
    assert!(receive(launcher.as_fd()).unwrap().is_none());
}

#[test]
fn an_answer_never_waits_for_its_reader() {
    let _files = NoLeak::new();
    let (_player, launcher) = sys::socket_pair().unwrap();
    let answer = Answer::Started { key_error: None };
    let error = (0..100_000)
        .find_map(|_| answer.send(launcher.as_fd()).err())
        .expect("the socket never filled");
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn the_text_of_a_refusal_is_bounded() {
    let long = Refused::new(Reason::Failed, "\u{1}".repeat(100_000));
    assert_eq!(long.why.chars().count(), 200);
    let mut out = Vec::new();
    write!(out, "{}", serde_json::to_string(&long).unwrap()).unwrap();
    assert!(out.len() < MAX_BYTES);
}
