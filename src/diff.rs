use regex::Regex;
use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

static HUNK_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").unwrap());
static ANSI_ESCAPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;:]*[mK]").unwrap());

pub type LineChange = (usize, String);
pub type FileChanges = HashMap<String, (Vec<LineChange>, Vec<LineChange>)>;

// Get changes with completely custom diff args
pub fn get_changes_with_args(args: &str) -> Result<(FileChanges, String, String), Box<dyn Error>> {
    let args_vec: Vec<&str> = args.split_whitespace().collect();
    let diff_output = get_diff_output_with_args(&args_vec)?;

    // Try to extract meaningful labels from the args
    let left_label = extract_left_label(args);
    let right_label = extract_right_label(args);

    Ok((parse_diff_output(&diff_output)?, left_label, right_label))
}

// Compare uncommitted changes, staged and unstaged (git diff HEAD)
pub fn get_uncommitted_changes() -> Result<(FileChanges, String, String), Box<dyn Error>> {
    get_changes_to_ref("HEAD")
}

// Compare a specific reference to working tree (git diff <ref>)
pub fn get_changes_to_ref(
    reference: &str,
) -> Result<(FileChanges, String, String), Box<dyn Error>> {
    let diff_output = diff_ref_to_working_tree(Path::new("."), reference)?;
    Ok((
        parse_diff_output(&diff_output)?,
        reference.to_string(),
        "Working Tree".to_string(),
    ))
}

// Compare two references (git diff <from>..<to>)
pub fn get_changes_between(
    from: &str,
    to: &str,
) -> Result<(FileChanges, String, String), Box<dyn Error>> {
    let diff_output = get_diff_output_with_args(&[&format!("{}..{}", from, to)])?;
    Ok((
        parse_diff_output(&diff_output)?,
        from.to_string(),
        to.to_string(),
    ))
}

/// Whether two arguments name files or directories to compare, like the ones
/// `git difftool` passes, instead of git references. References win if both
/// arguments could be either.
pub fn are_paths(from: &str, to: &str) -> bool {
    are_paths_in(Path::new("."), from, to)
}

