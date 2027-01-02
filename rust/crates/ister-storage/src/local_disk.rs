//! What the system says about a folder on this computer: how much room its volume has and
//! whether the server may write in it. The one place that asks, because every system has its
//! own way of answering.

use std::path::Path;

/// The room on the volume a path is on, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    /// What this process may still fill, which is less than what is unused where a share of
    /// the volume is kept for the administrator or a quota applies.
    pub usable: u64,
}

/// `None` when the system does not tell, for instance because the path is not there.
#[cfg(unix)]
pub fn space(path: &Path) -> Option<Space> {
    let stat = rustix::fs::statvfs(path).ok()?;
    Some(Space {
        total: stat.f_blocks.saturating_mul(stat.f_frsize),
        usable: stat.f_bavail.saturating_mul(stat.f_frsize),
    })
}

/// `None` when the system does not tell, for instance because the path is not there.
#[cfg(not(unix))]
pub fn space(path: &Path) -> Option<Space> {
    // Asked about a path that is not there, the system answers for the volume it would be on.
    if !path.exists() {
        return None;
    }
    Some(Space { total: fs4::total_space(path).ok()?, usable: fs4::available_space(path).ok()? })
}

/// Whether this process may write in the folder (or to the file).
#[cfg(unix)]
pub fn is_writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// Whether this process may write in the folder (or to the file).
///
/// The read-only attribute says nothing about a folder here, and the permissions are a list
/// that only the system can weigh. So the system is asked to open the path for writing, which
/// it refuses exactly when writing is not allowed, and which leaves the folder as it was: no
/// file is made in it, so nothing that watches the folder sees a change.
#[cfg(windows)]
pub fn is_writable(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    // Without this flag a folder cannot be opened at all.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path).is_ok()
}

/// Whether this process may write in the folder (or to the file). A system that is neither
/// asked nor known is taken at its word for what the file says.
#[cfg(not(any(unix, windows)))]
pub fn is_writable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| !metadata.permissions().readonly())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_of_ours_has_room_and_can_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let space = space(dir.path()).unwrap();
        assert!(space.total >= space.usable);
        assert!(space.total > 0);
        assert!(is_writable(dir.path()));
    }

    #[test]
    fn what_is_not_there_has_no_room_and_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        assert_eq!(space(&missing), None);
        assert!(!is_writable(&missing));
    }
}
