//! Starts and ends the player's apps. See the library's `appd`.
//!
//! It takes no arguments. Exit codes: 0 after SIGTERM or SIGINT, once the app
//! has ended. 1 when it failed, 2 when there were arguments.

use mogrix_apphost::appd::{run, Config};
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let (code, error) = if std::env::args_os().len() > 1 {
        (2, "it takes no arguments".to_owned())
    } else {
        match run(Config::device()) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(error) => (1, error.to_string()),
        }
    };
    // Standard error may be gone.
    let _ = writeln!(io::stderr(), "mogrix-appd: {error}");
    ExitCode::from(code)
}
