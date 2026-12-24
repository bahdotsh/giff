<div align="center">

# giff

**A terminal UI for git diffs with interactive rebase support.**

[![CI](https://github.com/bahdotsh/giff/actions/workflows/ci.yml/badge.svg)](https://github.com/bahdotsh/giff/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/giff.svg)](https://crates.io/crates/giff)
[![License](https://img.shields.io/crates/l/giff.svg)](LICENSE)

![giff demo](assets/demo.gif)

</div>

---

## Features

- **Side-by-side & unified diffs** — toggle between layouts with a single key
- **Syntax highlighting** — language-aware coloring for 130+ languages via syntect
- **Dark & light themes** — built-in themes with full customization through config
- **Interactive rebase** — accept or reject individual changes, then commit
- **Works with git** — use it as git's pager or difftool
- **Rebase detection** — notifies you when your branch is behind or has diverged
- **Vim-style navigation** — keyboard-first with mouse scroll support
- **Help overlay** — press `?` anywhere to see all keybindings in context
- **Configurable** — persistent settings via `~/.config/giff/config.toml`

### Syntax highlighting

![Rust syntax highlighting](assets/syntax-highlight.png)

### Unified view

![Unified diff view](assets/unified-view.png)

### Light theme

![Light theme](assets/light-theme.png)

### Help overlay

![Help overlay](assets/help-overlay.png)

## Install

```bash
cargo install giff
```

Or build from source:

```bash
git clone https://github.com/bahdotsh/giff.git
cd giff && cargo build --release
```

## Usage

```bash
giff                        # uncommitted changes (staged and unstaged) vs HEAD
giff main feature-branch    # diff between two refs
giff main                   # diff ref against working tree
giff --theme light          # override theme
giff -d "--stat"            # pass custom git diff args
giff --auto-rebase          # auto-rebase if behind upstream
giff old.txt new.txt        # compare two files or directories
git diff | giff             # show a diff piped in
giff --stdin < my.patch     # show a diff from a file
```

## Git integration

### As pager

```bash
git config --global pager.diff giff
git config --global pager.show giff   # optional
```

`git diff` then opens in giff. Run `git --no-pager diff` to skip it once.

`core.pager = giff` works as well, but applies to every git command. Output that giff cannot show in full, such as `git log`, `git diff --word-diff` or a merge conflict, opens in `less` as usual. For `git show`, giff shows the changes without the commit message.

### As difftool

```ini
[diff]
  tool = giff
[difftool]
  prompt = false
[difftool "giff"]
  cmd = giff \"$LOCAL\" \"$REMOTE\"
```

`git difftool` opens the changed files one after another. To see them all at once, use `git difftool --dir-diff --no-symlinks`. Without `--no-symlinks`, git may pass links to your files, which show up as fully replaced.

Rebase mode is not available for piped diffs and compared files.

## Keybindings

### Diff mode

| Key | Action |
|---|---|
| `j` / `k` | Navigate down / up |
| `PageDown` / `PageUp` | Page down / up |
| `Home` / `End` | Jump to first / last item |
| `Tab` | Toggle focus between file list and diff |
| `h` / `l` | Scroll diff left / right (`h` at the left edge focuses the file list, `l` focuses the diff) |
| `u` | Toggle unified / side-by-side view |
| `t` | Toggle dark / light theme |
| `r` | Enter rebase mode |
| `?` | Show help |
| `q` / `Esc` | Quit |

### Rebase mode

| Key | Action |
|---|---|
| `j` / `k` | Next / previous change |
| `a` / `x` | Accept / reject change |
| `n` / `p` | Next / previous file with changes |
| `c` | Commit accepted changes |
| `?` | Show help |
| `Esc` | Cancel rebase |

### Mouse

Scroll wheel works in both the file list and diff panes. Horizontal scrolling (touchpad or tilt wheel) scrolls the diff sideways.

## Configuration

`~/.config/giff/config.toml`

```toml
theme = "your_custom_theme_name"

[themes.your_custom_theme_name]
base = "dark"
accent = "#89b4fa"
fg_added = "#a6e3a1"
fg_removed = "#f38ba8"
```

See the built-in dark and light themes in [`src/ui/theme.rs`](src/ui/theme.rs) for all available color keys.

## Contributing

Contributions welcome — feel free to open an issue or submit a PR.

## License

[MIT](LICENSE) or [Unlicense](LICENSE), at your option.
