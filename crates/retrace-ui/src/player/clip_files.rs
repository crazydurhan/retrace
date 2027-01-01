//! What the app does with clip files: copies, names, deletion, the clipboard, and Explorer.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, TimeDelta};
use retrace_core::{ClockUs, RetraceError};
use retrace_gallery::{
    ClipRecord, GalleryFilter, GalleryStore, MATCHES_FOLDER, parse_timestamp_from_filename,
};
use retrace_media::{AudioExportMode, LosslessTrimmer, TrimProgress, TrimVideo, join_clips};

use crate::library::recorded_at;

/// What Discord accepts in one message without a subscription.
pub const DISCORD_MAX_BYTES: u64 = 20_000_000;

/// How the recorder writes a time into a file name.
const FILE_TIME: &str = "%Y-%m-%d_%H-%M-%S";

/// Snapshot returned from a background `GalleryStore` query.
#[derive(Debug, Clone, Default)]
pub struct GallerySnapshot {
    /// Filtered clips ordered newest-first.
    pub clips: Vec<ClipRecord>,
    /// Every app with clips and how many it has, sorted by name and regardless of the filter. If
    /// the filter is for matches, these are the apps with matches.
    pub apps: Vec<(String, u64)>,
    /// How many clips were saved without a key press, regardless of the filter.
    pub automatic: u64,
    /// How many matches there are, regardless of the filter.
    pub matches: u64,
}

/// Path for a trimmed copy next to `src`, such as `<stem>_trimmed.<ext>`, or
/// `<stem>_trimmed_2.<ext>` if that is taken.
pub fn next_trimmed_path(src: &Path) -> PathBuf {
    let extension = src.extension().and_then(|ext| ext.to_str());
    next_copy_path(src, "trimmed", extension.unwrap_or_default())
}

/// Path for a copy for Discord next to `src`. It is always an MP4.
pub fn next_discord_path(src: &Path) -> PathBuf {
    next_copy_path(src, "discord", "mp4")
}

/// Path for a clip made of several, next to `first`. It is always an MP4.
pub fn next_joined_path(first: &Path) -> PathBuf {
    next_copy_path(first, "joined", "mp4")
}

/// Path for a clip made of a match, which goes to the other clips. It is named after the moment
/// that it shows, so that it has its place among them.
pub fn next_cut_path(src: &Path, start_ms: u64, discord: bool) -> PathBuf {
    let folder = src
        .parent()
        .filter(|folder| folder.ends_with(MATCHES_FOLDER));
    let folder = folder.and_then(Path::parent).or(src.parent());
    let file_name = src.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let moment = parse_timestamp_from_filename(file_name)
        .and_then(|began| DateTime::from_timestamp(began, 0))
        .and_then(|began| {
            began.checked_add_signed(TimeDelta::milliseconds(i64::try_from(start_ms).ok()?))
        });
    let name = match moment {
        Some(moment) => {
            let time = moment.format(FILE_TIME).to_string();
            // What follows the time of the match is the same length for every time.
            let rest = file_name.get(time.len()..).unwrap_or(".mp4");
            format!("{time}{rest}")
        }
        None => file_name.to_string(),
    };
    let path = folder.unwrap_or(Path::new("")).join(name);
    if discord {
        next_discord_path(&path)
    } else if moment.is_some() && !path.exists() {
        path
    } else {
        next_trimmed_path(&path)
    }
}

/// A sibling of `src` that does not exist yet, with `suffix` added to the name.
pub(super) fn next_copy_path(src: &Path, suffix: &str, extension: &str) -> PathBuf {
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("clip");
    let extension = if extension.is_empty() {
        "mp4"
    } else {
        extension
    };
    std::iter::once(format!("{stem}_{suffix}.{extension}"))
        .chain((2..).map(|number: u32| format!("{stem}_{suffix}_{number}.{extension}")))
        .map(|name| src.with_file_name(name))
        .find(|path| !path.exists())
        .expect("there are more numbers than files")
}

/// Queries the shared SQLite gallery store with optional directory synchronization first.
pub fn load_gallery_snapshot(
    data_dir: &Path,
    filter: &GalleryFilter,
    sync_output_dir: Option<&Path>,
) -> Result<GallerySnapshot, RetraceError> {
    let db_path = data_dir.join("gallery.db");
    let thumb_dir = data_dir.join("thumbs");
    let mut store = GalleryStore::open(&db_path, &thumb_dir)?;
    if let Some(dir) = sync_output_dir
        && dir.is_dir()
    {
        let synced = store.sync_directory(dir).map(drop);
        let synced = synced.and(store.refresh_matches(&dir.join(MATCHES_FOLDER)));
        if let Err(err) = synced {
            tracing::warn!(dir = %dir.display(), error = %err, "gallery directory sync failed");
        }
    }
    let clips = store.query(filter)?;
    let (apps, automatic) = if filter.matches {
        (store.list_match_apps()?, 0)
    } else {
        (store.list_apps()?, store.count_automatic()?)
    };
    let matches = store.count_matches()?;
    Ok(GallerySnapshot {
        clips,
        apps,
        automatic,
        matches,
    })
}

