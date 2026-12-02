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

/// For a numbered log such as `app.log.3`, the pattern matching its siblings
/// (`app.log.0`, `app.log.4`, ...). `None` if the name doesn't end in `.N`.
pub fn rotation_pattern(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let (base, number) = name.rsplit_once('.')?;
    if base.is_empty() || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let escaped: String = base
        .chars()
        .flat_map(|c| match c {
            '*' | '?' | '[' | ']' | '{' | '}' => vec!['[', c, ']'],
            c => vec![c],
        })
        .collect();
    Some(format!("{escaped}.[0-9]*"))
}

/// The `N` of a numbered log name such as `app.log.N`.
pub fn rotation_number(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    name.rsplit_once('.')?.1.parse().ok()
}

/// The most recently modified file directly in `dir` whose name matches.
/// Ties go to the name that sorts last, with longer names last so that
/// `app.log.10` comes after `app.log.9`.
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
        let key = |t: SystemTime, p: &Path| (t, p.as_os_str().len(), p.to_path_buf());
        if best
            .as_ref()
            .is_none_or(|(t, p)| key(modified, &path) > key(*t, p))
        {
            best = Some((modified, path));
        }
    }
    Ok(best.map(|(_, p)| p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_logs_get_a_sibling_pattern() {
        let p = |s: &str| rotation_pattern(Path::new(s));
        assert_eq!(p("/var/log/app.log.3").as_deref(), Some("app.log.[0-9]*"));
        assert_eq!(p("server.0").as_deref(), Some("server.[0-9]*"));
        assert_eq!(
            p("we[ird].log.12").as_deref(),
            Some("we[[]ird[]].log.[0-9]*")
        );
        assert_eq!(p("app.log"), None);
        assert_eq!(p("app.log.3a"), None);
        assert_eq!(p(".7"), None);
        let m = matcher(&p("we[ird].log.1").unwrap()).unwrap();
        assert!(m.is_match("we[ird].log.20"));
        assert!(!m.is_match("we[ird].log"));
        assert_eq!(rotation_number(Path::new("/x/app.log.12")), Some(12));
        assert_eq!(rotation_number(Path::new("/x/app.log")), None);
    }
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

        // Same time: app.log.10 is newer than app.log.9.
        let m = matcher("app.log.[0-9]*").unwrap();
        touch(dir.path(), "app.log.9", 5_000);
        touch(dir.path(), "app.log.10", 5_000);
        assert_eq!(
            newest(dir.path(), &m).unwrap(),
            Some(dir.path().join("app.log.10"))
        );
        assert!(matcher("[").is_err());
    }
}
