//! What the user does with clips: finding, opening, selecting, keeping, copying, and deleting.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{
    AsyncApp, Context, KeyDownEvent, Modifiers, MouseMoveEvent, Task, WeakEntity, Window,
};
use retrace_config::ClipsLayout;
use retrace_core::tr;
use retrace_gallery::ClipRecord;
use retrace_ui::drag::drag_files;
use retrace_ui::library::{ClipSort, Direction, Library};
use retrace_ui::player::{
    ClipGroup, Mark, SPEEDS, TimelineView, TrimRangeState, copy_files_to_clipboard,
    delete_clips_from_store, load_gallery_snapshot, next_mark, reveal_in_file_manager,
    set_clips_kept,
};
use retrace_ui::state::{AppTab, load_recent_clips_from_store};
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;
use crate::views::clips::show_speed;
use crate::views::motion::Shift;

/// How long deleted clips and replaced settings can come back.
pub const UNDO_TIME: Duration = Duration::from_secs(8);
/// Movement that turns a press on a clip into a drag.
const DRAG_START_PX: f64 = 6.0;
const SEEK_STEP_MS: i64 = 5_000;
const SHORT_SEEK_STEP_MS: i64 = 1_000;
/// The player reports its new position only after it has decoded the frame there.
const SEEK_SETTLED: Duration = Duration::from_millis(400);

/// Clips that the user just deleted. Their files stay until there is no way back.
pub struct Trash {
    clips: Vec<ClipRecord>,
    pub seq: usize,
    _timer: Task<()>,
}

/// What the user can take back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undo {
    /// Deleting this many clips.
    Clips(usize),
    /// Deleting this many matches.
    Matches(usize),
    /// Changing settings.
    Settings,
}

