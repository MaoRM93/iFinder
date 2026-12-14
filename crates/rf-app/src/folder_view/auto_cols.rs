//! Details columns that are as wide as what they show.
//!
//! Fixed column widths waste space in sparse columns and crowd filenames. Automatic widths fit the displayed values and give
//! the remaining space to the name column.
//!
//! WHAT IS DONE. A column that nobody has dragged is AUTOMATIC: its width is its widest text in this listing (measured with the font
//! and size the list really uses), never less than its heading needs, plus the same air towards the next column for every column.
//! What the name column gets is everything that is left. And the tag column is shown only in a folder that has a tagged item, the
//! way the Git column is shown only inside a repository.
//!
//! WHICH COLUMN IS AUTOMATIC: one whose stored width is still the stock one ([`STOCK_W`], `ColumnPrefs::default()`'s). Dragging a
//! column's edge stores a width for THAT column alone and it stays that wide; a double click on the edge gives it back (the stock
//! width is stored again). No new setting and no new text: a settings file from an older version reads as "all automatic" unless
//! its owner had dragged something.
//!
//! WHAT IT COSTS: nothing per frame beyond comparing a key. The widths are measured again when the listing, the language, the date
//! or size style, the font or the repository's status changes. Dates and sizes are measured from the widest forms their formatters
//! can give, not from the entries; the type column looks at the extensions of at most [`SCAN`] entries; the tag column asks the tag
//! store for this folder's own items, and the Git column asks the status which states this folder's items have.

use std::collections::HashSet;
use std::sync::Arc;

use gpui_kit::*;
use rf_core::format;

use super::FolderView;
use crate::icons;
use crate::t;

/// The default relative ratio (share of table width) of a column until somebody drags it:
/// modified, created, type, size, tags, git, sync, in the order of `FolderView::col_widths`.
/// They match `ColumnPrefs::default()` (enforced by a unit test).
pub(super) const STOCK_RATIOS: [f64; 7] = [0.21, 0.21, 0.13, 0.11, 0.15, 0.14, 0.14];
pub(super) const MIN_RATIO: f64 = 0.04;
pub(super) const MAX_RATIO: f64 = 0.70;
pub(super) const MIN_COL_PX: f32 = 70.;

/// Positive motion grows the right column by exactly what the left loses.
pub(super) fn boundary_delta(right: f32, left: Option<f32>, spare: f32, wanted: f32, table: f32) -> f32 {
    let min = MIN_COL_PX.max((table * MIN_RATIO as f32).round());
    let max = (table * MAX_RATIO as f32).round();
    let give = left.map_or(spare.floor(), |w| w - min);
    let take = left.map_or(right - min, |w| max - w);
    (wanted.round() - right).clamp(-(right - min).min(take).max(0.), (max - right).min(give).max(0.))
}

#[cfg(test)]
mod boundary_tests {
    use super::boundary_delta;
    #[test]
    fn boundary_stops_at_each_neighbor() {
        let drag = |x| boundary_delta(100., Some(180.), 0., x, 1000.);
        assert_eq!(drag(145.), 45.);
        assert_eq!(drag(500.), 110.);
        assert_eq!(drag(-100.), -30.);
        assert_eq!(boundary_delta(100., None, 25., 200., 1000.), 25.);
    }
}

/// The columns measured here. The sync column (an icon and a state that few folders have) keeps its stored ratio.
const MEASURED: [bool; 7] = [true, true, true, true, true, true, false];

/// A cell's and a heading's own padding (`px_2` on both sides).
const PAD: f32 = 16.;
/// The air between a column's widest text and the next column. With the two paddings that meet there, 30 px from text to text.
const AIR: f32 = 14.;
/// A heading's sort arrow with its gap.
const ARROW: f32 = 16.;
const NARROWEST: f32 = 56.;
const WIDEST: f32 = 300.;
/// How many entries the type column looks at. Past that a rarer, longer type may be cut with an ellipsis; a folder that large is
/// not asked for one more pass over all of it.
const SCAN: usize = 20_000;
/// How many different extensions are measured one by one.
const KINDS: usize = 48;

/// The width of an automatic column: for its widest text and for its heading, whichever needs more. `air`: the room towards the
/// next column (none for a right-aligned column, whose text ends at the column's end). Pure.
pub(super) fn fit(content: f32, heading: f32, air: f32) -> f32 {
    ((content + air).max(heading + ARROW) + PAD).ceil().clamp(NARROWEST, WIDEST)
}

/// Clamps a ratio into the valid range and rounds to 4 decimal places. Pure.
pub(super) fn round_ratio(ratio: f64) -> f64 {
    ((ratio.clamp(MIN_RATIO, MAX_RATIO) * 10_000.0).round()) / 10_000.0
}

