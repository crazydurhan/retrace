//! Order, days, and selection of the clips on the Clips page, and where each clip goes.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::{fs, io};

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use gpui_kit::{Point, point};
use retrace_core::{Language, language, tr};
use retrace_gallery::{ClipRecord, parse_timestamp_from_filename};
use serde::{Deserialize, Serialize};

/// Order of the clips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipSort {
    /// Latest recording first, in days.
    #[default]
    Newest,
    /// Earliest recording first, in days.
    Oldest,
    /// Longest clip first.
    Longest,
    /// Largest file first.
    Largest,
}

impl ClipSort {
    /// Every order, as the user sees them.
    pub const ALL: [Self; 4] = [Self::Newest, Self::Oldest, Self::Longest, Self::Largest];

    /// Name of the order.
    pub fn label(self) -> &'static str {
        match self {
            Self::Newest => tr("Newest", "En yeni"),
            Self::Oldest => tr("Oldest", "En eski"),
            Self::Longest => tr("Longest", "En uzun"),
            Self::Largest => tr("Largest", "En büyük"),
        }
    }

    /// Whether clips of one day are next to each other.
    pub fn by_day(self) -> bool {
        matches!(self, Self::Newest | Self::Oldest)
    }

    fn apply(self, clips: &mut [ClipRecord]) {
        clips.sort_by_cached_key(|clip| {
            let recorded = recorded_at(clip).and_utc().timestamp();
            let latest_first = (-recorded, -clip.id);
            match self {
                Self::Newest => (0, latest_first),
                Self::Oldest => (0, (recorded, clip.id)),
                Self::Longest => (-(clip.duration_ms as i64), latest_first),
                Self::Largest => (-(clip.size_bytes as i64), latest_first),
            }
        });
    }
}

/// When the clip was recorded, in local time.
pub fn recorded_at(clip: &ClipRecord) -> NaiveDateTime {
    let at = DateTime::from_timestamp(clip.created_at_unix, 0).unwrap_or_default();
    if parse_timestamp_from_filename(&clip.file_name).is_some() {
        // The recorder writes local time into the name.
        at.naive_utc()
    } else {
        at.with_timezone(&Local).naive_local()
    }
}

const TURKISH_WEEKDAYS: [&str; 7] = [
    "Pazartesi",
    "Salı",
    "Çarşamba",
    "Perşembe",
    "Cuma",
    "Cumartesi",
    "Pazar",
];
const TURKISH_MONTHS: [&str; 12] = [
    "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim",
    "Kasım", "Aralık",
];

/// Names a day the way people do, seen from `today`.
pub fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => return tr("Today", "Bugün").to_string(),
        1 => return tr("Yesterday", "Dün").to_string(),
        2..=6 => {
            return match language() {
                Language::English => day.format("%A").to_string(),
                Language::Turkish => {
                    TURKISH_WEEKDAYS[day.weekday().num_days_from_monday() as usize].to_string()
                }
            };
        }
        _ => {}
    }
    let month = match language() {
        Language::English => day.format("%B").to_string(),
        Language::Turkish => TURKISH_MONTHS[day.month0() as usize].to_string(),
    };
    dated(day, &month, today)
}

/// Day and month, with the year if it is not the current one.
fn dated(day: NaiveDate, month: &str, today: NaiveDate) -> String {
    let (number, year) = (day.day(), day.year());
    if year == today.year() {
        format!("{number} {month}")
    } else {
        format!("{number} {month} {year}")
    }
}

/// Date and time for a clip that is not under the heading of its day.
pub fn moment_label(at: NaiveDateTime, today: NaiveDate) -> String {
    let month = match language() {
        Language::English => at.format("%b").to_string(),
        Language::Turkish => TURKISH_MONTHS[at.month0() as usize]
            .chars()
            .take(3)
            .collect(),
    };
    format!(
        "{}, {}",
        dated(at.date(), &month, today),
        at.format("%H:%M")
    )
}

/// Something with a place on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The clip with this ID.
    Clip(i64),
    /// The heading of a day.
    Day(NaiveDate),
}

/// Clips recorded on the same day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Day {
    /// The date.
    pub date: NaiveDate,
    /// Place of its first clip in [`Library::clips`].
    pub first: usize,
}

/// The clips on the page in their order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Library {
    clips: Vec<ClipRecord>,
    days: Vec<Day>,
}

