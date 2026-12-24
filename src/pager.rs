//! Input piped into giff, for example when git runs it as a pager.

use std::error::Error;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

use crate::diff::{DiffParser, FileChanges};

/// How much text may come before the first file of a diff. More than any usual
/// commit message, but little enough that long output which is no diff at all
/// (`git blame`) gets on the screen soon.
const MAX_PREAMBLE: usize = 64 * 1024;

/// Whether stdin is a pipe, and thus likely has a diff to show. Being no
/// terminal is not enough: scripts and editors also run giff with stdin set to
/// /dev/null or to a file they are still reading themselves.
#[cfg(unix)]
pub fn stdin_is_pipe() -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;

    io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .and_then(|fd| std::fs::File::from(fd).metadata())
        .is_ok_and(|metadata| metadata.file_type().is_fifo())
}

#[cfg(windows)]
pub fn stdin_is_pipe() -> bool {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    const FILE_TYPE_PIPE: u32 = 3;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileType(file: RawHandle) -> u32;
    }
    // SAFETY: GetFileType only queries the handle, and fails if it is invalid
    unsafe { GetFileType(io::stdin().as_raw_handle()) == FILE_TYPE_PIPE }
}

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
        ignore_broken_pipe(copy(&mut stdin, &mut io::stdout().lock()))?;
        return Ok(None);
    }

    let (input, changes) = read_diff(&mut stdin)?;
    if changes.is_none() {
        show_in_less(&mut input.as_slice().chain(stdin))?;
    }
    Ok(changes)
}

/// Read a diff to its end. If the input turns out not to be a diff that giff
/// can show in full, stop there and return only what was read so far. That way
/// the start of a long `git log` can be shown while git is still running.
fn read_diff(reader: &mut impl BufRead) -> io::Result<(Vec<u8>, Option<FileChanges>)> {
    let mut input = Vec::new();
    let mut parser = DiffParser::default();
    loop {
        let start = input.len();
        if reader.read_until(b'\n', &mut input)? == 0 {
            break;
        }
        parser.push_line(&String::from_utf8_lossy(&input[start..]));
        let is_other_text = !parser.has_files() && input.len() > MAX_PREAMBLE;
        if !parser.is_complete() || is_other_text {
            return Ok((input, None));
        }
    }

    let parsed = parser.finish();
    // Empty input is an empty diff
    let is_diff = !parsed.files.is_empty() || input.trim_ascii().is_empty();
    let changes = (parsed.complete && is_diff).then_some(parsed.files);
    Ok((input, changes))
}

/// Not the user's $PAGER or core.pager, because that may be giff itself.
fn show_in_less(input: &mut impl Read) -> io::Result<()> {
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
            return ignore_broken_pipe(copy(input, &mut io::stdout().lock()));
        }
        Err(e) => return Err(e),
    };
    // Dropping the pipe afterwards tells less that the input is complete
    let written = less
        .stdin
        .take()
        .map_or(Ok(()), |mut pipe| copy(input, &mut pipe));
    less.wait()?;
    ignore_broken_pipe(written)
}

fn copy(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    io::copy(from, to).map(|_| ())
}

/// The reader may stop early, like less does on `q`.
fn ignore_broken_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
diff --git a/x b/x
index 5626abf..f719efd 100644
--- a/x
+++ b/x
@@ -1 +1 @@
-one
+two
";

    fn changes(input: &str) -> Option<FileChanges> {
        read_diff(&mut input.as_bytes()).unwrap().1
    }

    #[test]
    fn input_is_only_accepted_if_it_can_be_shown() {
        assert_eq!(changes(DIFF).unwrap().len(), 1);
        assert_eq!(
            changes(&format!("commit abc\n\n{}", DIFF)).unwrap().len(),
            1
        );
        // An empty diff means no changes
        assert!(changes("").unwrap().is_empty());
        assert!(changes("\n").unwrap().is_empty());
        assert!(changes("* main\n  feature\n").is_none());
        assert!(changes(&format!("{}{}", DIFF, DIFF)).is_none());
        assert!(changes(DIFF.strip_suffix("+two\n").unwrap()).is_none());
    }

    #[test]
    fn reading_stops_once_the_input_cannot_be_shown() {
        let log = "commit abc\n\n    one\n\ncommit def\n\n    two\n";
        let blame = "abc (author 1) line\n".repeat(MAX_PREAMBLE);
        for (input, limit) in [(log, 33), (blame.as_str(), MAX_PREAMBLE + 100)] {
            let mut reader = input.as_bytes();
            let (start, changes) = read_diff(&mut reader).unwrap();
            assert!(changes.is_none());
            assert!(start.len() < limit, "read {} bytes", start.len());
            // Nothing is lost in between
            assert_eq!([start.as_slice(), reader].concat(), input.as_bytes());
        }
    }
}
