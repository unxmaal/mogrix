//! Sleep, the dark loop and Reborn's own end while an app runs. Build
//! `mogrix-testapp` first: `cargo build -p mogrix-apphost --bins`.
//!
//! The times are real. Each limit is checked against one that is far enough
//! away to be told from it on a busy machine.
use super::tests::{starting, testapp, Folder, Player};
use super::{AppManager, Change};
use mogrix_apphost::spawn::{spawn, SpawnSpec};
use reborn_core::{NormalizedInput, PhysicalControl, Screen};
use reborn_observability::Observer;
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

/// The longest that anything that is not timed may take.
const LIMIT: Duration = Duration::from_secs(10);
const MS: Duration = Duration::from_millis(1);
/// Far less than either limit of `shut_down`: nothing was waited for.
const AT_ONCE: Duration = Duration::from_millis(300);

/// Clock is this shell script, whose process id is in `pid`, and has started.
/// `$APP` is the test app.
fn script(body: &str) -> Player {
    let mut player = Player::new();
    let app = testapp();
    let body = format!("echo $$ >\"$HOME/pid\"\nAPP='{}'\n{body}", app.display());
    player.install_script("clock", "Clock", &body);
    assert_eq!(player.launch("clock"), Change::Started("Clock".into()));
    player
}

/// The same, once it has drawn.
fn playing(body: &str) -> Player {
    let mut player = script(body);
    player.first_frame();
    player
}

/// Saves for 1.2 seconds after CLOSE: too long for a stop, not for a power-off.
const SLOW: &str = "\"$APP\" good; sleep 1.2; echo yes >\"$HOME/saved\"";

/// Has a child and never reads what it is sent.
const HUNG: &str = "sleep 600 & echo $! >\"$HOME/child\"; exec \"$APP\" freeze";

/// The process id in this file, once it is there.
fn pid(player: &Player, name: &str) -> String {
    let end = Instant::now() + LIMIT;
    loop {
        let text = player.state(name);
        if text.ends_with('\n') {
            return text.trim().to_owned();
        }
        assert!(Instant::now() < end, "timed out waiting for {name}");
        sleep(MS);
    }
}

/// Whether this shell command succeeds.
fn shell(command: &str) -> bool {
    let folder = Folder::new();
    let spec = SpawnSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), command.into()],
        app_dir: folder.0.clone(),
        state_dir: folder.0.clone(),
        log: folder.0.join("log"),
        user: None,
        max_processes: None,
        sound: false,
        reads: false,
        near: false,
        network: false,
        document: None,
    };
    let mut child = {
        let _starting = starting();
        spawn(spec).unwrap()
    };
    child.wait().unwrap().success()
}

/// The process has ended, or does within the limit. One that only waits for
/// its new parent to collect it has ended.
fn assert_gone(pid: &str) {
    let alive = format!("kill -0 {pid} && ! grep -q '^State:.Z' /proc/{pid}/status");
    let end = Instant::now() + LIMIT;
    while shell(&alive) {
        assert!(Instant::now() < end, "{pid} is still there");
        sleep(5 * MS);
    }
}

fn wait_for_line(player: &Player, line: &str) {
    let end = Instant::now() + LIMIT;
    while !player.state("messages").lines().any(|l| l == line) {
        assert!(Instant::now() < end, "{line} was not sent");
        sleep(MS);
    }
}

/// What the app has been told, but for the business of its pictures.
fn told(player: &Player) -> Vec<String> {
    let messages = player.state("messages");
    let lines = messages.lines().map(str::to_owned);
    lines.filter(|l| !l.starts_with("RELEASE")).collect()
}

/// Select goes down, as the main loop hears it.
fn press_select(player: &mut Player) {
    let (ui, m, now) = (&player.ui, &player.model, player.start);
    let press = NormalizedInput::Press(PhysicalControl::Select);
    let ours = player
        .apps
        .button(ui, m, press, now, &mut Instant::now(), &mut || {});
    assert_eq!(ours, Some(Vec::new()));
}

/// Reborn ends, and has this much to do besides. Returns how long it all took.
fn end_reborn(apps: &mut AppManager, powering_off: bool, work: Duration) -> Duration {
    let logs = Folder::new();
    let log = Observer::new(&logs.0).unwrap();
    let had_app = apps.app_open();
    let start = Instant::now();
    let closing = apps.shut_down(powering_off, start);
    let asked = start.elapsed();
    assert!(asked < AT_ONCE, "held up the saving for {asked:?}");
    sleep(work);
    closing.wait(&log);
    let took = start.elapsed();
    assert!(!apps.app_open());
    // Its end is logged. The log's own thread must not outlive the folder.
    let file = logs.0.join("reborn-current.jsonl");
    let end = Instant::now() + LIMIT;
    while had_app && std::fs::read(&file).unwrap_or_default().is_empty() {
        assert!(Instant::now() < end, "nothing was logged");
        sleep(MS);
    }
    took
}