fn are_paths_in(dir: &Path, from: &str, to: &str) -> bool {
    // Git uses /dev/null for a missing file on every platform
    let exists = |path: &str| path == NULL_PATH || dir.join(path).exists();
    let is_reference = |name: &str| {
        Command::new("git")
            .current_dir(dir)
            .args(["rev-parse", "--verify", "--quiet", name])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    exists(from) && exists(to) && !(is_reference(from) && is_reference(to))
}

/// Compare two files or directories, inside a repository or not.
pub fn get_changes_between_paths(
    from: &str,
    to: &str,
) -> Result<(FileChanges, String, String), Box<dyn Error>> {
    changes_between_paths_in(Path::new("."), from, to)
}

fn changes_between_paths_in(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<(FileChanges, String, String), Box<dyn Error>> {
    let output = Command::new("git")
        .current_dir(dir)
        // git difftool sets an external diff program that starts the tool.
        // Without --no-ext-diff, giff would start itself over and over.
        .args(["diff", "--no-index", "--no-color", "--no-ext-diff"])
        .args(["--src-prefix=a/", "--dst-prefix=b/", "--", from, to])
        .output()?;

    // Exit code 1 stands for differences, but also for unreadable files
    let is_diff = output.status.code() == Some(1) && !output.stdout.is_empty();
    if !output.status.success() && !is_diff {
        return Err(format!(
            "Failed to compare {} and {}: {}",
            from,
            to,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }

    let parsed = parse_diff(&String::from_utf8_lossy(&output.stdout)).files;
    let is_dir = |path: &str| dir.join(path).is_dir();
    let mut files = FileChanges::new();
    if is_dir(from) && is_dir(to) {
        for (name, lines) in parsed {
            // The same file may be deleted from one and added to the other
            let name = relative_to(&name, to)
                .or_else(|| relative_to(&name, from))
                .unwrap_or(name);
            add_file(&mut files, name, lines);
        }
    } else {
        let name = if to == NULL_PATH { from } else { to };
        for (_, lines) in parsed {
            add_file(&mut files, path_label(name), lines);
        }
    }

    let (mut left, mut right) = (path_label(from), path_label(to));
    if left == right {
        left.push_str(" (old)");
        right.push_str(" (new)");
    }
    Ok((files, left, right))
}

/// Windows accepts both separators, and git keeps the ones it was given.
/// Elsewhere, a backslash is an ordinary character in a name.
fn with_slashes(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

const NULL_PATH: &str = "/dev/null";

/// Path to show for one side of a comparison. For the temporary copies made by
/// `git difftool`, that is the part without the temporary directory.
fn path_label(path: &str) -> String {
    let path = with_slashes(path);
    let path = path.trim_end_matches('/');
    let mut parents = path.split('/').rev().skip(1);
    let is_temporary = parents
        .next()
        .is_some_and(|dir| dir.starts_with("git-blob-") || dir.starts_with("git-difftool."));
    match path.rsplit_once('/') {
        Some((_, name)) if is_temporary => name.to_string(),
        _ => path.to_string(),
    }
}

/// Name of a file from a diff header relative to the compared directory.
fn relative_to(name: &str, dir: &str) -> Option<String> {
    let (name, dir) = (with_slashes(name), with_slashes(dir));
    // Git leaves out the leading slash of absolute paths
    let dir = dir.trim_matches('/');
    let rest = name.trim_start_matches('/').strip_prefix(dir)?;
    Some(rest.strip_prefix('/')?.to_string())
}

pub fn get_upstream_branch() -> Result<Option<String>, Box<dyn Error>> {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD@{u}"])
        .output()?;
    if output.status.success() {
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    } else {
        Ok(None)
    }
}

/// Diff `reference` against the working tree of the repository at `dir`.
///
/// Before the first commit, neither HEAD nor the current branch resolves to a
/// revision, so both are compared as an empty tree instead.
fn diff_ref_to_working_tree(dir: &Path, reference: &str) -> Result<String, Box<dyn Error>> {
    if let Some(branch) = unborn_branch(dir)? {
        if reference == "HEAD" || reference == branch {
            return run_git_diff(dir, &[&empty_tree_id(dir)?, "--"]);
        }
    }

    if reference == "HEAD" {
        // "--" keeps a file named HEAD from making the argument ambiguous
        return run_git_diff(dir, &["HEAD", "--"]);
    }
    run_git_diff(dir, &[reference])
}

/// Name of the current branch if it has no commits yet.
fn unborn_branch(dir: &Path) -> Result<Option<String>, Box<dyn Error>> {
    let head = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()?;
    if head.status.success() {
        return Ok(None);
    }

    // Also fails outside a repository, where there is no branch at all
    let branch = Command::new("git")
        .current_dir(dir)
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()?;
    if !branch.status.success() {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8_lossy(&branch.stdout).trim().to_string(),
    ))
}

/// Object ID of the empty tree. Computed by git because it depends on the
/// repository's hash algorithm (SHA-1 or SHA-256).
fn empty_tree_id(dir: &Path) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "Failed to compute the empty tree ID: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn get_diff_output_with_args(args: &[&str]) -> Result<String, Box<dyn Error>> {
    run_git_diff(Path::new("."), args)
}

fn run_git_diff(dir: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git")
        .current_dir(dir)
        // Without these the output depends on the user's configuration
        .args(["diff", "--no-color", "--no-ext-diff"])
        .args(args)
        .output()?;

    if !output.status.success() {
        return Err(format!(
            "Failed to execute git diff command: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }

    Ok(String::from_utf8(output.stdout)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn extract_left_label(args: &str) -> String {
    args.split("..")
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Base".to_string())
}

fn extract_right_label(args: &str) -> String {
    args.split("..")
        .nth(1)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Target".to_string())
}

/// Parse a diff that giff did not create itself. Returns `None` if the input is
/// not a diff, or if showing only what was parsed would leave something out.
pub fn parse_piped_diff(input: &str) -> Option<FileChanges> {
    let parsed = parse_diff(input);
    let is_shown = parsed.complete && !parsed.files.is_empty();
    (is_shown || input.trim().is_empty()).then_some(parsed.files)
}

fn parse_diff_output(diff_output: &str) -> Result<FileChanges, Box<dyn Error>> {
    Ok(parse_diff(diff_output).files)
}

struct ParsedDiff {
    files: FileChanges,
    /// Whether `files` holds everything the input had to show. False for input
    /// that is not a single two-sided diff, such as `git log -p` or a merge
    /// conflict. Text before the first file (a commit message) does not count.
    complete: bool,
}

/// Lines git prints between a file header and its first hunk.
const FILE_METADATA_PREFIXES: &[&str] = &[
    "index ",
    "--- ",
    "+++ ",
    "old mode ",
    "new mode ",
    "deleted file mode ",
    "new file mode ",
    "similarity index ",
    "dissimilarity index ",
    "rename from ",
    "copy from ",
    "Binary files ",
];

fn parse_diff(diff_output: &str) -> ParsedDiff {
    let mut files = FileChanges::new();
    let mut complete = true;
    let mut current_file: Option<String> = None;
    let mut base_lines = Vec::new();
    let mut head_lines = Vec::new();
    let mut base_line_number = 1;
    let mut head_line_number = 1;
    // Lines the current hunk still has to provide for each side. Only these
    // counts tell content from metadata: a deleted "-- x" line reads "--- x",
    // just like a file header.
    let mut base_remaining = 0usize;
    let mut head_remaining = 0usize;
    let mut commits = 0usize;
    let mut in_binary_patch = false;
    // `git format-patch` ends with "-- " and a line holding the git version
    let mut in_signature = false;

    for line in diff_output.lines() {
        // Strip colors first: they can hide the start and the end of a line
        let line = ANSI_ESCAPE_RE.replace_all(line, "");
        let line = line.trim_end();

        // Skip the "no newline at end of file" marker — it is not
        // content and should not be rendered or counted.
        if line.starts_with("\\ ") {
            continue;
        }

        // Process diff lines
        if base_remaining > 0 || head_remaining > 0 {
            let content = line.to_string();
            if content.starts_with('-') {
                base_lines.push((base_line_number, content));
                base_line_number += 1;
                base_remaining = base_remaining.saturating_sub(1);
            } else if content.starts_with('+') {
                head_lines.push((head_line_number, content));
                head_line_number += 1;
                head_remaining = head_remaining.saturating_sub(1);
            } else {
                base_lines.push((base_line_number, content.clone()));
                head_lines.push((head_line_number, content));
                base_line_number += 1;
                head_line_number += 1;
                base_remaining = base_remaining.saturating_sub(1);
                head_remaining = head_remaining.saturating_sub(1);
            }
            continue;
        }

        // Handle file header
        if let Some(names) = line.strip_prefix("diff --git ") {
            if let Some(file) = current_file.take() {
                let lines = (
                    std::mem::take(&mut base_lines),
                    std::mem::take(&mut head_lines),
                );
                complete &= add_file(&mut files, file, lines);
            }
            current_file = Some(file_name_from_header(names));
            base_line_number = 1;
            head_line_number = 1;
            in_binary_patch = false;
            in_signature = false;
            continue;
        }

        // Handle hunk header. Anything else outside a hunk is metadata.
        if let Some(caps) = HUNK_HEADER_RE.captures(line) {
            // A missing line count means 1
            let number = |i| {
                caps.get(i)
                    .and_then(|m| m.as_str().parse::<usize>().ok())
                    .unwrap_or(1)
            };
            base_line_number = number(1);
            base_remaining = number(2);
            head_line_number = number(3);
            head_remaining = number(4);
            continue;
        }

        // Combined diffs (merges and conflicts) have more than two sides
        if line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            complete = false;
            continue;
        }

        if current_file.is_none() {
            if line.starts_with("commit ") {
                commits += 1;
                complete &= commits < 2;
            }
            continue;
        }

        // The new name of a renamed file is spelled out without a prefix
        if let Some(name) = line
            .strip_prefix("rename to ")
            .or_else(|| line.strip_prefix("copy to "))
        {
            current_file = Some(unquote_path(name));
        } else if line == "GIT binary patch" {
            in_binary_patch = true;
        } else if line == "--" {
            in_signature = true;
        } else if in_signature {
            // Only the version line belongs to the signature
            in_signature = line.is_empty();
        } else if !in_binary_patch
            && !line.is_empty()
            && !FILE_METADATA_PREFIXES.iter().any(|p| line.starts_with(p))
        {
            // Something else follows the file, like the next commit of a log
            complete = false;
        }
    }

    // Add last file changes
    if let Some(file) = current_file {
        complete &= add_file(&mut files, file, (base_lines, head_lines));
    }

    ParsedDiff { files, complete }
}

/// Add a parsed file. Returns false if this replaced other changes to it.
fn add_file(
    files: &mut FileChanges,
    name: String,
    (base, head): (Vec<LineChange>, Vec<LineChange>),
) -> bool {
    let Some((old_base, old_head)) = files.get_mut(&name) else {
        files.insert(name, (base, head));
        return true;
    };

    // When a file changes its type (say, to a symlink), git shows it as
    // deleted and then added. Each part fills one side.
    if old_head.is_empty() && base.is_empty() {
        *old_head = head;
        true
    } else if old_base.is_empty() && head.is_empty() {
        *old_base = base;
        true
    } else {
        files.insert(name, (base, head));
        false
    }
}

/// Name of the changed file from the rest of a "diff --git" line.
///
/// The prefixes depend on the user's configuration: `a/x b/x` by default,
/// `i/x w/x` with diff.mnemonicPrefix or just `x x` with diff.noprefix. Unless
/// the file was renamed, both names are equal apart from the prefix. Renames
/// also have a "rename to" line, so a wrong guess here is corrected later.
fn file_name_from_header(names: &str) -> String {
    // Names with special characters are quoted
    if names.ends_with('"') {
        let start = if names.starts_with('"') {
            end_of_quoted(names).map(|end| end + 1)
        } else {
            names.find(" \"").map(|i| i + 1)
        };
        if let Some(new) = start.and_then(|i| names.get(i..)) {
            let old = unquote_path(names[..names.len() - new.len()].trim_end());
            let new = unquote_path(new);
            return if old == new { new } else { strip_side(&new) };
        }
    }

    // Names may contain spaces, so look for the one that separates two
    // equal names
    let splits = || names.match_indices(' ').map(|(i, _)| names.split_at(i));
    for (old, new) in splits() {
        let new = &new[1..];
        if old == new {
            return new.to_string();
        }
        if let (Some((_, old)), Some((_, new))) = (old.split_once('/'), new.split_once('/')) {
            if old == new && !new.is_empty() {
                return new.to_string();
            }
        }
    }

    // A rename, or prefixes that have several components
    match names.rfind(" b/") {
        Some(i) => names[i + 3..].to_string(),
        None => strip_side(names.rsplit(' ').next().unwrap_or(names)),
    }
}

/// Remove the prefix that tells the two sides of a diff apart.
fn strip_side(name: &str) -> String {
    name.split_once('/').map_or(name, |(_, n)| n).to_string()
}

/// Position after the closing quote of the quoted name at the start of `s`.
fn end_of_quoted(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, b) in s.bytes().enumerate().skip(1) {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Undo git's C-style quoting of names with special characters. Bytes outside
/// ASCII are written as octal escapes unless core.quotePath is off.
fn unquote_path(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.to_string();
    };

    let mut result = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            result.push(b);
            continue;
        }
        match bytes.next() {
            Some(first @ b'0'..=b'7') => {
                let mut value = u32::from(first - b'0');
                for _ in 0..2 {
                    if let Some(digit) = bytes.next_if(|b| (b'0'..=b'7').contains(b)) {
                        value = value * 8 + u32::from(digit - b'0');
                    }
                }
                result.push(value as u8);
            }
            Some(b'a') => result.push(0x07),
            Some(b'b') => result.push(0x08),
            Some(b't') => result.push(b'\t'),
            Some(b'n') => result.push(b'\n'),
            Some(b'v') => result.push(0x0b),
            Some(b'f') => result.push(0x0c),
            Some(b'r') => result.push(b'\r'),
            Some(other) => result.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&result).into_owned()
}

#[derive(Clone)]
pub enum ChangeOp {
    /// Replace line at the given 1-indexed base position with new content
    Replace(usize, String),
    /// Delete line at the given 1-indexed base position
    Delete(usize),
    /// Insert content at the given 1-indexed base position.
    /// `order` is the original head line number, used to keep multiple
    /// insertions at the same base position in the correct order.
    Insert {
        base_pos: usize,
        order: usize,
        content: String,
    },
}

impl ChangeOp {
    fn line_num(&self) -> usize {
        match self {
            ChangeOp::Replace(n, _) | ChangeOp::Delete(n) => *n,
            ChangeOp::Insert { base_pos, .. } => *base_pos,
        }
    }
}

fn git_repo_root() -> Result<String, Box<dyn Error>> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !output.status.success() {
        return Err("Not in a git repository".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn has_uncommitted_changes() -> Result<bool, Box<dyn Error>> {
    let output = Command::new("git")
        .args(["status", "--porcelain"])
        .output()?;
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

/// Resolve a diff file path (relative to repo root) to an absolute path.
fn resolve_diff_path(file_path: &str) -> Result<PathBuf, Box<dyn Error>> {
    let repo_root = git_repo_root()?;
    Ok(Path::new(&repo_root).join(file_path))
}

/// Apply change operations to file content lines and return the result.
/// This is the core logic extracted for testability.
pub fn apply_operations(lines: &[String], operations: &[ChangeOp]) -> Vec<String> {
    let mut lines: Vec<String> = lines.to_vec();

    // Phase 1: Apply Delete and Replace operations (already in base coordinates).
    // Process in descending line-number order so that removals at higher
    // positions don't shift indices for lower positions.
    let mut base_ops: Vec<&ChangeOp> = operations
        .iter()
        .filter(|op| matches!(op, ChangeOp::Replace(..) | ChangeOp::Delete(..)))
        .collect();
    base_ops.sort_by_key(|op| std::cmp::Reverse(op.line_num()));

    let mut deleted_positions: Vec<usize> = Vec::new();

    for op in &base_ops {
        match op {
            ChangeOp::Replace(line_num, content) => {
                if *line_num == 0 {
                    continue;
                }
                let idx = line_num - 1;
                if idx < lines.len() {
                    lines[idx] = content.clone();
                }
            }
            ChangeOp::Delete(line_num) => {
                if *line_num == 0 {
                    continue;
                }
                let idx = line_num - 1;
                if idx < lines.len() {
                    lines.remove(idx);
                    deleted_positions.push(*line_num);
                }
            }
            _ => {}
        }
    }

    // Phase 2: Apply Insert operations, adjusting positions for prior deletions.
    // Sort by (base_pos DESC, order DESC) so that multiple inserts at the
    // same base position end up in the correct source order: the last one
    // processed at a position pushes earlier ones down.
    let mut insert_ops: Vec<&ChangeOp> = operations
        .iter()
        .filter(|op| matches!(op, ChangeOp::Insert { .. }))
        .collect();
    insert_ops.sort_by(|a, b| {
        let pos_cmp = b.line_num().cmp(&a.line_num());
        if pos_cmp != std::cmp::Ordering::Equal {
            return pos_cmp;
        }
        // Tiebreak: higher order (head line number) processed first
        let a_order = if let ChangeOp::Insert { order, .. } = a {
            *order
        } else {
            0
        };
        let b_order = if let ChangeOp::Insert { order, .. } = b {
            *order
        } else {
            0
        };
        b_order.cmp(&a_order)
    });

    // Sort so we can binary-search instead of scanning the whole
    // list for every insert (avoids O(n²) on large diffs).
    deleted_positions.sort_unstable();

    for op in &insert_ops {
        if let ChangeOp::Insert {
            base_pos, content, ..
        } = op
        {
            if *base_pos == 0 {
                continue;
            }
            // Adjust for lines that were deleted at positions before this one
            let deletes_before = deleted_positions.partition_point(|&d| d < *base_pos);
            let adjusted = base_pos.saturating_sub(deletes_before);
            let idx = adjusted.saturating_sub(1).min(lines.len());
            lines.insert(idx, content.clone());
        }
    }

    lines
}

pub fn apply_changes(file_path: &str, operations: &[ChangeOp]) -> Result<(), Box<dyn Error>> {
    if operations.is_empty() {
        return Ok(());
    }

    let full_path = resolve_diff_path(file_path)?;
    let original_content = std::fs::read_to_string(&full_path)?;
    let has_trailing_newline = original_content.ends_with('\n');
    let lines: Vec<String> = original_content.lines().map(|s| s.to_string()).collect();

    let result_lines = apply_operations(&lines, operations);

    let mut result = result_lines.join("\n");
    if has_trailing_newline {
        result.push('\n');
    }
    std::fs::write(&full_path, result)?;

    Ok(())
}

pub fn check_rebase_needed() -> Result<Option<String>, Box<dyn Error>> {
    // Check if we're in a git repository
    let status = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()?;

    if !status.status.success() {
        return Ok(None);
    }

    // Get current branch name
    let branch_output = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()?;

    if !branch_output.status.success() {
        return Ok(None);
    }

    let current_branch = String::from_utf8_lossy(&branch_output.stdout)
        .trim()
        .to_string();

    // Check if branch has an upstream and get its name
    let upstream_output = match Command::new("git")
        .args([
            "rev-parse",
            "--abbrev-ref",
            &format!("{}@{{u}}", current_branch),
        ])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Ok(None), // No upstream configured
    };

    let upstream_name = String::from_utf8_lossy(&upstream_output.stdout)
        .trim()
        .to_string();

    // Check branch status relative to upstream
    let status_output = Command::new("git").args(["status", "-sb"]).output()?;
    let status_text = String::from_utf8_lossy(&status_output.stdout).to_string();

    // Check for diverged state (both ahead and behind)
    if status_text.contains("ahead") && status_text.contains("behind") {
        return Ok(Some(format!(
            "Your branch '{}' has diverged from '{}'.\nConsider rebasing to integrate changes cleanly.",
            current_branch, upstream_name
        )));
    }

    // Check for behind-only state
    if status_text.contains("[behind") {
        return Ok(Some(format!(
            "Your branch '{}' is behind '{}'. A rebase is recommended.",
            current_branch, upstream_name
        )));
    }

    Ok(None)
}

pub fn perform_rebase(upstream: &str) -> Result<bool, Box<dyn Error>> {
    if has_uncommitted_changes()? {
        return Err(
            "Cannot rebase: you have uncommitted changes. Please commit or stash them first."
                .into(),
        );
    }

    let output = Command::new("git").args(["rebase", upstream]).output()?;

    if !output.status.success() {
        // Abort the failed rebase to leave the repo in a clean state
        let _ = Command::new("git").args(["rebase", "--abort"]).output();
        return Ok(false);
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── extract_left_label / extract_right_label ────────────────────────

    #[test]
    fn left_label_from_range() {
        assert_eq!(extract_left_label("main..feature"), "main");
    }

    #[test]
    fn right_label_from_range() {
        assert_eq!(extract_right_label("main..feature"), "feature");
    }

    #[test]
    fn left_label_no_dots_returns_input() {
        // No ".." means the whole string is the left side
        assert_eq!(extract_left_label("--cached"), "--cached");
    }

    #[test]
    fn right_label_no_dots_returns_default() {
        // No ".." means there is no right side
        assert_eq!(extract_right_label("--cached"), "Target");
    }

    #[test]
    fn labels_with_empty_sides() {
        // "..feature" → left side is empty → default
        assert_eq!(extract_left_label("..feature"), "Base");
        // "main.." → right side is empty → default
        assert_eq!(extract_right_label("main.."), "Target");
    }

    #[test]
    fn labels_trim_whitespace() {
        assert_eq!(extract_left_label(" main .. feature "), "main");
        assert_eq!(extract_right_label(" main .. feature "), "feature");
    }

    // ── parse_diff_output: metadata skipping ────────────────────────────

    #[test]
    fn parse_skips_rename_metadata() {
        let diff = "\
diff --git a/old.rs b/new.rs
similarity index 95%
rename from old.rs
rename to new.rs
index abc..def 100644
--- a/old.rs
+++ b/new.rs
@@ -1,3 +1,3 @@
 fn main() {
-    old();
+    new();
 }
";
        let changes = parse_diff_output(diff).unwrap();
        let (base, head) = changes.get("new.rs").expect("file should be present");
        // Only actual diff lines should be present, no metadata leaking as context
        assert!(
            !base
                .iter()
                .any(|(_, l)| l.contains("similarity") || l.contains("rename")),
            "metadata leaked into base lines: {:?}",
            base
        );
        assert!(
            !head
                .iter()
                .any(|(_, l)| l.contains("similarity") || l.contains("rename")),
            "metadata leaked into head lines: {:?}",
            head
        );
    }

    #[test]
    fn parse_skips_no_newline_marker() {
        let diff = "\
diff --git a/file.rs b/file.rs
index abc..def 100644
--- a/file.rs
+++ b/file.rs
@@ -1,2 +1,2 @@
-old line
\\ No newline at end of file
+new line
\\ No newline at end of file
";
        let changes = parse_diff_output(diff).unwrap();
        let (base, head) = changes.get("file.rs").expect("file should be present");
        assert!(
            !base.iter().any(|(_, l)| l.contains("No newline")),
            "no-newline marker leaked into base lines: {:?}",
            base
        );
        assert!(
            !head.iter().any(|(_, l)| l.contains("No newline")),
            "no-newline marker leaked into head lines: {:?}",
            head
        );
    }

    #[test]
    fn parse_keeps_content_that_looks_like_metadata() {
        let diff = "\
diff --git a/q.sql b/q.sql
index abc1234..def5678 100644
--- a/q.sql
+++ b/q.sql
@@ -1,4 +1,3 @@
 x
--- sql comment
----
+++ counter
 y
@@ -10 +9 @@ fn context()
-old
+new
diff --git a/b.txt b/b.txt
index abc1234..def5678 100644
--- a/b.txt
+++ b/b.txt
@@ -0,0 +1 @@
+b
";
        let line = |n: usize, s: &str| (n, s.to_string());
        let changes = parse_diff_output(diff).unwrap();

        let (base, head) = &changes["q.sql"];
        assert_eq!(
            *base,
            [
                line(1, " x"),
                line(2, "--- sql comment"),
                line(3, "----"),
                line(4, " y"),
                line(10, "-old"),
            ]
        );
        assert_eq!(
            *head,
            [
                line(1, " x"),
                line(2, "+++ counter"),
                line(3, " y"),
                line(9, "+new"),
            ]
        );

        let (base, head) = &changes["b.txt"];
        assert!(base.is_empty());
        assert_eq!(*head, [line(1, "+b")]);
    }

    #[test]
    fn parse_skips_binary_files_line() {
        let diff = "\
diff --git a/image.png b/image.png
Binary files a/image.png and b/image.png differ
";
        let changes = parse_diff_output(diff).unwrap();
        // Binary file should have entry but no content lines
        if let Some((base, head)) = changes.get("image.png") {
            assert!(base.is_empty());
            assert!(head.is_empty());
        }
        // Or no entry at all — both are acceptable
    }

    // ── parse_diff: file names and incomplete input ─────────────────────

    #[test]
    fn file_names_from_headers() {
        for (header, name) in [
            ("a/src/x.rs b/src/x.rs", "src/x.rs"),
            ("a/sp ace.txt b/sp ace.txt", "sp ace.txt"),
            ("a/x b/x b/x b/x", "x b/x"),
            // diff.mnemonicPrefix
            ("i/src/x.rs w/src/x.rs", "src/x.rs"),
            // diff.noprefix
            ("x.rs x.rs", "x.rs"),
            ("b/x.rs b/x.rs", "b/x.rs"),
            ("sp ace.txt sp ace.txt", "sp ace.txt"),
            // Quoted names
            (r#""a/t\t\303\251.txt" "b/t\t\303\251.txt""#, "t\té.txt"),
            (r#""d/q\"q.txt" "d/q\"q.txt""#, "d/q\"q.txt"),
            (r#"a/plain.txt "b/\303\251.txt""#, "é.txt"),
            // Renames
            ("a/old.rs b/new.rs", "new.rs"),
        ] {
            assert_eq!(file_name_from_header(header), name, "{}", header);
        }
    }

    #[test]
    fn parse_takes_new_name_of_rename_without_prefix() {
        let diff = "\
diff --git src/old.rs src/new.rs
similarity index 100%
rename from src/old.rs
rename to src/new.rs
";
        let parsed = parse_diff(diff);
        assert!(parsed.complete);
        assert!(parsed.files.contains_key("src/new.rs"));
    }

    #[test]
    fn parse_colored_diff() {
        let diff = "\
\x1b[1mdiff --git a/x b/x\x1b[m
\x1b[1mindex c1b0730..e25f181 100644\x1b[m
\x1b[1m--- a/x\x1b[m
\x1b[1m+++ b/x\x1b[m
\x1b[36m@@ -1 +1 @@\x1b[m
\x1b[31m-x\x1b[m
\x1b[36m\\ No newline at end of file\x1b[m
\x1b[32m+\x1b[m\x1b[32my\x1b[m\x1b[41m  \x1b[m
\x1b[36m\\ No newline at end of file\x1b[m
";
        let parsed = parse_diff(diff);
        assert!(parsed.complete);
        let (base, head) = &parsed.files["x"];
        assert_eq!(*base, [(1, "-x".to_string())]);
        assert_eq!(*head, [(1, "+y".to_string())]);
    }

    #[test]
    fn parse_joins_both_parts_of_a_type_change() {
        let diff = "\
diff --git a/x b/x
deleted file mode 100644
index 5626abf..0000000
--- a/x
+++ /dev/null
@@ -1 +0,0 @@
-one
diff --git a/x b/x
new file mode 120000
index 0000000..1de5659
--- /dev/null
+++ b/x
@@ -0,0 +1 @@
+target
";
        let parsed = parse_diff(diff);
        assert!(parsed.complete);
        let (base, head) = &parsed.files["x"];
        assert_eq!(*base, [(1, "-one".to_string())]);
        assert_eq!(*head, [(1, "+target".to_string())]);
    }

    const ONE_FILE: &str = "\
diff --git a/x b/x
index 5626abf..f719efd 100644
--- a/x
+++ b/x
@@ -1 +1 @@
-one
+two
";

    #[test]
    fn parse_is_complete_for_single_commits() {
        let show = format!("commit abc\nAuthor: t\n\n    msg\n\n{}", ONE_FILE);
        assert!(parse_diff(&show).complete);
        let patch = format!("From abc\nSubject: x\n---\n{}-- \n2.54.0\n\n", ONE_FILE);
        assert!(parse_diff(&patch).complete);
        assert!(parse_diff(&format!("{}{}", ONE_FILE, ONE_FILE.replace("/x", "/y"))).complete);
    }

    #[test]
    fn parse_is_incomplete_when_something_would_be_lost() {
        let other = ONE_FILE.replace("/x", "/y");
        for input in [
            // git log -p, also with a custom format
            format!("commit abc\n\n{}\ncommit def\n\n{}", ONE_FILE, other),
            format!("abc msg\n{}def msg\n{}", ONE_FILE, other),
            format!("commit abc\n\n    merge\n\ncommit def\n\n{}", ONE_FILE),
            // The same file twice
            format!("{}{}", ONE_FILE, ONE_FILE),
            // A mailbox with several patches
            format!("{}-- \n2.54.0\n\nFrom def\n{}", ONE_FILE, other),
            // An unresolved conflict
            format!(
                "diff --cc c\nindex 1,2..0\n@@@ -1,1 -1,1 +1,2 @@@\n++x\n{}",
                ONE_FILE
            ),
            // Submodules with diff.submodule=log
            format!("{}Submodule sub 1..2:\n  > msg\n", ONE_FILE),
        ] {
            assert!(!parse_diff(&input).complete, "{}", input);
        }
    }

    #[test]
    fn piped_input_is_only_accepted_if_it_can_be_shown() {
        assert_eq!(parse_piped_diff(ONE_FILE).unwrap().len(), 1);
        // An empty diff means no changes
        assert!(parse_piped_diff("").unwrap().is_empty());
        assert!(parse_piped_diff("* main\n  feature\n").is_none());
        assert!(parse_piped_diff(&format!("{}{}", ONE_FILE, ONE_FILE)).is_none());
    }

    // ── diff_ref_to_working_tree ────────────────────────────────────────

    /// Temporary git repository, removed on drop.
    struct TestRepo(PathBuf);

    impl TestRepo {
        fn new(name: &str, init_args: &[&str]) -> Self {
            let dir = std::env::temp_dir().join(format!("giff-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let repo = TestRepo(dir);
            repo.git(&[&["init", "-q", "-b", "main"], init_args].concat());
            repo
        }

        fn git(&self, args: &[&str]) {
            let output = Command::new("git")
                .current_dir(&self.0)
                .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {:?}: {:?}", args, output);
        }

        fn write(&self, file: &str, content: &str) {
            std::fs::write(self.0.join(file), content).unwrap();
        }

        /// Added lines per file, as shown when comparing against `reference`.
        fn added(&self, reference: &str, file: &str) -> Vec<String> {
            let output = diff_ref_to_working_tree(&self.0, reference).unwrap();
            let changes = parse_diff_output(&output).unwrap();
            let Some((_, head)) = changes.get(file) else {
                return Vec::new();
            };
            head.iter()
                .filter(|(_, l)| l.starts_with('+'))
                .map(|(_, l)| l.clone())
                .collect()
        }
    }

    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn new_repo_shows_staged_and_unstaged_changes() {
        let repo = TestRepo::new("unborn", &[]);
        repo.write("out.txt", "staged\n");
        repo.git(&["add", "."]);
        assert_eq!(repo.added("HEAD", "out.txt"), ["+staged"]);
        assert_eq!(repo.added("main", "out.txt"), ["+staged"]);

        repo.write("out.txt", "staged\nunstaged\n");
        assert_eq!(repo.added("HEAD", "out.txt"), ["+staged", "+unstaged"]);
    }

    #[test]
    fn new_repo_supports_sha256() {
        let repo = TestRepo::new("sha256", &["--object-format=sha256"]);
        repo.write("out.txt", "staged\n");
        repo.git(&["add", "."]);
        assert_eq!(repo.added("HEAD", "out.txt"), ["+staged"]);
    }

    #[test]
    fn new_repo_still_rejects_unknown_refs() {
        let repo = TestRepo::new("unknown-ref", &[]);
        assert!(diff_ref_to_working_tree(&repo.0, "nope").is_err());
    }

    #[test]
    fn repo_with_commits_shows_staged_and_unstaged_changes() {
        let repo = TestRepo::new("committed", &[]);
        repo.write("a.txt", "one\n");
        // A file named HEAD must not make the revision ambiguous
        repo.write("HEAD", "x\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", "init"]);
        assert!(repo.added("HEAD", "a.txt").is_empty());

        repo.write("a.txt", "one\nstaged\n");
        repo.git(&["add", "."]);
        repo.write("a.txt", "one\nstaged\nunstaged\n");
        assert_eq!(repo.added("HEAD", "a.txt"), ["+staged", "+unstaged"]);
    }

    #[test]
    fn user_config_does_not_hide_changes() {
        let repo = TestRepo::new("config", &[]);
        repo.write("é.txt", "one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", "init"]);
        repo.write("é.txt", "two\n");
        assert_eq!(repo.added("HEAD", "é.txt"), ["+two"]);

        for (key, value) in [
            ("diff.mnemonicPrefix", "true"),
            ("diff.noprefix", "true"),
            ("diff.external", "true"),
        ] {
            repo.git(&["config", key, value]);
            assert_eq!(repo.added("HEAD", "é.txt"), ["+two"], "{}", key);
        }
    }

    // ── comparing paths ─────────────────────────────────────────────────

    #[test]
    fn references_win_over_paths() {
        let repo = TestRepo::new("paths-or-refs", &[]);
        repo.write("a.txt", "one\n");
        repo.write("main", "a file named like the branch\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", "init"]);
        assert!(are_paths_in(&repo.0, "a.txt", "main"));
        assert!(are_paths_in(&repo.0, "/dev/null", "a.txt"));
        assert!(!are_paths_in(&repo.0, "main", "main"));
        assert!(!are_paths_in(&repo.0, "main", "HEAD"));
        assert!(!are_paths_in(&repo.0, "a.txt", "missing.txt"));
    }

    #[test]
    fn compares_files_like_difftool_passes_them() {
        let repo = TestRepo::new("difftool", &[]);
        std::fs::create_dir(repo.0.join("git-blob-1")).unwrap();
        repo.write("git-blob-1/x.rs", "one\n");
        std::fs::create_dir(repo.0.join("src")).unwrap();
        repo.write("src/x.rs", "two\n");
        // git difftool sets GIT_EXTERNAL_DIFF, which works like this option
        repo.git(&["config", "diff.external", "true"]);
        repo.git(&["config", "diff.noprefix", "true"]);

        let compare = |from: &str, to: &str| changes_between_paths_in(&repo.0, from, to);
        let old = repo.0.join("git-blob-1/x.rs");
        let old = old.to_str().unwrap();

        let (files, left, right) = compare(old, "src/x.rs").unwrap();
        assert_eq!((left.as_str(), right.as_str()), ("x.rs", "src/x.rs"));
        let (base, head) = &files["src/x.rs"];
        assert_eq!(*base, [(1, "-one".to_string())]);
        assert_eq!(*head, [(1, "+two".to_string())]);

        // A deleted and an added file
        let (files, _, _) = compare(old, "/dev/null").unwrap();
        assert!(files["x.rs"].1.is_empty());
        let (files, _, _) = compare("/dev/null", "src/x.rs").unwrap();
        assert!(files["src/x.rs"].0.is_empty());

        let (files, left, right) = compare(old, old).unwrap();
        assert!(files.is_empty());
        assert_eq!(
            (left.as_str(), right.as_str()),
            ("x.rs (old)", "x.rs (new)")
        );
        assert!(compare(old, "missing.txt").is_err());
    }

    #[test]
    fn compares_directories_with_names_relative_to_them() {
        let repo = TestRepo::new("dir-diff", &[]);
        for dir in ["git-difftool.1/left/sub", "git-difftool.1/right/sub"] {
            std::fs::create_dir_all(repo.0.join(dir)).unwrap();
        }
        repo.write("git-difftool.1/left/sub/a", "one\n");
        repo.write("git-difftool.1/right/sub/a", "two\n");
        repo.write("git-difftool.1/left/gone", "completely different\n");
        repo.write("git-difftool.1/right/new", "x\n");

        let root = repo.0.to_str().unwrap();
        for (left, right) in [
            // With a trailing slash, like git difftool --dir-diff
            (
                format!("{}/git-difftool.1/left/", root),
                format!("{}/git-difftool.1/right/", root),
            ),
            (
                "git-difftool.1/left".to_string(),
                "git-difftool.1/right".to_string(),
            ),
        ] {
            let (files, left, right) = changes_between_paths_in(&repo.0, &left, &right).unwrap();
            let mut names: Vec<_> = files.keys().map(String::as_str).collect();
            names.sort_unstable();
            assert_eq!(names, ["gone", "new", "sub/a"]);
            assert_eq!((left.as_str(), right.as_str()), ("left", "right"));
        }
    }
}