/// A part of a clip that becomes a clip of its own.
#[derive(Debug, Clone)]
pub struct TrimRequest {
    pub src: PathBuf,
    pub app_name: String,
    pub start_us: ClockUs,
    pub end_us: ClockUs,
    pub audio_mode: AudioExportMode,
    pub video: TrimVideo,
    /// Whether the user named the source. The copy has the same name with an addition.
    pub named: bool,
    /// Whether the source is a match. The copy goes to the clips then.
    pub from_match: bool,
}

/// Writes the trimmed clip next to its source under a new name and registers it in `gallery.db`.
pub fn trim_and_register_clip(
    data_dir: &Path,
    request: &TrimRequest,
    progress: &TrimProgress,
) -> Result<ClipRecord, RetraceError> {
    let discord = matches!(request.video, TrimVideo::Fit { .. });
    let start_ms = u64::try_from(request.start_us.0 / 1_000).unwrap_or(0);
    let dest = match request.video {
        _ if request.from_match => next_cut_path(&request.src, start_ms, discord),
        TrimVideo::Fit { .. } => next_discord_path(&request.src),
        TrimVideo::Copy | TrimVideo::CopyForWeb | TrimVideo::Exact => {
            next_trimmed_path(&request.src)
        }
    };
    let result = LosslessTrimmer::trim(
        &request.src,
        &dest,
        request.start_us,
        request.end_us,
        request.audio_mode.clone(),
        request.video,
        progress,
    )?;
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    let mut clip = store.register_clip(&result.output_path, &request.app_name)?;
    if request.named {
        store.mark_named(clip.id)?;
        clip.named = true;
    }
    Ok(clip)
}

/// Writes one clip that plays `clips` one after the other, next to the first of them, and registers
/// it in `gallery.db`.
pub fn join_and_register_clips(
    data_dir: &Path,
    clips: &[ClipRecord],
    progress: &TrimProgress,
) -> Result<ClipRecord, RetraceError> {
    let first = clips
        .first()
        .ok_or_else(|| RetraceError::InvalidArgument("there are no clips to join".into()))?;
    let dest = next_joined_path(&first.file_path);
    let files: Vec<_> = clips.iter().map(|clip| clip.file_path.clone()).collect();
    join_clips(&files, &dest, progress)?;
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    let mut clip = store.register_clip(&dest, &first.app_name)?;
    if first.named {
        store.mark_named(clip.id)?;
        clip.named = true;
    }
    Ok(clip)
}

/// Gives a clip and its file a name. The player must not have the file open.
pub fn rename_clip(
    data_dir: &Path,
    clip: &ClipRecord,
    name: &str,
) -> Result<ClipRecord, RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    // A time in the file name is local time. Without one, it has to be universal time.
    let recorded = recorded_at(clip);
    let created_at = parse_timestamp_from_filename(name).unwrap_or_else(|| {
        let local = recorded.and_local_timezone(Local).earliest();
        local.map_or(clip.created_at_unix, |local| local.timestamp())
    });
    store.rename_clip(clip.id, name, created_at)
}

/// Takes clips whose files are gone out of `gallery.db`.
pub fn forget_missing_clips(data_dir: &Path, clip_ids: &[i64]) -> Result<(), RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    for &id in clip_ids {
        // The file may be back by now.
        if store
            .get_clip(id)?
            .is_some_and(|clip| !clip.file_path.exists())
        {
            store.delete_clip_with(id, |_| Ok(()))?;
        }
    }
    Ok(())
}

/// Moves clips to the Recycle Bin and takes them out of `gallery.db`. A clip whose file stays, for
/// example because another program has it open, also stays in the gallery.
pub fn delete_clips_from_store(data_dir: &Path, clip_ids: &[i64]) -> Result<(), RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    let mut paths = Vec::new();
    for &id in clip_ids {
        paths.extend(store.get_clip(id)?.map(|clip| clip.file_path));
    }
    // All at once, so that Windows has at most one question.
    let moved = move_to_trash(&paths);
    let mut failed = None;
    for &id in clip_ids {
        let deleted = store.delete_clip_with(id, |path| match path.try_exists() {
            Ok(false) => Ok(()),
            Ok(true) => Err(RetraceError::Io(std::io::Error::other(format!(
                "{} is still there",
                path.display()
            )))),
            Err(err) => Err(err.into()),
        });
        failed = failed.or(deleted.err());
    }
    // The system's reason says more than the file that is still there.
    match failed {
        Some(err) => moved.and(Err(err)),
        None => Ok(()),
    }
}

