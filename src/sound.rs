//! The audible alert, using only what the OS already provides.

use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// Never beep more than once in this interval, however many lines match.
const MIN_GAP: Duration = Duration::from_millis(1000);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// The chosen sound's id from `CHOICES`; empty means the first choice.
static SOUND: RwLock<String> = RwLock::new(String::new());

/// (id, label) of the sounds this platform offers. The first is the default.
#[cfg(target_os = "windows")]
pub const CHOICES: &[(&str, &str)] = &[
    ("warning", "Exclamation (Windows sound scheme)"),
    ("error", "Critical Stop"),
    ("info", "Asterisk"),
    ("beep", "Default Beep"),
];

#[cfg(target_os = "macos")]
pub const CHOICES: &[(&str, &str)] = &[
    ("Ping", "Ping"),
    ("Basso", "Basso"),
    ("Blow", "Blow"),
    ("Bottle", "Bottle"),
    ("Frog", "Frog"),
    ("Funk", "Funk"),
    ("Glass", "Glass"),
    ("Hero", "Hero"),
    ("Morse", "Morse"),
    ("Pop", "Pop"),
    ("Purr", "Purr"),
    ("Sosumi", "Sosumi"),
    ("Submarine", "Submarine"),
    ("Tink", "Tink"),
];

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const CHOICES: &[(&str, &str)] = &[("bell", "Terminal bell")];

/// Picks the sound by id; unknown ids fall back to the default.
pub fn set_sound(id: &str) {
    let mut s = SOUND.write().unwrap_or_else(|e| e.into_inner());
    if *s != id {
        id.clone_into(&mut s);
    }
}

/// The id of the sound that will play.
fn current() -> &'static str {
    let s = SOUND.read().unwrap_or_else(|e| e.into_inner());
    CHOICES
        .iter()
        .find(|(id, _)| *id == s.as_str())
        .unwrap_or(&CHOICES[0])
        .0
}

pub fn label(id: &str) -> &'static str {
    CHOICES
        .iter()
        .find(|(i, _)| *i == id)
        .unwrap_or(&CHOICES[0])
        .1
}

/// Plays the alert, at most once a second.
pub fn alert() {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed() < MIN_GAP) {
        return;
    }
    *last = Some(Instant::now());
    play(current());
}

/// Plays the alert now, for the Test button.
pub fn test() {
    play(current());
}

#[cfg(target_os = "windows")]
fn play(id: &str) {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK,
    };
    let kind = match id {
        "error" => MB_ICONERROR,
        "info" => MB_ICONINFORMATION,
        "beep" => MB_OK,
        _ => MB_ICONWARNING,
    };
    // SAFETY: MessageBeep takes a plain flag and has no memory preconditions.
    unsafe {
        MessageBeep(kind);
    }
}

#[cfg(target_os = "macos")]
fn play(id: &str) {
    let path = format!("/System/Library/Sounds/{id}.aiff");
    // Wait on a thread so the finished process is reaped.
    std::thread::spawn(move || {
        let _ = std::process::Command::new("afplay").arg(path).status();
    });
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn play(_id: &str) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(b"\x07");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_sound_falls_back_to_default() {
        set_sound("no such sound");
        assert_eq!(current(), CHOICES[0].0);
        set_sound(CHOICES[CHOICES.len() - 1].0);
        assert_eq!(current(), CHOICES[CHOICES.len() - 1].0);
        set_sound("");
        assert_eq!(label("nope"), CHOICES[0].1);
    }
}