/// Whether the column at `ix` (of `FolderView::col_widths`) is automatic, from its stored ratio. Pure.
pub(super) fn automatic(ix: usize, stored_ratio: f64) -> bool {
    ix < STOCK_RATIOS.len() && MEASURED[ix] && (stored_ratio - STOCK_RATIOS[ix]).abs() < 1e-6
}

/// The relative ratio to store for a column the user dragged to `width_px` inside `table_width`:
/// never the stock ratio itself, which means "automatic". Pure.
pub(super) fn kept_ratio(ix: usize, width_px: f32, table_width: f32) -> f64 {
    let r = round_ratio(f64::from(width_px) / f64::from(table_width.max(320.)));
    if automatic(ix, r) {
        if r + 0.0001 <= MAX_RATIO {
            round_ratio(r + 0.0001)
        } else {
            round_ratio(r - 0.0001)
        }
    } else {
        r
    }
}

/// What this listing's automatic columns measure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct AutoCols {
    /// The measured minimum readable width per column (`None`: not measured).
    pub w: [Option<f32>; 7],
    /// Some item of this folder has a tag: the tag column has something to show.
    pub tags_any: bool,
}

impl AutoCols {
    /// Resolves stored relative ratios into pixel widths for a table of `table_width` pixels.
    /// Every column scales proportionally with `table_width`; untouched automatic columns also
    /// keep a readability floor from their measured content on narrow windows. Pure.
    pub(super) fn resolve(&self, ratios: [f64; 11], table_width: f32) -> [f32; 11] {
        let tw = table_width.max(320.);
        let mut out = [0.0f32; 11];
        for ix in 0..11 {
            let proportional = (ratios[ix].clamp(MIN_RATIO, MAX_RATIO) as f32 * tw).round();
            if automatic(ix, ratios[ix]) {
                let floor = self.w[ix].unwrap_or(MIN_COL_PX).max(MIN_COL_PX);
                out[ix] = proportional.max(floor);
            } else {
                out[ix] = proportional.max(MIN_COL_PX);
            }
        }
        out
    }
}

/// The kinds of items a listing has, as far as the type column's width goes.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Kinds {
    pub dir: bool,
    /// The first [`KINDS`] different extensions ("" for a file without one).
    pub exts: Vec<Arc<str>>,
    /// The longest extension among those that came after: measured too, as the likeliest to be wider than the rest.
    pub longest_more: Option<Arc<str>>,
}

/// Looks at (is a folder, extension) of the entries. Pure.
pub(super) fn kinds<'a>(entries: impl Iterator<Item = (bool, &'a Arc<str>)>) -> Kinds {
    let mut k = Kinds::default();
    let mut seen: HashSet<&str> = HashSet::new();
    for (dir, ext) in entries {
        if dir {
            k.dir = true;
        } else if seen.contains(&**ext) {
        } else if seen.len() < KINDS {
            seen.insert(ext);
            k.exts.push(ext.clone());
        } else if k.longest_more.as_ref().is_none_or(|l| ext.chars().count() > l.chars().count()) {
            k.longest_more = Some(ext.clone());
        }
    }
    k
}

/// What the measurement depends on: it is done again when this changes.
#[derive(Clone, PartialEq)]
pub(super) struct Key {
    listing: u64,
    /// A date and a size as they are written now: they change with the language and with the two style settings.
    probes: [String; 2],
    /// The interface language (a translated text's address: another language is another table).
    language: usize,
    /// "Calculate size" can stand in the size column.
    calc_link: bool,
    /// The repository's status (its address: a refreshed status is another one), 0 outside a repository.
    git: usize,
    font: SharedString,
    rem: u32,
    /// This folder's tagged items: how many and which tags (the tag store has no change counter).
    tags: (usize, u64),
}

const DAY: i64 = 86_400_000;

