//! Hand files to the operating system: open with the default app or the
//! configured editor, or reveal in Finder / Explorer.

use std::path::Path;
use std::process::Command;
use std::sync::RwLock;

use eframe::egui;

/// The editor command from Settings, such as `code -g {file}:{line}`.
static EDITOR: RwLock<String> = RwLock::new(String::new());

pub fn set_editor(cmd: &str) {
    let mut e = EDITOR.write().unwrap_or_else(|e| e.into_inner());
    if *e != cmd {
        *e = cmd.to_owned();
    }
}

pub fn editor_configured() -> bool {
    !EDITOR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trim()
        .is_empty()
}

/// Opens `path` at `line` in the configured editor, or with the default app
/// if no editor is set. Problems are shown in a window.
pub fn open_at_line(ctx: &egui::Context, path: &Path, line: u64) {
    let cmd = EDITOR.read().unwrap_or_else(|e| e.into_inner()).clone();
    if cmd.trim().is_empty() {
        open(path);
        return;
    }
    let args = expand(&split_command(&cmd), path, line);
    let Some((program, rest)) = args.split_first() else {
        return;
    };
    match Command::new(program).args(rest).spawn() {
        // Wait on a thread so the process is reaped when the editor exits.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => report_error(ctx, format!("Could not run the editor \"{program}\": {e}")),
    }
}

/// Splits a command line into words. Double quotes group words with spaces;
/// backslashes are kept as they are, so Windows paths work.
pub fn split_command(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_quotes = false;
    let mut have_word = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                have_word = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if have_word {
                    words.push(std::mem::take(&mut word));
                    have_word = false;
                }
            }
            c => {
                word.push(c);
                have_word = true;
            }
        }
    }
    if have_word {
        words.push(word);
    }
    words
}

/// Fills in `{file}` and `{line}`. If no word mentions `{file}`, the path is
/// added at the end.
pub fn expand(words: &[String], path: &Path, line: u64) -> Vec<String> {
    let file = path.display().to_string();
    let line = line.to_string();
    let mut out: Vec<String> = words
        .iter()
        .map(|w| w.replace("{file}", &file).replace("{line}", &line))
        .collect();
    if !words.iter().any(|w| w.contains("{file}")) {
        out.push(file);
    }
    out
}

const ERROR_ID: &str = "system_error";

fn report_error(ctx: &egui::Context, msg: String) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(ERROR_ID), Some(msg)));
}

/// Shows the last problem from opening a file, if any, until dismissed.
pub fn error_window(ctx: &egui::Context) {
    let id = egui::Id::unique(ERROR_ID);
    let Some(msg) = ctx.data(|d| d.get_temp::<Option<String>>(id)).flatten() else {
        return;
    };
    let mut open = true;
    egui::Window::new("Problem")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(&msg);
            ui.weak("Check the editor command in Settings.");
        });
    if !open {
        ctx.data_mut(|d| d.insert_temp::<Option<String>>(id, None));
    }
}

pub fn open(path: &Path) {
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let result = Command::new("explorer").arg(path).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = Command::new("xdg-open").arg(path).spawn();
    if let Err(e) = result {
        eprintln!("Could not open {}: {e}", path.display());
    }
}

pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let result = {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        Command::new("explorer").arg(arg).spawn()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = result {
        eprintln!("Could not show {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words_and_quotes() {
        assert_eq!(
            split_command("code -g {file}:{line}"),
            ["code", "-g", "{file}:{line}"]
        );
        assert_eq!(
            split_command(r#""C:\Program Files\Notepad++\notepad++.exe" -n{line} "{file}""#),
            [
                r"C:\Program Files\Notepad++\notepad++.exe",
                "-n{line}",
                "{file}"
            ]
        );
        assert_eq!(split_command("  "), Vec::<String>::new());
        assert_eq!(split_command(r#"a "" b"#), ["a", "", "b"]);
    }

    #[test]
    fn fills_in_file_and_line() {
        let p = Path::new("/var/log/app.log");
        let f = p.display().to_string();
        assert_eq!(
            expand(&split_command("code -g {file}:{line}"), p, 42),
            ["code".to_string(), "-g".into(), format!("{f}:42")]
        );
        // Without {file}, the path goes last.
        assert_eq!(
            expand(&split_command("subl"), p, 7),
            ["subl".to_string(), f.clone()]
        );
    }
}
