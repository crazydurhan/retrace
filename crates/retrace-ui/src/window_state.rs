//! Remembers where the window was and how large.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

/// Position and size of the window when it is neither maximized nor full screen, in logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width of the content.
    pub width: f32,
    /// Height of the content.
    pub height: f32,
    /// Whether the window filled the screen.
    pub maximized: bool,
    /// The monitor it was on.
    pub display: Option<String>,
}

impl WindowState {
    /// Reads the state saved in `data_dir`, or `None` if there is none that can be used.
    pub fn load(data_dir: &Path) -> Option<Self> {
        let state: Self = serde_json::from_slice(&fs::read(path(data_dir)).ok()?).ok()?;
        let numbers = [state.x, state.y, state.width, state.height];
        (numbers.iter().all(|n| n.is_finite()) && state.width > 0.0 && state.height > 0.0)
            .then_some(state)
    }

    /// Saves the state in `data_dir`.
    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        fs::create_dir_all(data_dir)?;
        fs::write(path(data_dir), serde_json::to_vec(self)?)
    }

    /// Center of the window.
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("window.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comes_back_after_a_restart_unless_it_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("Retrace");
        assert_eq!(WindowState::load(&data_dir), None);

        let state = WindowState {
            x: -1500.0,
            y: 40.0,
            width: 1300.0,
            height: 800.0,
            maximized: true,
            display: Some("left".to_string()),
        };
        state.save(&data_dir).unwrap();
        assert_eq!(WindowState::load(&data_dir), Some(state));

        fs::write(path(&data_dir), b"{\"x\":1").unwrap();
        assert_eq!(WindowState::load(&data_dir), None);
    }
}