/// Protects clips from automatic deletion, or stops protecting them.
pub fn set_clips_kept(data_dir: &Path, clip_ids: &[i64], kept: bool) -> Result<(), RetraceError> {
    let store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    clip_ids.iter().try_for_each(|&id| store.set_kept(id, kept))
}

/// Moves files to the Recycle Bin. Windows asks first when the drive has none and the files would
/// be deleted for good. Other systems delete the files directly.
pub(super) fn move_to_trash(paths: &[PathBuf]) -> Result<(), RetraceError> {
    let paths: Vec<&PathBuf> = paths.iter().filter(|path| path.exists()).collect();
    if paths.is_empty() {
        return Ok(());
    }

    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        };
        use windows::core::PCWSTR;

        let list = double_null_list(&paths);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(list.as_ptr()),
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING)
                .0 as u16,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        // The call can report success or cancellation in several ways, so trust the files.
        if paths.iter().any(|path| path.exists()) {
            return Err(RetraceError::Io(std::io::Error::other(format!(
                "not every file was moved to the Recycle Bin (code {code:#x})"
            ))));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        // One stuck file does not keep the others.
        let removed = paths.into_iter().map(std::fs::remove_file);
        let failed = removed.filter_map(Result::err).next_back();
        failed.map_or(Ok(()), |err| Err(err.into()))
    }
}

/// Paths for the Windows shell: each ends with a zero, and the list ends with one more.
#[cfg(windows)]
pub(super) fn double_null_list(paths: &[impl AsRef<Path>]) -> Vec<u16> {
    let mut list = Vec::new();
    for path in paths {
        list.extend(normalize_win_path(path.as_ref()).encode_utf16());
        list.push(0);
    }
    list.push(0);
    list
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\UNC\` and `\\?\`).
///
/// Maps `\\?\UNC\server\share\clip.mp4` → `\\server\share\clip.mp4` and
/// `\\?\C:\dir\clip.mp4` → `C:\dir\clip.mp4`.
pub fn strip_windows_verbatim_prefix(text: &str) -> String {
    if let Some(unc_rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc_rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    }
}

#[cfg(windows)]
pub(crate) fn normalize_win_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim_prefix(&resolved.to_string_lossy())
}

/// Copies files to the Windows clipboard as `CF_HDROP` so users can paste the videos directly into
/// chat apps or File Explorer.
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> Result<(), RetraceError> {
    if let Some(missing) = paths.iter().find(|path| !path.exists()) {
        return Err(RetraceError::InvalidArgument(format!(
            "file not found: {}",
            missing.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::mem::size_of;
        use std::ptr;

        use windows::Win32::Foundation::{GlobalFree, HANDLE, POINT};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
        use windows::Win32::System::Ole::CF_HDROP;
        use windows::Win32::UI::Shell::DROPFILES;
        use windows::core::BOOL;

        let wide_chars = double_null_list(paths);
        let header_size = size_of::<DROPFILES>();
        let data_size = wide_chars.len() * size_of::<u16>();
        let total_size = header_size + data_size;

        unsafe {
            let hmem = GlobalAlloc(GHND, total_size)
                .map_err(|e| RetraceError::InvalidArgument(format!("GlobalAlloc failed: {e}")))?;
            let mem_ptr = GlobalLock(hmem).cast::<u8>();
            if mem_ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(
                    "GlobalLock failed".to_string(),
                ));
            }

            let header = DROPFILES {
                pFiles: header_size as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: BOOL(0),
                fWide: BOOL(1),
            };
            ptr::write_unaligned(mem_ptr.cast::<DROPFILES>(), header);
            ptr::copy_nonoverlapping(
                wide_chars.as_ptr().cast::<u8>(),
                mem_ptr.add(header_size),
                data_size,
            );
            let _ = GlobalUnlock(hmem);

            if let Err(err) = OpenClipboard(None) {
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not open the clipboard: {err}"
                )));
            }

            if let Err(err) = EmptyClipboard() {
                let _ = CloseClipboard();
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not clear the clipboard: {err}"
                )));
            }

            let set_res = SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(hmem.0)));
            let _ = CloseClipboard();
            if let Err(err) = set_res {
                // Ownership stays with caller only when SetClipboardData fails.
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not copy to the clipboard: {err}"
                )));
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        Err(RetraceError::InvalidArgument(
            "Copying files to the clipboard is only supported on Windows.".to_string(),
        ))
    }
}

/// Reveals `path` in the platform file manager (`explorer.exe /select,"<path>"` on Windows).
pub fn reveal_in_file_manager(path: &Path) -> Result<(), RetraceError> {
    if !path.exists() {
        return Err(RetraceError::InvalidArgument(format!(
            "file not found: {}",
            path.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let clean = normalize_win_path(path);
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{clean}\""))
            .spawn()
            .map_err(|e| RetraceError::InvalidArgument(format!("Could not start Explorer: {e}")))?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let target = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| {
                RetraceError::InvalidArgument(format!("Could not open the folder: {e}"))
            })?;
        Ok(())
    }
}
