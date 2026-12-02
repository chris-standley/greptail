//! The audible alert, using only what the OS already provides.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Never beep more than once in this interval, however many lines match.
const MIN_GAP: Duration = Duration::from_millis(1000);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

pub fn alert() {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed() < MIN_GAP) {
        return;
    }
    *last = Some(Instant::now());
    play();
}

#[cfg(target_os = "windows")]
fn play() {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONWARNING;
    // SAFETY: MessageBeep takes a plain flag and has no memory preconditions.
    unsafe {
        MessageBeep(MB_ICONWARNING);
    }
}

#[cfg(target_os = "macos")]
fn play() {
    // Wait on a thread so the finished process is reaped.
    std::thread::spawn(|| {
        let _ = std::process::Command::new("afplay")
            .arg("/System/Library/Sounds/Ping.aiff")
            .status();
    });
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn play() {
    use std::io::Write;
    let _ = std::io::stderr().write_all(b"\x07");
}
