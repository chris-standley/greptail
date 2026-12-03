# Changelog

## Unreleased

- Fixed: the edge joining the shown tab to the page was drawn on top of
  the Settings and Highlighting windows.

## 0.1.0 (first release)

- Following files: the Find, Filter and Jump to line row is folded away
  under a **Find, filter and jump to** button; Ctrl+F and Ctrl+G unfold it.
- The tabs along the top look like tabs: boxes with rounded tops, the one
  shown joined to the page under it, each with its own ×.
- One kind of tab. With no search text a tab follows the files its form
  picks out (tail); with text it searches them. Pick files with the new
  **File…** button (fills in the folder and file names), type a file path,
  or narrow a folder with file names (up to 20 files). Several files get a
  tab each plus All files. Replaces the separate file tabs and Open file….
- The top bar is now just the tabs, a **+** for a new tab (Ctrl+T; Ctrl+W
  closes) and Settings. **Highlighting…** moved next to Wrap above the
  lines. The Search button is gone: searches run as you type, and Enter or
  F5 runs one again at once.
- All tabs are remembered between runs, not just the last search. Files
  followed with an older version come back as a tab.
- Searches run by themselves as you change the text, folder, file names or
  options, a moment after you stop typing. Search (or Enter) runs it again
  at once. History records a search once it has stayed put for 2 seconds.
- Grep: Hide the file viewer under the results (Hide button, or Show file
  above the results); remembered between runs.
- Grep: copying from the file viewer leaves out the line numbers.
- Looks more at home: the system's own fonts (San Francisco and SF Mono or
  Menlo on a Mac, Segoe UI and Cascadia Mono or Consolas on Windows), light
  or dark following the system setting, the system's blue for selections,
  and spacing and rounded corners closer to native controls. Selected lines
  are drawn in white so they stay readable in light mode.
- Security and safety audit for production servers: memory caps on search
  results (about 256 MB), each Tail tab (about 128 MB) and the viewer
  (about 64 MB); Tail jumps ahead instead of reading a huge burst, a
  replaced file or a big UTF-16 file whole; searches use at most half the
  processors and, with Tail and the viewer, run at background processor
  and disk priority; Stop works inside huge files and archives, and the
  viewer stops reading when you move on; live searches back off on big
  folders; regexes are limited in size and cache memory; scripts and
  programs are opened as text instead of with their default app; Explorer
  and Notepad are run from the Windows folder with quoted paths; CSV export
  guards against spreadsheet formulas; CI runs cargo audit.
- Live searches on Windows now see new lines in logs another program still
  has open (the size is asked of the file, not the folder listing).
- Safety on production logs and huge files: Tail and the viewer cut lines
  at 1 MB; the viewer streams UTF-16 files and .zip members instead of
  reading them whole; a search gives up on a file with a line over 64 MB
  instead of holding it; live searches skip over a 64 MB run with no line
  break instead of re-reading it. Tests check that a writer can keep
  writing, rename and delete a file while it is open for reading.
- Search form reordered top-down: folder (with Include subfolders and
  Search inside .gz and .zip next to it), file names, size and date (folded
  away by default), then the search text and its options.
- Removed Recent and Newest in folder… (numbered logs still move on to the
  next file by themselves). Their saved lists are no longer used.
- One window instead of separate Grep and Tail modes: searches and followed
  files are tabs in one row. New search opens another search tab; searches
  share history and saved searches. The Wrap setting is shared.
- Grep: Live searches. After a search finishes, new matching lines in the
  searched files, and matches in new files, are added as they appear.
  Highlighting rules with Alert beep for them.
- Start Greptail with files (open in Tail) or a folder (the Grep folder):
  from a command line, Windows' Open with, or dropping files on the exe.
  Dropping a folder on the window sets the Grep folder.
- Grep: the pane under the results is now a file viewer, showing the lines
  around the selected match and the rest of the file to scroll through.
- Grep: Only lines also containing / and not containing, to combine texts.
- Grep and Tail: Wrap long lines. Remembered between runs.
- Tail: a numbered log such as `app.log.3` moves on to `app.log.4` (or any
  higher number) when that becomes the newest file. Logs renamed to `.0` and
  started again were already followed; this is now tested.
- CI: pull requests and pushes to main run only the Linux checks (now also
  linting the Windows and macOS code); the Windows and macOS builds run for
  release tags or when started by hand, to save Actions minutes.
