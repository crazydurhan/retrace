//! Giving a clip a name.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AppContext, Context, Entity, Subscription, Window};
use retrace_core::{RetraceError, sanitize_filename_component, tr};
use retrace_gallery::ClipRecord;
use retrace_ui::player::{PlayerStatus, rename_clip};
use retrace_ui::state::clip_name;
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;

/// The field for the name of a clip, and the clip that is being named.
pub struct Renaming {
    pub input: Entity<InputState>,
    pub clip: Option<ClipRecord>,
    _events: Subscription,
}

impl Renaming {
    pub fn new(window: &mut Window, cx: &mut Context<RetraceApp>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("Name of the clip", "Klibin adı"))
        });
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.finish_rename(window, cx);
            }
        });
        Self {
            input,
            clip: None,
            _events: events,
        }
    }
}

impl RetraceApp {
    /// Asks for the name of the clip in the player, or of the highlighted one in the grid.
    pub(crate) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A trim reads the file, and Windows does not rename it then.
        if self.trim_job.is_some() {
            return;
        }
        let Some(clip) = self.current_clip().and_then(|id| self.clip_record(id)) else {
            return;
        };
        // Nobody wants to edit the date and time that the recorder wrote.
        let name = clip_name(&clip).unwrap_or_default().to_string();
        self.renaming.clip = Some(clip);
        self.renaming.input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming.clip = None;
        self.hotkey_focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clip) = self.renaming.clip.clone() else {
            return;
        };
        let typed = self.renaming.input.read(cx).value();
        let name = sanitize_filename_component(&typed);
        if name.is_empty() && !typed.trim().is_empty() {
            self.report(Problem::new(tr(
                "A name needs at least one letter or number.",
                "Adda en az bir harf ya da rakam olmalı.",
            )));
            cx.notify();
            return;
        }
        self.cancel_rename(window, cx);
        if name.is_empty() || clip_name(&clip) == Some(name.as_str()) {
            return;
        }
        if let Some(problem) = Problem::missing_files([&clip]) {
            self.report(problem);
            return;
        }
        self.clips_notice = None;

        // Windows does not rename a file that the player has open.
        let playing = self.selected_clip.as_ref().map(|clip| clip.id) == Some(clip.id);
        let player = playing.then(|| self.player.handle());
        let snapshot = &self.player_snapshot;
        let was_at = (
            snapshot.position_ms,
            snapshot.status == PlayerStatus::Playing,
        );
        let data_dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let id = clip.id;
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(player) = player {
                        player.stop_and_wait();
                    }
                    rename_clip(&data_dir, &clip, &name)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.show_renamed(id, result, was_at, cx);
            });
        })
        .detach();
    }

    fn show_renamed(
        &mut self,
        id: i64,
        result: Result<ClipRecord, RetraceError>,
        (position_ms, playing): (u64, bool),
        cx: &mut Context<Self>,
    ) {
        let selected = self.selected_clip.as_mut().filter(|clip| clip.id == id);
        match result {
            Ok(renamed) => {
                if let Some(selected) = selected {
                    *selected = renamed;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to rename a clip");
                self.report(Problem::new(match err.code() {
                    "FILE_IN_USE" | "NO_ACCESS" => tr(
                        "Another program is using this clip, so its name did not change. Close it and try again.",
                        "Bu klibi başka bir program kullanıyor, adı değişmedi. O programı kapatıp yeniden dene.",
                    )
                    .to_string(),
                    _ => err.explain(),
                }));
            }
        }
        if let Some(clip) = self.selected_clip.as_ref().filter(|clip| clip.id == id) {
            self.player.load(clip.file_path.clone());
            self.player.seek_ms(position_ms);
            if playing {
                self.player.play();
            }
        }
        self.refresh_gallery(false, cx);
        self.refresh_recent_clips(cx);
        cx.notify();
    }
}
