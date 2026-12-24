//! Input piped into giff, for example when git runs it as a pager.

use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

use crate::diff::{self, FileChanges};

/// Read a diff from stdin for the interactive view.
///
/// Returns `None` when there is nothing left to do because the input was
/// already passed on: either stdout is not a terminal, or the input is not
/// something giff can show without leaving parts out.
pub fn read_changes() -> Result<Option<FileChanges>, Box<dyn Error>> {
    let mut stdin = io::stdin().lock();
    if stdin.is_terminal() {
        return Err("--stdin needs a diff piped in, for example: git diff | giff --stdin".into());
    }

    if !io::stdout().is_terminal() {
        ignore_broken_pipe(io::copy(&mut stdin, &mut io::stdout().lock()).map(|_| ()))?;
        return Ok(None);
    }

    let mut input = Vec::new();
    stdin.read_to_end(&mut input)?;
    let changes = diff::parse_piped_diff(&String::from_utf8_lossy(&input));
    if changes.is_none() {
        show_in_less(&input)?;
    }
    Ok(changes)
}

fn show_in_less(input: &[u8]) -> io::Result<()> {
    // Ctrl-C is meant for less. If giff died from it, less would be left
    // behind and compete with the shell for input. Unlike an ignored signal,
    // one with a handler is reset to its default in the child process.
    #[cfg(unix)]
    signal_hook::flag::register(signal_hook::consts::SIGINT, Default::default())?;

    let mut command = Command::new("less");
    command.stdin(Stdio::piped());
    if std::env::var_os("LESS").is_none() {
        // The same default as git: keep colors, quit if it fits on one screen
        command.env("LESS", "FRX");
    }

    let mut less = match command.spawn() {
        Ok(less) => less,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return ignore_broken_pipe(io::stdout().lock().write_all(input));
        }
        Err(e) => return Err(e),
    };
    // Dropping the pipe afterwards tells less that the input is complete
    let written = less
        .stdin
        .take()
        .map_or(Ok(()), |mut pipe| pipe.write_all(input));
    less.wait()?;
    ignore_broken_pipe(written)
}

/// The reader may stop early, like less does on `q`.
fn ignore_broken_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}