impl Library {
    /// Puts `clips` in order. Only an order by date has days.
    pub fn new(mut clips: Vec<ClipRecord>, sort: ClipSort) -> Self {
        sort.apply(&mut clips);
        let mut days: Vec<Day> = Vec::new();
        if sort.by_day() {
            for (first, clip) in clips.iter().enumerate() {
                let date = recorded_at(clip).date();
                if days.last().is_none_or(|day| day.date != date) {
                    days.push(Day { date, first });
                }
            }
        }
        Self { clips, days }
    }

    /// Every clip in order.
    pub fn clips(&self) -> &[ClipRecord] {
        &self.clips
    }

    /// The days in order, or nothing if the clips are not in order of their date.
    pub fn days(&self) -> &[Day] {
        &self.days
    }

    /// The clip with this ID.
    pub fn get(&self, id: i64) -> Option<&ClipRecord> {
        self.clips.iter().find(|clip| clip.id == id)
    }

    /// Place of the clip with this ID.
    pub fn position(&self, id: i64) -> Option<usize> {
        self.clips.iter().position(|clip| clip.id == id)
    }

    /// Places of the clips in `days()[day]`.
    pub fn day_clips(&self, day: usize) -> Range<usize> {
        let end = self
            .days
            .get(day + 1)
            .map_or(self.clips.len(), |next| next.first);
        self.days.get(day).map_or(0..0, |day| day.first..end)
    }

    /// Protects clips from automatic deletion, or stops protecting them.
    pub fn set_kept(&mut self, ids: &[i64], kept: bool) {
        for clip in self.clips.iter_mut().filter(|clip| ids.contains(&clip.id)) {
            clip.kept = kept;
        }
    }

    /// The library without some of its clips.
    pub fn without(&self, ids: &[i64], sort: ClipSort) -> Self {
        let left = self.clips.iter().filter(|clip| !ids.contains(&clip.id));
        Self::new(left.cloned().collect(), sort)
    }

    /// The clip to go to when `ids` are deleted: the one after the first of them, or the last one.
    pub fn neighbor(&self, ids: &[i64]) -> Option<&ClipRecord> {
        let gone = |clip: &&ClipRecord| ids.contains(&clip.id);
        let first = self.clips.iter().position(|clip| gone(&clip))?;
        let after = self.clips[first..].iter().find(|clip| !gone(clip));
        after.or_else(|| self.clips[..first].last())
    }
}

/// Clips that the user selected to do something with all of them.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    ids: HashSet<i64>,
    /// Where a range starts.
    anchor: Option<i64>,
    /// What was selected before the range.
    before: HashSet<i64>,
}

impl Marks {
    /// Whether nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// How many clips are selected.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether the clip is selected.
    pub fn contains(&self, id: i64) -> bool {
        self.ids.contains(&id)
    }

    /// Selects nothing.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Selects a clip, or takes it out.
    pub fn toggle(&mut self, id: i64) {
        if !self.ids.remove(&id) {
            self.ids.insert(id);
        }
        self.anchor = Some(id);
        self.before.clone_from(&self.ids);
    }

    /// Selects `clips` too, or takes them out if they all are selected.
    pub fn toggle_all(&mut self, clips: &[ClipRecord]) {
        if clips.iter().all(|clip| self.contains(clip.id)) {
            for clip in clips {
                self.ids.remove(&clip.id);
            }
        } else {
            self.ids.extend(clips.iter().map(|clip| clip.id));
        }
        self.anchor = None;
        self.before.clone_from(&self.ids);
    }

    /// Selects everything from the last selected clip to `id`. A range that starts there replaces
    /// the previous one. `from` is where the first range starts.
    pub fn extend_to(&mut self, id: i64, from: Option<i64>, library: &Library) {
        let anchor = *self.anchor.get_or_insert(from.unwrap_or(id));
        let Some(end) = library.position(id) else {
            return;
        };
        let start = library.position(anchor).unwrap_or(end);
        let range = &library.clips()[start.min(end)..=start.max(end)];
        self.ids.clone_from(&self.before);
        self.ids.extend(range.iter().map(|clip| clip.id));
    }

    /// Forgets clips that are no longer on the page, so that nobody deletes what they cannot see.
    pub fn retain(&mut self, library: &Library) {
        if self.is_empty() {
            return;
        }
        let there: HashSet<i64> = library.clips().iter().map(|clip| clip.id).collect();
        self.ids.retain(|id| there.contains(id));
        self.before.retain(|id| there.contains(id));
        self.anchor = self.anchor.filter(|id| there.contains(id));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Section {
    first: usize,
    count: usize,
    top: f32,
}

/// Direction of an arrow key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// To the clip before.
    Left,
    /// To the clip after.
    Right,
    /// To the row above.
    Up,
    /// To the row below.
    Down,
}

/// Places for the clips in rows, with a heading above the clips of each day. Positions are
/// logical pixels from the top left of the whole content.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shelf {
    sections: Vec<Section>,
    columns: usize,
    step: Point<f32>,
    heading: f32,
    height: f32,
}

