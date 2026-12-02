//! Portable mode: when a file named `greptail.ron` sits beside the app,
//! settings are kept in it instead of the user's profile, so the app and its
//! settings can travel together on a USB stick or a shared folder.

use std::path::{Path, PathBuf};

pub const SETTINGS_FILE: &str = "greptail.ron";

/// The settings file to use in portable mode, if there is one.
pub fn settings_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = app_folder(&exe)?.join(SETTINGS_FILE);
    path.is_file().then_some(path)
}

/// The folder the user sees the app in. For a macOS bundle that is the
/// folder holding `Greptail.app`, not `Greptail.app/Contents/MacOS`.
fn app_folder(exe: &Path) -> Option<&Path> {
    let dir = exe.parent()?;
    let bundle = dir
        .parent()
        .filter(|c| c.file_name().is_some_and(|n| n == "Contents"))
        .and_then(Path::parent)
        .filter(|b| b.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")));
    match (dir.file_name(), bundle) {
        (Some(name), Some(bundle)) if name == "MacOS" => bundle.parent(),
        _ => Some(dir),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_executable_uses_its_own_folder() {
        assert_eq!(
            app_folder(Path::new("/tools/greptail.exe")),
            Some(Path::new("/tools"))
        );
    }

    #[test]
    fn mac_bundle_uses_the_folder_holding_the_app() {
        assert_eq!(
            app_folder(Path::new(
                "/Volumes/USB/Greptail.app/Contents/MacOS/greptail"
            )),
            Some(Path::new("/Volumes/USB"))
        );
    }

    #[test]
    fn a_macos_folder_outside_a_bundle_is_not_special() {
        assert_eq!(
            app_folder(Path::new("/stuff/Contents/MacOS/greptail")),
            Some(Path::new("/stuff/Contents/MacOS"))
        );
    }
}
