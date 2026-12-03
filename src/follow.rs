//! Which files a tab follows when it has no search text: the files its
//! folder and file name fields pick out, as long as they pick out a few.

use std::path::{Path, PathBuf};

use crate::search::{self, FileLimits, SearchOptions};

/// A tab follows at most this many files at once.
pub const MAX_FILES: usize = 20;

/// What the form picks out to follow.
#[derive(Debug, PartialEq)]
pub enum Pick {
    /// The form doesn't name particular files: only a folder.
    Nothing,
    Files(Vec<PathBuf>),
    TooMany(usize),
    Error(String),
}

/// The files to follow. Only when the folder field names a file, or the
/// file name patterns narrow the folder down; a bare folder is a search.
pub fn pick(opts: &SearchOptions) -> Pick {
    let names_files = search::split_list(&opts.folders).any(|p| Path::new(p).is_file());
    if !names_files && opts.include.trim().is_empty() {
        return Pick::Nothing;
    }
    let limits = match FileLimits::from_options(opts) {
        Ok(l) => l,
        Err(e) => return Pick::Error(e),
    };
    let (include, exclude) = match (
        search::build_globs(&opts.include),
        search::build_globs(&opts.exclude),
    ) {
        (Ok(i), Ok(e)) => (i, e),
        (Err(e), _) | (_, Err(e)) => return Pick::Error(e),
    };
    let now = std::time::SystemTime::now();
    let mut files: Vec<PathBuf> = crate::live::files(opts, include.as_ref(), exclude.as_ref())
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| limits.allows(&m, now)))
        .collect();
    files.sort();
    files.dedup();
    match files.len() {
        n if n > MAX_FILES => Pick::TooMany(n),
        _ => Pick::Files(files),
    }
}

/// The form fields for following `paths`: their folder and their names,
/// or the paths themselves when they are in different folders.
pub fn options_for(paths: &[PathBuf], base: &SearchOptions) -> SearchOptions {
    let mut opts = SearchOptions {
        subfolders: false,
        ..SearchOptions::default()
    };
    opts.encoding.clone_from(&base.encoding);
    let dirs: Vec<&Path> = paths.iter().filter_map(|p| p.parent()).collect();
    let same_dir = dirs.windows(2).all(|w| w[0] == w[1]);
    match (same_dir, dirs.first()) {
        (true, Some(dir)) => {
            opts.folders = dir.display().to_string();
            opts.include = paths
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(";");
        }
        _ => {
            opts.folders = paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(";");
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_picked_file_fills_its_folder_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("app.log");
        fs::write(&log, "x\n").unwrap();
        fs::write(dir.path().join("other.log"), "x\n").unwrap();
        let opts = options_for(std::slice::from_ref(&log), &SearchOptions::default());
        assert_eq!(opts.folders, dir.path().display().to_string());
        assert_eq!(opts.include, "app.log");
        assert!(!opts.subfolders);
        assert_eq!(pick(&opts), Pick::Files(vec![log.clone()]));

        // A bare folder is a search, not something to follow.
        let folder = SearchOptions {
            folders: dir.path().display().to_string(),
            ..Default::default()
        };
        assert_eq!(pick(&folder), Pick::Nothing);
        // A file typed in the folder field is followed.
        let typed = SearchOptions {
            folders: log.display().to_string(),
            ..Default::default()
        };
        assert_eq!(pick(&typed), Pick::Files(vec![log]));
        let all = SearchOptions {
            include: "*.log".into(),
            ..folder
        };
        assert!(matches!(pick(&all), Pick::Files(f) if f.len() == 2));
    }

    #[test]
    fn too_many_files_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..=MAX_FILES {
            fs::write(dir.path().join(format!("{i}.log")), "").unwrap();
        }
        let opts = SearchOptions {
            folders: dir.path().display().to_string(),
            include: "*.log".into(),
            ..Default::default()
        };
        assert_eq!(pick(&opts), Pick::TooMany(MAX_FILES + 1));
    }
}
