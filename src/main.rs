mod config;
mod diff;
mod pager;
mod ui;

use clap::Parser;
use std::error::Error;

#[derive(Parser)]
#[command(author="bahdotsh", version, about, long_about = None)]
struct Args {
    /// Base reference for diff (commit, branch, etc.), or a file or directory
    #[arg(default_value = "")]
    from: String,

    /// Target reference for diff (commit, branch, etc.; defaults to current state), or a file or directory
    #[arg(default_value = "")]
    to: String,

    /// Pass this to run diff with custom arguments
    #[arg(short, long)]
    diff_args: Option<String>,

    #[arg(short, long, help = "Auto-rebase if needed")]
    auto_rebase: bool,

    /// Read a diff from standard input (the default if it is a pipe)
    #[arg(long, conflicts_with_all = ["from", "to", "diff_args", "auto_rebase"])]
    stdin: bool,

    /// Color theme ("dark", "light", or a custom theme name)
    #[arg(short, long)]
    theme: Option<String>,
}

/// Where the diff to show comes from.
#[derive(Debug, PartialEq)]
enum Source<'a> {
    /// A diff piped in, for example by git running giff as its pager
    Stdin,
    /// Custom diff arguments
    DiffArgs(&'a str),
    /// Two files or directories, for example from git difftool
    Paths(&'a str, &'a str),
    /// Two refs (from..to)
    Refs(&'a str, &'a str),
    /// A ref and the working tree (like git diff <ref>)
    Ref(&'a str),
    /// Default behavior: uncommitted changes
    Uncommitted,
}

impl<'a> Source<'a> {
    fn new(
        args: &'a Args,
        stdin_is_pipe: impl Fn() -> bool,
        are_paths: impl Fn(&str, &str) -> bool,
    ) -> Self {
        let (from, to) = (args.from.as_str(), args.to.as_str());
        if args.stdin {
            Source::Stdin
        } else if let Some(diff_args) = &args.diff_args {
            Source::DiffArgs(diff_args)
        } else if !from.is_empty() && !to.is_empty() {
            if are_paths(from, to) {
                Source::Paths(from, to)
            } else {
                Source::Refs(from, to)
            }
        } else if !from.is_empty() {
            Source::Ref(from)
        } else if !args.auto_rebase && stdin_is_pipe() {
            Source::Stdin
        } else {
            Source::Uncommitted
        }
    }

    /// Rebase mode edits files in the working tree. A diff from elsewhere need
    /// not have anything to do with them.
    fn can_rebase(&self) -> bool {
        !matches!(self, Source::Stdin | Source::Paths(..))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();

    // Check if rebase is needed before proceeding
    if args.auto_rebase {
        if let Some(rebase_msg) = diff::check_rebase_needed()? {
            eprintln!("{}", rebase_msg);

            if let Some(upstream) = diff::get_upstream_branch()? {
                eprintln!("Auto-rebasing onto {}...", upstream);
                if diff::perform_rebase(&upstream)? {
                    eprintln!("Rebase successful!");
                } else {
                    eprintln!("Rebase failed. There might be conflicts to resolve.");
                    return Err("Rebase failed".into());
                }
            }
        }
    }

    let source = Source::new(&args, pager::stdin_is_pipe, diff::are_paths);
    let (file_changes, left_label, right_label) = match source {
        Source::Stdin => match pager::read_changes()? {
            Some(changes) => (changes, "Base".to_string(), "Target".to_string()),
            None => return Ok(()),
        },
        Source::DiffArgs(diff_args) => diff::get_changes_with_args(diff_args)?,
        Source::Paths(from, to) => diff::get_changes_between_paths(from, to)?,
        Source::Refs(from, to) => diff::get_changes_between(from, to)?,
        Source::Ref(from) => diff::get_changes_to_ref(from)?,
        Source::Uncommitted => diff::get_uncommitted_changes()?,
    };

    if file_changes.is_empty() {
        println!("No changes.");
        return Ok(());
    }

    let can_rebase = source.can_rebase();

    // Check if rebase is needed (once, reuse in UI)
    let rebase_notification = if can_rebase {
        diff::check_rebase_needed()?
    } else {
        None
    };

    // Load config and resolve theme
    let cfg = config::load_config();
    let theme = config::resolve_theme(&cfg, args.theme.as_deref());
    if !ui::is_valid_syntax_theme(&theme.syntax_theme) {
        eprintln!(
            "Warning: syntax theme '{}' not found, using fallback",
            theme.syntax_theme
        );
    }

    // Start the interactive UI
    ui::run_app(
        file_changes,
        &left_label,
        &right_label,
        theme,
        can_rebase,
        rebase_notification,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_depends_on_arguments_and_stdin() {
        use Source::*;
        let refs = Refs("a", "b");
        let paths = Paths("a", "b");
        // Arguments, whether stdin is a pipe, whether a and b are paths
        for (argv, is_pipe, are_paths, expected) in [
            (&[][..], false, false, Uncommitted),
            (&[], true, false, Stdin),
            (&["--stdin"], false, false, Stdin),
            // Scripts often leave stdin open as a pipe. Anything that names
            // another source must not read it.
            (&["a"], true, true, Ref("a")),
            (&["a", "b"], true, false, refs),
            (&["a", "b"], true, true, paths),
            (&["-d", "x"], true, false, DiffArgs("x")),
            (&["-d", "x", "a", "b"], true, true, DiffArgs("x")),
            (&["--auto-rebase"], true, false, Uncommitted),
        ] {
            let args = Args::parse_from(["giff"].iter().chain(argv));
            let source = Source::new(&args, || is_pipe, |_, _| are_paths);
            assert_eq!(source, expected, "{:?}", argv);
        }
    }

    #[test]
    fn rebase_mode_needs_a_diff_of_the_repository() {
        assert!(Source::Uncommitted.can_rebase());
        assert!(Source::Ref("a").can_rebase());
        assert!(!Source::Stdin.can_rebase());
        assert!(!Source::Paths("a", "b").can_rebase());
    }
}