#[test]
fn dark_loop_is_not_used_while_an_app_runs() {
    let mut player = Player::new();
    assert!(!player.apps.app_open());
    player.install("clock", "Clock", "good");
    player.launch("clock");
    assert!(player.apps.app_open(), "from the start");
    player.first_frame();
    player.tick(true, Duration::ZERO);
    assert!(player.apps.app_open(), "with the screen off");

    // Its end is news too, and so is the time limit of one that hangs.
    player.apps.close(player.start);
    assert!(player.apps.app_open(), "while it closes");
    player.end(Duration::ZERO);
    assert!(!player.apps.app_open());
}

#[test]
fn screen_off_tells_the_app() {
    let mut player = playing("exec \"$APP\" good");
    let logs = Folder::new();
    let log = Observer::new(&logs.0).unwrap();
    let pass = |player: &mut Player, screen_off| {
        let (ui, m) = (&mut player.ui, &mut player.model);
        m.screen_off = screen_off;
        player.apps.pass(ui, m, player.start, None, &log);
    };
    for _ in 0..3 {
        pass(&mut player, true);
    }
    wait_for_line(&player, "VISIBLE 0");
    for _ in 0..3 {
        pass(&mut player, false);
    }
    wait_for_line(&player, "VISIBLE 1");
    assert_eq!(told(&player), ["WELCOME 1", "VISIBLE 0", "VISIBLE 1"]);
}

#[test]
fn app_is_told_hidden_before_sleep_is_acknowledged() {
    // With no pass of the main loop after it, and Select first.
    let mut player = playing("exec \"$APP\" good");
    let now = player.start;
    press_select(&mut player);
    player.apps.hide(now);
    wait_for_line(&player, "VISIBLE 0");
    let expected = ["WELCOME 1", "KEY 1 1", "KEY 1 0", "VISIBLE 0"];
    assert_eq!(told(&player), expected);
    assert_eq!(player.model.screen, Screen::AppRunning);

    // Nothing is said twice, and a sleep that was refused shows it again.
    player.tick(true, Duration::ZERO);
    player.until_told("VISIBLE 1", false, Duration::ZERO);
    assert_eq!(told(&player).len(), expected.len() + 1);

    // One that has only just started hears it as soon as it can.
    let mut player = script("exec \"$APP\" good");
    player.apps.hide(player.start);
    player.until_told("VISIBLE 0", true, Duration::ZERO);
    assert_eq!(told(&player), ["WELCOME 1", "VISIBLE 0"]);

    // One that hangs holds nothing up. It is killed once its socket is full.
    let mut player = script("exec \"$APP\" freeze");
    let end = Instant::now() + LIMIT;
    let mut longest = Duration::ZERO;
    while player.apps.running.is_some() {
        assert!(Instant::now() < end, "its socket never filled");
        let start = Instant::now();
        player.apps.hide(player.start);
        longest = longest.max(start.elapsed());
        player.tick(false, Duration::ZERO);
    }
    assert!(longest < AT_ONCE, "{longest:?}");
}

#[test]
fn suspend_does_not_lose_the_app() {
    let mut player = playing("exec \"$APP\" good");
    let pid = pid(&player, "pid");
    player.apps.hide(player.start);
    wait_for_line(&player, "VISIBLE 0");
    // As in a suspend, the app stands still and the clock does too.
    assert!(shell(&format!("kill -s STOP -- -{pid}")));
    for _ in 0..20 {
        assert_eq!(player.tick(true, Duration::ZERO), []);
        sleep(5 * MS);
    }
    assert!(shell(&format!("kill -s CONT -- -{pid}")));
    player.until_told("VISIBLE 1", false, Duration::ZERO);
    // It takes input and draws again.
    press_select(&mut player);
    player.first_frame();
    player.until_told("KEY 1 1", false, Duration::ZERO);
    assert_eq!(player.model.screen, Screen::AppRunning);
    assert!(player.apps.running.is_some());
    assert!(!told(&player).contains(&"CLOSE".to_owned()));
}

