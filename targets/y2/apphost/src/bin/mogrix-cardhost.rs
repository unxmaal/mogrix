//! The host's side of the SD card for one app, for `HostSim`: the code of the
//! player, with a folder as the card.
//!
//! `MOGRIX_FILES_FD` names the host's end of the app's socket. The arguments are
//! NAME and PATH of the card that is there at first, if there is one. Each line of the
//! standard input is a command, answered with the line `done`:
//!
//! ```text
//! here NAME PATH    there is a card, which the folder PATH stands for
//! going             it is about to be lent
//! gone              it was pulled
//! ```
//!
//! NAME has no space. Two cards with the same name are the same card. The line
//! `free` says that the app has let go of a card that is going. It ends with its
//! input.

use mogrix_apphost::card::{opaque_id, Card};
use mogrix_apphost::files::Files;
use mogrix_apphost::sys;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::process::ExitCode;

fn card(name: &str, root: &str) -> Card {
    Card {
        id: opaque_id(name),
        root: root.into(),
        mount: None,
    }
}

fn obey(files: &Files, line: &str) -> io::Result<()> {
    match line.split_once(' ') {
        None if line == "going" => files.card_going(),
        None if line == "gone" => files.card_gone(),
        Some(("here", rest)) => {
            let (name, root) = rest
                .split_once(' ')
                .ok_or_else(|| io::Error::other("a card needs a name and a folder"))?;
            files.card_here(card(name, root));
        }
        _ => return Err(io::Error::other(format!("no such command: {line}"))),
    }
    Ok(())
}

fn say(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn run() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let first = match arguments.as_slice() {
        [] => None,
        [name, root] => Some(card(name, root)),
        _ => return Err(io::Error::other("usage: mogrix-cardhost [NAME PATH]")),
    };
    let files = Files::start(sys::inherited_fd("MOGRIX_FILES_FD")?, first)?;
    // Not `Stdin`, which would read more than is asked for and keep it.
    let mut input = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut read = Vec::new();
    // Whether it is still to be said that the card is free.
    let mut going = false;
    loop {
        if going && files.is_free() {
            going = false;
            say("free")?;
        }
        let news = sys::wait_readable(&[Some(input.as_fd()), Some(files.fd())], None)?;
        files.hear();
        if news.first() != Some(&true) {
            continue;
        }
        let mut bytes = [0; 4096];
        let length = input.read(&mut bytes)?;
        if length == 0 {
            return Ok(());
        }
        read.extend(bytes.iter().take(length));
        while let Some(end) = read.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = read.drain(..=end).take(end).collect();
            let line = String::from_utf8(line).map_err(io::Error::other)?;
            obey(&files, &line)?;
            going = line == "going";
            say("done")?;
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mogrix-cardhost: {error}");
            ExitCode::FAILURE
        }
    }
}
