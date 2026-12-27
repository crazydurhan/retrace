//! Free space on the drives of the user.

use std::path::Path;

/// Free space on the drive of `folder`, which need not exist yet.
pub fn free_bytes(folder: &Path) -> Option<u64> {
    let folder = folder.ancestors().find(|folder| folder.is_dir())?;
    free_bytes_at(folder)
}

#[cfg(windows)]
fn free_bytes_at(folder: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;

    let mut free = 0;
    // SAFETY: the pointer is to a value that outlives the call.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(folder.as_os_str()),
            Some(&raw mut free),
            None,
            None,
        )
    }
    .ok()?;
    Some(free)
}

#[cfg(not(windows))]
fn free_bytes_at(_folder: &Path) -> Option<u64> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn free_space_is_known_for_a_folder_that_does_not_exist_yet() {
        let folder = tempfile::tempdir().unwrap();
        assert!(free_bytes(&folder.path().join("new/clips")).unwrap() > 0);
    }
}
