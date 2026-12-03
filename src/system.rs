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

/// File types that run a program when opened with their default app,
/// instead of showing their text.
const RUNS_WHEN_OPENED: &[&str] = &[
    // Windows
    "exe",
    "com",
    "bat",
    "cmd",
    "btm",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "ws",
    "wsc",
    "sct",
    "hta",
    "msc",
    "msi",
    "msp",
    "mst",
    "scr",
    "pif",
    "cpl",
    "lnk",
    "url",
    "reg",
    "inf",
    "scf",
    "ps1",
    "psm1",
    "psd1",
    "ps1xml",
    "psc1",
    "application",
    "appref-ms",
    "gadget",
    "settingcontent-ms",
    "library-ms",
    "searchconnector-ms",
    "diagcab",
    "chm",
    "hlp",
    "xbap",
    "appx",
    "msix",
    "appinstaller",
    "jar",
    "jnlp",
    "py",
    "pyw",
    "pl",
    "rb",
    "php",
    "lua",
    "vb",
    "shb",
    "shs",
    "xll",
    "website",
    // macOS
    "app",
    "command",
    "tool",
    "sh",
    "bash",
    "zsh",
    "csh",
    "ksh",
    "terminal",
    "workflow",
    "action",
    "scpt",
    "scptd",
    "applescript",
    "pkg",
    "mpkg",
    "dmg",
    "prefpane",
    "osax",
    "kext",
    "webloc",
    "inetloc",
    "fileloc",
];

/// Whether opening `path` with its default app could run it as a program.
pub fn runs_when_opened(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if ext.is_some_and(|e| RUNS_WHEN_OPENED.contains(&e.as_str())) {
        return true;
    }
    // macOS runs a file marked executable in Terminal when it is opened.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return true;
        }
    }
    false
}

/// Opens `path` with its default app, or as plain text when the default
/// app would run it as a program.
pub fn open(path: &Path) {
    let as_text = runs_when_opened(path);
    #[cfg(target_os = "macos")]
    let result = if as_text {
        Command::new("open").arg("-t").arg(path).spawn()
    } else {
        Command::new("open").arg(path).spawn()
    };
    #[cfg(target_os = "windows")]
    let result = if as_text {
        windows_program("notepad.exe", "", path)
    } else {
        windows_program("explorer.exe", "", path)
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = if as_text {
        Err(std::io::Error::other("not opened, as that could run it"))
    } else {
        Command::new("xdg-open").arg(path).spawn()
    };
    if let Err(e) = result {
        eprintln!("Could not open {}: {e}", path.display());
    }
}

pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let result = windows_program("explorer.exe", "/select,", path);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = result {
        eprintln!("Could not show {}: {e}", path.display());
    }
}

/// Runs a program from the Windows folder (never a copy beside the app)
/// with `option` and the quoted path, so commas or spaces in file names
/// aren't read as options.
#[cfg(target_os = "windows")]
fn windows_program(
    program: &str,
    option: &str,
    path: &Path,
) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut arg = std::ffi::OsString::from(format!("{option}\""));
    arg.push(path);
    arg.push("\"");
    Command::new(Path::new(&windows).join(program))
        .raw_arg(arg)
        .spawn()
}

/// Lowers the current thread's processor and disk priority, so a big search
/// or a followed file never slows down the services on the machine.
pub fn lower_thread_priority() {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: plain call on the current thread's pseudo-handle.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        }
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: plain call that only changes this thread's scheduling.
        unsafe {
            libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_and_scripts_are_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "deploy.BAT",
            "x.cmd",
            "a.vbs",
            "s.ps1",
            "t.exe",
            "run.command",
            "Tool.app",
        ] {
            assert!(runs_when_opened(&dir.path().join(name)), "{name}");
        }
        let log = dir.path().join("app.log");
        std::fs::write(&log, "x").unwrap();
        assert!(!runs_when_opened(&log));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.path().join("startup");
            std::fs::write(&script, "#!/bin/sh").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(runs_when_opened(&script));
        }
    }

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
