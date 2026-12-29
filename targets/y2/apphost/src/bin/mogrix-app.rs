//! The `mogrix-app` command: installs, lists and removes apps.
//!
//! Exit codes: 0 when done. 1 when the work failed, with one line on standard
//! error. 2 when the command line is wrong, with one line on standard error, or
//! with the help when there is no command at all.

use mogrix_apphost::adopt;
use mogrix_apphost::bundle::Bundle;
use mogrix_apphost::catalog;
use mogrix_apphost::fsys;
use mogrix_apphost::install::{self, Step, Target};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_ROOT: &str = "/data/mogrix/apps";
const DEFAULT_KEY: &str = "/usr/share/mogrix/app-key.pub";

const HELP: &str = "\
Usage: mogrix-app [--root DIR] [--key FILE] COMMAND [ARGS]

Commands:
  install FILE          install the app in FILE, or update it
  list                  list the installed apps
  remove ID [--with-state]
                        remove the app ID; --with-state also removes its
                        saved data
  adopt FOLDER          move the apps there to the folder that holds the
                        apps

Options:
  --root DIR            the folder that holds the apps (default /data/mogrix/apps)
  --key FILE            the public key the apps are signed with
                        (default /usr/share/mogrix/app-key.pub)
  -h, --help            show this help

Options may come before or after the command. Put -- before a file whose
name starts with a dash.
";

/// What the command line asks for.
enum Command {
    Install(OsString),
    List,
    Adopt(OsString),
    Remove { id: OsString, with_state: bool },
}

/// A command line that names a command, with its folder and key.
struct Invocation {
    root: PathBuf,
    key: PathBuf,
    command: Command,
}

/// What a command line asks for, once it is read.
enum Parsed {
    Help,
    NoCommand,
    Run(Invocation),
}

/// Reads the command line. An error is the one line to say about it.
fn parse(args: Vec<OsString>) -> Result<Parsed, String> {
    let mut root: Option<OsString> = None;
    let mut key: Option<OsString> = None;
    let mut with_state = false;
    let mut words: Vec<OsString> = Vec::new();
    let mut options_done = false;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if options_done || !is_option(&arg) {
            words.push(arg);
            continue;
        }
        if arg.as_os_str() == OsStr::new("--") {
            options_done = true;
        } else if arg.as_os_str() == OsStr::new("-h") || arg.as_os_str() == OsStr::new("--help") {
            return Ok(Parsed::Help);
        } else if arg.as_os_str() == OsStr::new("--root") {
            set_once(&mut root, "--root", value_of(&mut args, "--root")?)?;
        } else if arg.as_os_str() == OsStr::new("--key") {
            set_once(&mut key, "--key", value_of(&mut args, "--key")?)?;
        } else if arg.as_os_str() == OsStr::new("--with-state") {
            if with_state {
                return Err("--with-state given twice".into());
            }
            with_state = true;
        } else {
            return Err(format!("unknown option {arg:?}"));
        }
    }

    let mut words = words.into_iter();
    let Some(name) = words.next() else {
        return Ok(Parsed::NoCommand);
    };
    let rest: Vec<OsString> = words.collect();
    let command = match name.to_str() {
        Some("install") => {
            if with_state {
                return Err("--with-state is only for remove".into());
            }
            let file = one_word(rest, "install needs a file")?;
            Command::Install(file)
        }
        Some("list") => {
            if with_state {
                return Err("--with-state is only for remove".into());
            }
            no_words(&rest)?;
            Command::List
        }
        Some("remove") => {
            let id = one_word(rest, "remove needs an app id")?;
            Command::Remove { id, with_state }
        }
        Some("adopt") => {
            if with_state {
                return Err("--with-state is only for remove".into());
            }
            Command::Adopt(one_word(rest, "adopt needs a folder")?)
        }
        _ => return Err(format!("unknown command {name:?}")),
    };

    Ok(Parsed::Run(Invocation {
        root: root.unwrap_or_else(|| DEFAULT_ROOT.into()).into(),
        key: key.unwrap_or_else(|| DEFAULT_KEY.into()).into(),
        command,
    }))
}

