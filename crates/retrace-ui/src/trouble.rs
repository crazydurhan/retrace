//! What went wrong, in words, and the one step that puts it right.

use std::fs;
use std::path::Path;

use retrace_core::{RetraceError, tr};
use retrace_gallery::ClipRecord;

/// A step that Retrace can take for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remedy {
    /// Lets the user pick another folder for clips.
    ChooseFolder,
    StartRecording,
    StartEngine,
    /// Takes clips that have no file any more off the list.
    ForgetClips(Vec<i64>),
}

impl Remedy {
    /// Text of the button that takes the step.
    pub fn label(&self) -> &'static str {
        match self {
            Self::ChooseFolder => tr("Choose folder", "Klasör seç"),
            Self::StartRecording => tr("Start recording", "Kaydı başlat"),
            Self::StartEngine => tr("Start engine", "Motoru başlat"),
            Self::ForgetClips(_) => tr("Remove from list", "Listeden çıkar"),
        }
    }
}

/// Something that did not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What happened and what to do about it.
    pub text: String,
    pub remedy: Option<Remedy>,
}

impl Problem {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            remedy: None,
        }
    }

    /// The engine's answer when it could not do what the user asked for.
    pub fn from_engine(code: &str, text: String) -> Self {
        let remedy = match code {
            "DISK_FULL" | "NO_ACCESS" | "NOT_FOUND" => Some(Remedy::ChooseFolder),
            "NOT_RECORDING" => Some(Remedy::StartRecording),
            _ => None,
        };
        Self { text, remedy }
    }

    /// Why clips cannot be saved in `folder`, if they cannot. Creates it if it is not there.
    pub fn unusable_folder(folder: &Path) -> Option<Self> {
        let probe = folder.join(".retrace-test");
        let written = fs::create_dir_all(folder)
            .and_then(|()| fs::write(&probe, b"Retrace"))
            .and_then(|()| fs::remove_file(&probe));
        let err = RetraceError::Io(written.err()?);
        Some(Self::from_engine(err.code(), err.explain()))
    }

    /// Why the files of these clips cannot be used, if some are not there.
    pub fn missing_files<'a>(clips: impl IntoIterator<Item = &'a ClipRecord>) -> Option<Self> {
        let missing: Vec<&ClipRecord> = clips
            .into_iter()
            .filter(|clip| !clip.file_path.exists())
            .collect();
        // A folder that is gone too is more likely on a drive that is not connected.
        let unreachable = missing.iter().find_map(|clip| {
            let folder = clip.file_path.parent()?;
            Self::missing_folder(folder)
        });
        if unreachable.is_some() {
            return unreachable;
        }
        let text = match missing.len() {
            0 => return None,
            1 => tr(
                "The file of this clip is gone. It was deleted, moved, or renamed outside Retrace.",
                "Bu klibin dosyası yerinde yok. Retrace dışında silinmiş, taşınmış ya da adı değiştirilmiş.",
            )
            .to_string(),
            n => tr!(
                "The files of {n} clips are gone. They were deleted, moved, or renamed outside Retrace.",
                "{n} klibin dosyası yerinde yok. Retrace dışında silinmiş, taşınmış ya da adları değiştirilmiş.",
            ),
        };
        let ids = missing.iter().map(|clip| clip.id).collect();
        Some(Self {
            text,
            remedy: Some(Remedy::ForgetClips(ids)),
        })
    }

    /// Why the clips in `folder` cannot be used, if it is not there.
    pub fn missing_folder(folder: &Path) -> Option<Self> {
        let name = folder.display();
        (!folder.is_dir()).then(|| {
            Self::new(tr!(
                "{name} cannot be reached. If it is on another drive, connect it and try again.",
                "{name} klasörüne ulaşılamıyor. Başka bir sürücüdeyse sürücüyü takıp yeniden dene.",
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn clip(id: i64, file_path: PathBuf) -> ClipRecord {
        ClipRecord {
            id,
            file_name: format!("{id}.mp4"),
            file_path,
            app_name: "Game".to_string(),
            created_at_unix: 0,
            duration_ms: 1_000,
            size_bytes: 1,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "hevc".to_string(),
            audio_track_names: Vec::new(),
            thumbnail_path: None,
            recorded: true,
            kept: false,
            named: false,
            auto_kills: None,
            full_match: false,
            kill_marks: Vec::new(),
            user_marks: Vec::new(),
        }
    }

    #[test]
    fn a_missing_file_can_leave_the_list_but_a_missing_drive_keeps_its_clips() {
        let dir = tempfile::tempdir().unwrap();
        let there = dir.path().join("1.mp4");
        fs::write(&there, b"video").unwrap();
        let there = clip(1, there);
        let gone = [
            clip(2, dir.path().join("2.mp4")),
            clip(3, dir.path().join("3.mp4")),
        ];
        let unplugged = clip(4, dir.path().join("drive").join("4.mp4"));

        assert_eq!(Problem::missing_files([&there]), None);
        let one = Problem::missing_files([&there, &gone[0]]).unwrap();
        assert_eq!(one.remedy, Some(Remedy::ForgetClips(vec![2])));
        let two = Problem::missing_files(&gone).unwrap();
        assert!(two.text.contains("2 clips"));
        assert_eq!(two.remedy, Some(Remedy::ForgetClips(vec![2, 3])));

        let drive = Problem::missing_files([&gone[0], &unplugged]).unwrap();
        assert!(drive.text.contains("drive cannot be reached"), "{drive:?}");
        assert_eq!(drive.remedy, None);
    }

    #[test]
    fn a_folder_is_tried_before_it_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("Videos").join("Retrace");
        assert_eq!(Problem::unusable_folder(&new), None);
        assert_eq!(fs::read_dir(&new).unwrap().count(), 0);

        let file = dir.path().join("file");
        fs::write(&file, b"").unwrap();
        assert!(Problem::unusable_folder(&file.join("clips")).is_some());
    }

    #[test]
    fn engine_answers_come_with_the_step_that_helps() {
        let remedy = |code| Problem::from_engine(code, String::new()).remedy;
        assert_eq!(remedy("DISK_FULL"), Some(Remedy::ChooseFolder));
        assert_eq!(remedy("NOT_RECORDING"), Some(Remedy::StartRecording));
        assert_eq!(remedy("NO_KEYFRAME"), None);
    }
}
