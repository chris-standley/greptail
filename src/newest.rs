//! Finding the newest file in a folder whose name matches a pattern, for
//! following logs that start a new file each day or on rotation.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use globset::{Glob, GlobMatcher};

/// Compiles a file name pattern such as `app-*.log` (case-insensitive).
pub fn matcher(pattern: &str) -> Result<GlobMatcher, String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err("Enter a file name pattern, e.g. *.log".into());
    }
    globset::GlobBuilder::new(pattern)
        .case_insensitive(true)
        .literal_separator(true)
        .build()
        .map(|g: Glob| g.compile_matcher())
        .map_err(|e| format!("Bad pattern: {e}"))
}

/// The most recently modified file directly in `dir` whose name matches.
/// Ties go to the name that sorts last (e.g. the later date in the name).
pub fn newest(dir: &Path, matcher: &GlobMatcher) -> std::io::Result<Option<PathBuf>> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || !matcher.is_match(entry.file_name()) {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let path = entry.path();
        if best
            .as_ref()
            .is_none_or(|(t, p)| (modified, &path) > (*t, p))
        {
            best = Some((modified, path));
        }
    }
    Ok(best.map(|(_, p)| p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{File, FileTimes};
    use std::time::Duration;

    fn touch(dir: &Path, name: &str, secs: u64) {
        let f = File::create(dir.join(name)).unwrap();
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        f.set_times(FileTimes::new().set_modified(t)).unwrap();
    }

    #[test]
    fn picks_newest_matching_file() {
        let dir = tempfile::tempdir().unwrap();
        let m = matcher("app-*.LOG").unwrap();
        assert_eq!(newest(dir.path(), &m).unwrap(), None);
        touch(dir.path(), "app-2026-12-01.log", 1_000);
        touch(dir.path(), "app-2026-12-02.log", 2_000);
        touch(dir.path(), "other.log", 9_000);
        std::fs::create_dir(dir.path().join("app-dir.log")).unwrap();
        assert_eq!(
            newest(dir.path(), &m).unwrap(),
            Some(dir.path().join("app-2026-12-02.log"))
        );
        touch(dir.path(), "app-2026-12-01.log", 3_000);
        assert_eq!(
            newest(dir.path(), &m).unwrap(),
            Some(dir.path().join("app-2026-12-01.log"))
        );
        assert!(matcher(" ").is_err());
        assert!(matcher("[").is_err());
    }
}