impl Shelf {
    /// Places the clips of `library`. `step` is the distance to the next column and row, and
    /// `heading` the height of the heading above each day.
    pub fn new(library: &Library, columns: usize, step: Point<f32>, heading: f32) -> Self {
        let columns = columns.max(1);
        let days = library.days().len();
        let ranges = (0..days).map(|day| library.day_clips(day));
        // Without days, all clips are one section without a heading.
        let all = (days == 0).then_some(0..library.clips().len());
        let mut top = 0.0;
        let sections = ranges
            .chain(all)
            .map(|range| {
                let section = Section {
                    first: range.start,
                    count: range.len(),
                    top,
                };
                let heading = if days == 0 { 0.0 } else { heading };
                top += heading + range.len().div_ceil(columns) as f32 * step.y;
                section
            })
            .collect();
        Self {
            sections,
            columns,
            step,
            heading: if days == 0 { 0.0 } else { heading },
            height: top,
        }
    }

    /// Height of everything.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Distance to the next column and row.
    pub fn step(&self) -> Point<f32> {
        self.step
    }

    /// Height of the heading above each day.
    pub fn heading(&self) -> f32 {
        self.heading
    }

    fn section_of(&self, index: usize) -> &Section {
        let after = self.sections.partition_point(|s| s.first <= index);
        &self.sections[after.saturating_sub(1)]
    }

    /// Top left of the clip at `index`.
    pub fn place(&self, index: usize) -> Point<f32> {
        let section = self.section_of(index);
        let within = index.saturating_sub(section.first);
        point(
            (within % self.columns) as f32 * self.step.x,
            section.top + self.heading + (within / self.columns) as f32 * self.step.y,
        )
    }

    /// Clips that can be seen between `top` and `bottom`.
    pub fn visible(&self, top: f32, bottom: f32) -> Range<usize> {
        let row_at = |section: &Section, y: f32| {
            ((y - section.top - self.heading) / self.step.y).max(0.0) as usize * self.columns
        };
        let first = self.sections.iter().rev().find(|s| s.top <= top.max(0.0));
        let below = |s: &&Section| s.top + self.heading < bottom;
        let last = self.sections.iter().rev().find(below);
        let start = first.map_or(0, |s| s.first + row_at(s, top).min(s.count));
        let end = last.map_or(0, |s| {
            s.first + (row_at(s, bottom) + self.columns).min(s.count)
        });
        start..end.max(start)
    }

    /// Top of the heading of every day that can be seen between `top` and `bottom`.
    pub fn headings(&self, top: f32, bottom: f32) -> impl Iterator<Item = (usize, f32)> + '_ {
        let has_headings = self.heading > 0.0;
        self.sections
            .iter()
            .enumerate()
            .filter(move |(_, s)| has_headings && s.top + self.heading > top && s.top < bottom)
            .map(|(day, section)| (day, section.top))
    }

    /// The day whose heading stays at the top of a page scrolled by `scroll`, and how far the
    /// next heading has pushed it out.
    pub fn pinned(&self, scroll: f32) -> Option<(usize, f32)> {
        if self.heading <= 0.0 {
            return None;
        }
        let after = self.sections.partition_point(|s| s.top <= scroll.max(0.0));
        let day = after.checked_sub(1)?;
        let pushed = self.sections.get(after).map_or(0.0, |next| {
            (next.top - scroll.max(0.0) - self.heading).min(0.0)
        });
        Some((day, pushed))
    }

    /// The clip that an arrow key goes to from `index`. It stays on the same clip at the edges.
    pub fn neighbor(&self, index: usize, direction: Direction) -> usize {
        let total: usize = self.sections.iter().map(|s| s.count).sum();
        let section = self.section_of(index);
        let within = index.saturating_sub(section.first);
        let (row, column) = (within / self.columns, within % self.columns);
        let in_row = |section: &Section, row: usize| {
            section.first + (row * self.columns + column).min(section.count.saturating_sub(1))
        };
        let last_row = |section: &Section| section.count.saturating_sub(1) / self.columns;
        let place = self.sections.partition_point(|s| s.first <= index);
        match direction {
            Direction::Left => index.saturating_sub(1),
            Direction::Right => (index + 1).min(total.saturating_sub(1)),
            Direction::Up if row > 0 => index - self.columns,
            Direction::Up => match place.checked_sub(2).map(|before| &self.sections[before]) {
                Some(before) => in_row(before, last_row(before)),
                None => index,
            },
            Direction::Down if row < last_row(section) => in_row(section, row + 1),
            Direction::Down => match self.sections.get(place) {
                Some(after) => in_row(after, 0),
                None => index,
            },
        }
    }
}

