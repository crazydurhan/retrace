//! Drags clips out of the window, for example into a chat or a folder.

use std::path::PathBuf;

use retrace_core::RetraceError;

/// Lets the user drag files to another program, and returns when they are dropped. Call this on
/// the window's thread while the mouse button is down.
///
/// Meanwhile Windows runs the window's messages, so nothing may be borrowed that they need.
#[cfg(windows)]
pub fn drag_files(paths: &[PathBuf]) -> Result<(), RetraceError> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONUP};

    let window = unsafe { GetActiveWindow() };
    if window.is_invalid() {
        return Ok(());
    }
    let dragged = shell_drag(window, paths);
    // The drop took the release of the button. Without it, the window would take the next movement
    // for a drag. The place is outside the window, so nothing there is clicked.
    let outside = LPARAM(0xffff_ffff);
    let _ = unsafe { PostMessageW(Some(window), WM_LBUTTONUP, WPARAM(0), outside) };
    dragged.map_err(|err| RetraceError::Io(std::io::Error::other(err)))
}

#[cfg(windows)]
fn shell_drag(
    window: windows::Win32::Foundation::HWND,
    paths: &[PathBuf],
) -> windows::core::Result<()> {
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, IDropSource};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
    };
    use windows::core::HSTRING;

    struct Item(*const ITEMIDLIST);
    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: `ILCreateFromPathW` made this list and nothing else frees it.
            unsafe { ILFree(Some(self.0)) };
        }
    }

    let items: Vec<Item> = paths
        .iter()
        .map(|path| HSTRING::from(crate::player::normalize_win_path(path)))
        .map(|path| Item(unsafe { ILCreateFromPathW(&path) }))
        .filter(|item| !item.0.is_null())
        .collect();
    if items.is_empty() {
        return Ok(());
    }
    let lists: Vec<_> = items.iter().map(|item| item.0).collect();
    // SAFETY: the lists outlive the calls, and the shell keeps its own copies.
    unsafe {
        let files: IDataObject =
            SHCreateShellItemArrayFromIDLists(&lists)?.BindToHandler(None, &BHID_DataObject)?;
        // Without a source of our own, the shell draws the picture under the pointer.
        SHDoDragDrop(Some(window), &files, None::<&IDropSource>, DROPEFFECT_COPY)?;
    }
    Ok(())
}

/// Dragging out of the window works only on Windows.
#[cfg(not(windows))]
pub fn drag_files(_paths: &[PathBuf]) -> Result<(), RetraceError> {
    Ok(())
}
