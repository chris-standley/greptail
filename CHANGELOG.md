# Changelog

## Unreleased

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