/// How the user left the Clips page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryView {
    /// Order of the clips.
    pub sort: ClipSort,
}

impl LibraryView {
    /// Reads the view saved in `data_dir`, or the default if there is none that can be used.
    pub fn load(data_dir: &Path) -> Self {
        fs::read(view_path(data_dir))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Saves the view in `data_dir`.
    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        fs::create_dir_all(data_dir)?;
        fs::write(view_path(data_dir), serde_json::to_vec(self)?)
    }
}

fn view_path(data_dir: &Path) -> PathBuf {
    data_dir.join("library.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: i64, name: &str, size_bytes: u64) -> ClipRecord {
        ClipRecord {
            id,
            file_path: PathBuf::from(name),
            file_name: name.to_string(),
            app_name: "Game".to_string(),
            created_at_unix: parse_timestamp_from_filename(name).unwrap(),
            duration_ms: 1_000 * id as u64,
            size_bytes,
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

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    /// Three clips on the 26th and two on the 24th, newest first.
    fn library(sort: ClipSort) -> Library {
        let clips = vec![
            clip(1, "2026-12-24_10-00-00_Game.mp4", 50),
            clip(2, "2026-12-24_23-59-59_Game.mp4", 10),
            clip(3, "2026-12-26_00-00-01_Game.mp4", 30),
            clip(4, "2026-12-26_12-00-00_Game.mp4", 40),
            clip(5, "2026-12-26_21-14-05_Game.mp4", 20),
        ];
        Library::new(clips, sort)
    }

    fn ids(library: &Library) -> Vec<i64> {
        library.clips().iter().map(|clip| clip.id).collect()
    }

    fn marked(marks: &Marks) -> Vec<i64> {
        let mut ids: Vec<i64> = marks.ids.iter().copied().collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn clips_are_in_days_only_when_sorted_by_date() {
        let newest = library(ClipSort::Newest);
        assert_eq!(ids(&newest), [5, 4, 3, 2, 1]);
        assert_eq!(
            newest.days(),
            [
                Day {
                    date: date(2026, 12, 26),
                    first: 0
                },
                Day {
                    date: date(2026, 12, 24),
                    first: 3
                },
            ]
        );
        assert_eq!((newest.day_clips(0), newest.day_clips(1)), (0..3, 3..5));
        assert_eq!(ids(&library(ClipSort::Oldest)), [1, 2, 3, 4, 5]);

        let largest = library(ClipSort::Largest);
        assert_eq!(ids(&largest), [1, 4, 3, 5, 2]);
        assert!(largest.days().is_empty());
        assert_eq!(ids(&library(ClipSort::Longest)), [5, 4, 3, 2, 1]);
    }

    #[test]
    fn days_have_everyday_names() {
        let today = date(2026, 12, 27);
        let label = |day| day_label(day, today);
        assert_eq!(label(today), "Today");
        assert_eq!(label(date(2026, 12, 26)), "Yesterday");
        assert_eq!(label(date(2026, 12, 21)), "Monday");
        assert_eq!(label(date(2026, 12, 20)), "20 December");
        assert_eq!(label(date(2025, 3, 1)), "1 March 2025");
        // A clock that was wrong once must not name the wrong day.
        assert_eq!(label(date(2026, 12, 28)), "28 December");

        let at = |day: NaiveDate| day.and_hms_opt(21, 5, 0).unwrap();
        assert_eq!(moment_label(at(today), today), "27 Dec, 21:05");
        assert_eq!(
            moment_label(at(date(2025, 3, 1)), today),
            "1 Mar 2025, 21:05"
        );
    }

    #[test]
    fn after_deleting_the_next_clip_is_open() {
        let library = library(ClipSort::Newest);
        let next = |ids: &[i64]| library.neighbor(ids).map(|clip| clip.id);
        assert_eq!(next(&[4]), Some(3));
        assert_eq!(next(&[4, 3]), Some(2));
        assert_eq!(next(&[1]), Some(2));
        assert_eq!(next(&[5, 4, 3, 2, 1]), None);
        assert_eq!(ids(&library.without(&[4, 1], ClipSort::Newest)), [5, 3, 2]);
    }

    #[test]
    fn a_range_grows_and_shrinks_from_where_it_started() {
        let library = library(ClipSort::Newest);
        let mut marks = Marks::default();
        marks.toggle(1);
        marks.toggle(5);
        marks.extend_to(3, None, &library);
        assert_eq!(marked(&marks), [1, 3, 4, 5]);
        marks.extend_to(4, None, &library);
        assert_eq!(marked(&marks), [1, 4, 5]);
        marks.toggle(4);
        assert_eq!(marked(&marks), [1, 5]);

        marks.clear();
        marks.extend_to(3, Some(4), &library);
        assert_eq!(marked(&marks), [3, 4]);

        marks.toggle_all(&library.clips()[..3]);
        assert_eq!(marked(&marks), [3, 4, 5]);
        marks.toggle_all(&library.clips()[..3]);
        assert!(marks.is_empty());
    }

    #[test]
    fn clips_out_of_sight_are_not_selected() {
        let library = library(ClipSort::Newest);
        let mut marks = Marks::default();
        marks.toggle_all(library.clips());
        assert_eq!(marks.len(), 5);
        marks.retain(&library.without(&[2, 3], ClipSort::Newest));
        assert_eq!(marked(&marks), [1, 4, 5]);
    }

    #[test]
    fn shelf_places_each_day_below_its_heading() {
        // Two columns: 26th in rows (5 4) (3), 24th in row (2 1).
        let library = library(ClipSort::Newest);
        let shelf = Shelf::new(&library, 2, point(100.0, 50.0), 20.0);
        let places: Vec<_> = (0..5).map(|i| shelf.place(i)).collect();
        assert_eq!(
            places,
            [
                point(0.0, 20.0),
                point(100.0, 20.0),
                point(0.0, 70.0),
                point(0.0, 140.0),
                point(100.0, 140.0),
            ]
        );
        assert_eq!(shelf.height(), 190.0);

        assert_eq!(shelf.visible(0.0, 190.0), 0..5);
        assert_eq!(shelf.visible(0.0, 60.0), 0..2);
        assert_eq!(shelf.visible(71.0, 130.0), 2..3);
        assert_eq!(shelf.visible(125.0, 400.0), 3..5);
        assert_eq!(shelf.headings(0.0, 100.0).collect::<Vec<_>>(), [(0, 0.0)]);
        assert_eq!(
            shelf.headings(30.0, 200.0).collect::<Vec<_>>(),
            [(1, 120.0)]
        );

        let flat = Shelf::new(&super::Library::default(), 3, point(10.0, 10.0), 20.0);
        assert_eq!((flat.height(), flat.visible(0.0, 500.0)), (0.0, 0..0));
        assert_eq!(flat.pinned(0.0), None);
    }

    #[test]
    fn next_heading_pushes_out_the_one_at_the_top() {
        let library = library(ClipSort::Newest);
        let shelf = Shelf::new(&library, 2, point(100.0, 50.0), 20.0);
        assert_eq!(shelf.pinned(-5.0), Some((0, 0.0)));
        assert_eq!(shelf.pinned(100.0), Some((0, 0.0)));
        assert_eq!(shelf.pinned(110.0), Some((0, -10.0)));
        assert_eq!(shelf.pinned(120.0), Some((1, 0.0)));
    }

    #[test]
    fn arrow_keys_move_across_days() {
        let library = library(ClipSort::Newest);
        let shelf = Shelf::new(&library, 2, point(100.0, 50.0), 20.0);
        use Direction::{Down, Left, Right, Up};
        let steps = [
            (0, Left, 0),
            (0, Right, 1),
            (2, Right, 3),
            (4, Right, 4),
            // The row below is not full.
            (1, Down, 2),
            (2, Down, 3),
            (4, Down, 4),
            (4, Up, 2),
            (2, Up, 0),
            (1, Up, 1),
        ];
        for (from, direction, to) in steps {
            assert_eq!(shelf.neighbor(from, direction), to, "{from} {direction:?}");
        }
    }

    #[test]
    fn view_comes_back_after_a_restart_unless_it_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("Retrace");
        assert_eq!(LibraryView::load(&data_dir), LibraryView::default());
        let sort = ClipSort::Largest;
        let view = LibraryView { sort };
        view.save(&data_dir).unwrap();
        assert_eq!(LibraryView::load(&data_dir), view);
        fs::write(view_path(&data_dir), b"{\"sort\":\"Best\"}").unwrap();
        assert_eq!(LibraryView::load(&data_dir), LibraryView::default());
    }
}
