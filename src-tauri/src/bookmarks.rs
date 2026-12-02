//! Persistent folder identity on macOS via security-free `NSURL` bookmark
//! data, so a project moved or renamed in Finder is followed automatically.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Same { stale: bool },
    Moved { to: PathBuf, stale: bool },
}

fn is_in_trash(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(name) if name == ".Trash" || name == ".Trashes"))
}

#[cfg(target_os = "macos")]
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Creates a bookmark for `path` (macOS only; returns `None` elsewhere).
pub fn create(path: &Path) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSString, NSURL, NSURLBookmarkCreationOptions};
        let text = path.to_str()?;
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(text), true);
        let data = url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::empty(),
                None,
                None,
            )
            .ok()?;
        Some(data.to_vec())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Resolves a saved bookmark and compares it to `expected`. Rejects folders
/// that no longer exist or were moved to the Trash.
pub fn resolve(bookmark: &[u8], expected: &Path) -> Option<Resolved> {
    #[cfg(target_os = "macos")]
    {
        use objc2::runtime::Bool;
        use objc2_foundation::{NSData, NSURL, NSURLBookmarkResolutionOptions};
        let data = NSData::with_bytes(bookmark);
        let mut stale = Bool::NO;
        // SAFETY: `stale` points to a valid stack `Bool`.
        let url = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &data,
                NSURLBookmarkResolutionOptions::WithoutUI | NSURLBookmarkResolutionOptions::WithoutMounting,
                None,
                &mut stale,
            )
        }
        .ok()?;
        let resolved = PathBuf::from(url.path()?.to_string());
        if !resolved.is_dir() || is_in_trash(&resolved) {
            return None;
        }
        let stale = stale.as_bool();
        if same_folder(&resolved, expected) {
            Some(Resolved::Same { stale })
        } else {
            Some(Resolved::Moved { to: resolved, stale })
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bookmark, expected);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_trash_paths() {
        assert!(is_in_trash(Path::new("/Users/me/.Trash/my-app")));
        assert!(is_in_trash(Path::new("/Volumes/Disk/.Trashes/501/my-app")));
        assert!(!is_in_trash(Path::new("/Users/me/projects/trash-app")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn follows_renamed_and_moved_folders_and_ignores_trash() {
        let raw = std::env::temp_dir().join(format!("tilde-bookmarks-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&raw).unwrap();
        let root = std::fs::canonicalize(&raw).unwrap();

        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        let bm = create(&alpha).expect("create bookmark");

        assert!(matches!(resolve(&bm, &alpha), Some(Resolved::Same { .. })));

        // Rename in place.
        let beta = root.join("beta");
        std::fs::rename(&alpha, &beta).unwrap();
        assert!(matches!(resolve(&bm, &alpha), Some(Resolved::Moved { ref to, .. }) if to == &beta));

        // Move into a nested folder.
        let sub = root.join("nested");
        std::fs::create_dir_all(&sub).unwrap();
        let gamma = sub.join("gamma");
        std::fs::rename(&beta, &gamma).unwrap();
        assert!(matches!(resolve(&bm, &alpha), Some(Resolved::Moved { ref to, .. }) if to == &gamma));

        // Moving into a Trash folder must not resolve.
        let trashed = root.join(".Trash").join("gamma");
        std::fs::create_dir_all(trashed.parent().unwrap()).unwrap();
        std::fs::rename(&gamma, &trashed).unwrap();
        assert_eq!(resolve(&bm, &alpha), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