/// `-x` and `--x` are options, but a lone `-` is a word.
fn is_option(arg: &OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let bytes = arg.as_bytes();
    bytes.len() > 1 && bytes[0] == b'-'
}

fn value_of(args: &mut impl Iterator<Item = OsString>, option: &str) -> Result<OsString, String> {
    args.next().ok_or_else(|| format!("{option} needs a value"))
}

fn set_once(slot: &mut Option<OsString>, option: &str, value: OsString) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{option} given twice"));
    }
    *slot = Some(value);
    Ok(())
}

fn one_word(mut words: Vec<OsString>, missing: &str) -> Result<OsString, String> {
    if words.is_empty() {
        return Err(missing.into());
    }
    no_words(&words[1..])?;
    Ok(words.swap_remove(0))
}

fn no_words(rest: &[OsString]) -> Result<(), String> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err("too many arguments".into())
    }
}

/// Writes one line to standard error. Nothing in it may break the line, so
/// control characters are replaced, and a failed write is ignored.
fn complain(message: &str, code: u8) -> ExitCode {
    let clean: String = message
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    let _ = writeln!(io::stderr(), "mogrix-app: {clean}");
    ExitCode::from(code)
}

/// Writes `text` to standard output.
fn write_out(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()
}

/// The exit code for the output of a command. A closed pipe, as after
/// `list | head -1`, is a normal end.
fn report(result: io::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => complain(&format!("cannot write the output: {e}"), 1),
    }
}

fn install_app(root: &Path, key: &Path, file: &OsStr) -> ExitCode {
    let bundle = match Bundle::open(Path::new(file), key) {
        Ok(bundle) => bundle,
        Err(e) => return complain(&e.to_string(), 1),
    };
    let free_space: &dyn Fn(&Path) -> io::Result<u64> = &fsys::free_space;
    let target = Target {
        root,
        users: fsys::app_users(),
        free_space,
    };
    let mut hook = |_: Step| Ok::<(), io::Error>(());
    match install::install(&bundle, &target, &mut hook) {
        Err(e) => complain(&e.to_string(), 1),
        Ok(installed) => {
            if let Some(e) = &installed.cleanup_failed {
                let _ = writeln!(
                    io::stderr(),
                    "mogrix-app: warning: old files could not be removed: {e}"
                );
            }
            let manifest = bundle.manifest();
            report(write_out(&format!(
                "Installed {} {}\n",
                manifest.name, manifest.version
            )))
        }
    }
}

fn list_apps(root: &Path) -> ExitCode {
    let mut text = String::new();
    for app in catalog::installed(root) {
        let _ = writeln!(
            text,
            "{}\t{}\t{}",
            app.manifest.id, app.manifest.version, app.manifest.name
        );
    }
    report(write_out(&text))
}

fn remove_app(root: &Path, id: &OsStr, with_state: bool) -> ExitCode {
    let Some(id) = id.to_str() else {
        return complain("that is not an app id", 1);
    };
    let mut hook = |_: Step| Ok::<(), io::Error>(());
    match install::remove(root, id, with_state, &mut hook) {
        Err(e) => complain(&e.to_string(), 1),
        Ok(()) => report(write_out(&format!("Removed {id}\n"))),
    }
}

fn adopt_apps(root: &Path, old: &Path) -> ExitCode {
    match adopt::adopt(old, root, fsys::app_users(), &mut || Ok(())) {
        Err(e) => complain(&format!("not all apps could be moved: {e}"), 1),
        Ok(()) => ExitCode::SUCCESS,
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match parse(args) {
        Err(message) => complain(&message, 2),
        Ok(Parsed::Help) => report(write_out(HELP)),
        Ok(Parsed::NoCommand) => {
            let _ = io::stderr().write_all(HELP.as_bytes());
            ExitCode::from(2)
        }
        Ok(Parsed::Run(run)) => match run.command {
            Command::Install(file) => install_app(&run.root, &run.key, &file),
            Command::List => list_apps(&run.root),
            Command::Remove { id, with_state } => remove_app(&run.root, &id, with_state),
            Command::Adopt(folder) => adopt_apps(&run.root, Path::new(&folder)),
        },
    }
}