impl RetraceApp {
    /// Reads the newest clips for the dashboard.
    pub(crate) fn refresh_recent_clips(&mut self, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_recent_clips_from_store(&data_dir) })
                .await;
            match result {
                Ok(clips) => {
                    let _ = this.update(cx, |app, cx| {
                        app.show_recent_clips(clips);
                        app.thumbnails.forget_files();
                        cx.notify();
                    });
                }
                Err(err) => {
                    tracing::debug!(error = %err, "could not load recent clips from gallery.db");
                }
            }
        });
        self._gallery_task = Some(task);
    }

    fn show_recent_clips(&mut self, mut clips: Vec<ClipRecord>) {
        clips.retain(|clip| !self.is_deleted(clip.id));
        let ids = |clips: &[ClipRecord]| clips.iter().map(|clip| clip.id).collect::<Vec<_>>();
        let before = ids(&self.state.recent_clips);
        self.state.set_recent_clips(clips);
        let after = ids(&self.state.recent_clips);
        if before != after {
            self.recent_shift = Shift::between(&before, &after, self.next_motion());
        }
    }

    /// Reads the clips for the Clips page. With `sync_dir`, it looks for new and missing files in
    /// the clips folder first.
    pub(crate) fn refresh_gallery(&mut self, sync_dir: bool, cx: &mut Context<Self>) {
        self.load_gallery(sync_dir, false, cx);
    }

    /// Shows the clips that match a changed filter, from the top.
    pub(crate) fn apply_filter(&mut self, cx: &mut Context<Self>) {
        self.load_gallery(false, true, cx);
    }

    fn load_gallery(&mut self, sync_dir: bool, to_top: bool, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let filter = self.clips_filter.to_gallery_filter();
        let output_dir = (sync_dir && self.state.config_loaded)
            .then(|| self.state.config.replay.output_dir.clone());
        self.clips_loading = true;
        self.clips_synced_once = true;
        cx.notify();

        let task = cx.spawn(async move |this, cx| {
            let (result, folder_problem) = cx
                .background_executor()
                .spawn(async move {
                    let result = load_gallery_snapshot(&data_dir, &filter, output_dir.as_deref());
                    // A new folder is not there before the first clip.
                    let used = |folder: &PathBuf| {
                        let clips = result.iter().flat_map(|snapshot| &snapshot.clips);
                        clips
                            .into_iter()
                            .any(|clip| clip.file_path.starts_with(folder))
                    };
                    let problem = output_dir
                        .filter(used)
                        .and_then(|folder| Problem::missing_folder(&folder));
                    (result, problem)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.clips_loading = false;
                if sync_dir {
                    app.folder_problem = folder_problem;
                }
                match result {
                    Ok(snapshot) => {
                        let (mut apps, mut automatic) = (snapshot.apps, snapshot.automatic);
                        app.hide_deleted(&mut apps, &mut automatic);
                        let mut clips = snapshot.clips;
                        clips.retain(|clip| !app.is_deleted(clip.id));
                        app.show_clips(Library::new(clips, app.library.view.sort), to_top);
                        app.thumbnails.forget_files();
                        app.clips_matches = snapshot.matches;
                        app.set_clips_groups(apps, automatic, cx);
                        if sync_dir {
                            app.refresh_recent_clips(cx);
                        }
                        app.select_after_load(cx);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load clips gallery");
                        app.report(Problem::new(err.explain()));
                    }
                }
                cx.notify();
            });
        });
        self._clips_query_task = Some(task);
    }

    fn select_after_load(&mut self, cx: &mut Context<Self>) {
        let wanted = self.pending_select_clip_id.take();
        if let Some(clip) = wanted.and_then(|id| self.library.clips().get(id)).cloned() {
            self.select_gallery_clip(clip, cx);
        } else if wanted.is_none()
            && self.selected_clip.is_none()
            && self.state.active_tab == AppTab::Clips
            && !self.library.grid
        {
            // The player is empty only if there is nothing to play.
            if let Some(first) = self.library.clips().clips().first().cloned() {
                self.select_gallery_clip(first, cx);
            }
        }
    }

    fn show_clips(&mut self, clips: Library, to_top: bool) {
        let ids = |library: &Library| -> Vec<i64> {
            library.clips().iter().map(|clip| clip.id).collect()
        };
        let moves = self.page_settled() && ids(&clips) != ids(self.library.clips());
        let motion = moves.then(|| self.next_motion());
        self.library.set_clips(clips, to_top, motion);
        if let Some(cursor) = self.library.cursor
            && self.library.clips().get(cursor).is_none()
        {
            self.library.cursor = None;
        }
    }

    /// Whether the page offers matches next to the clips, which it does once there is a use for it.
    pub(crate) fn offers_matches(&self) -> bool {
        self.clips_filter.matches
            || self.clips_matches > 0
            || self.state.config.match_recording.enabled
    }

    /// Shows matches instead of clips, or clips again.
    pub(crate) fn show_matches(&mut self, matches: bool, cx: &mut Context<Self>) {
        if self.clips_filter.matches == matches {
            return;
        }
        self.clips_filter.matches = matches;
        // The other ones are of other apps.
        self.clips_filter.group = ClipGroup::All;
        self.clips_group_select_stale = true;
        self.close_clip();
        self.library.marks.clear();
        self.library.cursor = None;
        self.library.clear();
        self.apply_filter(cx);
    }

    /// Opens the Clips page as chosen in the settings, or the player with a clip.
    pub(crate) fn open_clips_tab(&mut self, target_clip_id: Option<i64>, cx: &mut Context<Self>) {
        self.state.set_active_tab(AppTab::Clips);
        if target_clip_id.is_some_and(|id| self.library.clips().get(id).is_none()) {
            // It comes from the dashboard, where there are only clips.
            self.show_matches(false, cx);
        }
        let prefers_grid = self.state.config.ui.clips_layout == ClipsLayout::Grid;
        self.library.grid = target_clip_id.is_none() && prefers_grid;
        self.library.back_to_grid = prefers_grid;
        if let Some(id) = target_clip_id {
            let recent = self.state.recent_clips.iter().find(|clip| clip.id == id);
            if let Some(found) = self.library.clips().get(id).or(recent).cloned() {
                self.select_gallery_clip(found, cx);
            } else {
                self.pending_select_clip_id = Some(id);
            }
        }
        self.refresh_gallery(true, cx);
        cx.notify();
    }

    /// Whether the player is on screen, rather than another page or the grid.
    fn on_player_page(&self) -> bool {
        self.page.tab == AppTab::Clips && !self.page.grid
    }

    /// Opens a clip in the player.
    pub(crate) fn select_gallery_clip(&mut self, clip: ClipRecord, cx: &mut Context<Self>) {
        self.state.selected_clip_id = Some(clip.id);
        self.library.cursor = Some(clip.id);
        self.timeline_drag = None;
        self.scrub_preview_ms = None;
        self.last_seek = None;
        self.last_mark = None;
        let same_path = self
            .selected_clip
            .as_ref()
            .is_some_and(|c| c.file_path == clip.file_path);

        if !same_path || !self.on_player_page() {
            self.fly_to_player(&clip, cx);
        }
        if !same_path || self.trim_state.is_none() {
            let tracks = clip.audio_track_names.clone();
            self.trim_state = Some(TrimRangeState::new(
                clip.duration_ms,
                tracks,
                clip.full_match,
            ));
            self.timeline_start_ms = 0;
        }
        let path = clip.file_path.clone();
        self.library.reveal(clip.id, self.on_player_page());
        self.selected_clip = Some(clip);

        if !same_path {
            let old = self.player_frame.take();
            let replaces = self.on_player_page();
            match &mut self.flight {
                Some(flight) if replaces => flight.replaces = old,
                _ => self.drop_image(old),
            }
            self.player.load(path);
            self.player_snapshot = self.player.snapshot();
            self.explain_playback();
        }
        cx.notify();
    }

    /// Leaves the player for the grid that the clip was opened from.
    pub(crate) fn back_to_grid(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_clip.as_ref().map(|clip| clip.id);
        self.player.pause();
        self.library.grid = true;
        self.library.cursor = selected;
        if let Some(id) = selected {
            self.library.reveal(id, false);
        }
        cx.notify();
    }

    pub(crate) fn set_clips_sort(&mut self, sort: ClipSort, cx: &mut Context<Self>) {
        if self.library.view.sort == sort {
            return;
        }
        self.library.view.sort = sort;
        self.save_library_view();
        let clips = self.library.clips().clips().to_vec();
        self.show_clips(Library::new(clips, sort), true);
        cx.notify();
    }

    fn save_library_view(&self) {
        if let Err(err) = self.library.view.save(&self.data_dir) {
            tracing::warn!(error = %err, "failed to save how the clips are shown");
        }
    }

    /// Takes over what the filter offers, and drops the filter if its last clip is gone.
    fn set_clips_groups(
        &mut self,
        apps: Vec<(String, u64)>,
        automatic: u64,
        cx: &mut Context<Self>,
    ) {
        if self.clips_apps == apps && self.clips_automatic == automatic {
            return;
        }
        self.clips_apps = apps;
        self.clips_automatic = automatic;
        self.clips_group_select_stale = true;
        let gone = match &self.clips_filter.group {
            ClipGroup::All => false,
            ClipGroup::Automatic => automatic == 0,
            ClipGroup::App(app) => !self
                .clips_apps
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(app)),
        };
        if gone {
            self.set_clips_group(ClipGroup::All, cx);
        }
    }

    /// Shows only some of the clips.
    pub(crate) fn set_clips_group(&mut self, group: ClipGroup, cx: &mut Context<Self>) {
        if self.clips_filter.group == group {
            return;
        }
        self.clips_filter.group = group;
        self.clips_group_select_stale = true;
        self.apply_filter(cx);
    }

    /// A click opens a clip. With Ctrl or Shift, or once clips are selected, it selects.
    pub(crate) fn click_clip(&mut self, id: i64, keys: Modifiers, cx: &mut Context<Self>) {
        if keys.shift || keys.control || !self.library.marks.is_empty() {
            self.mark_clip(id, keys.shift, cx);
        } else {
            self.open_listed_clip(id, cx);
        }
    }

    fn open_listed_clip(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(clip) = self.library.clips().get(id).cloned() {
            self.library.grid = false;
            self.select_gallery_clip(clip, cx);
        }
    }

    /// Selects a clip or takes it out. With `range`, it selects everything up to the clip.
    pub(crate) fn mark_clip(&mut self, id: i64, range: bool, cx: &mut Context<Self>) {
        let from = self.current_clip();
        let library = &mut self.library;
        if range {
            let clips = library.clips().clone();
            library.marks.extend_to(id, from, &clips);
        } else {
            library.marks.toggle(id);
        }
        if library.grid {
            library.cursor = Some(id);
        }
        cx.notify();
    }

    pub(crate) fn toggle_day_marks(&mut self, day: usize, cx: &mut Context<Self>) {
        let day = self.library.clips().day_clips(day);
        let clips = self.library.clips().clips()[day].to_vec();
        self.library.marks.toggle_all(&clips);
        cx.notify();
    }

    pub(crate) fn mark_all(&mut self, cx: &mut Context<Self>) {
        self.library.marks.clear();
        let clips = self.library.clips().clips().to_vec();
        if !clips.is_empty() {
            self.library.marks.toggle_all(&clips);
        }
        cx.notify();
    }

    pub(crate) fn clear_marks(&mut self, cx: &mut Context<Self>) {
        self.library.marks.clear();
        cx.notify();
    }

    /// The selected clips in their order on the page.
    pub(crate) fn marked_clips(&self) -> impl Iterator<Item = &ClipRecord> {
        let library = &self.library;
        let clips = library.clips().clips().iter();
        clips.filter(|clip| library.marks.contains(clip.id))
    }

    /// The clip in the player, or the highlighted one in the grid.
    pub(crate) fn current_clip(&self) -> Option<i64> {
        if self.library.grid {
            self.library.cursor
        } else {
            self.selected_clip.as_ref().map(|clip| clip.id)
        }
    }

    /// What an action applies to: the selected clips, or else the current one.
    pub(crate) fn chosen_clips(&self) -> Vec<i64> {
        if self.library.marks.is_empty() {
            self.current_clip().into_iter().collect()
        } else {
            self.marked_clips().map(|clip| clip.id).collect()
        }
    }

    /// The clip with this ID, wherever it is shown.
    pub(crate) fn clip_record(&self, id: i64) -> Option<ClipRecord> {
        let selected = self.selected_clip.as_ref().filter(|clip| clip.id == id);
        self.library.clips().get(id).or(selected).cloned()
    }

    fn clip_records(&self, ids: &[i64]) -> Vec<ClipRecord> {
        ids.iter().filter_map(|&id| self.clip_record(id)).collect()
    }

    pub(crate) fn report(&mut self, problem: Problem) {
        self.clips_notice = Some(Err(problem));
    }

    pub(crate) fn copy_clips(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        let clips = self.clip_records(&ids);
        let paths: Vec<PathBuf> = clips.iter().map(|clip| clip.file_path.clone()).collect();
        let copied = match clips.as_slice() {
            [] => return,
            [clip] => clip.file_name.clone(),
            clips => {
                let count = clips.len();
                if self.clips_filter.matches {
                    tr!("{count} matches", "{count} maç")
                } else {
                    tr!("{count} clips", "{count} klip")
                }
            }
        };
        self.clips_notice = Some(match Problem::missing_files(&clips) {
            Some(problem) => Err(problem),
            None => copy_files_to_clipboard(&paths)
                .map(|()| {
                    tr!(
                        "Copied {copied}. Paste it anywhere with Ctrl+V.",
                        "{copied} kopyalandı. İstediğin yere Ctrl+V ile yapıştır.",
                    )
                })
                .map_err(|err| {
                    tracing::warn!(error = %err, "failed to copy clips");
                    Problem::new(tr(
                        "The clipboard is busy, so nothing was copied. Try again.",
                        "Pano meşgul, hiçbir şey kopyalanmadı. Yeniden dene.",
                    ))
                }),
        });
        cx.notify();
    }

    pub(crate) fn reveal_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &self.selected_clip else {
            return;
        };
        let problem = Problem::missing_files([clip]).or_else(|| {
            let err = reveal_in_file_manager(&clip.file_path).err()?;
            tracing::warn!(error = %err, "failed to show a clip in its folder");
            Some(Problem::new(tr(
                "The folder could not be opened. Try again.",
                "Klasör açılamadı. Yeniden dene.",
            )))
        });
        if let Some(problem) = problem {
            self.report(problem);
            cx.notify();
        }
    }

    /// Whether protecting the clip changes anything, because it could be deleted automatically.
    pub(crate) fn can_keep(&self, clip: &ClipRecord) -> bool {
        let config = &self.state.config;
        let limited = if clip.full_match {
            config.match_recording.max_gb > 0
        } else if clip.auto_kills.is_some() {
            config.auto_clips.max_gb > 0 && !clip.named
        } else {
            config.replay.max_clips_gb.is_some()
        };
        clip.kept || (clip.recorded && limited)
    }

    /// Which of the clips [`Self::toggle_keep`] changes, and whether it protects them.
    pub(crate) fn keep_change<'a>(
        &self,
        clips: impl IntoIterator<Item = &'a ClipRecord>,
    ) -> Option<(Vec<i64>, bool)> {
        let clips = clips.into_iter().filter(|clip| self.can_keep(clip));
        let (kept, unkept): (Vec<_>, Vec<_>) = clips.partition(|clip| clip.kept);
        let keep = !unkept.is_empty();
        let changed = if keep { unkept } else { kept };
        let ids: Vec<i64> = changed.into_iter().map(|clip| clip.id).collect();
        (!ids.is_empty()).then_some((ids, keep))
    }

    /// Protects clips from automatic deletion, or stops protecting them if all of them are.
    pub(crate) fn toggle_keep(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        let Some((ids, kept)) = self.keep_change(&self.clip_records(&ids)) else {
            return;
        };
        match set_clips_kept(&self.data_dir, &ids, kept) {
            Ok(()) => {
                self.library.clips_mut().set_kept(&ids, kept);
                let shown = self.state.recent_clips.iter_mut();
                for clip in shown.chain(&mut self.selected_clip) {
                    if ids.contains(&clip.id) {
                        clip.kept = kept;
                    }
                }
            }
            Err(err) => self.report(Problem::new(err.explain())),
        }
        cx.notify();
    }

    fn is_deleted(&self, id: i64) -> bool {
        self.deleted_clips().any(|clip| clip.id == id)
    }

    /// Clips that are gone from every page while the gallery still has them.
    fn deleted_clips(&self) -> impl Iterator<Item = &ClipRecord> {
        let trash = self.trash.iter().flat_map(|trash| &trash.clips);
        trash.chain(&self.deleting)
    }

    /// Takes deleted clips out of the number of clips of each app and of the automatic ones.
    fn hide_deleted(&self, apps: &mut Vec<(String, u64)>, automatic: &mut u64) {
        let matches = self.clips_filter.matches;
        let deleted = self.deleted_clips();
        for clip in deleted.filter(|clip| clip.full_match == matches) {
            if clip.auto_kills.is_some() {
                *automatic = automatic.saturating_sub(1);
            }
            let app = apps
                .iter_mut()
                .find(|(name, _)| name.eq_ignore_ascii_case(clip.app_name.trim()));
            if let Some((_, clips)) = app {
                *clips = clips.saturating_sub(1);
            }
        }
        apps.retain(|(_, clips)| *clips > 0);
    }

    /// The last thing that can still be undone, with its motion.
    pub(crate) fn undoable(&self) -> Option<(Undo, usize)> {
        let clips = self.trash.as_ref();
        let clips = clips.map(|trash| {
            let count = trash.clips.len();
            let only_matches = trash.clips.iter().all(|clip| clip.full_match);
            let undo = if only_matches {
                Undo::Matches(count)
            } else {
                Undo::Clips(count)
            };
            (undo, trash.seq)
        });
        let settings = self.replaced_settings.as_ref();
        let settings = settings.map(|replaced| (Undo::Settings, replaced.seq));
        clips
            .into_iter()
            .chain(settings)
            .max_by_key(|&(_, seq)| seq)
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        match self.undoable() {
            Some((Undo::Clips(_) | Undo::Matches(_), _)) => self.undo_delete(cx),
            Some((Undo::Settings, _)) => self.undo_settings(cx),
            None => {}
        }
    }

    /// Takes clips off every page. Their files go to the Recycle Bin when [`UNDO_TIME`] is over.
    pub(crate) fn delete_clips(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        let clips = self.clip_records(&ids);
        if clips.is_empty() {
            return;
        }
        let next = self.library.clips().neighbor(&ids).cloned();
        // Deleting one clip after another is one step back.
        let mut all = self.trash.take().map_or(Vec::new(), |trash| trash.clips);
        all.extend(clips);
        self.trash = Some(Trash {
            clips: all,
            seq: self.next_motion(),
            _timer: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNDO_TIME).await;
                let _ = this.update(cx, |app, cx| app.empty_trash(cx));
            }),
        });

        let left = self.library.clips().without(&ids, self.library.view.sort);
        self.library.marks.clear();
        self.show_clips(left, false);
        let recent = self.state.recent_clips.clone();
        self.show_recent_clips(recent);

        self.library.cursor = next.as_ref().map(|clip| clip.id);
        self.leave_clip(&ids, next, cx);
        // The number of clips of each app changed.
        self.refresh_gallery(false, cx);
    }

    /// Opens `next` if the player has one of the clips with these IDs, which are gone.
    fn leave_clip(&mut self, ids: &[i64], next: Option<ClipRecord>, cx: &mut Context<Self>) {
        let selected = self.selected_clip.as_ref().map(|clip| clip.id);
        if selected.is_some_and(|id| ids.contains(&id)) {
            match next {
                Some(next) if !self.library.grid => self.select_gallery_clip(next, cx),
                _ => self.close_clip(),
            }
        }
    }

    /// Goes on without clips that are not in the gallery any more.
    pub(crate) fn leave_clips(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        let next = self.library.clips().neighbor(ids).cloned();
        self.leave_clip(ids, next, cx);
    }

    /// Leaves the player empty and closes its file.
    fn close_clip(&mut self) {
        let frame = self.player_frame.take();
        self.drop_image(frame);
        self.timeline_drag = None;
        self.scrub_preview_ms = None;
        self.selected_clip = None;
        self.trim_state = None;
        self.player_problem = None;
        self.state.selected_clip_id = None;
        self.player.stop();
    }

    pub(crate) fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some(trash) = self.trash.take() else {
            return;
        };
        if let [clip] = trash.clips.as_slice() {
            if self.library.grid {
                self.library.cursor = Some(clip.id);
            } else {
                self.pending_select_clip_id = Some(clip.id);
            }
        }
        self.refresh_gallery(false, cx);
        self.refresh_recent_clips(cx);
    }

    /// Moves the files of deleted clips to the Recycle Bin.
    fn empty_trash(&mut self, cx: &mut Context<Self>) {
        let Some(trash) = self.trash.take() else {
            return;
        };
        let ids: Vec<i64> = trash.clips.iter().map(|clip| clip.id).collect();
        self.deleting.extend(trash.clips);
        cx.notify();

        let data_dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let deleted = ids.clone();
            let result = cx
                .background_executor()
                .spawn(async move { delete_clips_from_store(&data_dir, &deleted) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.deleting.retain(|clip| !ids.contains(&clip.id));
                if let Err(err) = result {
                    tracing::warn!(error = %err, "failed to delete clips");
                    app.report(Problem::new(tr(
                        "Not every clip was deleted. Close other programs that use them and try again.",
                        "Bazı klipler silinemedi. Onları kullanan programları kapatıp yeniden dene.",
                    )));
                }
                app.refresh_gallery(false, cx);
                app.refresh_recent_clips(cx);
            });
        })
        .detach();
    }

    /// Deletes what is in the trash before the window closes.
    pub(crate) fn empty_trash_now(&mut self) {
        let Some(trash) = self.trash.take() else {
            return;
        };
        let ids: Vec<i64> = trash.clips.iter().map(|clip| clip.id).collect();
        if let Err(err) = delete_clips_from_store(&self.data_dir, &ids) {
            tracing::warn!(error = %err, "failed to delete clips while closing");
        }
    }

    /// Starts dragging clips to another program once the pointer has moved far enough.
    pub(crate) fn pointer_dragged(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !event.dragging() {
            self.drag_out = None;
        }
        let far = |drag: &mut crate::views::library::DragOut| {
            (event.position - drag.from).magnitude() > DRAG_START_PX
        };
        let Some(drag) = self.drag_out.take_if(far) else {
            return;
        };
        let marked = self.library.marks.contains(drag.id);
        let paths: Vec<PathBuf> = if marked {
            self.marked_clips()
                .map(|clip| clip.file_path.clone())
                .collect()
        } else {
            vec![drag.path]
        };
        let ids = if marked {
            self.chosen_clips()
        } else {
            vec![drag.id]
        };
        if let Some(problem) = Problem::missing_files(&self.clip_records(&ids)) {
            self.report(problem);
            cx.notify();
            return;
        }
        // It runs between two updates, because Windows runs the whole window until the drop.
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Err(err) = drag_files(&paths) {
                let _ = this.update(cx, |app, cx| {
                    app.report(Problem::new(err.explain()));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.player.toggle_mute();
        self.player_snapshot = self.player.snapshot();
        cx.notify();
    }

    pub(crate) fn set_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.player.set_speed(speed);
        self.player_snapshot = self.player.snapshot();
        cx.notify();
    }

    fn change_speed(&mut self, faster: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.player_snapshot.speed;
        let next = if faster {
            SPEEDS.into_iter().find(|speed| *speed > now)
        } else {
            SPEEDS.into_iter().rfind(|speed| *speed < now)
        };
        if let Some(speed) = next {
            self.set_speed(speed, cx);
            show_speed(&self.speed_select, speed, window, cx);
        }
    }

    /// What the timeline shows of the selected clip.
    pub(crate) fn timeline_view(&self) -> TimelineView {
        let full_match = self.selected_clip.as_ref();
        let full_match = full_match.is_some_and(|clip| clip.full_match);
        TimelineView::new(self.clip_duration_ms(), full_match, self.timeline_start_ms)
    }

    /// Keeps the playback position on the timeline.
    pub(crate) fn follow_playhead(&mut self) {
        let position = self.player_snapshot.position_ms;
        let view = self.timeline_view();
        self.timeline_start_ms = view
            .following(self.scrub_preview_ms.unwrap_or(position))
            .start_ms;
    }

    fn seek_by(&mut self, step_ms: i64, cx: &mut Context<Self>) {
        let duration_ms = self.clip_duration_ms();
        if duration_ms == 0 {
            return;
        }
        let target = self.settled_position().saturating_add_signed(step_ms);
        self.seek_to(target.min(duration_ms), cx);
    }

    /// The playback position after the last seek, even if the player is not there yet, so that
    /// steps in quick succession add up.
    fn settled_position(&self) -> u64 {
        let recent = self
            .last_seek
            .filter(|(at, _)| at.elapsed() < SEEK_SETTLED)
            .map(|(_, target)| target);
        recent.unwrap_or(self.player_snapshot.position_ms)
    }

    /// Kills and the user's own marks in the match that plays.
    pub(crate) fn marks(&self) -> Vec<Mark> {
        let clip = self.selected_clip.as_ref();
        clip.map_or_else(Vec::new, |clip| {
            Mark::in_order(&clip.kill_marks, &clip.user_marks)
        })
    }

    /// The mark that [`Self::jump_to_mark`] would go to.
    pub(crate) fn mark_to_jump_to(&self, forward: bool) -> Option<Mark> {
        let from = self.settled_position();
        next_mark(&self.marks(), from, self.last_mark, forward)
    }

    /// Goes to shortly before the next or the previous mark.
    pub(crate) fn jump_to_mark(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(mark) = self.mark_to_jump_to(forward) {
            self.last_mark = Some(mark);
            self.seek_to(mark.run_up_ms(), cx);
        }
    }

    fn seek_to(&mut self, target: u64, cx: &mut Context<Self>) {
        self.last_seek = Some((Instant::now(), target));
        self.player.seek_ms(target);
        if self.player_fullscreen {
            self.show_player_controls(cx);
        }
        cx.notify();
    }

    fn go_to_neighbor(&mut self, direction: Direction, extend: bool, cx: &mut Context<Self>) {
        let library = &self.library;
        let current = self.current_clip();
        let Some(from) = current.and_then(|id| library.clips().position(id)) else {
            if let Some(first) = library.clips().clips().first().map(|clip| clip.id) {
                self.go_to(first, cx);
            }
            return;
        };
        let to = library.shelf().neighbor(from, direction);
        let id = library.clips().clips()[to].id;
        if extend {
            self.mark_clip(id, true, cx);
        }
        if to != from {
            self.go_to(id, cx);
        }
    }

    fn go_to(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.library.grid {
            self.library.cursor = Some(id);
            self.library.reveal(id, true);
            cx.notify();
        } else {
            self.open_listed_clip(id, cx);
        }
    }

    /// Keys on the Clips page, and the way back on every page. They are listed
    /// for the user in the settings.
    pub(crate) fn handle_clips_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        let key = event.keystroke.key.as_str();
        let keys = event.keystroke.modifiers;
        let contexts = window.context_stack();
        let inside = |name: &str| contexts.iter().any(|context| context.contains(name));
        if inside("Input") {
            if key == "escape" && self.state.active_tab == AppTab::Clips {
                self.cancel_rename(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if keys.alt || keys.platform || keys.function {
            return;
        }
        if keys.control && !keys.shift && key == "z" && self.undoable().is_some() {
            self.undo(cx);
            cx.stop_propagation();
            return;
        }
        if self.state.active_tab != AppTab::Clips || self.setup_open || inside("Select") {
            return;
        }
        let handled = if keys.control {
            !event.is_held && !keys.shift && self.handle_library_chord(key, window, cx)
        } else {
            self.handle_library_key(key, keys.shift, event.is_held, window, cx)
        };
        if handled {
            cx.stop_propagation();
        }
    }

    /// Keys together with Ctrl.
    fn handle_library_chord(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            _ if self.player_fullscreen => return false,
            "a" => self.mark_all(cx),
            "c" => self.copy_clips(self.chosen_clips(), cx),
            "f" => {
                let search = self.clips_search_input.clone();
                search.update(cx, |input, cx| input.focus(window, cx));
            }
            _ => return false,
        }
        true
    }

    fn handle_library_key(
        &mut self,
        key: &str,
        shift: bool,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let grid = self.library.grid;
        let playing = !grid && self.selected_clip.is_some();
        // A focused button takes Space and Enter for itself.
        let on_page = self.hotkey_focus_handle.is_focused(window);
        let direction = match key {
            "left" => Some(Direction::Left),
            "right" => Some(Direction::Right),
            "up" => Some(Direction::Up),
            "down" => Some(Direction::Down),
            _ => None,
        };
        match direction {
            Some(direction @ (Direction::Left | Direction::Right)) if !grid => {
                let step = if shift {
                    SHORT_SEEK_STEP_MS
                } else {
                    SEEK_STEP_MS
                };
                let back = direction == Direction::Left;
                self.seek_by(if back { -step } else { step }, cx);
                return playing;
            }
            Some(_) if self.player_fullscreen => return false,
            Some(direction) => {
                self.go_to_neighbor(direction, shift, cx);
                return true;
            }
            None if held || shift => return false,
            None => {}
        }
        match key {
            "escape" if self.player_fullscreen => self.toggle_player_fullscreen(window, cx),
            "escape" if !self.library.marks.is_empty() => self.clear_marks(cx),
            "escape" if !grid && self.library.back_to_grid => self.back_to_grid(cx),
            "f" if playing => self.toggle_player_fullscreen(window, cx),
            "space" if playing && on_page => self.toggle_playback(cx),
            "m" if playing => self.toggle_mute(cx),
            "," if playing => self.change_speed(false, window, cx),
            "." if playing => self.change_speed(true, window, cx),
            "i" if playing => self.set_trim_bound_to_playhead(true, cx),
            "o" if playing => self.set_trim_bound_to_playhead(false, cx),
            "b" if playing => self.jump_to_mark(false, cx),
            "n" if playing => self.jump_to_mark(true, cx),
            // What follows would happen out of sight.
            _ if self.player_fullscreen => return false,
            "home" | "end" => {
                let clips = self.library.clips().clips();
                let clip = if key == "home" {
                    clips.first()
                } else {
                    clips.last()
                };
                if let Some(id) = clip.map(|clip| clip.id) {
                    self.go_to(id, cx);
                }
            }
            "f2" => self.start_rename(window, cx),
            "k" => self.toggle_keep(self.chosen_clips(), cx),
            "delete" => self.delete_clips(self.chosen_clips(), cx),
            "f5" => self.refresh_gallery(true, cx),
            "enter" | "space" if grid && on_page => {
                let Some(id) = self.library.cursor else {
                    return false;
                };
                if key == "enter" {
                    self.open_listed_clip(id, cx);
                } else {
                    self.mark_clip(id, false, cx);
                }
            }
            _ => return false,
        }
        true
    }
}