- Highlighting rules: Export… to a `.greptail-rules` file and Import… to add
  rules from one, so a team can share the same colours and alerts.
- Grep: right-click a result or a file > Follow in Tail opens it in Tail.
- Settings: choose the alert sound (Windows system sounds, or macOS's
  built-in sounds) and play it with Test.
- Grep: List files without a match shows the text files that don't contain
  the text, instead of matching lines.
- Tail: Newest in folder… follows the newest file matching a pattern in a
  folder and moves to a newer one when it appears (checked every 2 s).
  Remembered between runs.
- Grep: sort the file list by name, most matches, or newest first.
  Remembered between runs.
- Grep: Saved searches menu to save the whole form under a name and fill it
  back in later. Remembered between runs.
- Shortcuts: Ctrl/Cmd+F goes to the Grep search box or the Tail Find box;
  F5 searches again; Esc stops a search. README lists every shortcut.
- Grep: "Within results" narrows the table to lines that contain a text or
  regex, or that don't, without searching again. Export, arrow keys and the
  status bar ("N lines shown") follow it.
- Tail: an "All files" tab shows new lines from every open file in the order
  they arrive, with the file name beside each line. It is remembered
  between runs.
- Settings: text size (75% to 250%), also changed with Ctrl/Cmd + and −,
  and remembered. Context lines moved up beside the file limits so the
  options fit on one line at larger sizes.
- Grep: copy or save the list of files with matches (Export menu, or
  right-click All files).
- Tail: a Recent menu lists the last 20 files followed.
- Tail: go to a line number (Ctrl+G or the Line box).
- Settings: choose the text encoding for files without a byte-order mark
  (UTF-8, Windows code pages 1250-1254, Shift_JIS, GBK, Big5, EUC-KR), for
  both Grep and Tail.
- Settings window with an editor command (e.g. `code -g {file}:{line}`).
  Double-click a line, or right-click > Open in editor at line N, to open
  the file at that line in Grep and Tail.
- Grep and Tail: the selected line is shown in full, wrapped, in a
  resizable pane under the list, where it can be read and partly copied.
- Portable mode: put an empty `greptail.ron` next to the app and settings
  are kept there instead of the user profile.
- Grep: optionally search inside .gz and .zip files. File name patterns
  apply to what's inside (app.log.gz counts as app.log; each file in a .zip
  is matched by its own name).
- Grep: show up to 20 context lines before and after each match, dimmed.
  Counts still count only matches. Exports mark context lines (`-` in text,
  a Type column in CSV).
- Grep: only search files larger or smaller than a size, or modified within
  a time (e.g. 12h, 7d).
- Grep: the last 20 search texts, folders and file name patterns are kept in
  ▾ menus beside their fields.
- Tail: Filter shows only the lines that contain a text or regex (or only
  those that don't), per file, and keeps applying to new lines.
- Tail: Find jumps to the next or previous line containing a text or regex
  (Enter, F3, Shift+F3) and highlights every match.
- Tail: follow several files at once in tabs, opened with Open file… or by
  dropping files on the window. New lines appear within a quarter second and
  the view follows the end. Handles truncated and replaced (rotated) files,
  UTF-16 files, and files that don't exist yet. Large files load only their
  last 64 MB, with correct line numbers. Open files are reopened next time.
- Tail: highlighting rules colour lines, and rules marked Alert beep when a
  new line matches (at most once a second). Tabs with unseen lines turn bold;
  tabs with an alert turn red. Alerts can be muted per file.
- Grep and Tail switch with the buttons at the top left.
- Highlighting rules: colour whole lines that match a text or regex, with
  text and background colours, ordering, enable/disable, and defaults for
  ERROR and WARN. Rules are remembered between runs.
- Grep: export the shown results as text (file:line:text), CSV, or matching
  lines only, or copy them to the clipboard.
- Grep: search one or more folders (or single files) for text or a regular
  expression, with match case, whole word, lines-not-matching and
  include-subfolders options, plus file name include/exclude patterns.
- Grep: results stream in while searching on all CPU cores and can be stopped.
  Matches are highlighted; a file list shows match counts and filters the
  table to one file.
- Grep: right-click a result to copy the line or path, open the file or show
  it in Finder/Explorer. Arrow keys move the selection; Ctrl/Cmd+C copies it.
- Grep: reads UTF-8 and UTF-16 (with BOM) files; skips binary files; lists
  files that could not be read.
- Search settings are remembered between runs.
- Project skeleton: empty window, CI builds for Windows and macOS.