impl FolderView {
    /// Measures the automatic columns when something they depend on changed (see the module's text). Called at the start of a frame
    /// that draws the details list.
    pub(super) fn refresh_auto_cols(&mut self, window: &Window, cx: &App) {
        let prefs = cx.global::<crate::settings::Settings>();
        // Use a fixed representative timestamp instead of `Local::now()` so `auto_key` does not
        // invalidate every 60 seconds and re-scan/re-layout up to 20,000 rows while idle.
        const SAMPLE_DATE_MS: i64 = 1_700_000_000_000;
        let style = window.text_style();
        let rem = f32::from(window.rem_size());
        let dir = if self.is_search() { None } else { self.location().path().map(|p| p.to_path_buf()) };
        let store = &cx.global::<crate::tags::Tags>().0;
        let tagged: Vec<&rf_core::tags::Tagged> = match (&dir, prefs.columns.tags) {
            (Some(d), true) => store.tagged_in(d).collect(),
            _ => Vec::new(),
        };
        let tags_sig = tagged.iter().fold(0u64, |h, t| t.tags.iter().fold(h.rotate_left(7) ^ 0x9E37, |h, id| h.wrapping_mul(31).wrapping_add(u64::from(*id))));
        let key = Key {
            listing: self.entries_gen,
            probes: [crate::i18n::modified_time(SAMPLE_DATE_MS), format::size(1023)],
            language: t!("Boyut").as_ptr() as usize,
            calc_link: !prefs.calculate_folder_sizes,
            git: self.git.as_ref().map_or(0, |g| Arc::as_ptr(g) as usize),
            font: style.font_family.clone(),
            rem: rem.to_bits(),
            tags: (tagged.len(), tags_sig),
        };
        if self.auto_key.as_ref() == Some(&key) {
            return;
        }
        let now = chrono::Local::now().timestamp_millis();
        let (sm, xs) = (px(rem * 0.875), px(rem * 0.75));
        let font = style.font();
        let ts = window.text_system();
        let width = |s: &str, size: Pixels| -> f32 {
            if s.is_empty() {
                return 0.;
            }
            let run = TextRun { len: s.len(), font: font.clone(), color: Hsla::default(), background_color: None, underline: None, strikethrough: None };
            f32::from(ts.layout_line(s, size, &[run], None).width)
        };
        let widest = |texts: &[String], size: Pixels| texts.iter().map(|s| width(s, size)).fold(0., f32::max);
        let heading = |label: &str| width(label, xs);

        // dates: the widest forms the formatter gives in the style that is set (a full date; the longest "… ago" forms)
        let dates: Vec<String> = [400 * DAY, 59 * 60_000, 23 * 3_600_000, 6 * DAY].iter().map(|ago| crate::i18n::modified_time(now - ago)).collect();
        let date_w = widest(&dates, sm);
        // sizes: four digits, three with a unit, a decimal point; and the "calculate" link of a folder, which is drawn smaller
        // Decimal units switch to KB at 1000; include the widest bytes label in both modes.
        let sizes: Vec<String> = [999, 1023, 1023 << 10, 104_752_742, 10_726_932_152, 1023 << 30].iter().map(|b| format::size(*b)).collect();
        let size_w = widest(&sizes, sm).max(if key.calc_link { width(t!("Boyutu hesapla"), xs) } else { 0. });
        // types: what this listing has
        let k = kinds(self.entries.iter().take(SCAN).map(|e| (e.is_dir(), &e.ext)));
        let mut types: Vec<String> = k.exts.iter().chain(k.longest_more.iter()).map(|ext| icons::type_label_of(false, ext)).collect();
        if k.dir {
            types.push(icons::type_label_of(true, ""));
        }
        let type_w = widest(&types, sm);
        // tags: the dots (8 px and a gap each) and the first tag's name
        let tag_w = tagged
            .iter()
            .map(|t| {
                let name = t.tags.first().and_then(|id| store.def(*id)).map(|d| width(&crate::i18n::td(&d.name), sm)).unwrap_or(0.);
                t.tags.len() as f32 * 12. + name
            })
            .fold(0., f32::max);
        // git: the states this folder's items have now (a new state is a new status, and the column is measured again)
        let git_w = match (&self.git, &dir) {
            (Some(g), Some(d)) => rf_mac::git::states_in(g, d).into_iter().map(|s| width(super::git_label(s), sm)).fold(0., f32::max),
            _ => 0.,
        };

        self.auto_cols = AutoCols {
            w: [
                Some(fit(date_w, heading(t!("Değiştirme tarihi")), AIR)),
                Some(fit(date_w, heading(t!("Oluşturma tarihi")), AIR)),
                (!types.is_empty()).then(|| fit(type_w, heading(t!("Tür")), AIR)),
                Some(fit(size_w, heading(t!("Boyut")), 0.)),
                (!tagged.is_empty()).then(|| fit(tag_w, heading(t!("Dosya etiketi")), AIR)),
                (key.git != 0).then(|| fit(git_w, heading(t!("Git durumu")), AIR)),
                None,
            ],
            // (a place that is not a folder, and a search, keep the column as it was: its items are not "this folder's")
            tags_any: dir.is_none() || !tagged.is_empty(),
        };
        self.auto_key = Some(key);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{AIR, ARROW, AutoCols, KINDS, Kinds, MIN_COL_PX, NARROWEST, PAD, STOCK_RATIOS, WIDEST, automatic, fit, kept_ratio, kinds};

    #[test]
    fn the_stock_ratios_are_the_settings_defaults() {
        let d = crate::settings::ColumnPrefs::default();
        let stored: Vec<f64> = d.width_ratios.iter().chain(d.extra_ratios.iter()).copied().collect();
        assert_eq!(stored, STOCK_RATIOS, "a column is automatic while its stored ratio is the default one: the two lists must agree");
    }

    #[test]
    fn a_column_is_as_wide_as_its_text_or_its_heading() {
        // a date of 105 px under a heading of 96: the text decides, with the air and the padding
        assert_eq!(fit(105., 96., AIR), 105. + AIR + PAD);
        // a type of 40 px ("Dosya") under a wide heading: the heading and its arrow decide
        assert_eq!(fit(40., 90., AIR), 90. + ARROW + PAD);
        // the right-aligned size has no air of its own
        assert_eq!(fit(62., 34., 0.), 62. + PAD);
        // nothing to show: the narrowest; a text beyond all reason: the widest
        assert_eq!(fit(0., 0., AIR), NARROWEST);
        assert_eq!(fit(900., 40., AIR), WIDEST);
        assert_eq!(fit(100.2, 0., AIR), (100.2f32 + AIR + PAD).ceil(), "whole pixels");
    }

    #[test]
    fn columns_scale_proportionally_on_large_screens_and_respect_dragged_ratios() {
        let auto = AutoCols { w: [Some(155.), Some(155.), Some(90.), Some(84.), Some(90.), Some(110.), Some(77.)], tags_any: true };
        let mut ratios = [0.21, 0.21, 0.13, 0.11, 0.15, 0.14, 0.14, 0.26, 0.15, 0.16, 0.10];
        // Narrow window: untouched columns never clip below their measured readability floor
        let narrow = auto.resolve(ratios, 600.);
        assert_eq!(narrow[0], 155.);
        assert_eq!(narrow[2], 90.);
        assert_eq!(narrow[3], 84.);
        // Wide / 4K window: columns expand proportionally instead of crowding the right edge
        let wide = auto.resolve(ratios, 2200.);
        assert_eq!(wide[0], (0.21 * 2200.0f32).round());
        assert_eq!(wide[2], (0.13 * 2200.0f32).round());
        assert_eq!(wide[3], (0.11 * 2200.0f32).round());
        // Dragged column keeps its relative ratio across window resizes (even narrower than auto floor)
        ratios[0] = 0.12;
        assert_eq!(auto.resolve(ratios, 1000.)[0], 120.);
        assert_eq!(auto.resolve(ratios, 2200.)[0], 264.);
        assert_eq!(auto.resolve(ratios, 400.)[0], MIN_COL_PX);
    }

    #[test]
    fn a_drag_that_ends_on_the_stock_ratio_is_still_a_ratio_of_the_users() {
        assert_eq!(kept_ratio(0, 210., 1000.), 0.2101);
        assert_eq!(kept_ratio(3, 110., 1000.), 0.1101, "0.11 is the size column's stock ratio");
        assert_eq!(kept_ratio(0, 250., 1000.), 0.25);
        assert_eq!(kept_ratio(6, 140., 1000.), 0.14, "the sync column is never automatic");
        assert_eq!(kept_ratio(7, 260., 1000.), 0.26, "nor are the commit columns");
        assert!(automatic(2, 0.13) && !automatic(2, 0.1301) && !automatic(6, 0.14) && !automatic(9, 0.16));
    }

    #[test]
    fn the_kinds_of_a_listing() {
        let e = |s: &str| -> Arc<str> { Arc::from(s) };
        let items = [(true, e("")), (false, e("rs")), (false, e("rs")), (false, e("")), (false, e("toml")), (true, e("d"))];
        let k = kinds(items.iter().map(|(d, x)| (*d, x)));
        assert!(k.dir);
        assert_eq!(k.exts.iter().map(|x| &**x).collect::<Vec<_>>(), ["rs", "", "toml"], "each once, a folder's own extension not counted");
        assert_eq!(k.longest_more, None);
        assert_eq!(kinds(std::iter::empty()), Kinds::default());
    }

    #[test]
    fn past_the_measured_extensions_the_longest_is_kept() {
        let many: Vec<(bool, Arc<str>)> = (0..KINDS + 3).map(|i| (false, Arc::from(format!("e{i}{}", if i == KINDS + 1 { "-long-one" } else { "" })))).collect();
        let k = kinds(many.iter().map(|(d, x)| (*d, x)));
        assert_eq!(k.exts.len(), KINDS);
        assert_eq!(k.longest_more.as_deref(), Some(&*format!("e{}-long-one", KINDS + 1)));
        assert!(!k.dir);
    }
}
