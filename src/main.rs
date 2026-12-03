//! The one binary. Everything interesting is in the library; this file decides between
//! starting the desktop, forwarding a command, and printing a report, and turns an error
//! into an exit code.

use std::io::Write;

use driftwm_desktop::app;
use driftwm_desktop::cli::{self, Args, Invocation};
use driftwm_desktop::error::{Error, Result};

fn main() {
    match real_main() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            // The advice matters more than the error name: "no instance is running" is a
            // thing the user can fix in one keystroke.
            eprintln!("driftwm-desktop: {e}");
            if e.is_no_session() {
                eprintln!("hint: start the desktop first, with a bare `driftwm-desktop`");
            }
            std::process::exit(if e.is_no_session() { 3 } else { 1 });
        }
    }
}

fn real_main() -> Result<i32> {
    let args = Args::parse_from(std::env::args())?;
    init_tracing(&args)?;

    match args.dispatch()? {
        Invocation::Daemon {
            paths,
            lang,
            json,
        } => {
            app::run(args, paths, lang, json)?;
            Ok(0)
        }
        Invocation::Handled => Ok(0),
    }
}

/// `RUST_LOG` wins; otherwise `info` with our own module at `debug` when `-v`-style
/// verbosity is wanted, the user sets `RUST_LOG=driftwm_desktop=debug`.
fn init_tracing(args: &Args) -> Result<()> {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let registry = tracing_subscriber::registry().with(filter);
    match &args.log_file {
        Some(path) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).ok();
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| Error::other(format!("cannot log to {}: {e}", path.display())))?;
            let layer = tracing_subscriber::fmt::layer()
                .with_writer(file)
                .with_ansi(false);
            registry.with(layer).init();
        }
        None => {
            // stderr, unless stdout is a terminal we should not scribble on; a journal
            // capture wants plain lines either way.
            let layer = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
            registry.with(layer).init();
        }
    }
    Ok(())
}

/// Kept so `cli` stays reachable from the binary's public surface and from tests.
#[allow(dead_code)]
fn dispatch(argv: impl IntoIterator<Item = String>) -> Result<Invocation> {
    let args = cli::Args::parse_from(argv)?;
    args.dispatch()
}
