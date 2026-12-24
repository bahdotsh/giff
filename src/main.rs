mod config;
mod diff;
mod pager;
mod ui;

use clap::Parser;
use std::error::Error;
use std::io::IsTerminal;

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

    /// Read a diff from standard input (the default if one is piped in)
    #[arg(long, conflicts_with_all = ["from", "to", "diff_args", "auto_rebase"])]
    stdin: bool,

    /// Color theme ("dark", "light", or a custom theme name)
    #[arg(short, long)]
    theme: Option<String>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();

    let has_source = !args.from.is_empty() || args.diff_args.is_some() || args.auto_rebase;
    let read_stdin = args.stdin || (!has_source && !std::io::stdin().is_terminal());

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

    let compare_paths = args.diff_args.is_none()
        && !args.from.is_empty()
        && !args.to.is_empty()
        && diff::are_paths(&args.from, &args.to);

    // Get diff data based on arguments
    let (file_changes, left_label, right_label) = if read_stdin {
        // Use the diff piped in, for example by git running giff as its pager
        match pager::read_changes()? {
            Some(changes) => (changes, "Base".to_string(), "Target".to_string()),
            None => return Ok(()),
        }
    } else if let Some(diff_args) = &args.diff_args {
        // Use custom diff arguments
        diff::get_changes_with_args(diff_args)?
    } else if compare_paths {
        // Compare two files or directories, for example for git difftool
        diff::get_changes_between_paths(&args.from, &args.to)?
    } else if !args.from.is_empty() && !args.to.is_empty() {
        // Compare two refs (from..to)
        diff::get_changes_between(&args.from, &args.to)?
    } else if !args.from.is_empty() {
        // Compare ref to working tree (like git diff <ref>)
        diff::get_changes_to_ref(&args.from)?
    } else {
        // Default behavior: show uncommitted changes
        diff::get_uncommitted_changes()?
    };

    if file_changes.is_empty() {
        println!("No changes.");
        return Ok(());
    }

    // Rebase mode edits files in the working tree. A diff from elsewhere need
    // not have anything to do with them.
    let can_rebase = !read_stdin && !compare_paths;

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
