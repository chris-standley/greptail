# Greptail

A portable desktop app for macOS and Windows that searches across many files
(grep) and follows growing log files (tail), with highlighting rules, alerts
and export, in one window that works the same on both systems.

## Portable by design

Greptail is a single self-contained executable written in Rust with the
[egui](https://github.com/emilk/egui) toolkit. Nothing needs to be installed on
the machine it runs on: no .NET, Java, Node, Python, WebView or Visual C++
redistributable. Copy it to a server or a USB stick and run it.

- **Windows:** `greptail.exe` (x64). The C runtime is linked statically.
- **macOS:** `Greptail.app` (universal, Apple Silicon and Intel, macOS 11+).
  It is ad-hoc signed but not notarized, so the first time you open it,
  right-click it and choose **Open**, or run
  `xattr -dr com.apple.quarantine Greptail.app`.

## Safe on live servers, fine with huge files

- **Never gets in a logger's way.** Greptail only reads. Files are opened
  with full sharing (on Windows: read, write and delete), so the program
  writing a log can keep writing, rename it, or delete it while Greptail is
  reading it. Followed files are opened for each read and closed straight
  after, never held open, and files are never memory-mapped.
- **Huge files are streamed, never loaded whole.** Searching reads each file
  through a small buffer; Tail starts from the last 64 MB and counts the
  lines before it as it goes; the viewer keeps only the lines around the
  match. Line numbers stay right in multi-GB files.
- **Runaway lines can't use up memory.** A line is kept up to 1 MB in Tail
  and the viewer; a file with no line breaks at all is skipped by a search
  (and listed as unreadable) rather than read into memory.
- **Memory stays bounded.** A search stops at 1,000,000 lines or about
  256 MB of results, a Tail tab keeps at most about 128 MB of lines, and
  the viewer about 64 MB. If Tail falls far behind a fast log, or the file
  is replaced by a big one, it jumps to the last 64 MB instead of reading
  it all.
- **Gentle on the machine.** A search uses at most half the processors, and
  searches, Tail and the viewer run at background priority (on Windows also
  for disk), so the services on a server come first. Live searches check
  less often when the folder is big. **Stop** ends a search straight away,
  even in the middle of a huge file or archive.
- **Reads, never runs.** Greptail has no network access and never extracts
  archives to disk. Double-clicking a script or program in the results
  (such as a .bat, .ps1, .exe or .sh) opens it as text in Notepad or
  TextEdit rather than with its default app, which could run it. CSV
  exports put a `'` before cells that start with `=`, `+`, `-` or `@`, so
  a log line can't act as a spreadsheet formula.



**Settings…** (top right) holds the editor command and the **text
encoding** used for files without a byte-order mark: UTF-8 by default, or a
Windows code page (Western, Central European, Cyrillic, Greek, Turkish),
Shift_JIS, GBK, Big5 or EUC-KR for older logs.

**Alert sound** picks the sound for Alert rules (Windows system sounds, or
the built-in macOS sounds such as Ping or Glass); **Test** plays it.

**Text size** makes all text and controls smaller or larger (75% to 250%).
Ctrl + and Ctrl − (Cmd on a Mac) do the same anywhere, and Ctrl 0 resets.

Settings (search options, history, highlighting rules, open tabs,
editor, encoding, text size, alert sound, window size) are saved in the user's application data folder:
`%APPDATA%\Greptail\data` on Windows and
`~/Library/Application Support/Greptail` on macOS.

For **portable mode**, create an empty file named `greptail.ron` next to
`greptail.exe` (or next to `Greptail.app`). Greptail then keeps its settings
in that file instead, so the app and its settings travel together, for
example on a USB stick or a shared tools folder.

## Opening files from outside

Give Greptail files or a folder when it starts: files are followed in a new
tab, and a folder becomes the folder to search.

```
greptail app.log other.log
greptail D:\logs
```

On Windows that also covers **Open with > Greptail** in Explorer and dropping
files onto `greptail.exe`. On a Mac, use `open -a Greptail --args app.log`
from Terminal, or drop files onto the window (Finder's **Open With** isn't
supported yet). Each of these starts a new window.

## Download

To get the latest build, open **Actions > Build > Run workflow** on GitHub and
run it on `main`; the Windows and macOS files are attached to that run as
artifacts. Tagging a commit `vX.Y.Z` builds both and publishes a GitHub
release with them. Pull requests and pushes to `main` only run the Linux
checks (tests, plus lint for the Windows and macOS code) to save Actions
minutes.

## Building from source

Install Rust (https://rustup.rs), then:

```sh
cargo run --release
```

## Features

Everything happens in one window with one row of tabs. **+** (or Ctrl+T)
opens a new tab and Ctrl+W closes one. Every tab has the same form: with
search text it searches the files (🔍), and with no search text it follows
the files the form picks out as they grow (📄). So to tail a log, pick it
with **File…** (the folder and file name are filled in for you) and leave
**Search for** empty; type text to search it instead, and clear the text to
go back to following it. **Highlighting…**, next to Wrap above the lines,
edits the colours and alerts that every tab uses. A tab that got new lines
while you were looking at another one turns bold.

### Searching (grep)

The form reads from the top down: where to search (folder, subfolders,
inside .gz and .zip), which files (name patterns, then size and date, folded
away until you need them), then what to search for and how.

Results update as you type: change the text, the folder, the file names or
any option and the search runs again by itself a moment after you stop.
Enter (or F5) runs it again straight away, which also picks up files that
changed since. There is no Search button.

- Search one or more folders (separate them with `;`) or single files.
- Plain text or regular expression; match case; whole word; list the lines
  that do *not* match.
- **Live** (on by default): once a search has finished, it keeps going.
  Lines added to the searched files that match are added to the results
  (checked every second), new files that appear in the folders are searched
  too, and a file that is truncated or replaced is searched again from the
  top. Highlighting rules with **Alert** beep for new matches. Untick **Live**
  to freeze the results. Files inside .gz and .zip aren't watched.
- Run several searches side by side, each in its own tab; they share the
  search history and saved searches.
- **Only lines also containing** a second text, **and not containing** a
  third: for example `timeout`, also containing `db01`, not containing
  `retry`. Both texts use the same Regex, Case and Whole word settings, and
  the second one is highlighted too.
- File name patterns to include (`*.log;*.txt`) and to exclude, which also
  skips whole folders by name (`archive;*.gz`). Patterns ignore case.
- **Size and date** (click to unfold): only search files larger or smaller than a size (`500KB`, `2MB`) or
  modified within a time (`30m`, `12h`, `7d`).
- The ▾ buttons list the last 20 search texts, folders and file patterns.
- **Saved searches** keeps named searches (text, folders, file names, limits
  and options). Pick one to fill in the form; saving under an existing name
  replaces it.
- Searches every file, including hidden and git-ignored ones, using all CPU
  cores. Binary files are skipped. UTF-16 files with a byte-order mark are
  decoded.
- **Search inside .gz and .zip**: search compressed logs too. Patterns apply to
  the files inside: `*.log` matches `app.log.gz` and `logs.zip/app.log`.
- **Context lines**: show up to 20 lines before and after each match; they
  are dimmed and not counted as matches.
- Matches are highlighted. The file list shows each file's match count; click
  a file to show only its lines.
- Right-click a line to copy it or its path, open the file, or show it in
  Finder/Explorer.
- **Highlighting rules** (the *Highlighting…* button) colour whole lines that
  match a text or regex. The first matching rule wins.
  **Export…** saves them to a `.greptail-rules` file to share with the team;
  **Import…** adds the rules from such a file, skipping ones you already have.
- Sort the file list by name, most matches, or newest first (the menu above
  the list).
- **List files without a match** lists the text files that don't contain the
  text at all (binary files are skipped), ready to copy or save from Export.
- Right-click a result or a file in the list > **Follow file** to watch that
  file grow.
- **Within results** narrows the table to the lines that contain a text or
  regex (or don't) without searching again.
- **Export** the shown results (all files or the file selected in the list,
  narrowed by Within results)
  as `file:line:text` (context lines as `file-line-text`), CSV with a
  match/context Type column, or just the lines, or copy them to the clipboard.
  Lines longer than 4 KB are cut.
- **List of files**: copy or save the paths of the files with matches
  (Export menu, or right-click *All files*).
- At most 1,000,000 matching lines are kept per search.

Double-click a line (or right-click > *Open in editor at line N*) to open the
file at that line in your editor. Set the editor command in **Settings…**,
for example `code -g {file}:{line}` or
`"C:\Program Files\Notepad++\notepad++.exe" -n{line} "{file}"`.
Without one, files open in their default app.

Click a result to open the file around it in the viewer under the table: the
line is marked, with the lines before and after it, and you can scroll
through the rest of the file (up to 50,000 lines either side; files inside
.gz and .zip too). Matches are highlighted, and you can select and copy text
there; line numbers are left out when you copy. **Back to match** scrolls
back to the line. **Hide** (or untick **Show file** above the results) hides
the viewer so the results fill the tab; the choice is remembered.

**Wrap** (in search and file tabs) wraps long lines instead of cutting them off.

### Following files (tail)

- Leave **Search for** empty and pick files: **File…** (choose one or more),
  a file path typed into **In folder**, or file names such as `*.log` that
  narrow the folder down (up to 20 files). A bare folder is not followed:
  that is for searching. New files that match turn up within a few seconds.
- Several files get a tab each under the form, plus **All files**, which
  interleaves their new lines as they arrive.
- Dropping files onto the window follows them in a new tab; dropping a
  folder puts it in **In folder**. Tabs reopen the next time Greptail starts.
- New lines show up within a quarter of a second, and the view stays at the
  end while **Follow** is on (scroll up to read back; scroll to the end to
  resume).
- Truncated or replaced (rotated) files are reloaded from the start, so a
  log that is renamed to `app.log.0` and started again keeps being followed.
  Files that don't exist yet are picked up when they appear. UTF-16 is
  decoded.
- Numbered logs: open `app.log.3` and the tab moves on to `app.log.4` (or any
  higher number) once that becomes the newest file in the folder. Opening an
  older numbered file doesn't jump to a newer one that is already there.
- Big files: only the last 64 MB is loaded at first, and at most 1,000,000
  lines are kept per file; line numbers stay correct.
- **Find, filter and jump to** (above the lines) unfolds the row with
  Find, Filter and Jump to line; it is folded away until you need it, and
  Ctrl+F or Ctrl+G unfold it too. It stays open while a filter is in use.
- **Filter** a file down to the lines that contain a text or regex, or to
  the lines that don't. New lines are filtered as they arrive.
- **All files** interleaves new lines from every followed file as they
  arrive, with a File column (closed, it comes back with the All files
  button). Filter, Find, highlighting and double-click work there too.
- **Jump to line** (Ctrl+G) goes to a line number.
- **Find** jumps to the next/previous matching line (Enter or F3, with Shift
  to go back) and highlights the matches. Finding turns Follow off so the
  view stays put.
- The same highlighting rules as searches. Tick **Alert** on a rule to beep when
  a new line matches. A tab with an alert you haven't seen turns red; a tab
  with new lines turns bold. **Mute alerts** silences one file.

### Keyboard

Ctrl on Windows, Cmd on a Mac.

| Keys | Searching | Following |
| --- | --- | --- |
| Ctrl+T, Ctrl+W | New tab, close tab | New tab, close tab |
| Ctrl+F | Go to the search box | Go to the Find box |
| Enter / F5 | Search again now | Find next (Enter in Find) |
| Esc | Stop the search | |
| F3, Shift+F3 | | Next / previous match |
| Ctrl+G | | Go to line |
| ↑ ↓ | Move the selection | |
| Ctrl+C | Copy the selected line | Copy the selected line |
| Ctrl + / − / 0 | Text size | Text size |
| Double-click | Open in editor at the line | Open in editor at the line |

More features are listed in `CHANGELOG.md` as they are finished.

## Contributing

Bug reports and pull requests are welcome. Please run `cargo test` and
`cargo clippy --all-targets` before opening a pull request.

## License

Greptail is source-available under the
[GNU GPL version 3](COPYING) with the
[Commons Clause](https://commonsclause.com/) condition added (see
[LICENSE](LICENSE)). In plain words:

- **Use it for free**, at home or at work, including in a business.
- **Change it** as you like.
- **Share your changes:** if you give a changed version to anyone else, you
  must give them its full source code under the same license.
- **Don't sell it:** you may not sell Greptail, or a product or service
  whose value comes mainly from it.

Contributions are accepted under the same license.