#[test]
fn power_off_sends_close_and_waits_at_most_2_seconds() {
    // One that closes at once is waited for no longer than that.
    let mut player = playing("exec \"$APP\" good");
    let took = end_reborn(&mut player.apps, true, Duration::ZERO);
    assert_eq!(player.state("counter"), "1", "it saved");
    assert!(took < 1500 * MS, "{took:?}");

    // One that needs a while gets it.
    let mut player = playing(SLOW);
    let took = end_reborn(&mut player.apps, true, Duration::ZERO);
    assert_eq!(player.state("saved"), "yes\n", "after {took:?}");

    // One that has only just been started can still answer.
    let mut player = script("exec \"$APP\" good");
    end_reborn(&mut player.apps, true, Duration::ZERO);
    assert_eq!(player.state("counter"), "1", "it saved");

    // One that hangs gets 2 seconds, which Reborn's own work is part of.
    for work in [Duration::ZERO, 1500 * MS] {
        let mut player = script(HUNG);
        let took = end_reborn(&mut player.apps, true, work);
        assert!(took >= 1900 * MS, "{took:?}");
        assert!(took < 3000 * MS, "{took:?}");
    }

    // One that was closing already gets no new 2 seconds.
    let mut player = script(HUNG);
    pid(&player, "child");
    player.apps.close(Instant::now());
    sleep(1500 * MS);
    let took = end_reborn(&mut player.apps, true, Duration::ZERO);
    assert!(took < 1500 * MS, "{took:?}");

    // Without an app there is nothing to wait for.
    let took = end_reborn(&mut Player::new().apps, true, Duration::ZERO);
    assert!(took < AT_ONCE, "{took:?}");
}

#[test]
fn a_stop_without_power_off_waits_at_most_half_a_second() {
    let mut player = playing("exec \"$APP\" good");
    end_reborn(&mut player.apps, false, Duration::ZERO);
    assert_eq!(player.state("counter"), "1", "it saved");

    let mut player = playing(SLOW);
    let took = end_reborn(&mut player.apps, false, Duration::ZERO);
    assert!(took >= 450 * MS, "{took:?}");
    assert!(took < 1100 * MS, "{took:?}");
    assert_eq!(player.state("saved"), "", "it was given longer");

    // Work that takes longer than that leaves nothing to wait for.
    let mut player = script(HUNG);
    let took = end_reborn(&mut player.apps, false, 1000 * MS);
    assert!(took < 1000 * MS + AT_ONCE, "{took:?}");
}

#[test]
fn shutdown_kills_an_app_that_does_not_close() {
    for powering_off in [true, false] {
        let mut player = script(HUNG);
        let (app, child) = (pid(&player, "pid"), pid(&player, "child"));
        end_reborn(&mut player.apps, powering_off, Duration::ZERO);
        assert_gone(&app);
        assert_gone(&child);
    }

    // One that ends well or crashes meanwhile leaves no child either.
    for end in ["\"$APP\" good", "\"$APP\" good; kill -s SEGV $$"] {
        let mut player = playing(&format!("sleep 600 & echo $! >\"$HOME/child\"; {end}"));
        let (app, child) = (pid(&player, "pid"), pid(&player, "child"));
        let took = end_reborn(&mut player.apps, true, Duration::ZERO);
        assert!(took < 1500 * MS, "{took:?}");
        assert_gone(&app);
        assert_gone(&child);
    }
}

/// Without the comments, and with one space for each gap.
fn code(source: &str) -> String {
    let lines = source.lines().map(|l| l.split("//").next().unwrap());
    let words = lines.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

/// These are there once each, in this order, in the function that starts so.
fn assert_in_order(source: &str, function: &str, steps: &[&str]) {
    let source = code(source);
    let body = source.split(function).nth(1).expect(function);
    let body = body.split(" fn ").next().unwrap();
    let mut last = 0;
    for step in steps {
        assert_eq!(body.matches(step).count(), 1, "{function} {step}");
        let at = body.find(step).unwrap();
        assert!(at >= last, "{function} {step} comes too early");
        last = at;
    }
}

#[test]
fn life_hooks_are_applied() {
    let idle = include_str!("runtime/idle.rs");
    let quiet = "&& self.boot_fade == 0 && !self.apps.app_open() }";
    assert_in_order(idle, "fn dark_at_rest(", &[quiet]);
    let rest = "bool { self.dark_at_rest() && !self.audible() }";
    assert_in_order(idle, "fn dark_and_quiet(", &[rest]);

    // Only once the sleep is certain, and before the answer.
    let steps = [
        ".stop_and_wait(self.model.generation)?;",
        "return Err(error); } self.apps.hide(Instant::now()); self.sleep_prepared = true;",
        "Ok(json!({\"sleep_ready\":true",
    ];
    assert_in_order(
        include_str!("runtime/sleep.rs"),
        "fn prepare_sleep(",
        &steps,
    );

    // Asked first and waited for last, after all that Reborn has to save and
    // show, but before the platform hears that it may cut the power.
    let steps = [
        "rt.parties.begin(what); let closing = rt.apps.shut_down(shutdown_intent.is_some(), Instant::now()); let mut farewell",
        "rt.listening.playback.shutdown(",
        "rt.checkpoint();",
        "rt.db.shutdown(",
        "\"shutdown_presented\"",
        "} closing.wait(log); if let Some(intent) = shutdown_intent {",
        "power::acknowledge_shutdown(",
    ];
    assert_in_order(include_str!("main_loop.rs"), "fn shut_down(", &steps);
}
