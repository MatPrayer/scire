//! Settings: window chrome, theme, playback, streaming, storage, account.

use gpui::{
    App, Context, Entity, Focusable as _, IntoElement, Render, ScrollAnchor, ScrollHandle, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::assets::{app_icon, icons};
use crate::config::{
    AlbumCardStyle, AlbumPageLayout, ArtistAlbumSize, CoverSize, DefaultPage, FullscreenBackground,
    FullscreenCoverSize, LyricsProvider, PlayerBarStyle, QueueEndBehavior, ReplayGainMode,
    ThemePref, TimelineGrouping, UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN, UiFontSize, UiScale,
};
use crate::services::library_db::LibraryDb;
use crate::services::local_library::LocalScanner;
use crate::services::{art_precache, artwork, navidrome_sync, runtime};
use crate::state::maintenance::{MaintenanceJobs, TaskState};
use crate::state::player::{PlayerState, RgTuning};
use crate::state::queue::RepeatMode;
use crate::state::session::{ConnectionStatus, Session};
use crate::ui::{
    apply_font_size, apply_theme, apply_window_chrome, sync_focus_scroll, transition,
    with_focus_cursor,
};

/// How often the two library maintenance jobs republish their progress.
const LIBRARY_TASK_POLL: Duration = Duration::from_millis(500);

/// How long a quick-nav jump takes to reach its section.
const SECTION_SCROLL_MS: u64 = 200;
/// A jump leaves the section's card this far below the scroll viewport's top
/// edge, so its border doesn't sit flush against the pill strip above.
const SECTION_SCROLL_LEAD: f32 = 8.;
/// A section becomes the current one once its top edge has passed this far
/// into the scroll viewport. Deeper than [`SECTION_SCROLL_LEAD`] on purpose:
/// a jump has to leave its own target marked, not the section above it.
const SECTION_ACTIVE_LINE: f32 = 24.;
/// Within this much of the bottom the last section is current whatever the
/// activation line says — a short final section never reaches that line, and
/// its pill would otherwise be unreachable by scrolling.
const SECTION_BOTTOM_SLOP: f32 = 4.;

/// Widest a section card is allowed to get; past this the page reads as a
/// stretched table rather than a column of settings.
const SECTION_MAX_W: f32 = 640.;
/// Narrowest it may be squeezed to before it is allowed to overrun the window
/// instead — below this the labels are unreadable anyway.
const SECTION_MIN_W: f32 = 240.;
/// The scroll body's own horizontal padding (`px_4`), which the cards sit
/// inside of.
const SECTION_BODY_PAD: f32 = 16.;

/// Font-size menu stays compact while retaining every supported pixel size.
const FONT_SIZE_MENU_MAX_H: f32 = 240.;

/// The width to lay a section card out at, inside a scroll body `body` wide.
///
/// **Definite on purpose, and load-bearing.** Built the obvious way — `w_full()`
/// plus `max_w(SECTION_MAX_W)` — the card's width is still indefinite at the
/// point taffy sizes its height, so every wrapping paragraph inside it is
/// measured against an unbounded width and comes out one line tall. The card
/// then reserved less height than its own content, drew its border through the
/// last paragraph and let the rest spill into the section below. Handing it a
/// resolved number means the paragraphs are measured at the width they are
/// actually painted at.
///
/// `None` before anything has been laid out, when there is no measurement to
/// resolve one from.
fn section_width(body: f32) -> Option<f32> {
    if body <= 0. {
        return None;
    }
    Some((body - 2. * SECTION_BODY_PAD).clamp(SECTION_MIN_W, SECTION_MAX_W))
}

/// Gap between the compact grid's columns, and between the cards stacked
/// inside one (`gap_3`).
const COMPACT_GAP: f32 = 12.;
/// Height one weight unit of a card costs, and the card's own padding on top of
/// its rows — the model `compact_columns` picks a column count with. Measured
/// off the running page rather than derived: a switch row and its gap come to
/// about 30px, `p_3` adds 24, and the gap under the card another 12.
const COMPACT_ROW_H: f32 = 30.;
const COMPACT_CARD_H: f32 = 24. + COMPACT_GAP;
/// The width a column is drawn at when the page has room for it. Wider than
/// this and two columns of settings read as two pages side by side; the grid
/// simply doesn't spend the rest of the window, and is centred in it.
const COMPACT_COL_TARGET: f32 = 460.;
/// Narrowest a column may be squeezed to before the count is reduced instead.
/// A switch's label is one line whatever the room — "Album pages tint from
/// their own cover" and the switch beside it need about 330px inside the card's
/// padding, and a column any narrower than this pushes it out through the
/// card's edge instead of wrapping it.
const COMPACT_COL_MIN: f32 = 380.;
/// What the grid leaves under itself. The scrolling column's run-out is sized
/// for the docked bar; the grid is meant to end short of the bottom anyway and
/// only needs the page not to end flush against the window's edge.
const COMPACT_RUNOUT: f32 = 16.;
/// How far the drawn page may be allowed to run past the model before the
/// calibration stops chasing it. A page a quarter taller than its weights say
/// is a weights table that wants fixing, not a rounding error, and a scale
/// beyond this only pushes every window onto the scrolling column.
const COMPACT_SCALE_MAX: f32 = 1.25;
/// Past six columns the cards are short and far apart — the page reads as a
/// scattering rather than a grid. Six, not five: the columns are contiguous
/// runs and Connections is one on its own, so five put Window through
/// Fullscreen in the first column — about 1130px, more than a maximized 1440p
/// window has under the docked bar once the calibration takes its margin. Six
/// columns of `COMPACT_COL_MIN` still fit across 2560px with the sidebar
/// folded, and the squareness pick still prefers five where five fit.
const COMPACT_COL_MAX: usize = 6;
/// How far a column's width may fall below and rise above an even split. The
/// asymmetry is the point — a column carrying more gets more room, so its rows
/// wrap less and the columns come out closer to the same height — but a column
/// that is a third of its neighbour stops reading as the same grid.
const COMPACT_SHARE_MIN: f32 = 0.8;
const COMPACT_SHARE_MAX: f32 = 1.3;

/// The sections in document order, with a rough count of the rows each one
/// draws in compact mode (captions hidden), used only to plan the columns.
///
/// Hand-kept rather than measured: what a card actually costs is known after it
/// is built, and the column widths are needed before. Being a row or two out
/// costs a slightly uneven grid and nothing else. `section` debug-asserts the
/// titles against this list, so a section added without a weight is caught in
/// development rather than silently shifting the layout.
///
/// Account is the one section that may be absent (signed out); see
/// [`present_sections`].
const COMPACT_SECTIONS: [(&str, u16); 14] = [
    ("Window", 4),
    ("Appearance", 14),
    ("Album pages", 8),
    ("Fullscreen", 7),
    ("Player bar", 11),
    ("Audio", 9),
    ("Playback", 8),
    ("Browsing", 18),
    ("Streaming", 5),
    ("Library", 12),
    // With Song credits' two rows and heading.
    ("Connections", 33),
    // Counted with Lidarr switched on: the address and key fields under it.
    ("Downloads", 6),
    ("Account", 3),
    ("About", 4),
];

/// The sections drawn, in document order: all of [`COMPACT_SECTIONS`] but
/// Account while signed out. What the grid plans with and what `section`
/// checks its titles against.
fn present_sections(signed_in: bool) -> Vec<(&'static str, u16)> {
    COMPACT_SECTIONS
        .iter()
        .copied()
        .filter(|(title, _)| signed_in || *title != "Account")
        .collect()
}

/// What the About card shows, and what its Copy button puts on the clipboard.
///
/// One string for both so a bug report quotes exactly what was on screen. The
/// version is the workspace manifest's, read at compile time — there is no
/// second place for it to drift from.
fn version_line() -> String {
    format!(
        "Scirè {} ({} {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// The About card's links, all into the repository the manifest names — the
/// one place the address is written down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AboutLink {
    Repository,
    Releases,
    Changelog,
    Issues,
}

impl AboutLink {
    const ALL: [AboutLink; 4] = [
        AboutLink::Repository,
        AboutLink::Releases,
        AboutLink::Changelog,
        AboutLink::Issues,
    ];

    fn label(self) -> &'static str {
        match self {
            AboutLink::Repository => "GitHub",
            AboutLink::Releases => "Releases",
            AboutLink::Changelog => "Changelog",
            AboutLink::Issues => "Report an issue",
        }
    }

    fn id(self) -> &'static str {
        match self {
            AboutLink::Repository => "about-repository",
            AboutLink::Releases => "about-releases",
            AboutLink::Changelog => "about-changelog",
            AboutLink::Issues => "about-issues",
        }
    }

    fn icon(self) -> IconName {
        match self {
            AboutLink::Repository => IconName::GitHub,
            AboutLink::Releases => IconName::Inbox,
            AboutLink::Changelog => IconName::BookOpen,
            AboutLink::Issues => IconName::TriangleAlert,
        }
    }

    fn url(self) -> String {
        let repo = env!("CARGO_PKG_REPOSITORY");
        match self {
            AboutLink::Repository => repo.to_string(),
            AboutLink::Releases => format!("{repo}/releases"),
            // `main`, not the version's tag: a build ahead of its tag would
            // point at a page that doesn't exist yet.
            AboutLink::Changelog => format!("{repo}/blob/main/CHANGELOG.md"),
            AboutLink::Issues => format!("{repo}/issues"),
        }
    }
}

/// How long the Copy button says "Copied" before going back.
const COPIED_FOR: Duration = Duration::from_millis(1500);

fn font_size_options() -> Vec<u8> {
    (UI_FONT_SIZE_MIN..=UI_FONT_SIZE_MAX).collect()
}

/// One column of the compact grid: the sections that landed in it, in document
/// order, and the width to lay their cards out at.
#[derive(Debug, Clone, PartialEq)]
struct GridColumn {
    sections: Vec<usize>,
    width: f32,
}

/// What a card of `weight` rows costs vertically, its padding and the gap under
/// it included.
fn card_height(weight: u16) -> f32 {
    f32::from(weight) * COMPACT_ROW_H + COMPACT_CARD_H
}

/// Split the cards into `cols` **contiguous** runs, making the tallest run as
/// short as the split allows.
///
/// Contiguous is the requirement, not an implementation detail: the columns are
/// the settings page in its usual order, wrapped — read down the first column
/// and on to the next and the sections come in the order they always have.
/// Packing them by size instead balances the columns better and shuffles the
/// page.
///
/// Binary search on "could every run fit under this height", which a left-to-
/// right greedy answers in one pass; then, under the height the search settled
/// on, the split whose shortest run is tallest.
///
/// `room` lets the tallest run grow by up to [`BALANCE_SLACK`] past that
/// height (never past `room`) when that balances the split better: with the
/// cap held exactly, a big card a few px too tall to share a column with the
/// small ones after it was pushed onto its neighbour's, leaving those small
/// cards alone in a column a third the height of the rest. `None` holds the
/// cap exactly, which is what measuring a count's tallest run needs.
fn split_runs(heights: &[f32], cols: usize, room: Option<f32>) -> Vec<Vec<usize>> {
    let runs_under = |cap: f32| -> usize {
        let mut runs = 1;
        let mut used = 0.;
        for &h in heights {
            if used + h > cap && used > 0. {
                runs += 1;
                used = 0.;
            }
            used += h;
        }
        runs
    };

    let tallest = heights.iter().copied().fold(0., f32::max);
    let total: f32 = heights.iter().sum();
    let (mut lo, mut hi) = (tallest, total.max(tallest));
    // ~1px of resolution over any page this will ever hold; a fixed iteration
    // count keeps it obviously terminating.
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if runs_under(mid) <= cols {
            hi = mid;
        } else {
            lo = mid;
        }
    }

    // Of the splits into exactly `cols` runs that stay under the cap, the one
    // whose shortest run is tallest. The cap fixes how tall the grid is; this
    // decides where the slack goes, and a greedy fill puts all of it in the
    // last column — a card or two left alone at the top of an empty one.
    // Exactly `cols`, because the count was chosen for the shape it makes and
    // the caller zips the runs against one width per column; a split under the
    // cap in fewer runs can always be cut further without getting taller.
    //
    // `best[k][i]`: the tallest shortest-run over splitting `heights[i..]` into
    // `k` runs, `None` where that cannot be done under the cap. Pages are a
    // dozen cards, so the cubic table is nothing.
    let n = heights.len();
    let cols = cols.clamp(1, n.max(1));
    let mut prefix = vec![0f32; n + 1];
    for (i, &h) in heights.iter().enumerate() {
        prefix[i + 1] = prefix[i] + h;
    }
    // The cap came out of sums added up another way; a hair of slack keeps
    // rounding from turning the split the search proved possible into none.
    let cap = match room {
        Some(room) => (hi * (1. + BALANCE_SLACK)).min(room).max(hi),
        None => hi,
    } + 0.01;
    let mut best = vec![vec![None::<(f32, usize)>; n + 1]; cols + 1];
    for i in 0..n {
        let rest = prefix[n] - prefix[i];
        if rest <= cap {
            best[1][i] = Some((rest, n));
        }
    }
    for k in 2..=cols {
        for i in 0..n {
            // Leave at least one card for each of the `k - 1` runs after this.
            for j in i + 1..=n.saturating_sub(k - 1) {
                let run = prefix[j] - prefix[i];
                if run > cap {
                    break;
                }
                if let Some((after, _)) = best[k - 1][j] {
                    let shortest = run.min(after);
                    if best[k][i].is_none_or(|(b, _)| shortest > b) {
                        best[k][i] = Some((shortest, j));
                    }
                }
            }
        }
    }

    let mut runs = Vec::with_capacity(cols);
    let mut start = 0;
    for k in (1..=cols).rev() {
        // Unreachable while the search above is right; everything left in one
        // last run is still a page, if an uneven one.
        let end = best[k][start].map_or(n, |(_, j)| j);
        runs.push((start..end).collect());
        start = end;
    }
    runs
}

/// The width `cols` columns take inside a `usable` body, the gaps between them
/// excluded — [`COMPACT_COL_TARGET`] each where the body has room for it, and
/// what there is where it does not.
fn columns_width(cols: usize, usable: f32) -> f32 {
    let gaps = COMPACT_GAP * (cols - 1) as f32;
    (usable - gaps)
        .max(SECTION_MIN_W)
        .min(COMPACT_COL_TARGET * cols as f32)
}

/// How much taller than the shortest possible the tallest column may get
/// when that balances the columns — see [`split_runs`].
const BALANCE_SLACK: f32 = 0.03;

/// The tallest of the runs a `cols`-way split produces.
fn tallest_run(heights: &[f32], cols: usize) -> f32 {
    split_runs(heights, cols, None)
        .iter()
        .map(|run| run.iter().map(|&i| heights[i]).sum::<f32>())
        .fold(0., f32::max)
}

/// How many columns to wrap the page into, or `None` where the window cannot
/// hold a grid at all.
///
/// This is also the decision of *whether* the page is a grid: the layout has no
/// setting behind it, so a count is only returned when at least two columns fit
/// in the window's width and the tallest of them fits its height. One column is
/// not a grid — it is the scrolling page with its captions taken away, which is
/// a worse page, not a denser one — and a grid that does not fit has given up
/// the only thing it was for.
///
/// Of the counts that do fit, the one that comes out **closest to square**,
/// compared as the log of the grid's aspect so that half as wide as tall and
/// twice as wide count the same. Neither extreme is the page anyone wants: the
/// widest count the width allows leaves every card in the top strip of a tall
/// window, and the fewest that fit leaves one 460px column down the middle of a
/// wide one.
///
/// What the width decides is the ceiling: how many columns of
/// [`COMPACT_COL_MIN`] fit in it, capped at [`COMPACT_COL_MAX`] and at one per
/// section.
fn compact_columns(heights: &[f32], body: f32, height: f32) -> Option<usize> {
    let usable = body - 2. * SECTION_BODY_PAD;
    let by_width = ((usable + COMPACT_GAP) / (COMPACT_COL_MIN + COMPACT_GAP)) as usize;
    let max = by_width.min(heights.len()).min(COMPACT_COL_MAX);
    (2..=max)
        .filter_map(|cols| {
            let tall = tallest_run(heights, cols);
            if tall > height {
                return None;
            }
            let wide = columns_width(cols, usable) + COMPACT_GAP * (cols - 1) as f32;
            Some(((wide / tall).ln().abs(), cols))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, cols)| cols)
}

/// Plan the grid the settings page is drawn as, or nothing where the window
/// wants the scrolling column instead — see [`compact_columns`], which is where
/// that choice is made.
///
/// Widths are proportional to what each column ended up carrying, clamped
/// around an even split: the taller column is also the one whose rows are most
/// likely to wrap, so giving it the extra width buys height back where it is
/// short. The grid is laid out at [`COMPACT_COL_TARGET`] per column and only
/// squeezed below that when the window is too narrow to hold it — a wide window
/// gets a centred grid rather than cards stretched across it.
fn compact_grid(weights: &[u16], body: f32, height: f32) -> Vec<GridColumn> {
    if weights.is_empty() || body <= 0. || height <= 0. {
        return Vec::new();
    }
    let heights: Vec<f32> = weights.iter().copied().map(card_height).collect();
    let Some(cols) = compact_columns(&heights, body, height) else {
        return Vec::new();
    };
    let spread = columns_width(cols, body - 2. * SECTION_BODY_PAD);

    let runs = split_runs(&heights, cols, Some(height));
    let loads: Vec<f32> = runs
        .iter()
        .map(|run| run.iter().map(|&i| heights[i]).sum())
        .collect();
    let total = loads.iter().sum::<f32>().max(1.);
    let even = 1. / cols as f32;
    let shares: Vec<f32> = loads
        .iter()
        .map(|load| (load / total).clamp(even * COMPACT_SHARE_MIN, even * COMPACT_SHARE_MAX))
        .collect();
    // Renormalized after the clamp, so the columns still spend exactly the
    // width the grid was given however far the clamp moved them.
    let spent: f32 = shares.iter().sum();
    let mut widths: Vec<f32> = shares.iter().map(|share| spread * share / spent).collect();
    // The asymmetry is a nicety and the floor is not: a column under
    // `COMPACT_COL_MIN` pushes its switch labels out through the card's edge,
    // and a count is only chosen when an even split clears the floor — so where
    // the shares would breach it, they give way and the columns are even.
    if widths.iter().any(|w| *w < COMPACT_COL_MIN) {
        widths = vec![spread / cols as f32; cols];
    }
    runs.into_iter()
        .zip(widths)
        .map(|(sections, width)| GridColumn { sections, width })
        .collect()
}

/// Overdraw margin (px) above and below the settings scroll viewport so
/// approaching sections are built before they enter view.
const SECTION_VIRTUAL_OVERDRAW: f32 = 240.;

/// Whether a section card at `(rel_top, height)` (relative to the scroll
/// container's top) intersects the visible viewport `[scroll_y - overdraw,
/// scroll_y + viewport_h + overdraw]`.
fn section_in_viewport(rel_top: f32, height: f32, scroll_y: f32, viewport_h: f32) -> bool {
    let vis_top = (scroll_y - SECTION_VIRTUAL_OVERDRAW).max(0.);
    let vis_bottom = scroll_y + viewport_h + SECTION_VIRTUAL_OVERDRAW;
    rel_top + height >= vis_top && rel_top <= vis_bottom
}

/// Which section a scroll position sits in.
///
/// `tops` holds each section card's *unscrolled* layout top in document order,
/// which is what the scroll handle records for its children; `offset` is the
/// scroll offset, zero at the top and negative going down.
fn section_for_scroll(tops: &[f32], viewport_top: f32, offset: f32, max_offset: f32) -> usize {
    if tops.is_empty() {
        return 0;
    }
    if max_offset > 0. && offset <= -max_offset + SECTION_BOTTOM_SLOP {
        return tops.len() - 1;
    }
    let line = viewport_top + SECTION_ACTIVE_LINE;
    tops.iter()
        .rposition(|top| top + offset <= line)
        .unwrap_or(0)
}

/// Which of the on/off switches this is — enough to toggle it through the
/// same `set_*` method the mouse path uses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSwitch {
    ClientTitlebar,
    MinimalTitlebar,
    ShowNavButtons,
    AdaptiveFromPage,
    AdaptivePageGradient,
    AlbumPanelRight,
    HideAlbumStars,
    DetailedAlbumDates,
    AlbumInfoWikipedia,
    AlbumInfoMusicBrainz,
    ServerAlbumNotes,
    ServerArtistBios,
    ArtistInfoWikipedia,
    ArtistInfoMusicBrainz,
    GeniusCredits,
    LyricsLibrary,
    LyricsOnline,
    LyricsOnlineFirst,
    SelectionGlowVi,
    SelectionGlowHover,
    SelectionGlowAlbumColor,
    FullscreenVolume,
    Scrobble,
    ListenBrainz,
    Lidarr,
    ResumePlayback,
    DefaultShuffle,
    WaveformSeekbar,
    WaveformDrag,
    StreamInfoBar,
    DetailedVolume,
    ShowQueueButton,
    HideIdlePlayerBar,
    PlayerBarTint,
    PlayerBarTranslucent,
    ViMode,
    ReducedMotion,
    PrecacheArt,
    PreferSyncedLyrics,
    ClassicAlbumCards,
    ReplayGainClipGuard,
}

/// A button-group entry or a standalone settings button.
#[derive(Clone)]
enum SettingsButton {
    Theme(ThemePref),
    FullscreenBg(FullscreenBackground),
    FullscreenCover(FullscreenCoverSize),
    AlbumLayout(AlbumPageLayout),
    PlayerBarStyle(PlayerBarStyle),
    ReplayGain(ReplayGainMode),
    /// ReplayGain pre-amp, in whole dB.
    Preamp(i8),
    RefreshDevices,
    QueueEnd(QueueEndBehavior),
    Repeat(RepeatMode),
    DefaultPage(DefaultPage),
    CoverSize(CoverSize),
    AlbumCardStyle(AlbumCardStyle),
    TimelineGrouping(TimelineGrouping),
    ArtistAlbumSize(ArtistAlbumSize),
    TrackInfo(TrackInfoField),
    Format(Option<&'static str>),
    Bitrate(Option<u32>),
    Cache(u32),
    ScanServer,
    RebuildCache,
    AddLocalDir,
    RemoveLocalDir(usize),
    ClearCache(OnlineCache),
    CopyVersion,
    OpenLink(AboutLink),
    SignOut,
}

/// Shown under the output dropdown.
const DIRECT_OUTPUT_NOTE: &str = "Direct devices bypass the sound server: the \
     card is opened on its own at each track's sample rate and gets the file's \
     samples unchanged (bit-perfect for 16- and 24-bit files). Volume and \
     ReplayGain are off (set the level on your DAC or amp), and nothing \
     else can play through that card meanwhile. If the card is busy, the system \
     output is used instead.";

/// The output dropdown's value: a sound-server device (None = the system
/// default), or a card opened directly by its ALSA id.
#[derive(Clone, Debug, PartialEq, Eq)]
enum OutputChoice {
    Shared(Option<String>),
    Direct(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputGroup {
    Shared,
    Direct,
}

impl OutputGroup {
    fn title(self) -> &'static str {
        match self {
            Self::Shared => "System output",
            Self::Direct => "Direct (bit-perfect)",
        }
    }
}

#[derive(Clone, Debug)]
struct OutputOption {
    group: OutputGroup,
    choice: OutputChoice,
    label: String,
}

/// The devices on offer, listed off the UI thread.
#[derive(Clone, Default)]
struct DeviceLists {
    shared: Vec<String>,
    direct: Vec<playback::DirectDevice>,
}

/// What the player reports about the open output: device, direct format, and
/// why a direct card was not opened.
type OutputStatus = (Option<String>, Option<String>, Option<String>);

fn output_status(player: &PlayerState) -> OutputStatus {
    (
        player.output_device.clone(),
        player.output_direct.clone(),
        player.direct_error.clone(),
    )
}

/// The on-disk answer caches of the online services on the Connections card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnlineCache {
    AlbumInfo,
    ArtistInfo,
    Lyrics,
    Genius,
}

impl OnlineCache {
    const ALL: [Self; 4] = [
        Self::AlbumInfo,
        Self::ArtistInfo,
        Self::Lyrics,
        Self::Genius,
    ];

    fn dir(self) -> anyhow::Result<std::path::PathBuf> {
        match self {
            Self::AlbumInfo => crate::config::album_info_cache_dir(),
            Self::ArtistInfo => crate::config::artist_info_cache_dir(),
            Self::Lyrics => crate::config::lyrics_cache_dir(),
            Self::Genius => crate::config::genius_cache_dir(),
        }
    }
}

/// Where the app's own ListenBrainz path stands, for its Connections row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionState {
    On,
    Off,
    /// Switched on but missing what it needs to work, i.e. doing nothing.
    NeedsToken,
}

impl ConnectionState {
    fn label(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Off => "Off",
            Self::NeedsToken => "Needs token",
        }
    }

    fn dot(self, cx: &App) -> gpui::Hsla {
        match self {
            Self::On => cx.theme().success,
            Self::NeedsToken => cx.theme().warning,
            Self::Off => cx.theme().muted_foreground.opacity(0.5),
        }
    }

    /// The app's own ListenBrainz path is only live with both the switch and
    /// a token: an enabled switch with an empty token sends nothing, and
    /// saying "On" there is how a user ends up wondering where their listens
    /// went.
    fn listenbrainz(enabled: bool, token: &str) -> Self {
        match (enabled, token.trim().is_empty()) {
            (true, false) => Self::On,
            (true, true) => Self::NeedsToken,
            (false, _) => Self::Off,
        }
    }
}

/// How a service on the Connections card is reached.
#[derive(Clone, Copy)]
enum Route {
    /// Navidrome talks to it; the app only talks to Navidrome.
    Server,
    /// The app contacts it itself.
    Direct,
}

/// One service inside a feature on the Connections card — see
/// `SettingsView::service_list`.
struct Service {
    mark: gpui_component::Icon,
    name: &'static str,
    route: Route,
    /// The host for a direct service, what passes through for a server one.
    detail: &'static str,
    /// Where it stands, with its dot — `None` for a row whose switch already
    /// says it, unless there is something the switch cannot (a missing token,
    /// a server that has not answered).
    status: Option<(&'static str, gpui::Hsla)>,
    /// Its own on/off switch, where the app decides whether it is used.
    switch: Option<gpui::AnyElement>,
    /// Whether the feature is using it; an unused one is drawn dimmed.
    lit: bool,
    /// What the service needs set up, drawn inside its row under the name —
    /// the ListenBrainz token. `None` while the service is off, like any
    /// control waiting on another setting.
    extra: Option<gpui::AnyElement>,
}

/// What the server was found to do with the scrobbles it is sent — see
/// `SubsonicClient::scrobble_forwarding`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Forwarding {
    /// Not asked yet (no client when the page opened).
    Unasked,
    Checking,
    Known(subsonic::ScrobbleForwarding),
    /// Not a Navidrome server: nothing publishes where it forwards to.
    Unsupported,
    /// Asking means sending the password itself, which is not done over plain
    /// HTTP to a host off the local network.
    Insecure,
    Failed,
}

/// Why there is no server to go through, for the status of every service the
/// server reaches — `None` when connected. A connect still in flight or one
/// being retried is not "no server": the account is there, it has not
/// answered yet, and saying otherwise sent a user looking for a problem in
/// their setup.
fn server_offline(status: &ConnectionStatus, configured: bool) -> Option<&'static str> {
    match status {
        ConnectionStatus::Connected => None,
        ConnectionStatus::Connecting => Some("Connecting…"),
        ConnectionStatus::Failed(_) if configured => Some("Unreachable"),
        _ => Some("No server"),
    }
}

/// A service's status as a scrobble target of the server: what it says, and
/// whether plays are actually reaching the service that way.
fn server_scrobble_status(
    forwarding: &Forwarding,
    service: fn(&subsonic::ScrobbleForwarding) -> subsonic::ScrobbleLink,
    offline: Option<&'static str>,
    scrobble_to_server: bool,
) -> (&'static str, bool) {
    use subsonic::ScrobbleLink;
    if let Some(why) = offline {
        return (why, false);
    }
    match forwarding {
        Forwarding::Unasked | Forwarding::Checking => ("Checking…", false),
        Forwarding::Unsupported => ("Unknown", false),
        Forwarding::Insecure => ("Not checked over HTTP", false),
        Forwarding::Failed => ("Couldn't check", false),
        Forwarding::Known(f) => match service(f) {
            // Linked is only half of it: with the app's own switch off the
            // server is never told about a play in the first place.
            ScrobbleLink::Linked if !scrobble_to_server => ("Scrobbling to server off", false),
            ScrobbleLink::Linked => ("Forwarded", true),
            ScrobbleLink::NotLinked => ("Not linked", false),
            ScrobbleLink::Disabled => ("Off on server", false),
        },
    }
}

/// How many cached answers a cache directory holds. A missing directory is
/// an empty cache, not an error: nothing has been looked up yet.
fn count_cache_entries(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .count()
        })
        .unwrap_or(0)
}

fn cache_entries_label(n: usize) -> String {
    match n {
        0 => "Nothing cached".to_string(),
        1 => "1 answer cached".to_string(),
        n => format!("{n} answers cached"),
    }
}

/// Which track-info chip to toggle; maps back to the accessor the mouse path
/// passes to `toggle_track_info`.
#[derive(Clone, Copy)]
enum TrackInfoField {
    Artist,
    Album,
    Year,
    Genre,
    Bitrate,
    Plays,
}

impl TrackInfoField {
    fn toggle(self) -> fn(&mut crate::config::TrackInfo) -> &mut bool {
        match self {
            Self::Artist => |t| &mut t.artist,
            Self::Album => |t| &mut t.album,
            Self::Year => |t| &mut t.year,
            Self::Genre => |t| &mut t.genre,
            Self::Bitrate => |t| &mut t.bitrate,
            Self::Plays => |t| &mut t.plays,
        }
    }
}

/// One interactive control on the settings page, in document order.
#[derive(Clone)]
enum SettingsAction {
    Switch(SettingsSwitch),
    Button(SettingsButton),
    FontSize,
    UiScale,
    /// The output device dropdown; Enter steps to the next device.
    OutputDevice,
    DirInput,
    LbInput,
    LidarrUrl,
    LidarrKey,
    GeniusToken,
}

/// A quick-nav jump in flight: the scroll offsets it runs between, the section
/// it is heading for, and when it started.
///
/// The target section is carried so the pill strip can mark the destination
/// for the whole travel — deriving it from the scroll position alone would
/// walk the highlight through every section the jump passes over.
struct SectionScroll {
    from: f32,
    to: f32,
    section: usize,
    started: Instant,
    duration: Duration,
}

pub struct SettingsView {
    session: Entity<Session>,
    player: Entity<PlayerState>,
    dir_input: Entity<InputState>,
    lb_input: Entity<InputState>,
    lidarr_url_input: Entity<InputState>,
    lidarr_key_input: Entity<InputState>,
    /// Genius API token (keyring); empty uses the public web API.
    genius_input: Entity<InputState>,
    library_db: Arc<LibraryDb>,
    /// The three maintenance jobs' statuses. Owned by the root view rather
    /// than by this one, which is rebuilt on every visit — see
    /// [`crate::state::maintenance`].
    jobs: Entity<MaintenanceJobs>,
    scroll: ScrollHandle,
    focus_anchor: ScrollAnchor,
    vi_cursor: Option<usize>,
    /// Cursor position the scroll has caught up to, so `render` scrolls only
    /// when the cursor actually moved (`ui::sync_focus_scroll`).
    vi_scroll_synced: Option<usize>,
    vi_actions: Vec<SettingsAction>,
    vi_count: usize,
    /// Per-section navigation: `(first_control_index, title)`, rebuilt in
    /// document order each render by `section`. The index into this list is
    /// also the section card's index among the scroll body's children, which
    /// is what `ScrollHandle::bounds_for_item` is asked about — so the pills,
    /// the vi cursor and the measured positions cannot drift apart.
    section_starts: Vec<(usize, &'static str)>,
    /// The titles of the sections this render draws, in order — what `section`
    /// checks each card it opens against (see [`present_sections`]).
    section_titles: Vec<&'static str>,
    /// The quick-nav jump currently running, if any.
    scroll_anim: Option<SectionScroll>,
    /// About card: whether the Copy button is showing its "Copied" label, and
    /// the task that takes it back off.
    version_copied: bool,
    copied_reset: Option<gpui::Task<()>>,
    /// Connections card: how many answers each online cache holds on disk,
    /// `None` until counted. Counted off the UI thread on construction and
    /// after a clear, since it is a directory walk.
    album_info_cached: Option<usize>,
    artist_info_cached: Option<usize>,
    lyrics_cached: Option<usize>,
    genius_cached: Option<usize>,
    /// Where the server forwards scrobbles, asked once per page visit.
    forwarding: Forwarding,
    /// Audio card: the output devices on offer, `None` while being listed.
    /// Listed off the UI thread (`pactl` can take up to its 2s timeout) on
    /// construction and on Refresh, never from `render`.
    devices: Option<DeviceLists>,
    /// Where the engine actually opened audio, mirrored from `PlayerState` so
    /// the page repaints only when it changes (the player notifies per tick).
    open_device: OutputStatus,
    /// Content width of the scroll body, tracked across a resize so the cards
    /// reflow on the same frame as the window (see [`crate::ui::LiveWidth`]).
    live_width: crate::ui::LiveWidth,
    /// This frame's section-card width, resolved once at the top of `render`
    /// and read by every `section` call.
    card_width: Option<f32>,
    /// Whether this frame is drawn as the grid, decided by the window's size
    /// (see `compact_grid`) and stored because every card, caption and task row
    /// is built from it.
    compact: bool,
    /// The grid's per-section card width, in document order — the width of the
    /// column each section was placed in. All zero when the page is the
    /// ordinary scrolling column.
    compact_widths: Vec<f32>,
    /// How much taller the grid draws than the model says it will, measured
    /// from what it drew — see the calibration in `render`. Rises only.
    compact_scale: f32,
    /// The tallest the scroll body has been seen at `compact_viewport`: the
    /// height the plan is made from, which must not depend on the layout the
    /// plan picks.
    compact_room: f32,
    /// The window size `compact_room` was collected at.
    compact_viewport: (f32, f32),
    /// The `(width, room)` last frame's grid was planned from. `max_offset`
    /// belongs to that frame's plan, so it only says anything about the model
    /// when this frame plans from the same two numbers.
    compact_plan: (f32, f32),
    /// Whether the current `compact_scale` has been seen to draw a grid that
    /// fits. Until it has, the grid is laid out but not painted — an
    /// uncalibrated plan is exactly the frame that overflows.
    compact_checked: bool,
    /// Cached `(rel_top, height)` per section card in document order for
    /// skipping off-screen section builds while scrolling.
    cached_section_rects: Vec<(f32, f32)>,
    /// True when section heights must be re-measured with a full render.
    heights_dirty: bool,
    /// True after a full render completed; next render reads `bounds_for_item`.
    heights_pending_capture: bool,
    /// Layout parameters the cached heights belong to: `(card_width_bits, rem_bits, signed_in)`.
    heights_layout_key: Option<(Option<u32>, u32, bool)>,
    /// True during the current `render()` pass while off-screen sections are placeholders.
    virtualizing: bool,
    /// Section index currently being built while `virtualizing == true`.
    current_build_section: usize,
    /// Cursor into `vi_actions` while `virtualizing == true`.
    vi_render_index: usize,
}

impl SettingsView {
    pub fn new(
        session: Entity<Session>,
        player: Entity<PlayerState>,
        library_db: Arc<LibraryDb>,
        jobs: Entity<MaintenanceJobs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |this, _, cx| {
            this.invalidate_heights();
            cx.notify();
        })
        .detach();
        // A job started on an earlier visit keeps reporting into this page.
        cx.observe(&jobs, |this, _, cx| {
            this.invalidate_heights();
            cx.notify();
        })
        .detach();
        // Gated: the player notifies on every position tick.
        cx.observe(&player, |this: &mut Self, player, cx| {
            let output = output_status(player.read(cx));
            if output != this.open_device {
                this.open_device = output;
                this.invalidate_heights();
                cx.notify();
            }
        })
        .detach();
        let open_device = output_status(player.read(cx));
        let dir_input = cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/music"));
        let token = crate::config::load_lb_token(&session.read(cx).settings).unwrap_or_default();
        let lb_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ListenBrainz API token")
                .default_value(token)
                .masked(true)
        });
        cx.subscribe(&lb_input, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.save_lb_token(cx);
            }
        })
        .detach();
        let (lidarr_url, lidarr_key) = {
            let settings = &session.read(cx).settings;
            (
                settings.lidarr_url.clone(),
                crate::config::load_lidarr_key(settings).unwrap_or_default(),
            )
        };
        let lidarr_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://localhost:8686")
                .default_value(lidarr_url)
        });
        let lidarr_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Lidarr API key")
                .default_value(lidarr_key)
                .masked(true)
        });
        for input in [&lidarr_url_input, &lidarr_key_input] {
            cx.subscribe(input, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.save_lidarr(cx);
                }
            })
            .detach();
        }
        let genius_token =
            crate::config::load_genius_token(&session.read(cx).settings).unwrap_or_default();
        let genius_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Genius client access token")
                .default_value(genius_token)
                .masked(true)
        });
        cx.subscribe(
            &genius_input,
            |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.save_genius_token(cx);
                }
            },
        )
        .detach();
        // Connection status line; the state notifies only on change.
        cx.observe(&crate::state::lidarr::lidarr(cx), |this, _, cx| {
            this.invalidate_heights();
            cx.notify();
        })
        .detach();
        let scroll = ScrollHandle::new();
        let mut view = Self {
            session,
            player,
            dir_input,
            lb_input,
            lidarr_url_input,
            lidarr_key_input,
            genius_input,
            library_db,
            jobs,
            scroll: scroll.clone(),
            focus_anchor: ScrollAnchor::for_handle(scroll),
            vi_cursor: None,
            vi_scroll_synced: None,
            vi_actions: Vec::new(),
            vi_count: 0,
            section_starts: Vec::new(),
            section_titles: Vec::new(),
            scroll_anim: None,
            version_copied: false,
            copied_reset: None,
            album_info_cached: None,
            artist_info_cached: None,
            lyrics_cached: None,
            genius_cached: None,
            forwarding: Forwarding::Unasked,
            devices: None,
            open_device,
            live_width: crate::ui::LiveWidth::default(),
            card_width: None,
            compact: false,
            compact_widths: Vec::new(),
            compact_scale: 1.,
            compact_room: 0.,
            compact_viewport: (0., 0.),
            compact_plan: (0., 0.),
            compact_checked: false,
            cached_section_rects: Vec::new(),
            heights_dirty: true,
            heights_pending_capture: false,
            heights_layout_key: None,
            virtualizing: false,
            current_build_section: 0,
            vi_render_index: 0,
        };
        view.count_online_caches(cx);
        view.maybe_check_forwarding(cx);
        view.refresh_devices(cx);
        view
    }

    /// Drop cached section geometry so the next render rebuilds and re-measures
    /// every section card.
    fn invalidate_heights(&mut self) {
        self.heights_dirty = true;
        self.heights_pending_capture = false;
        self.cached_section_rects.clear();
    }

    /// List the output devices off the UI thread.
    fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        self.devices = None;
        self.invalidate_heights();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let devices = runtime::spawn_blocking_io(|| {
                Ok(DeviceLists {
                    shared: playback::output_devices(),
                    direct: playback::direct_devices(),
                })
            })
            .await
            .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.devices = Some(devices);
                this.invalidate_heights();
                cx.notify();
            });
        })
        .detach();
    }

    /// What the output is set to, as the dropdown names it.
    fn output_choice(&self, cx: &App) -> OutputChoice {
        let s = &self.session.read(cx).settings;
        match &s.output_direct {
            Some(id) => OutputChoice::Direct(id.clone()),
            None => OutputChoice::Shared(s.output_device.clone()),
        }
    }

    /// Every entry of the output dropdown, in menu order: the sound server's
    /// devices, then the cards that can be opened directly. A saved choice
    /// that is not connected stays listed, so it is clear why audio went
    /// elsewhere.
    fn output_options(&self, cx: &App) -> Vec<OutputOption> {
        let lists = self.devices.clone().unwrap_or_default();
        let mut options = vec![OutputOption {
            group: OutputGroup::Shared,
            choice: OutputChoice::Shared(None),
            label: "System default".into(),
        }];
        options.extend(lists.shared.iter().map(|name| OutputOption {
            group: OutputGroup::Shared,
            choice: OutputChoice::Shared(Some(name.clone())),
            label: name.clone(),
        }));
        options.extend(lists.direct.iter().map(|d| OutputOption {
            group: OutputGroup::Direct,
            choice: OutputChoice::Direct(d.id.clone()),
            label: d.name.clone(),
        }));
        // Only once listed: before that, everything would read as missing.
        if self.devices.is_some() {
            match self.output_choice(cx) {
                OutputChoice::Shared(Some(name)) if !lists.shared.contains(&name) => {
                    options.insert(
                        1 + lists.shared.len(),
                        OutputOption {
                            group: OutputGroup::Shared,
                            label: format!("{name} (not connected)"),
                            choice: OutputChoice::Shared(Some(name)),
                        },
                    );
                }
                OutputChoice::Direct(id) if !lists.direct.iter().any(|d| d.id == id) => {
                    options.push(OutputOption {
                        group: OutputGroup::Direct,
                        label: format!("{id} (not connected)"),
                        choice: OutputChoice::Direct(id),
                    });
                }
                _ => {}
            }
        }
        options
    }

    fn set_output(&mut self, choice: OutputChoice, cx: &mut Context<Self>) {
        match choice {
            OutputChoice::Shared(name) => {
                self.player.update(cx, |p, cx| {
                    p.set_direct_output(None, cx);
                    p.set_output_device(name.clone(), cx);
                });
                self.session.update(cx, |s, _| {
                    s.settings.output_direct = None;
                    s.settings.output_device = name;
                });
            }
            OutputChoice::Direct(id) => {
                self.player
                    .update(cx, |p, cx| p.set_direct_output(Some(id.clone()), cx));
                self.session
                    .update(cx, |s, _| s.settings.output_direct = Some(id));
            }
        }
        self.persist(cx);
        self.invalidate_heights();
        cx.notify();
    }

    /// Ask Navidrome to walk its music directories.
    ///
    /// Kept out of the sidebar's Refresh: this is the server reading every file
    /// it owns, which is minutes of work and only needed when files have
    /// actually been added to disk. Refresh reconciles against what the server
    /// already knows and is the one to reach for otherwise.
    fn scan_server(&mut self, cx: &mut Context<Self>) {
        if self.jobs.read(cx).server_scan.is_running() {
            return;
        }
        let jobs = self.jobs.clone();
        let Some(client) = self.session.read(cx).client.clone() else {
            jobs.update(cx, |j, cx| {
                j.server_scan = TaskState::Failed("Not connected to a server".into());
                cx.notify();
            });
            return;
        };
        jobs.update(cx, |j, cx| {
            j.server_scan = TaskState::Running("Starting scan…".into());
            cx.notify();
        });

        let files = Arc::new(AtomicU64::new(0));
        let watched = files.clone();
        cx.spawn(async move |_this, cx| {
            let work =
                runtime::spawn_io(
                    async move { navidrome_sync::run_server_scan(&client, files).await },
                );
            let result = crate::ui::poll_until_done(cx, LIBRARY_TASK_POLL, work, |cx| {
                let seen = watched.load(Ordering::Relaxed);
                let _ = jobs.update(cx, |j, cx| {
                    j.server_scan = TaskState::Running(if seen == 0 {
                        "Scanning…".into()
                    } else {
                        format!("Scanning… {seen} files")
                    });
                    cx.notify();
                });
            })
            .await;
            let _ = jobs.update(cx, |j, cx| {
                j.server_scan = match result {
                    Ok(count) => TaskState::Done(format!(
                        "Server scan finished ({count} files). Refresh to pick up new albums."
                    )),
                    // Most often error 50: Navidrome only lets admins start a
                    // scan. Say what happened rather than failing silently.
                    Err(e) => TaskState::Failed(format!("Scan failed: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read local files and covers, then re-import every server album.
    ///
    /// The escape hatch behind the incremental refresh: that one re-fetches an
    /// album's tracks when the listing's track count or duration moves, so an
    /// album re-tagged without either changing is the case it cannot see.
    fn rebuild_cache(&mut self, cx: &mut Context<Self>) {
        if self.jobs.read(cx).rebuild.is_running() {
            return;
        }
        let client = self.session.read(cx).client.clone();
        let dirs = self.session.read(cx).settings.local_music_dirs.clone();
        let jobs = self.jobs.clone();
        jobs.update(cx, |j, cx| {
            j.rebuild = TaskState::Running("Preparing local cache…".into());
            cx.notify();
        });

        let db = self.library_db.clone();
        let scanner = Arc::new(LocalScanner::new(db.clone()));
        let watched_scanner = scanner.clone();
        let progress = Arc::new(navidrome_sync::SyncProgress::default());
        let watched = progress.clone();
        cx.spawn(async move |_this, cx| {
            let local_scanner = scanner.clone();
            let local_work = runtime::spawn_blocking_io(move || local_scanner.rebuild_cache(&dirs));
            let local_result =
                crate::ui::poll_until_done(cx, LIBRARY_TASK_POLL, local_work, |cx| {
                    let files = watched_scanner.progress();
                    let _ = jobs.update(cx, |j, cx| {
                        j.rebuild = TaskState::Running(if files == 0 {
                            "Scanning local files…".into()
                        } else {
                            format!("Scanning local files… {files} files")
                        });
                        cx.notify();
                    });
                })
                .await;
            if let Err(error) = local_result {
                let _ = jobs.update(cx, |j, cx| {
                    j.rebuild = TaskState::Failed(format!("Local cache rebuild failed: {error}"));
                    cx.notify();
                });
                return;
            }

            let Some(client) = client else {
                let _ = jobs.update(cx, |j, cx| {
                    j.rebuild = TaskState::Done("Local cache rebuilt.".into());
                    cx.notify();
                });
                return;
            };
            let _ = jobs.update(cx, |j, cx| {
                j.rebuild = TaskState::Running("Reading server catalog…".into());
                cx.notify();
            });
            let server_work = runtime::spawn_io(async move {
                navidrome_sync::sync_navidrome(
                    db,
                    &client,
                    None,
                    progress,
                    navidrome_sync::SyncMode::Full,
                )
                .await
            });
            let result = crate::ui::poll_until_done(cx, LIBRARY_TASK_POLL, server_work, |cx| {
                let (done, total) = watched.snapshot();
                let _ = jobs.update(cx, |j, cx| {
                    j.rebuild = TaskState::Running(if total == 0 {
                        "Reading server catalog…".into()
                    } else {
                        format!("Importing server albums… {done}/{total}")
                    });
                    cx.notify();
                });
            })
            .await;
            let _ = jobs.update(cx, |j, cx| {
                j.rebuild = match result {
                    Ok(()) => TaskState::Done("Local and server caches rebuilt.".into()),
                    Err(e) => TaskState::Failed(format!("Rebuild failed: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Download every album and artist cover the artwork cache is missing.
    ///
    /// Started when the switch is turned on, and by the root view after each
    /// sync while it stays on. The grids otherwise only ever cache what has
    /// been scrolled past, so a jump into the middle of the library downloads
    /// a screenful before it can draw one.
    fn precache_art(&mut self, cx: &mut Context<Self>) {
        if self.jobs.read(cx).precache.is_running() {
            return;
        }
        let jobs = self.jobs.clone();
        let Some(client) = self.session.read(cx).client.clone() else {
            jobs.update(cx, |j, cx| {
                j.precache = TaskState::Failed("Not connected to a server".into());
                cx.notify();
            });
            return;
        };
        // The rung the grids ask for, so what lands is what they look up.
        let size = artwork::bucket(self.session.read(cx).settings.cover_size.art_px());
        jobs.update(cx, |j, cx| {
            j.precache = TaskState::Running("Checking cache…".into());
            cx.notify();
        });

        let db = self.library_db.clone();
        let progress = Arc::new(art_precache::PrecacheProgress::default());
        let watched = progress.clone();
        cx.spawn(async move |_this, cx| {
            let work = runtime::spawn_io(async move {
                art_precache::precache_art(db, client, size, progress).await
            });
            let result = crate::ui::poll_until_done(cx, LIBRARY_TASK_POLL, work, |cx| {
                let (done, total) = watched.snapshot();
                let _ = jobs.update(cx, |j, cx| {
                    // `total` is 0 until the catalog walk finishes, and a walk
                    // over a warm cache never leaves that state.
                    j.precache = TaskState::Running(if total == 0 {
                        "Checking cache…".into()
                    } else {
                        format!("Caching {done}/{total} covers")
                    });
                    cx.notify();
                });
            })
            .await;
            let _ = jobs.update(cx, |j, cx| {
                j.precache = match result {
                    Ok(outcome) => TaskState::Done(art_precache::outcome_message(outcome)),
                    Err(e) => TaskState::Failed(format!("Cover preload failed: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggling this on starts a pass right away; the root view starts one
    /// after every sync for as long as it stays on. Turning it off stops the
    /// next pass — a download already in flight finishes, since abandoning a
    /// half-written cache entry buys nothing.
    fn set_precache_art(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.precache_art = enabled);
        self.persist(cx);
        if enabled {
            self.precache_art(cx);
        } else {
            self.jobs.update(cx, |j, cx| {
                if !j.precache.is_running() {
                    j.precache = TaskState::Idle;
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    fn set_prefer_synced_lyrics(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.prefer_synced_lyrics = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_ui_scale(&mut self, scale: UiScale, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| s.settings.ui_scale = scale);
        self.persist(cx);
        // Like `apply_font_size`: the store on its own dirties nothing, so
        // every other view keeps the old metrics until something repaints it.
        crate::ui::set_ui_scale(scale, cx);
        self.invalidate_heights();
        cx.notify();
    }

    fn set_classic_album_cards(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.classic_album_cards = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_lyrics_provider(&mut self, provider: LyricsProvider, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.lyrics_provider = provider);
        self.persist(cx);
        cx.notify();
    }

    fn persist(&self, cx: &Context<Self>) {
        self.session.read(cx).persist_settings();
    }

    fn set_theme(&mut self, pref: ThemePref, window: &mut Window, cx: &mut Context<Self>) {
        // Notifying the session is what tells the root view to re-derive the
        // Adaptive accent: `apply_theme` below resets every colour to the
        // mode's defaults, and a silent update left the accent wiped until the
        // playing track changed — indefinitely, if playback was paused.
        self.session.update(cx, |s, cx| {
            s.settings.theme = pref;
            cx.notify();
        });
        self.persist(cx);
        let font_size = self.session.read(cx).settings.font_size;
        apply_theme(pref, font_size, window, cx);
        cx.notify();
    }

    fn set_font_size(&mut self, font_size: UiFontSize, cx: &mut Context<Self>) {
        self.session.update(cx, |session, _| {
            session.settings.font_size = font_size;
            session.persist_settings();
        });
        apply_font_size(font_size, cx);
        self.invalidate_heights();
        cx.notify();
    }

    fn apply_transcoding(&mut self, cx: &mut Context<Self>) {
        let tc = self.session.read(cx).settings.transcoding.clone();
        self.player
            .update(cx, |p, _| p.set_transcoding(tc.to_stream_options()));
        self.persist(cx);
        cx.notify();
    }

    fn set_format(&mut self, format: Option<&str>, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| {
            s.settings.transcoding.format = format.map(String::from);
        });
        self.apply_transcoding(cx);
    }

    fn set_bitrate(&mut self, rate: Option<u32>, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| {
            s.settings.transcoding.max_bit_rate = rate;
        });
        self.apply_transcoding(cx);
    }

    fn set_client_titlebar(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.client_titlebar = enabled);
        self.persist(cx);
        apply_window_chrome(enabled, window, cx);
        cx.notify();
    }

    fn set_minimal_titlebar(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.minimal_titlebar = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_scrobble(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.scrobble_enabled = enabled);
        self.player
            .update(cx, |p, cx| p.set_scrobble_enabled(enabled, cx));
        self.persist(cx);
        cx.notify();
    }

    fn set_listenbrainz(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.listenbrainz_enabled = enabled);
        self.save_lb_token(cx);
    }

    fn set_lidarr(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.lidarr_enabled = enabled);
        self.save_lidarr(cx);
    }

    /// Stores the URL and key (key in the keyring) and reconnects if either
    /// moved; the state keeps its poll when nothing did.
    fn save_lidarr(&mut self, cx: &mut Context<Self>) {
        let url = self.lidarr_url_input.read(cx).value().trim().to_string();
        let key = self.lidarr_key_input.read(cx).value().trim().to_string();
        let fallback = if key.is_empty() {
            crate::config::delete_lidarr_key();
            None
        } else if let Err(error) = crate::config::store_lidarr_key(&key) {
            tracing::warn!("keyring unavailable ({error:#}); storing Lidarr API key in settings");
            Some(key.clone())
        } else {
            None
        };
        let enabled = self.session.update(cx, |session, _| {
            session.settings.lidarr_url = url.clone();
            session.settings.lidarr_key_plaintext = fallback;
            session.settings.lidarr_enabled
        });
        let client = enabled
            .then(|| crate::services::lidarr::Lidarr::new(&url, &key))
            .flatten();
        crate::state::lidarr::lidarr(cx).update(cx, |state, cx| state.set_client(client, cx));
        self.persist(cx);
        self.invalidate_heights();
        cx.notify();
    }

    /// Stores the Genius token in the keyring (settings file only when the
    /// keyring fails); an empty field removes it.
    fn save_genius_token(&mut self, cx: &mut Context<Self>) {
        let token = self.genius_input.read(cx).value().trim().to_string();
        let fallback = if token.is_empty() {
            crate::config::delete_genius_token();
            None
        } else if let Err(error) = crate::config::store_genius_token(&token) {
            tracing::warn!("keyring unavailable ({error:#}); storing Genius token in settings");
            Some(token.clone())
        } else {
            None
        };
        let changed = self.session.update(cx, |session, _| {
            let changed = session.settings.genius_token_plaintext != fallback;
            session.settings.genius_token_plaintext = fallback;
            changed
        });
        if changed {
            self.persist(cx);
        }
        self.invalidate_heights();
        cx.notify();
    }

    fn save_lb_token(&mut self, cx: &mut Context<Self>) {
        let token = self.lb_input.read(cx).value().trim().to_string();
        let fallback = if token.is_empty() {
            crate::config::delete_lb_token();
            None
        } else if let Err(error) = crate::config::store_lb_token(&token) {
            tracing::warn!(
                "keyring unavailable ({error:#}); storing ListenBrainz token in settings"
            );
            Some(token.clone())
        } else {
            None
        };
        let enabled = self.session.update(cx, |session, _| {
            session.settings.listenbrainz_token_plaintext = fallback;
            session.settings.listenbrainz_enabled
        });
        self.player.update(cx, |player, cx| {
            player.set_listenbrainz(enabled, (!token.is_empty()).then_some(token), cx)
        });
        self.persist(cx);
        self.invalidate_heights();
        cx.notify();
    }

    fn set_resume_playback(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.resume_playback = enabled);
        self.player
            .update(cx, |p, cx| p.set_resume_playback(enabled, cx));
        self.persist(cx);
        cx.notify();
    }

    fn set_default_shuffle(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.default_shuffle = enabled);
        let scrobble = self.session.read(cx).settings.scrobble_enabled;
        self.player.update(cx, |p, cx| {
            p.apply_playback_settings(scrobble, enabled, p.queue.repeat, cx);
        });
        self.persist(cx);
        cx.notify();
    }

    fn set_default_repeat(&mut self, mode: RepeatMode, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.default_repeat = mode);
        let scrobble = self.session.read(cx).settings.scrobble_enabled;
        let shuffle = self.session.read(cx).settings.default_shuffle;
        self.player.update(cx, |p, cx| {
            p.apply_playback_settings(scrobble, shuffle, mode, cx);
        });
        self.persist(cx);
        cx.notify();
    }

    fn add_local_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.dir_input.read(cx).value().to_string();
        let trimmed = path.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.session.update(cx, |s, _| {
            if !s
                .settings
                .local_music_dirs
                .iter()
                .any(|p| p.to_string_lossy() == trimmed.as_str())
            {
                s.settings
                    .local_music_dirs
                    .push(std::path::PathBuf::from(&trimmed));
            }
        });
        self.dir_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.persist(cx);
        self.invalidate_heights();
        cx.notify();
    }

    fn remove_local_dir(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| {
            if idx < s.settings.local_music_dirs.len() {
                s.settings.local_music_dirs.remove(idx);
            }
        });
        self.persist(cx);
        self.invalidate_heights();
        cx.notify();
    }

    fn set_cache_cap(&mut self, mb: u32, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.artwork_cache_mb = mb);
        artwork::set_cache_cap_mb(mb);
        self.persist(cx);
        cx.notify();
    }

    fn set_vi_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| s.settings.vi_mode = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_reduced_motion(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.reduced_motion = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_default_page(&mut self, page: DefaultPage, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.default_page = page);
        self.persist(cx);
        cx.notify();
    }

    fn set_cover_size(&mut self, size: CoverSize, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| s.settings.cover_size = size);
        self.persist(cx);
        cx.notify();
    }

    fn set_album_card_style(&mut self, style: AlbumCardStyle, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.album_card_style = style);
        self.persist(cx);
        cx.notify();
    }

    fn set_timeline_grouping(&mut self, grouping: TimelineGrouping, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.timeline_grouping = grouping);
        self.persist(cx);
        cx.notify();
    }

    fn set_artist_album_size(&mut self, size: ArtistAlbumSize, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.artist_album_size = size);
        self.persist(cx);
        cx.notify();
    }

    fn set_waveform(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.waveform_seekbar = enabled);
        self.player
            .update(cx, |p, cx| p.set_waveform_enabled(enabled, cx));
        self.persist(cx);
        cx.notify();
    }

    fn set_waveform_drag(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.waveform_drag = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_stream_info(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.stream_info_bar = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_detailed_volume(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.detailed_volume = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_show_queue_button(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.show_queue_button = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_hide_idle_player_bar(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.hide_idle_player_bar = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_player_bar_tint(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.player_bar_tint = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_player_bar_translucent(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.player_bar_translucent = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_adaptive_from_page(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.adaptive_from_page = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_adaptive_page_gradient(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.adaptive_page_gradient = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_selection_glow_vi(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.selection_glow_vi = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_selection_glow_hover(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.selection_glow_hover = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_selection_glow_album_color(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.selection_glow_album_color = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_show_nav_buttons(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.show_nav_buttons = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_replay_gain(&mut self, mode: ReplayGainMode, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.replay_gain = mode);
        self.player.update(cx, |p, cx| p.set_replay_gain(mode, cx));
        self.persist(cx);
        cx.notify();
    }

    fn set_replay_gain_tuning(
        &mut self,
        apply: impl FnOnce(&mut crate::config::Settings),
        cx: &mut Context<Self>,
    ) {
        let tuning = self.session.update(cx, |s, _| {
            apply(&mut s.settings);
            RgTuning::from_settings(&s.settings)
        });
        self.player
            .update(cx, |p, cx| p.set_replay_gain_tuning(tuning, cx));
        self.persist(cx);
        cx.notify();
    }

    fn set_fullscreen_bg(&mut self, mode: FullscreenBackground, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.fullscreen_bg = mode);
        self.persist(cx);
        cx.notify();
    }

    fn set_fullscreen_cover(&mut self, size: FullscreenCoverSize, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.fullscreen_cover = size);
        self.persist(cx);
        cx.notify();
    }

    fn set_album_layout(&mut self, layout: AlbumPageLayout, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.album_layout = layout);
        self.persist(cx);
        cx.notify();
    }

    fn set_player_bar_style(&mut self, style: PlayerBarStyle, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.player_bar_style = style);
        self.persist(cx);
        cx.notify();
    }

    fn set_album_panel_right(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.album_panel_right = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_hide_album_stars(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.hide_album_stars = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_detailed_album_dates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.detailed_album_dates = enabled);
        self.persist(cx);
        cx.notify();
    }

    /// Store one plain setting and repaint: the switches whose effect is read
    /// straight off `Settings` by the views that use it.
    fn set_flag(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut crate::config::Settings)) {
        self.session.update(cx, |s, _| f(&mut s.settings));
        self.persist(cx);
        cx.notify();
    }

    fn set_fullscreen_volume(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.session
            .update(cx, |s, _| s.settings.fullscreen_volume = enabled);
        self.persist(cx);
        cx.notify();
    }

    fn set_queue_end(&mut self, mode: QueueEndBehavior, cx: &mut Context<Self>) {
        self.session.update(cx, |s, _| s.settings.queue_end = mode);
        self.player.update(cx, |p, cx| {
            p.set_clear_on_end(mode == QueueEndBehavior::Clear, cx)
        });
        self.persist(cx);
        cx.notify();
    }

    fn toggle_track_info(
        &mut self,
        toggle: fn(&mut crate::config::TrackInfo) -> &mut bool,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |s, _| {
            let flag = toggle(&mut s.settings.track_info);
            *flag = !*flag;
        });
        self.persist(cx);
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.logout(cx));
        self.invalidate_heights();
        cx.notify();
    }

    /// Current state of a switch, for toggling it back from the vi cursor.
    fn switch_value(&self, which: SettingsSwitch, cx: &Context<Self>) -> bool {
        let s = &self.session.read(cx).settings;
        match which {
            SettingsSwitch::ClientTitlebar => s.client_titlebar,
            SettingsSwitch::MinimalTitlebar => s.minimal_titlebar,
            SettingsSwitch::ShowNavButtons => s.show_nav_buttons,
            SettingsSwitch::AdaptiveFromPage => s.adaptive_from_page,
            SettingsSwitch::AdaptivePageGradient => s.adaptive_page_gradient,
            SettingsSwitch::AlbumPanelRight => s.album_panel_right,
            SettingsSwitch::HideAlbumStars => s.hide_album_stars,
            SettingsSwitch::DetailedAlbumDates => s.detailed_album_dates,
            SettingsSwitch::AlbumInfoWikipedia => s.album_info_wikipedia,
            SettingsSwitch::AlbumInfoMusicBrainz => s.album_info_musicbrainz,
            SettingsSwitch::ServerAlbumNotes => s.server_album_notes,
            SettingsSwitch::ServerArtistBios => s.server_artist_bios,
            SettingsSwitch::ArtistInfoWikipedia => s.artist_info_wikipedia,
            SettingsSwitch::ArtistInfoMusicBrainz => s.artist_info_musicbrainz,
            SettingsSwitch::GeniusCredits => s.genius_credits,
            SettingsSwitch::LyricsLibrary => s.lyrics_provider.uses_library(),
            SettingsSwitch::LyricsOnline => s.lyrics_provider.uses_online(),
            SettingsSwitch::LyricsOnlineFirst => s.lyrics_provider == LyricsProvider::OnlineFirst,
            SettingsSwitch::SelectionGlowVi => s.selection_glow_vi,
            SettingsSwitch::SelectionGlowHover => s.selection_glow_hover,
            SettingsSwitch::SelectionGlowAlbumColor => s.selection_glow_album_color,
            SettingsSwitch::FullscreenVolume => s.fullscreen_volume,
            SettingsSwitch::Scrobble => s.scrobble_enabled,
            SettingsSwitch::ListenBrainz => s.listenbrainz_enabled,
            SettingsSwitch::Lidarr => s.lidarr_enabled,
            SettingsSwitch::ResumePlayback => s.resume_playback,
            SettingsSwitch::DefaultShuffle => s.default_shuffle,
            SettingsSwitch::WaveformSeekbar => s.waveform_seekbar,
            SettingsSwitch::WaveformDrag => s.waveform_drag,
            SettingsSwitch::StreamInfoBar => s.stream_info_bar,
            SettingsSwitch::DetailedVolume => s.detailed_volume,
            SettingsSwitch::ShowQueueButton => s.show_queue_button,
            SettingsSwitch::HideIdlePlayerBar => s.hide_idle_player_bar,
            SettingsSwitch::PlayerBarTint => s.player_bar_tint,
            SettingsSwitch::PlayerBarTranslucent => s.player_bar_translucent,
            SettingsSwitch::ViMode => s.vi_mode,
            SettingsSwitch::ReducedMotion => s.reduced_motion,
            SettingsSwitch::PrecacheArt => s.precache_art,
            SettingsSwitch::PreferSyncedLyrics => s.prefer_synced_lyrics,
            SettingsSwitch::ClassicAlbumCards => s.classic_album_cards,
            SettingsSwitch::ReplayGainClipGuard => s.replay_gain_prevent_clipping,
        }
    }

    /// A switch waiting on another setting. `switch_row` hides it (and so the
    /// vi cursor never lands on it); Enter/Space refusing it is the backstop.
    fn switch_disabled(&self, which: SettingsSwitch, cx: &Context<Self>) -> bool {
        let s = &self.session.read(cx).settings;
        match which {
            SettingsSwitch::MinimalTitlebar => !s.client_titlebar,
            SettingsSwitch::AdaptiveFromPage => s.theme != ThemePref::Adaptive,
            SettingsSwitch::AdaptivePageGradient => {
                s.theme != ThemePref::Adaptive || !s.adaptive_from_page
            }
            // No other theme tints the bar, so there is nothing to turn off.
            SettingsSwitch::PlayerBarTint => s.theme != ThemePref::Adaptive,
            // The docked bar is opaque either way — there is no card to see
            // through.
            SettingsSwitch::PlayerBarTranslucent => s.player_bar_style != PlayerBarStyle::Floating,
            // The slider drags already; only the waveform needs the choice.
            SettingsSwitch::WaveformDrag => !s.waveform_seekbar,
            // Only the side-panel layout has two columns to swap.
            SettingsSwitch::AlbumPanelRight => !s.album_layout.wants_side_panel(),
            SettingsSwitch::SelectionGlowAlbumColor => {
                !(s.selection_glow_vi || s.selection_glow_hover)
            }
            SettingsSwitch::LyricsOnlineFirst | SettingsSwitch::PreferSyncedLyrics => {
                !s.lyrics_provider.has_fallback()
            }
            // Nothing is being normalised, so there is no peak to hold under.
            // A card opened directly plays at unity: nothing is normalised.
            SettingsSwitch::ReplayGainClipGuard => {
                s.replay_gain == ReplayGainMode::Off || s.output_direct.is_some()
            }
            _ => false,
        }
    }

    /// Apply one switch's new value through the same `set_*` the mouse uses.
    fn dispatch_switch(
        &mut self,
        which: SettingsSwitch,
        value: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_heights();
        match which {
            SettingsSwitch::ClientTitlebar => self.set_client_titlebar(value, window, cx),
            SettingsSwitch::MinimalTitlebar => self.set_minimal_titlebar(value, cx),
            SettingsSwitch::ShowNavButtons => self.set_show_nav_buttons(value, cx),
            SettingsSwitch::AdaptiveFromPage => self.set_adaptive_from_page(value, cx),
            SettingsSwitch::AdaptivePageGradient => self.set_adaptive_page_gradient(value, cx),
            SettingsSwitch::AlbumPanelRight => self.set_album_panel_right(value, cx),
            SettingsSwitch::HideAlbumStars => self.set_hide_album_stars(value, cx),
            SettingsSwitch::DetailedAlbumDates => self.set_detailed_album_dates(value, cx),
            SettingsSwitch::AlbumInfoWikipedia => {
                self.set_flag(cx, |s| s.album_info_wikipedia = value)
            }
            SettingsSwitch::AlbumInfoMusicBrainz => {
                self.set_flag(cx, |s| s.album_info_musicbrainz = value)
            }
            SettingsSwitch::ServerAlbumNotes => self.set_flag(cx, |s| s.server_album_notes = value),
            SettingsSwitch::ServerArtistBios => self.set_flag(cx, |s| s.server_artist_bios = value),
            SettingsSwitch::ArtistInfoWikipedia => {
                self.set_flag(cx, |s| s.artist_info_wikipedia = value)
            }
            SettingsSwitch::ArtistInfoMusicBrainz => {
                self.set_flag(cx, |s| s.artist_info_musicbrainz = value)
            }
            SettingsSwitch::GeniusCredits => self.set_flag(cx, |s| s.genius_credits = value),
            SettingsSwitch::LyricsLibrary => {
                let current = self.session.read(cx).settings.lyrics_provider;
                if let Some(next) = current.with_library(value) {
                    self.set_lyrics_provider(next, cx);
                }
            }
            SettingsSwitch::LyricsOnline => {
                let current = self.session.read(cx).settings.lyrics_provider;
                if let Some(next) = current.with_online(value) {
                    self.set_lyrics_provider(next, cx);
                }
            }
            SettingsSwitch::LyricsOnlineFirst => {
                let current = self.session.read(cx).settings.lyrics_provider;
                self.set_lyrics_provider(current.with_online_first(value), cx);
            }
            SettingsSwitch::SelectionGlowVi => self.set_selection_glow_vi(value, cx),
            SettingsSwitch::SelectionGlowHover => self.set_selection_glow_hover(value, cx),
            SettingsSwitch::SelectionGlowAlbumColor => {
                self.set_selection_glow_album_color(value, cx)
            }
            SettingsSwitch::FullscreenVolume => self.set_fullscreen_volume(value, cx),
            SettingsSwitch::Scrobble => self.set_scrobble(value, cx),
            SettingsSwitch::ListenBrainz => self.set_listenbrainz(value, cx),
            SettingsSwitch::Lidarr => self.set_lidarr(value, cx),
            SettingsSwitch::ResumePlayback => self.set_resume_playback(value, cx),
            SettingsSwitch::DefaultShuffle => self.set_default_shuffle(value, cx),
            SettingsSwitch::WaveformSeekbar => self.set_waveform(value, cx),
            SettingsSwitch::WaveformDrag => self.set_waveform_drag(value, cx),
            SettingsSwitch::StreamInfoBar => self.set_stream_info(value, cx),
            SettingsSwitch::DetailedVolume => self.set_detailed_volume(value, cx),
            SettingsSwitch::ShowQueueButton => self.set_show_queue_button(value, cx),
            SettingsSwitch::HideIdlePlayerBar => self.set_hide_idle_player_bar(value, cx),
            SettingsSwitch::PlayerBarTint => self.set_player_bar_tint(value, cx),
            SettingsSwitch::PlayerBarTranslucent => self.set_player_bar_translucent(value, cx),
            SettingsSwitch::ViMode => self.set_vi_mode(value, cx),
            SettingsSwitch::ReducedMotion => self.set_reduced_motion(value, cx),
            SettingsSwitch::PrecacheArt => self.set_precache_art(value, cx),
            SettingsSwitch::PreferSyncedLyrics => self.set_prefer_synced_lyrics(value, cx),
            SettingsSwitch::ClassicAlbumCards => self.set_classic_album_cards(value, cx),
            SettingsSwitch::ReplayGainClipGuard => {
                self.set_replay_gain_tuning(|s| s.replay_gain_prevent_clipping = value, cx)
            }
        }
    }

    fn dispatch_button(
        &mut self,
        button: SettingsButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_heights();
        match button {
            SettingsButton::Theme(p) => self.set_theme(p, window, cx),
            SettingsButton::FullscreenBg(m) => self.set_fullscreen_bg(m, cx),
            SettingsButton::FullscreenCover(s) => self.set_fullscreen_cover(s, cx),
            SettingsButton::AlbumLayout(l) => self.set_album_layout(l, cx),
            SettingsButton::PlayerBarStyle(s) => self.set_player_bar_style(s, cx),
            SettingsButton::ReplayGain(m) => self.set_replay_gain(m, cx),
            SettingsButton::Preamp(db) => {
                self.set_replay_gain_tuning(|s| s.replay_gain_preamp = f32::from(db), cx)
            }
            SettingsButton::RefreshDevices => self.refresh_devices(cx),
            SettingsButton::QueueEnd(m) => self.set_queue_end(m, cx),
            SettingsButton::Repeat(m) => self.set_default_repeat(m, cx),
            SettingsButton::DefaultPage(p) => self.set_default_page(p, cx),
            SettingsButton::CoverSize(s) => self.set_cover_size(s, cx),
            SettingsButton::ArtistAlbumSize(s) => self.set_artist_album_size(s, cx),
            SettingsButton::AlbumCardStyle(s) => self.set_album_card_style(s, cx),
            SettingsButton::TimelineGrouping(g) => self.set_timeline_grouping(g, cx),
            SettingsButton::TrackInfo(f) => self.toggle_track_info(f.toggle(), cx),
            SettingsButton::Format(f) => self.set_format(f, cx),
            SettingsButton::Bitrate(r) => self.set_bitrate(r, cx),
            SettingsButton::Cache(mb) => self.set_cache_cap(mb, cx),
            SettingsButton::ScanServer => self.scan_server(cx),
            SettingsButton::RebuildCache => self.rebuild_cache(cx),
            SettingsButton::AddLocalDir => self.add_local_dir(window, cx),
            SettingsButton::RemoveLocalDir(i) => self.remove_local_dir(i, cx),
            SettingsButton::ClearCache(cache) => self.clear_online_cache(cache, cx),
            SettingsButton::CopyVersion => self.copy_version(cx),
            SettingsButton::OpenLink(link) => cx.open_url(&link.url()),
            SettingsButton::SignOut => self.sign_out(cx),
        }
    }

    /// Ask the server where it forwards scrobbles, once there is a server to
    /// ask. Called from `render` as well, for a page opened before connecting.
    fn maybe_check_forwarding(&mut self, cx: &mut Context<Self>) {
        if self.forwarding != Forwarding::Unasked {
            return;
        }
        let Some(client) = self.session.read(cx).client.clone() else {
            return;
        };
        if !client.is_secure_transport() {
            self.forwarding = Forwarding::Insecure;
            return;
        }
        self.forwarding = Forwarding::Checking;
        cx.spawn(async move |this, cx| {
            let result = runtime::spawn_io(async move {
                client
                    .scrobble_forwarding()
                    .await
                    .map_err(anyhow::Error::from)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.forwarding = match result {
                    Ok(Some(f)) => Forwarding::Known(f),
                    Ok(None) => Forwarding::Unsupported,
                    Err(error) => {
                        tracing::warn!("asking the server where it scrobbles: {error:#}");
                        Forwarding::Failed
                    }
                };
                this.invalidate_heights();
                cx.notify();
            });
        })
        .detach();
    }

    /// Count what each online cache holds, off the UI thread.
    fn count_online_caches(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let counts = runtime::spawn_blocking_io(|| {
                Ok(OnlineCache::ALL.map(|cache| {
                    cache
                        .dir()
                        .map(|dir| count_cache_entries(&dir))
                        .unwrap_or(0)
                }))
            })
            .await;
            if let Ok([album_info, artist_info, lyrics, genius]) = counts {
                let _ = this.update(cx, |this, cx| {
                    this.genius_cached = Some(genius);
                    this.album_info_cached = Some(album_info);
                    this.artist_info_cached = Some(artist_info);
                    this.lyrics_cached = Some(lyrics);
                    this.invalidate_heights();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Forget every answer one service has given, misses included, so the
    /// next lookup asks again. Only the service's own cache directory goes;
    /// nothing else under the cache root is touched.
    fn clear_online_cache(&mut self, cache: OnlineCache, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let cleared = runtime::spawn_blocking_io(move || {
                let dir = cache.dir()?;
                match std::fs::remove_dir_all(&dir) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                    _ => Ok(()),
                }
            })
            .await;
            if let Err(error) = cleared {
                tracing::warn!("clearing {cache:?} cache: {error:#}");
            }
            let _ = this.update(cx, |this, cx| this.count_online_caches(cx));
        })
        .detach();
    }

    /// Put the version line on the clipboard, and say so on the button for
    /// [`COPIED_FOR`] — a copy that looks like nothing happened reads as a
    /// button that does nothing.
    fn copy_version(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(version_line()));
        self.version_copied = true;
        self.invalidate_heights();
        cx.notify();
        self.copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.version_copied = false;
                this.copied_reset = None;
                this.invalidate_heights();
                cx.notify();
            });
        }));
    }

    /// Register one control in document order and paint its focus ring when
    /// the vi cursor is on it. The wrapper carries the scroll anchor so j/k
    /// reveals the focused row like every other vi page.
    fn vi_control<E: IntoElement + 'static>(
        &mut self,
        action: SettingsAction,
        control: E,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let index = if self.virtualizing {
            let i = self.vi_render_index;
            self.vi_render_index += 1;
            i
        } else {
            let i = self.vi_actions.len();
            self.vi_actions.push(action);
            i
        };
        let focused = self.vi_cursor == Some(index);
        let frame = div()
            .id(("vi-setting", index))
            .rounded_md()
            .when(focused, |s| {
                s.anchor_scroll(Some(self.focus_anchor.clone()))
            })
            .child(control);
        with_focus_cursor(
            format!("vi-setting-fx-{index}"),
            frame,
            focused,
            self.session.read(cx).settings.selection_glow_vi,
            None,
            cx,
        )
    }

    /// A labelled button-group entry (`primary` when active) that dispatches
    /// through `dispatch_button` and registers for the vi cursor.
    fn label_btn(
        &mut self,
        button: SettingsButton,
        id: impl Into<gpui::ElementId>,
        label: impl Into<gpui::SharedString>,
        active: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let action = button;
        let dispatch = action.clone();
        let control = Button::new(id)
            .small()
            .label(label)
            .when(active, |b| b.primary())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.dispatch_button(dispatch.clone(), window, cx)
            }));
        self.vi_control(SettingsAction::Button(action), control, cx)
    }

    /// A switch with no label of its own, for a row that names what it
    /// switches beside it (a `switch_row`, a service in a Connections list),
    /// dispatching back through `dispatch_switch`.
    fn vi_toggle(
        &mut self,
        which: SettingsSwitch,
        id: &'static str,
        checked: bool,
        disabled: bool,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let control = Switch::new(id)
            .checked(checked)
            .disabled(disabled)
            .on_click(cx.listener(move |this, &checked, window, cx| {
                this.dispatch_switch(which, checked, window, cx)
            }));
        self.vi_control(SettingsAction::Switch(which), control, cx)
    }

    /// One maintenance task as a row of a `setting_list` (Library section):
    /// its name and button, what it does under them, and how the last run
    /// went.
    #[allow(clippy::too_many_arguments)]
    fn vi_library_task(
        &mut self,
        button: SettingsButton,
        id: &'static str,
        name: &'static str,
        label: &'static str,
        description: &'static str,
        state: &TaskState,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let running = state.is_running();
        let message = state.message().map(|m| m.to_string());
        let failed = matches!(state, TaskState::Failed(_));
        let action = button;
        let dispatch = action.clone();
        let control = Button::new(id)
            .outline()
            .small()
            .label(label)
            .disabled(running)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.dispatch_button(dispatch.clone(), window, cx)
            }));
        let control = self.vi_control(SettingsAction::Button(action), control, cx);
        Some(
            v_flex()
                .w_full()
                .gap_1()
                .child(setting_row(name, None, control, cx))
                // The description is a caption like `note`'s, and goes the
                // same way in compact mode.
                .when(!self.compact, |row| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(description),
                    )
                })
                .when_some(message, |this, message| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(if failed {
                                cx.theme().danger
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(message),
                    )
                })
                .into_any_element(),
        )
    }

    /// Move the vi cursor by `delta` controls, clamping and revealing the
    /// focused row.
    pub fn vi_move(&mut self, delta: isize, _window: &mut Window, cx: &mut Context<Self>) {
        if self.vi_count == 0 {
            return;
        }
        let cur = self.vi_cursor.unwrap_or(0);
        let next = if delta > 0 {
            (cur + delta as usize).min(self.vi_count - 1)
        } else {
            cur.saturating_sub(delta.unsigned_abs())
        };
        self.vi_cursor = Some(next);
        // A section jump still running would fight the scroll-into-view for
        // the row the cursor just landed on.
        self.scroll_anim = None;
        cx.notify();
    }

    pub fn vi_clear(&mut self, cx: &mut Context<Self>) {
        if self.vi_cursor.take().is_some() {
            cx.notify();
        }
    }

    /// True while either free-text settings field has the keyboard.
    pub fn is_typing(&self, window: &Window, cx: &App) -> bool {
        self.dir_input.read(cx).focus_handle(cx).is_focused(window)
            || self.lb_input.read(cx).focus_handle(cx).is_focused(window)
            || self
                .lidarr_url_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .lidarr_key_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .genius_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    /// Cycle sections with `[`/`]`: jump the vi cursor to the next/prev
    /// section's first control and scroll it into view.
    pub fn vi_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.section_starts.is_empty() {
            return;
        }
        // With no cursor yet the keyboard starts from what is on screen, so
        // `[`/`]` continues from where the page was scrolled to.
        let current = self
            .vi_cursor
            .and_then(|cur| {
                self.section_starts
                    .iter()
                    .rposition(|(first, _)| *first <= cur)
            })
            .unwrap_or_else(|| self.current_section());
        let next = if delta > 0 {
            (current + 1) % self.section_starts.len()
        } else {
            (current + self.section_starts.len() - 1) % self.section_starts.len()
        };
        self.vi_cursor = Some(self.section_starts[next].0);
        self.scroll_to_section(next, window, cx);
    }

    /// Which section the quick-nav marks as current.
    ///
    /// Read from the scroll position rather than the vi cursor, so an ordinary
    /// wheel scroll moves the highlight as sections come up.
    fn current_section(&self) -> usize {
        // A jump in flight marks where it is going: the click has to read as
        // handled at once, not when the travel finishes.
        if let Some(anim) = self.scroll_anim.as_ref() {
            return anim.section;
        }
        // The compact grid's children are columns, not sections, so there is
        // nothing to measure a section's top against — and nothing to scroll
        // to either, which is why the pills are not drawn there.
        if self.compact {
            return 0;
        }
        // `map_while` rather than `filter_map`: a frame laid out before all the
        // cards have been measured yields a prefix, and dropping a hole in the
        // middle instead would shift every section after it.
        let tops: Vec<f32> = (0..self.section_starts.len())
            .map_while(|i| self.scroll.bounds_for_item(i).map(|b| f32::from(b.top())))
            .collect();
        section_for_scroll(
            &tops,
            f32::from(self.scroll.bounds().top()),
            f32::from(self.scroll.offset().y),
            f32::from(self.scroll.max_offset().height),
        )
    }

    /// Start an eased scroll to a section, replacing any jump already running.
    ///
    /// Not `ScrollAnchor::scroll_to`, which sets the offset outright: the jump
    /// between two ends of a long settings page reads as a teleport, and the
    /// pills are a navigation bar, so the travel is what shows which way the
    /// page moved.
    fn scroll_to_section(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // In the compact grid every section is already on screen, and item
        // `index` is a column rather than the section asked for — `vi_tab` has
        // moved the cursor, which is the whole of the jump there.
        if self.compact {
            return;
        }
        let Some(bounds) = self.scroll.bounds_for_item(index) else {
            return;
        };
        let max = f32::from(self.scroll.max_offset().height);
        let target = (f32::from(self.scroll.bounds().top() - bounds.top()) + SECTION_SCROLL_LEAD)
            .clamp(-max, 0.);
        let reduced_motion = self.session.read(cx).settings.reduced_motion;
        self.scroll_anim = Some(SectionScroll {
            from: f32::from(self.scroll.offset().y),
            to: target,
            section: index,
            started: Instant::now(),
            duration: transition(reduced_motion, SECTION_SCROLL_MS),
        });
        self.advance_section_scroll(window, cx);
    }

    /// Move a jump one frame along, asking for the next frame while it still
    /// has ground to cover.
    ///
    /// `Context::on_next_frame` rather than `with_animation`: what is being
    /// animated is the scroll handle's offset, which no element owns as a
    /// style, and `Window::request_animation_frame` is only callable from
    /// inside paint.
    fn advance_section_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(anim) = self.scroll_anim.as_ref() else {
            return;
        };
        let t = (anim.started.elapsed().as_secs_f32() / anim.duration.as_secs_f32()).clamp(0., 1.);
        // Ease-out cubic: quick off the mark, settling into the target.
        let eased = 1. - (1. - t).powi(3);
        let y = anim.from + (anim.to - anim.from) * eased;
        let mut offset = self.scroll.offset();
        offset.y = px(y);
        self.scroll.set_offset(offset);
        if t >= 1. {
            self.scroll_anim = None;
        } else {
            cx.on_next_frame(window, |this, window, cx| {
                this.advance_section_scroll(window, cx);
            });
        }
        cx.notify();
    }

    /// Enter/Space on the focused control: toggle the switch, press the
    /// button, or focus the local-directory input.
    pub fn vi_activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.vi_cursor.and_then(|i| self.vi_actions.get(i)).cloned() else {
            return;
        };
        match action {
            SettingsAction::Switch(which) => {
                if self.switch_disabled(which, cx) {
                    return;
                }
                let current = self.switch_value(which, cx);
                self.dispatch_switch(which, !current, window, cx);
            }
            SettingsAction::Button(button) => self.dispatch_button(button, window, cx),
            SettingsAction::FontSize => {
                let current = self.session.read(cx).settings.font_size.value();
                let next = if current == UI_FONT_SIZE_MAX {
                    UI_FONT_SIZE_MIN
                } else {
                    current + 1
                };
                self.set_font_size(UiFontSize::new(next), cx);
            }
            SettingsAction::OutputDevice => {
                let options = self.output_options(cx);
                let current = self.output_choice(cx);
                let at = options.iter().position(|o| o.choice == current);
                let next = at.map_or(0, |i| (i + 1) % options.len().max(1));
                if let Some(option) = options.get(next) {
                    self.set_output(option.choice.clone(), cx);
                }
            }
            SettingsAction::UiScale => {
                let current = self.session.read(cx).settings.ui_scale;
                let at = UiScale::ALL.iter().position(|s| *s == current).unwrap_or(0);
                let next = UiScale::ALL[(at + 1) % UiScale::ALL.len()];
                self.set_ui_scale(next, cx);
            }
            SettingsAction::DirInput => {
                self.dir_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            SettingsAction::LbInput => {
                self.lb_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            SettingsAction::LidarrUrl => {
                self.lidarr_url_input
                    .update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            SettingsAction::LidarrKey => {
                self.lidarr_key_input
                    .update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            SettingsAction::GeniusToken => {
                self.genius_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
        }
    }

    /// `i` focuses the selected text field, or the local-directory field when
    /// the cursor is elsewhere.
    pub fn vi_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.vi_cursor.and_then(|i| self.vi_actions.get(i));
        if matches!(selected, Some(SettingsAction::LbInput)) {
            self.lb_input.update(cx, |s, cx| s.focus(window, cx));
        } else if matches!(selected, Some(SettingsAction::LidarrUrl)) {
            self.lidarr_url_input
                .update(cx, |s, cx| s.focus(window, cx));
        } else if matches!(selected, Some(SettingsAction::LidarrKey)) {
            self.lidarr_key_input
                .update(cx, |s, cx| s.focus(window, cx));
        } else if matches!(selected, Some(SettingsAction::GeniusToken)) {
            self.genius_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.dir_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    /// Muted explanatory paragraph under a control.
    ///
    /// The captions are most of the page's height, so compact mode drops them —
    /// through `hidden()` (`display: none`) rather than by not building the
    /// element, since a card is a `gap`ped column and an empty child would
    /// still leave its gap behind. Taffy excludes a `Display::None` child from
    /// the flex items entirely, gaps included.
    fn note(&self, text: &str, cx: &Context<Self>) -> gpui::AnyElement {
        if self.compact {
            return div().hidden().into_any_element();
        }
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text.to_string())
            .into_any_element()
    }

    /// A caption belonging to a control that is only drawn while `shown` —
    /// see `switch_row`, which hides a switch waiting on another setting.
    fn note_if(&self, shown: bool, text: &str, cx: &Context<Self>) -> gpui::AnyElement {
        if !shown {
            return div().hidden().into_any_element();
        }
        self.note(text, cx)
    }

    /// Bold group subheading inside a section card.
    fn subheading(&self, text: &str, cx: &Context<Self>) -> gpui::AnyElement {
        div()
            .text_sm()
            .font_semibold()
            .text_color(cx.theme().foreground)
            .child(text.to_string())
            .into_any_element()
    }

    /// A subheading carrying its group's captions. The scrolling column draws
    /// them as `note`s where they belong; the compact grid hides those, so here
    /// they move into an info icon's hover card instead of being lost.
    fn subheading_with_notes(
        &self,
        text: &'static str,
        notes: &'static [&'static str],
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        h_flex()
            .gap_1p5()
            .items_center()
            .child(self.subheading(text, cx))
            .when(self.compact, |row| row.child(info_hint(text, notes, cx)))
            .into_any_element()
    }

    /// One feature's services on the Connections card, as a boxed list: each
    /// service's mark and name, how it is reached (a server icon for what
    /// Navidrome fetches, a globe and the host for what the app asks itself)
    /// and where it stands. A service the feature is not using dims, so which
    /// of them a switch turns off is read off the list rather than a caption.
    fn service_list(&self, services: Vec<Service>, cx: &Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let row = |s: Service| {
            let route = match s.route {
                Route::Server => app_icon(icons::SERVER),
                Route::Direct => gpui_component::Icon::new(gpui_component::IconName::Globe),
            };
            // Only the description dims: a dimmed switch reads as disabled,
            // and it is the one thing on the row still waiting to be used.
            let body = h_flex()
                .min_w_0()
                .flex_1()
                .gap_2p5()
                .items_center()
                .when(!s.lit, |this| this.opacity(0.4))
                .child(s.mark.small().flex_none().text_color(cx.theme().foreground))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(div().text_sm().child(s.name))
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(route.xsmall().flex_none().text_color(muted))
                                .child(
                                    // Truncated in a narrow column; the hover
                                    // card has the rest.
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "svc-{}-{}",
                                            s.name, s.detail
                                        )))
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .truncate()
                                        .child(s.detail)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(s.detail).build(window, cx)
                                        }),
                                ),
                        ),
                )
                .children(s.status.map(|(text, dot)| {
                    h_flex()
                        .flex_none()
                        .gap_1p5()
                        .items_center()
                        .child(div().size(px(7.)).rounded_full().bg(dot))
                        .child(div().text_xs().text_color(muted).child(text))
                }));
            let head = h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .child(body)
                .children(s.switch);
            v_flex().w_full().gap_2().child(head).children(s.extra)
        };
        setting_list(
            services
                .into_iter()
                .map(|s| Some(row(s).into_any_element())),
            cx,
        )
    }

    /// A switch as a row of a `setting_list`, its label on the left like a
    /// service's name. A switch waiting on another setting is hidden rather
    /// than greyed out: `None` — no row, nothing for the vi cursor — until
    /// the setting it depends on is turned on.
    #[allow(clippy::too_many_arguments)]
    fn switch_row(
        &mut self,
        which: SettingsSwitch,
        id: &'static str,
        checked: bool,
        hidden: bool,
        name: &'static str,
        detail: Option<&'static str>,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if hidden {
            return None;
        }
        let toggle = self.vi_toggle(which, id, checked, false, cx);
        Some(setting_row(name, detail, toggle, cx))
    }

    /// A pick-one (or, for track info, pick-several) row of a `setting_list`:
    /// the name, then its buttons on a line of their own, since a group of
    /// them does not fit beside the name in a column.
    fn choice_row(
        &mut self,
        name: &'static str,
        detail: Option<&'static str>,
        choices: Vec<Choice>,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let buttons: Vec<_> = choices
            .into_iter()
            .map(|(button, id, label, active)| {
                self.label_btn(button, id, label, active, cx)
                    .into_any_element()
            })
            .collect();
        Some(
            v_flex()
                .w_full()
                .gap_1p5()
                .child(setting_label(name, detail, cx))
                .child(h_flex().gap_1p5().flex_wrap().children(buttons))
                .into_any_element(),
        )
    }

    /// A service's cached answers and the button that forgets them.
    fn cache_row(
        &mut self,
        cache: OnlineCache,
        count: Option<usize>,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let id = match cache {
            OnlineCache::AlbumInfo => "clear-album-info-cache",
            OnlineCache::ArtistInfo => "clear-artist-info-cache",
            OnlineCache::Lyrics => "clear-lyrics-cache",
            OnlineCache::Genius => "clear-genius-cache",
        };
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(count.map_or_else(|| "Counting…".to_string(), cache_entries_label)),
            )
            .child(
                self.vi_control(
                    SettingsAction::Button(SettingsButton::ClearCache(cache)),
                    Button::new(id)
                        .outline()
                        .small()
                        .label("Clear cache")
                        .disabled(count == Some(0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.clear_online_cache(cache, cx);
                        })),
                    cx,
                ),
            )
            .into_any_element()
    }

    /// Register a section in document order and open its card, ready for the
    /// controls to be chained on.
    ///
    /// Registering and building are one call because the quick-nav reads both
    /// the order of these cards among the scroll body's children and the vi
    /// control index each one starts at — kept apart, a card added without its
    /// entry silently shifts every pill after it onto the wrong section.
    ///
    /// The card is its own centred column rather than living inside one: the
    /// sections have to be *direct* children of the scrolling element for
    /// `ScrollHandle::bounds_for_item` to measure them, which is what tells the
    /// pills where each section sits.
    fn section(&mut self, title: &'static str, cx: &Context<Self>) -> gpui::Div {
        self.section_with_notes(title, &[], cx)
    }

    /// `section`, with the card's own captions behind an info icon beside its
    /// title in the compact grid — see `subheading_with_notes`.
    /// Whether a section must stay mounted even when scrolled out of view:
    /// the vi cursor is inside it, or one of its text fields has focus.
    fn section_pinned(
        &self,
        index: usize,
        title: &'static str,
        vi_section: Option<usize>,
        window: &Window,
        cx: &App,
    ) -> bool {
        if vi_section == Some(index) {
            return true;
        }
        match title {
            "Library" => self.dir_input.read(cx).focus_handle(cx).is_focused(window),
            "Connections" => {
                self.lb_input.read(cx).focus_handle(cx).is_focused(window)
                    || self
                        .genius_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
            "Downloads" => {
                self.lidarr_url_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    || self
                        .lidarr_key_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
            _ => false,
        }
    }

    /// Build a section card, or return a fixed-height placeholder when
    /// virtualizing and the card lies outside the visible viewport.
    #[allow(clippy::too_many_arguments)]
    fn build_section_card(
        &mut self,
        index: usize,
        title: &'static str,
        visible_window: Option<(f32, f32)>,
        vi_section: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Self, &mut Context<Self>) -> gpui::AnyElement,
    ) -> gpui::AnyElement {
        if let Some((scroll_y, viewport_h)) = visible_window {
            let (rel_top, height) = self.cached_section_rects[index];
            if !section_in_viewport(rel_top, height, scroll_y, viewport_h)
                && !self.section_pinned(index, title, vi_section, window, cx)
            {
                return div()
                    .map(|c| match self.card_width {
                        Some(w) => c.w(px(w)),
                        None => c.w_full().max_w(px(SECTION_MAX_W)),
                    })
                    .h(px(height))
                    .mx_auto()
                    .flex_none()
                    .into_any_element();
            }
            self.current_build_section = index;
            self.vi_render_index = self.section_starts[index].0;
        }
        build(self, cx)
    }

    fn section_with_notes(
        &mut self,
        title: &'static str,
        notes: &'static [&'static str],
        cx: &Context<Self>,
    ) -> gpui::Div {
        let index = if self.virtualizing {
            self.current_build_section
        } else {
            let index = self.section_starts.len();
            self.section_starts.push((self.vi_actions.len(), title));
            index
        };
        debug_assert_eq!(
            self.section_titles.get(index).copied(),
            Some(title),
            "section {index} is {title}, but COMPACT_SECTIONS says otherwise — \
             the compact grid's weights are keyed by document order"
        );
        // Compact mode's width is its column's, laid out by `compact_grid`;
        // either way it is a resolved number, see `section_width`. The
        // `w_full`/`max_w` form is only the first frame's fallback, before
        // there is a measurement to resolve one from.
        let width = match self.compact {
            // A zero is a frame with nothing measured yet, and falls back to
            // `w_full` like the scrolling column's own first frame does.
            true => self.compact_widths.get(index).copied().filter(|w| *w > 0.),
            false => self.card_width,
        };
        v_flex()
            .map(|card| match width {
                Some(w) => card.w(px(w)),
                None => card.w_full().max_w(px(SECTION_MAX_W)),
            })
            .mx_auto()
            .flex_none()
            .map(|card| match self.compact {
                true => card.gap_2().p_3(),
                false => card.gap_3().p_4(),
            })
            .rounded_lg()
            .border_1()
            .border_color(gpui::hsla(0., 0., 0.5, 0.15))
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().text_sm().font_medium().child(title))
                    .when(self.compact && !notes.is_empty(), |row| {
                        row.child(info_hint(title, notes, cx))
                    }),
            )
    }
}

/// One button of a `choice_row`: what it dispatches, its element id, its label
/// and whether it is the active choice.
type Choice = (SettingsButton, gpui::ElementId, gpui::SharedString, bool);

/// A `Choice` whose element id is its label — fine wherever the label is
/// unique on the page.
fn choice(button: SettingsButton, label: &'static str, active: bool) -> Choice {
    (button, label.into(), label.into(), active)
}

/// The boxed list the settings cards group their rows in — the Connections
/// card's service lists and every other group of controls. `None` rows are
/// controls waiting on another setting; a list with none left is not drawn,
/// rather than leaving an empty box behind.
fn setting_list(
    rows: impl IntoIterator<Item = Option<gpui::AnyElement>>,
    cx: &Context<SettingsView>,
) -> gpui::AnyElement {
    let rows: Vec<_> = rows.into_iter().flatten().collect();
    if rows.is_empty() {
        return div().hidden().into_any_element();
    }
    v_flex()
        .w_full()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .children(rows)
        .into_any_element()
}

/// A row's name and, under it, a short muted detail — truncated in a narrow
/// column, with the whole of it in a hover card, like a service's host line.
fn setting_label(
    name: &'static str,
    detail: Option<&'static str>,
    cx: &Context<SettingsView>,
) -> gpui::Div {
    v_flex()
        .min_w_0()
        .child(div().text_sm().child(name))
        .when_some(detail, |this, detail| {
            this.child(
                div()
                    .id(gpui::SharedString::from(format!("detail-{name}")))
                    .min_w_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .child(detail)
                    .tooltip(move |window, cx| Tooltip::new(detail).build(window, cx)),
            )
        })
}

/// A row of a `setting_list`: name and detail on the left, its control on the
/// right.
fn setting_row(
    name: &'static str,
    detail: Option<&'static str>,
    control: impl IntoElement,
    cx: &Context<SettingsView>,
) -> gpui::AnyElement {
    h_flex()
        .w_full()
        .gap_3()
        .items_center()
        .justify_between()
        .child(setting_label(name, detail, cx).flex_1())
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// A muted info icon whose hover card holds `notes`, one paragraph each —
/// the captions the compact grid has no room to draw.
fn info_hint(
    id: &'static str,
    notes: &'static [&'static str],
    cx: &Context<SettingsView>,
) -> gpui::AnyElement {
    div()
        .id(gpui::SharedString::from(format!("info-{id}")))
        .flex_none()
        .cursor_default()
        .text_color(cx.theme().muted_foreground)
        .hover(|s| s.text_color(cx.theme().foreground))
        .child(gpui_component::Icon::new(gpui_component::IconName::Info).xsmall())
        .tooltip(move |window, cx| {
            Tooltip::element(move |_, _| {
                v_flex()
                    .w(px(300.))
                    .py_1()
                    .gap_2()
                    .text_xs()
                    .children(notes.iter().map(|n| div().child(*n)))
            })
            .build(window, cx)
        })
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Scroll-into-view runs here, not in `vi_move`: the anchor's origin
        // is only as fresh as the last paint, and from a key handler that is
        // the row the cursor just LEFT — going up, the focused row landed one
        // row above the viewport and the highlight vanished.
        sync_focus_scroll(
            &self.focus_anchor,
            self.vi_cursor,
            &mut self.vi_scroll_synced,
            window,
            cx,
        );
        // Resolved before the cards are built, since every `section` reads it.
        // Through `LiveWidth` rather than the handle's own bounds: those are
        // last frame's layout, so during a resize drag the cards would rewrap a
        // frame behind the window edge.
        let measured = f32::from(self.scroll.bounds().size.width);
        let body = self.live_width.resolve(measured, window);
        // The body's width is only known once this frame has been laid out, and
        // the measurement landing dirties nothing — so the unmeasured frame's
        // fallback layout stays up until something else happens to repaint the
        // view, which with nothing playing is the next input. Opening the page
        // showed its fallback (one centred column — exactly what the compact
        // grid is not) for 333ms against the 20ms it takes to ask for the frame
        // that has the measurement, both timed in the running app.
        //
        // `request_animation_frame`, not `refresh`: a refresh is a no-op while
        // the window is drawing, which is exactly when a view renders — it only
        // marks the window dirty from outside a draw.
        if measured <= 0. {
            window.request_animation_frame();
        }
        self.card_width = section_width(body);
        let (
            theme,
            format,
            bitrate,
            client_titlebar,
            minimal_titlebar,
            scrobble_enabled,
            default_shuffle,
            default_repeat,
            artwork_cache_mb,
            account,
        ) = {
            let s = &self.session.read(cx).settings;
            (
                s.theme,
                s.transcoding.format.clone(),
                s.transcoding.max_bit_rate,
                s.client_titlebar,
                s.minimal_titlebar,
                s.scrobble_enabled,
                s.default_shuffle,
                s.default_repeat,
                s.artwork_cache_mb,
                s.server
                    .as_ref()
                    .map(|srv| (srv.url.clone(), srv.username.clone())),
            )
        };
        let (
            default_page,
            cover_size,
            artist_album_size,
            track_info,
            waveform,
            stream_info,
            detailed_volume,
        ) = {
            let s = &self.session.read(cx).settings;
            (
                s.default_page,
                s.cover_size,
                s.artist_album_size,
                s.track_info.clone(),
                s.waveform_seekbar,
                s.stream_info_bar,
                s.detailed_volume,
            )
        };
        let classic_album_cards = self.session.read(cx).settings.classic_album_cards;
        let album_card_style = self.session.read(cx).settings.album_card_style;
        let timeline_grouping = self.session.read(cx).settings.timeline_grouping;
        let show_queue_button = self.session.read(cx).settings.show_queue_button;
        let hide_idle_player_bar = self.session.read(cx).settings.hide_idle_player_bar;
        let player_bar_style = self.session.read(cx).settings.player_bar_style;
        let player_bar_tint = self.session.read(cx).settings.player_bar_tint;
        let waveform_drag = self.session.read(cx).settings.waveform_drag;
        let waveform_drag_disabled = self.switch_disabled(SettingsSwitch::WaveformDrag, cx);
        let tint_disabled = self.switch_disabled(SettingsSwitch::PlayerBarTint, cx);
        let player_bar_translucent = self.session.read(cx).settings.player_bar_translucent;
        let translucent_disabled = self.switch_disabled(SettingsSwitch::PlayerBarTranslucent, cx);
        let show_nav_buttons = self.session.read(cx).settings.show_nav_buttons;
        let font_size = self.session.read(cx).settings.font_size;
        let ui_scale = self.session.read(cx).settings.ui_scale;
        let adaptive_from_page = self.session.read(cx).settings.adaptive_from_page;
        let adaptive_page_gradient = self.session.read(cx).settings.adaptive_page_gradient;
        let album_layout = self.session.read(cx).settings.album_layout;
        let album_panel_right = self.session.read(cx).settings.album_panel_right;
        let hide_album_stars = self.session.read(cx).settings.hide_album_stars;
        let detailed_album_dates = self.session.read(cx).settings.detailed_album_dates;
        let (album_wikipedia, album_musicbrainz, album_notes, artist_bios) = {
            let s = &self.session.read(cx).settings;
            (
                s.album_info_wikipedia,
                s.album_info_musicbrainz,
                s.server_album_notes,
                s.server_artist_bios,
            )
        };
        let (artist_wikipedia, artist_musicbrainz) = {
            let s = &self.session.read(cx).settings;
            (s.artist_info_wikipedia, s.artist_info_musicbrainz)
        };
        let resume_playback = self.session.read(cx).settings.resume_playback;
        let listenbrainz_enabled = self.session.read(cx).settings.listenbrainz_enabled;
        let local_music_dirs = self.session.read(cx).settings.local_music_dirs.clone();
        let replay_gain = self.session.read(cx).settings.replay_gain;
        let queue_end = self.session.read(cx).settings.queue_end;
        let fullscreen_bg = self.session.read(cx).settings.fullscreen_bg;
        let fullscreen_volume = self.session.read(cx).settings.fullscreen_volume;
        let fullscreen_cover = self.session.read(cx).settings.fullscreen_cover;
        let vi_mode = self.session.read(cx).settings.vi_mode;
        let reduced_motion = self.session.read(cx).settings.reduced_motion;
        let selection_glow_vi = self.session.read(cx).settings.selection_glow_vi;
        let selection_glow_hover = self.session.read(cx).settings.selection_glow_hover;
        let selection_glow_album_color = self.session.read(cx).settings.selection_glow_album_color;
        let server_scan_state = self.jobs.read(cx).server_scan.clone();
        let rebuild_state = self.jobs.read(cx).rebuild.clone();
        let precache_art = self.session.read(cx).settings.precache_art;
        let precache_state = self.jobs.read(cx).precache.clone();
        let lyrics_provider = self.session.read(cx).settings.lyrics_provider;
        let prefer_synced_lyrics = self.session.read(cx).settings.prefer_synced_lyrics;

        // The grid is planned before a single card is built: each one is laid
        // out at its column's width, and `section` reads that as it goes.
        // Account is the only section that can be absent; the plan indexes
        // the sections that are present (`present_sections`).
        //
        // The plan is also the decision: a window that can hold the whole page
        // at once gets it, and one that cannot gets the scrolling column with
        // its captions back. There is no setting — the page is one or the other
        // depending on the window it is in.
        let sections = present_sections(account.is_some());
        let present = sections.len();
        let weights: Vec<u16> = sections.iter().map(|(_, w)| *w).collect();
        self.section_titles = sections.iter().map(|(t, _)| *t).collect();
        // The floating player bar is drawn *over* the content area rather than
        // beside it, so the bottom of the scroll body is behind the card. A
        // page that scrolls can run out under it, but the grid is planned to
        // fit the window exactly, and a plan made against the full height puts
        // the tallest column's last card under the card. Take it off the height
        // the plan is made from, and put it back as the grid's run-out.
        let bar_reserve = {
            let settings = &self.session.read(cx).settings;
            let floating = settings.player_bar_style == PlayerBarStyle::Floating;
            let hide_idle = settings.hide_idle_player_bar;
            let player = self.player.read(cx);
            let shown = !hide_idle
                || !crate::ui::root::player_bar_idle(
                    player.playing,
                    player.now_playing().is_some(),
                    player.queue.is_empty(),
                );
            crate::ui::player_bar::float_reserve(floating, shown)
        };
        // The height is the scroll body's own, i.e. last frame's — it decides
        // how many columns the page wraps into, and a window resized vertically
        // re-plans a frame later. Only the *width* needs `LiveWidth`'s
        // same-frame treatment, since that is what the cards are laid out at.
        //
        // **The largest body height seen at this window size**, not simply the
        // last one: the quick-nav pills are drawn in the scrolling column and
        // not in the grid, so the body is a pill row shorter in one layout than
        // in the other — and a plan made from the body it is *about to*
        // change would decide the grid does not fit out of a height the grid
        // would not have had. The two layouts then alternate frame by frame,
        // which is exactly what a resize showed. The grid's body is always the
        // taller of the two, so the maximum is the honest number for both, and
        // it is forgotten when the window itself changes size.
        let viewport = window.viewport_size();
        let vp = (f32::from(viewport.width), f32::from(viewport.height));
        if vp != self.compact_viewport {
            self.compact_viewport = vp;
            self.compact_room = 0.;
        }
        self.compact_room = self
            .compact_room
            .max(f32::from(self.scroll.bounds().size.height));
        // The run-out under the grid is content like the cards are, so the plan
        // is made from what is left after it rather than being corrected for it
        // a frame later.
        let room = (self.compact_room - bar_reserve - COMPACT_RUNOUT).max(0.);
        // The plan is made from a hand-kept model of what each card costs
        // (`COMPACT_SECTIONS`), and a model is never the page: a card a row
        // taller than its weight, a switch label that wraps, a subheading — any
        // of them puts the bottom of the tallest column under the floating bar,
        // which is the one thing the plan is there to prevent. Reserving the
        // bar's room is not enough on its own for that reason, so the page
        // calibrates the model against what it actually drew: a grid that came
        // out scrollable needed `room + max_offset` where it was given `room`,
        // so the model is short by that ratio.
        //
        // A **ratio**, not the overflow in pixels: how far the model is out is
        // a property of the cards (a wrapped label, a row taller than its
        // weight), so it carries across widths, where a pixel count belongs to
        // the one window it was measured in — it went stale the moment the
        // window was widened, and resetting it per width put the wrong layout
        // on screen once per frame of a drag. The scale only ever rises and is
        // never reset, so each correction costs one frame and there are only
        // ever a few; it is capped, since past `COMPACT_SCALE_MAX` the model is
        // wrong rather than imprecise and the answer is to fix the weights.
        // Dividing the room by it is the same plan as multiplying every card by
        // it, and keeps the scale out of `compact_grid` itself.
        //
        // The measurement is only read when this frame plans from the same
        // width and room as the frame it came from (`compact_plan`): mid-drag
        // the two differ, and an overflow measured at one width says nothing
        // about the plan at another — reading it there would ratchet the scale
        // up on a window merely being made shorter, whose grid overflows
        // because it is a smaller window and not because the model is wrong.
        let plan = (body, room);
        let settled = plan == self.compact_plan;
        self.compact_plan = plan;
        if self.compact && measured > 0. && settled {
            let over = f32::from(self.scroll.max_offset().height);
            let raised = if over > 1. && room > 0. {
                (self.compact_scale * (room + over) / room).min(COMPACT_SCALE_MAX)
            } else {
                self.compact_scale
            };
            if raised > self.compact_scale {
                self.compact_scale = raised;
                // This frame already plans at the raised scale, but nothing has
                // yet seen that plan fit, and an unverified plan is laid out
                // rather than painted. A measurement dirties nothing, so the
                // frame that confirms it has to be asked for.
                self.compact_checked = false;
                window.request_animation_frame();
            } else {
                // Either it fits, or the scale is capped and the answer is to
                // fix the weights rather than to keep hiding the page: a grid
                // that overflows is still better seen than not.
                self.compact_checked = true;
            }
        }
        let grid = compact_grid(&weights, body, room / self.compact_scale);
        let compact = !grid.is_empty();
        self.compact = compact;
        // An unverified grid is laid out and not painted, so the frame that
        // verifies it is the one that puts the page on screen — nothing else
        // would ask for it.
        if compact && !self.compact_checked {
            window.request_animation_frame();
        }
        self.compact_widths = vec![0.; present];
        for column in &grid {
            for &section in &column.sections {
                self.compact_widths[section] = column.width;
            }
        }

        // Every card below is laid out like Connections: a feature's controls
        // in one boxed list, name on the left and control on the right, the
        // longer captions under the list, and a divider before the next
        // group. Each caption is a const so the compact grid, which hides the
        // captions, can move the same text behind its heading's info icon.

        let signed_in = account.is_some();
        let layout_key = (
            self.card_width.map(f32::to_bits),
            f32::from(window.rem_size()).to_bits(),
            signed_in,
        );
        if compact || self.heights_layout_key != Some(layout_key) {
            self.invalidate_heights();
            self.heights_layout_key = Some(layout_key);
        }
        if !compact && !self.heights_dirty && self.heights_pending_capture {
            let viewport_top = f32::from(self.scroll.bounds().top());
            let rects: Vec<(f32, f32)> = (0..present)
                .map_while(|i| {
                    self.scroll
                        .bounds_for_item(i)
                        .map(|b| (f32::from(b.top()) - viewport_top, f32::from(b.size.height)))
                })
                .collect();
            if rects.len() == present && rects.iter().all(|(_, h)| *h > 0.) {
                self.cached_section_rects = rects;
                self.heights_pending_capture = false;
            }
        }
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let can_virtualize = !compact
            && !self.heights_dirty
            && !self.heights_pending_capture
            && self.cached_section_rects.len() == present
            && self.section_starts.len() == present
            && viewport_h > 0.;
        self.virtualizing = can_virtualize;
        let visible_window =
            can_virtualize.then(|| (-f32::from(self.scroll.offset().y), viewport_h));
        let vi_section = self.vi_cursor.and_then(|cur| {
            self.section_starts
                .iter()
                .rposition(|(first, _)| *first <= cur)
        });
        if !can_virtualize {
            self.vi_actions.clear();
            self.section_starts.clear();
        }
        self.maybe_check_forwarding(cx);

        // Window
        let window_section = self.build_section_card(
            0,
            "Window",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const MINIMAL_TITLEBAR_NOTE: &str = "Minimal drops the app name and the separator \
             and paints the bar in the window background, leaving only the window controls.";
                const NAV_BUTTONS_NOTE: &str = "Hiding the back / forward buttons keeps history \
             navigation on the mouse's side buttons and the keyboard ([ / ] normally, h / l \
             in vi mode).";
                let window_section = this.section_with_notes(
                    "Window",
                    &[MINIMAL_TITLEBAR_NOTE, NAV_BUTTONS_NOTE],
                    cx,
                );
                let window_rows = [
                    this.switch_row(
                        SettingsSwitch::ClientTitlebar,
                        "client-titlebar",
                        client_titlebar,
                        false,
                        "Use in-app title bar",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::MinimalTitlebar,
                        "minimal-titlebar",
                        minimal_titlebar,
                        !client_titlebar,
                        "Minimal title bar",
                        Some("Only the window controls"),
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::ShowNavButtons,
                        "show-nav-buttons",
                        show_nav_buttons,
                        false,
                        "Back / forward buttons",
                        None,
                        cx,
                    ),
                ];
                window_section
                    .child(setting_list(window_rows, cx))
                    .child(this.note_if(client_titlebar, MINIMAL_TITLEBAR_NOTE, cx))
                    .child(this.note(NAV_BUTTONS_NOTE, cx))
                    .into_any_element()
            },
        );

        // Appearance
        let appearance_section = self.build_section_card(
            1,
            "Appearance",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const SCALE_NOTE: &str = "Font size sets the interface's text; UI scale sets the \
             space around it: gutters, card padding, row and bar heights. They are separate \
             knobs, so text can grow without the layout loosening and the layout can loosen \
             without the text growing.";
                const GLOW_NOTE: &str =
                    "Off is just a primary border; on adds a filled background and glow.";
                let font_menu_view = cx.entity();
                let scale_menu_view = cx.entity();
                let appearance_section = this.section_with_notes("Appearance", &[SCALE_NOTE], cx);
                let theme_row = this.choice_row(
                    "Theme",
                    None,
                    vec![
                        choice(
                            SettingsButton::Theme(ThemePref::System),
                            "System",
                            theme == ThemePref::System,
                        ),
                        choice(
                            SettingsButton::Theme(ThemePref::Light),
                            "Light",
                            theme == ThemePref::Light,
                        ),
                        choice(
                            SettingsButton::Theme(ThemePref::Dark),
                            "Dark",
                            theme == ThemePref::Dark,
                        ),
                        choice(
                            SettingsButton::Theme(ThemePref::Adaptive),
                            "Adaptive (from cover)",
                            theme == ThemePref::Adaptive,
                        ),
                        choice(
                            SettingsButton::Theme(ThemePref::Custom),
                            "Custom (theme.json)",
                            theme == ThemePref::Custom,
                        ),
                    ],
                    cx,
                );
                let font_size_control = this.vi_control(
                    SettingsAction::FontSize,
                    Button::new("font-size")
                        .label(format!("{} px", font_size.value()))
                        .dropdown_caret(true)
                        .outline()
                        .small()
                        .w(px(112.))
                        .dropdown_menu(move |menu, _window, _cx| {
                            font_size_options().into_iter().fold(
                                menu.max_h(px(FONT_SIZE_MENU_MAX_H)).scrollable(true),
                                |menu, value| {
                                    let view = font_menu_view.clone();
                                    let selected = value == font_size.value();
                                    menu.item(
                                        PopupMenuItem::new(format!("{value} px"))
                                            .checked(selected)
                                            .on_click(move |_, _, cx: &mut gpui::App| {
                                                view.update(cx, |settings, cx| {
                                                    settings
                                                        .set_font_size(UiFontSize::new(value), cx);
                                                });
                                            }),
                                    )
                                },
                            )
                        }),
                    cx,
                );
                let ui_scale_control = this.vi_control(
                    SettingsAction::UiScale,
                    Button::new("ui-scale")
                        .label(ui_scale.label())
                        .dropdown_caret(true)
                        .outline()
                        .small()
                        .w(px(112.))
                        .dropdown_menu(move |menu, _window, _cx| {
                            UiScale::ALL.into_iter().fold(menu, |menu, scale| {
                                let view = scale_menu_view.clone();
                                menu.item(
                                    PopupMenuItem::new(scale.label())
                                        .checked(scale == ui_scale)
                                        .on_click(move |_, _, cx: &mut gpui::App| {
                                            view.update(cx, |settings, cx| {
                                                settings.set_ui_scale(scale, cx);
                                            });
                                        }),
                                )
                            })
                        }),
                    cx,
                );
                let appearance_rows = [
                    theme_row,
                    Some(setting_row("Font size", None, font_size_control, cx)),
                    Some(setting_row("UI scale", None, ui_scale_control, cx)),
                    this.switch_row(
                        SettingsSwitch::ReducedMotion,
                        "reduced-motion",
                        reduced_motion,
                        false,
                        "Reduce motion",
                        None,
                        cx,
                    ),
                ];
                let appearance_section = appearance_section
                    .child(setting_list(appearance_rows, cx))
                    .child(this.note(SCALE_NOTE, cx))
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Selection", &[GLOW_NOTE], cx));
                let selection_rows = [
                    this.switch_row(
                        SettingsSwitch::SelectionGlowVi,
                        "selection-glow-vi",
                        selection_glow_vi,
                        false,
                        "Glow the vi cursor's card",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::SelectionGlowHover,
                        "selection-glow-hover",
                        selection_glow_hover,
                        false,
                        "Glow the hovered card",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::SelectionGlowAlbumColor,
                        "selection-glow-album-color",
                        selection_glow_album_color,
                        !(selection_glow_vi || selection_glow_hover),
                        "Colour the glow from the album's cover",
                        None,
                        cx,
                    ),
                ];
                appearance_section
                    .child(setting_list(selection_rows, cx))
                    .child(this.note(GLOW_NOTE, cx))
                    .into_any_element()
            },
        );

        // Album pages: the layout of the page itself and what it draws on it,
        // then — under the Adaptive theme only — where its colour comes from.
        let album_pages_section = self.build_section_card(
            2,
            "Album pages",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const LAYOUT_NOTE: &str = "Stacked puts the cover and details above the track \
             list. Side panel moves them into a tall panel on the right, with a much bigger \
             cover, on any landscape window wide enough for it. Anything narrower or squarer \
             stays stacked.";
                const DATES_NOTE: &str = "Detailed dates spell the dates out: the time of day \
             beside the Added date, and the full release date where the server publishes the \
             month and day instead of the year alone.";
                const PAGE_TINT_NOTE: &str = "An album page takes its colour from the album you're \
             looking at. The sidebar, player and fullscreen keep the playing track's.";
                let album_pages_section =
                    this.section_with_notes("Album pages", &[LAYOUT_NOTE, DATES_NOTE], cx);
                let album_layout_row = this.choice_row(
                    "Layout",
                    None,
                    vec![
                        (
                            SettingsButton::AlbumLayout(AlbumPageLayout::Stacked),
                            "Stacked".into(),
                            AlbumPageLayout::Stacked.label().into(),
                            album_layout == AlbumPageLayout::Stacked,
                        ),
                        (
                            SettingsButton::AlbumLayout(AlbumPageLayout::SidePanel),
                            "Side panel".into(),
                            AlbumPageLayout::SidePanel.label().into(),
                            album_layout == AlbumPageLayout::SidePanel,
                        ),
                    ],
                    cx,
                );
                let album_rows = [
                    album_layout_row,
                    this.switch_row(
                        SettingsSwitch::AlbumPanelRight,
                        "album-panel-right",
                        album_panel_right,
                        !album_layout.wants_side_panel(),
                        "Cover panel on the right",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::HideAlbumStars,
                        "hide-album-stars",
                        hide_album_stars,
                        false,
                        "Hide star buttons",
                        Some("Title, track rows and the rating; the context menu still stars"),
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::DetailedAlbumDates,
                        "detailed-album-dates",
                        detailed_album_dates,
                        false,
                        "Detailed dates",
                        Some("Time of day and full release dates"),
                        cx,
                    ),
                ];
                let mut album_pages_section = album_pages_section
                    .child(setting_list(album_rows, cx))
                    .child(this.note(LAYOUT_NOTE, cx))
                    .child(this.note(DATES_NOTE, cx));
                if theme == ThemePref::Adaptive {
                    album_pages_section = album_pages_section
                        .child(crate::ui::divider())
                        .child(this.subheading_with_notes("Colour", &[PAGE_TINT_NOTE], cx));
                    let tint_rows = [
                        this.switch_row(
                            SettingsSwitch::AdaptiveFromPage,
                            "adaptive-from-page",
                            adaptive_from_page,
                            false,
                            "Tint from the album's own cover",
                            None,
                            cx,
                        ),
                        this.switch_row(
                            SettingsSwitch::AdaptivePageGradient,
                            "adaptive-page-gradient",
                            adaptive_page_gradient,
                            !adaptive_from_page,
                            "Wash the album header in that colour",
                            None,
                            cx,
                        ),
                    ];
                    album_pages_section = album_pages_section
                        .child(setting_list(tint_rows, cx))
                        .child(this.note(PAGE_TINT_NOTE, cx));
                }
                album_pages_section.into_any_element()
            },
        );

        // Fullscreen: the now-playing overlay.
        let fullscreen_section = self.build_section_card(
            3,
            "Fullscreen",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const COVER_GROWTH_NOTE: &str = "Cover size is how far the cover grows on a big \
             window. Fixed keeps it at the size a small window draws; the controls beside it \
             keep their room whichever you pick.";
                let fullscreen_section =
                    this.section_with_notes("Fullscreen", &[COVER_GROWTH_NOTE], cx);
                let fullscreen_rows = [
                    this.choice_row(
                        "Background",
                        None,
                        vec![
                            choice(
                                SettingsButton::FullscreenBg(FullscreenBackground::Gradient),
                                "Gradient",
                                fullscreen_bg == FullscreenBackground::Gradient,
                            ),
                            choice(
                                SettingsButton::FullscreenBg(FullscreenBackground::Vibrant),
                                "Vibrant",
                                fullscreen_bg == FullscreenBackground::Vibrant,
                            ),
                            choice(
                                SettingsButton::FullscreenBg(FullscreenBackground::BlurredArt),
                                "Blurred art",
                                fullscreen_bg == FullscreenBackground::BlurredArt,
                            ),
                            choice(
                                SettingsButton::FullscreenBg(FullscreenBackground::Animated),
                                "Animated",
                                fullscreen_bg == FullscreenBackground::Animated,
                            ),
                            choice(
                                SettingsButton::FullscreenBg(FullscreenBackground::Solid),
                                "Solid",
                                fullscreen_bg == FullscreenBackground::Solid,
                            ),
                        ],
                        cx,
                    ),
                    this.choice_row(
                        "Cover size",
                        None,
                        [
                            FullscreenCoverSize::Fixed,
                            FullscreenCoverSize::Medium,
                            FullscreenCoverSize::Large,
                            FullscreenCoverSize::Huge,
                        ]
                        .into_iter()
                        .map(|size| {
                            (
                                SettingsButton::FullscreenCover(size),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "fullscreen-cover-{}",
                                    size.label()
                                ))),
                                size.label().into(),
                                fullscreen_cover == size,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::FullscreenVolume,
                        "fullscreen-volume",
                        fullscreen_volume,
                        false,
                        "Volume slider",
                        None,
                        cx,
                    ),
                ];
                fullscreen_section
                    .child(setting_list(fullscreen_rows, cx))
                    .child(this.note(COVER_GROWTH_NOTE, cx))
                    .into_any_element()
            },
        );

        // Player bar: how the bar looks, then what it carries. The two
        // switches that only apply to one style follow the style itself, so
        // one appearing turns up right under the buttons that brought it.
        let player_bar_section = self.build_section_card(
            4,
            "Player bar",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const FLOATING_NOTE: &str = "Floating draws the player bar as a rounded card \
             hovering over the content instead of a docked strip, matching the fullscreen \
             overlay's panels.";
                const TRANSLUCENT_NOTE: &str = "See-through lets the page show through the floating \
             card. Off is the solid card, which stays readable over cover art.";
                const TINT_NOTE: &str = "The Adaptive theme washes the player bar with the playing \
             track's colour. Turn the tint off for the plain panel background; the accent \
             stays on the buttons, sliders and seek bar.";
                const WAVEFORM_NOTE: &str = "The waveform seek bar reads each local track or \
             downloads each remote track a second time to decode it, so remote music uses \
             extra bandwidth.";
                let player_bar_section = this.section_with_notes(
                    "Player bar",
                    &[FLOATING_NOTE, TRANSLUCENT_NOTE, TINT_NOTE],
                    cx,
                );
                let style_rows = [
                    this.choice_row(
                        "Style",
                        None,
                        vec![
                            (
                                SettingsButton::PlayerBarStyle(PlayerBarStyle::Docked),
                                "Docked".into(),
                                PlayerBarStyle::Docked.label().into(),
                                player_bar_style == PlayerBarStyle::Docked,
                            ),
                            (
                                SettingsButton::PlayerBarStyle(PlayerBarStyle::Floating),
                                "Floating".into(),
                                PlayerBarStyle::Floating.label().into(),
                                player_bar_style == PlayerBarStyle::Floating,
                            ),
                        ],
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::PlayerBarTranslucent,
                        "player-bar-translucent",
                        player_bar_translucent,
                        translucent_disabled,
                        "See-through",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::PlayerBarTint,
                        "player-bar-tint",
                        player_bar_tint,
                        tint_disabled,
                        "Cover tint",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::HideIdlePlayerBar,
                        "hide-idle-player-bar",
                        hide_idle_player_bar,
                        false,
                        "Hide when idle",
                        Some("Nothing playing and the queue empty"),
                        cx,
                    ),
                ];
                let player_bar_section = player_bar_section
                    .child(setting_list(style_rows, cx))
                    .child(this.note(FLOATING_NOTE, cx))
                    .child(this.note_if(!translucent_disabled, TRANSLUCENT_NOTE, cx))
                    .child(this.note_if(!tint_disabled, TINT_NOTE, cx))
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Contents", &[WAVEFORM_NOTE], cx));
                let contents_rows = [
                    this.switch_row(
                        SettingsSwitch::WaveformSeekbar,
                        "waveform-seekbar",
                        waveform,
                        false,
                        "Waveform progress bar",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::WaveformDrag,
                        "waveform-drag",
                        waveform_drag,
                        waveform_drag_disabled,
                        "Drag the waveform",
                        Some("Seeks on release"),
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::StreamInfoBar,
                        "stream-info-bar",
                        stream_info,
                        false,
                        "Stream info",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::DetailedVolume,
                        "detailed-volume",
                        detailed_volume,
                        false,
                        "Detailed volume control",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::ShowQueueButton,
                        "show-queue-button",
                        show_queue_button,
                        false,
                        "Queue button",
                        None,
                        cx,
                    ),
                ];
                player_bar_section
                    .child(setting_list(contents_rows, cx))
                    .child(this.note(WAVEFORM_NOTE, cx))
                    .into_any_element()
            },
        );

        // Audio: where the sound goes and how loud it is.
        let audio_section = self.build_section_card(
            5,
            "Audio",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const SYSTEM_DEFAULT_NOTE: &str = "System default follows the desktop's choice. A \
             chosen device that disconnects pauses playback until it comes back.";
                const REPLAYGAIN_NOTE: &str = "ReplayGain evens out perceived volume using each \
             file's tags. Track normalizes every song; Album keeps an album's relative \
             loudness; Auto uses album gain when playing a whole album and track gain \
             otherwise. The player bar shows the applied gain (and the auto-chosen mode).";
                const PREAMP_NOTE: &str = "The pre-amp is added to every ReplayGain adjustment. \
             Tags aim for a fairly quiet reference level; a few dB brings normalised tracks \
             closer to everything else. Untagged tracks are left alone.";
                const CLIP_GUARD_NOTE: &str = "Prevent clipping holds each boost under the track's \
             peak so it never distorts. Off lets quiet tracks with loud peaks reach the full \
             target.";
                let chosen = this.output_choice(cx);
                let direct_chosen = matches!(chosen, OutputChoice::Direct(_));
                let (preamp, clip_guard) = {
                    let s = &this.session.read(cx).settings;
                    (s.replay_gain_preamp, s.replay_gain_prevent_clipping)
                };
                let clip_guard_disabled =
                    this.switch_disabled(SettingsSwitch::ReplayGainClipGuard, cx);
                let options = this.output_options(cx);
                let trigger_label = options
                    .iter()
                    .find(|o| o.choice == chosen)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| "System default".to_string());
                // Opened before its controls: `section` records where its first vi
                // control lands.
                let audio_section = this.section("Audio", cx).child(this.subheading_with_notes(
                    "Output device",
                    &[SYSTEM_DEFAULT_NOTE, DIRECT_OUTPUT_NOTE],
                    cx,
                ));
                let output_menu_view = cx.entity();
                let menu_options = options.clone();
                let listing = this.devices.is_none();
                let output_dropdown = this.vi_control(
                    SettingsAction::OutputDevice,
                    Button::new("output-device")
                        // A child rather than `.label`: the label is `flex_none`, so
                        // a long sink name ran past the card instead of ellipsizing.
                        .child(div().min_w_0().truncate().child(trigger_label))
                        .flex_shrink()
                        .min_w_0()
                        .max_w_full()
                        .dropdown_caret(true)
                        .outline()
                        .small()
                        .dropdown_menu(move |menu, _window, _cx| {
                            let mut menu = menu.max_h(px(FONT_SIZE_MENU_MAX_H)).scrollable(true);
                            let mut group = None;
                            for option in &menu_options {
                                if group != Some(option.group) {
                                    if group.is_some() {
                                        menu = menu.separator();
                                    }
                                    group = Some(option.group);
                                    menu = menu.label(option.group.title());
                                }
                                let view = output_menu_view.clone();
                                let choice = option.choice.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(option.label.clone())
                                        .checked(option.choice == chosen)
                                        .on_click(move |_, _, cx: &mut gpui::App| {
                                            view.update(cx, |settings, cx| {
                                                settings.set_output(choice.clone(), cx);
                                            });
                                        }),
                                );
                            }
                            if listing {
                                menu = menu.label("Looking for devices…");
                            }
                            menu
                        }),
                    cx,
                );
                let refresh = this
                    .label_btn(
                        SettingsButton::RefreshDevices,
                        "refresh-devices",
                        "Refresh",
                        false,
                        cx,
                    )
                    .into_any_element();
                // A dot and a short label say at a glance whether the card is really
                // open directly; the muted detail carries the format or the reason.
                let (dot, label, detail) = {
                    let p = this.player.read(cx);
                    let theme = cx.theme();
                    match (&p.output_direct, &p.direct_error, &p.output_device) {
                        (Some(format), _, _) if format.contains("resampled") => {
                            (theme.warning, "Direct, resampled", format.clone())
                        }
                        (Some(format), _, _) => (theme.success, "Bit-perfect", format.clone()),
                        (None, Some(err), Some(d)) if direct_chosen => (
                            theme.danger,
                            "Direct unavailable",
                            format!("{err}. Playing through {d}"),
                        ),
                        (_, _, Some(d)) => (theme.info, "System output", d.clone()),
                        _ if direct_chosen => (
                            theme.muted_foreground.opacity(0.5),
                            "Direct",
                            "The card opens with the next track".to_string(),
                        ),
                        _ => (
                            theme.muted_foreground.opacity(0.5),
                            "No output",
                            "Opens with the next track".to_string(),
                        ),
                    }
                };
                let status = h_flex()
                    .id("output-status")
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .items_center()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .border_1()
                            .border_color(dot.opacity(0.5))
                            .bg(dot.opacity(0.12))
                            .child(div().size(px(7.)).rounded_full().bg(dot))
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(cx.theme().foreground)
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(detail.clone()),
                    )
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx));
                let rg_on = replay_gain != ReplayGainMode::Off && !direct_chosen;
                let output_rows = [
                    Some(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().min_w_0().child(output_dropdown))
                            .child(refresh)
                            .into_any_element(),
                    ),
                    Some(status.into_any_element()),
                ];
                let mut audio_section = audio_section
                    .child(setting_list(output_rows, cx))
                    .child(this.note(SYSTEM_DEFAULT_NOTE, cx))
                    .child(this.note(DIRECT_OUTPUT_NOTE, cx));
                // ReplayGain is a volume change, and a card opened directly takes the
                // samples untouched — the whole group stands down until it is left.
                // The pre-amp and the clip guard only matter while something is being
                // normalised — hidden rather than greyed out, like a dependent switch.
                if !direct_chosen {
                    audio_section = audio_section.child(crate::ui::divider()).child(
                        this.subheading_with_notes(
                            "ReplayGain",
                            &[REPLAYGAIN_NOTE, PREAMP_NOTE, CLIP_GUARD_NOTE],
                            cx,
                        ),
                    );
                    let mode_row = this.choice_row(
                        "Mode",
                        None,
                        [
                            (ReplayGainMode::Off, "Off"),
                            (ReplayGainMode::Track, "Track"),
                            (ReplayGainMode::Album, "Album"),
                            (ReplayGainMode::Auto, "Auto"),
                        ]
                        .into_iter()
                        .map(|(mode, label)| {
                            (
                                SettingsButton::ReplayGain(mode),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "rg-{label}"
                                ))),
                                label.into(),
                                replay_gain == mode,
                            )
                        })
                        .collect(),
                        cx,
                    );
                    let preamp_row = rg_on
                        .then(|| {
                            let choices = [-6i8, -3, 0, 3, 6]
                                .into_iter()
                                .map(|db| {
                                    let label = if db > 0 {
                                        format!("+{db} dB")
                                    } else {
                                        format!("{db} dB")
                                    };
                                    (
                                        SettingsButton::Preamp(db),
                                        gpui::ElementId::from(("rg-preamp", (db + 6) as usize)),
                                        label.into(),
                                        (preamp - f32::from(db)).abs() < 0.05,
                                    )
                                })
                                .collect();
                            this.choice_row("Pre-amp", None, choices, cx)
                        })
                        .flatten();
                    let clip_row = this.switch_row(
                        SettingsSwitch::ReplayGainClipGuard,
                        "rg-clip-guard",
                        clip_guard,
                        clip_guard_disabled,
                        "Prevent clipping",
                        None,
                        cx,
                    );
                    audio_section = audio_section
                        .child(setting_list([mode_row, preamp_row, clip_row], cx))
                        .child(this.note(REPLAYGAIN_NOTE, cx))
                        .child(this.note_if(rg_on, PREAMP_NOTE, cx))
                        .child(this.note_if(!clip_guard_disabled, CLIP_GUARD_NOTE, cx));
                }
                audio_section.into_any_element()
            },
        );

        // Playback: what happens to the queue.
        let playback_section = self.build_section_card(
            6,
            "Playback",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const SCROBBLE_TO_SERVER_NOTE: &str = "Server tracks are scrobbled to Navidrome, \
             which forwards them to Last.fm or ListenBrainz if it is set up to. Local plays \
             are under Connections.";
                const QUEUE_END_NOTE: &str =
                    "When the queue ends, Keep leaves the finished queue and \
             last track in the player bar; Clear empties the queue and resets the player bar.";
                let playback_section = this.section_with_notes(
                    "Playback",
                    &[SCROBBLE_TO_SERVER_NOTE, QUEUE_END_NOTE],
                    cx,
                );
                let playback_rows = [
                    this.switch_row(
                        SettingsSwitch::ResumePlayback,
                        "resume-playback",
                        resume_playback,
                        false,
                        "Resume where you left off",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::DefaultShuffle,
                        "default-shuffle",
                        default_shuffle,
                        false,
                        "Shuffle on by default",
                        None,
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::Scrobble,
                        "scrobble",
                        scrobble_enabled,
                        false,
                        "Scrobble plays to server",
                        None,
                        cx,
                    ),
                    this.choice_row(
                        "When the queue ends",
                        None,
                        vec![
                            choice(
                                SettingsButton::QueueEnd(QueueEndBehavior::Keep),
                                "Keep queue",
                                queue_end == QueueEndBehavior::Keep,
                            ),
                            choice(
                                SettingsButton::QueueEnd(QueueEndBehavior::Clear),
                                "Clear queue",
                                queue_end == QueueEndBehavior::Clear,
                            ),
                        ],
                        cx,
                    ),
                    this.choice_row(
                        "Default repeat",
                        None,
                        [
                            (RepeatMode::Off, "Off"),
                            (RepeatMode::All, "All"),
                            (RepeatMode::One, "One"),
                        ]
                        .into_iter()
                        .map(|(mode, label)| {
                            (
                                SettingsButton::Repeat(mode),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "repeat-{label}"
                                ))),
                                label.into(),
                                default_repeat == mode,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                ];
                playback_section
                    .child(setting_list(playback_rows, cx))
                    .child(this.note(SCROBBLE_TO_SERVER_NOTE, cx))
                    .child(this.note(QUEUE_END_NOTE, cx))
                    .into_any_element()
            },
        );

        // Browsing
        let browsing_section = self.build_section_card(
            7,
            "Browsing",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const COVER_SIZE_NOTE: &str = "Cover size is roughly how big album covers are. The \
             exact size and the number per row adapt to the window so the grid fills its \
             width.";
                const CLASSIC_CARDS_NOTE: &str =
                    "Classic album cards put the padding back around the \
             cover and round all four of its corners. By default the cover fills the card \
             instead, edge to edge inside the border, and runs flat into the title below. The \
             cards keep the width they had either way, so the grid's columns do not move.";
                const CARD_STYLE_NOTE: &str = "Album cards draw every album grid as cards with the \
             title underneath, or as a gallery: the covers alone, packed tight, with title \
             and artist shown on hover. The Timeline tab follows it too.";
                const TIMELINE_NOTE: &str = "Timeline groups sets how finely the Albums page's \
             Timeline tab heads its albums by the date they were added.";
                const ARTIST_COVERS_NOTE: &str = "Artist page covers size the album cards on an \
             artist's page. Match follows the cover size above; the rest size that page on \
             its own.";
                const VI_NOTE: &str = "j/k sidebar+grid, h/l history, : commands, / search, ? help";
                let browsing_section = this.section_with_notes(
                    "Browsing",
                    &[
                        COVER_SIZE_NOTE,
                        CARD_STYLE_NOTE,
                        CLASSIC_CARDS_NOTE,
                        TIMELINE_NOTE,
                        ARTIST_COVERS_NOTE,
                    ],
                    cx,
                );
                let browsing_rows = [
                    this.choice_row(
                        "Open at startup",
                        None,
                        [
                            (DefaultPage::Albums, "Albums"),
                            (DefaultPage::Artists, "Artists"),
                            (DefaultPage::Favorites, "Favorites"),
                            (DefaultPage::Recent, "Recent"),
                            (DefaultPage::Radio, "Radio"),
                        ]
                        .into_iter()
                        .map(|(page, label)| {
                            (
                                SettingsButton::DefaultPage(page),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "default-page-{label}"
                                ))),
                                label.into(),
                                default_page == page,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    this.choice_row(
                        "Cover size",
                        None,
                        [
                            (CoverSize::Small, "Small"),
                            (CoverSize::Medium, "Medium"),
                            (CoverSize::Large, "Large"),
                            (CoverSize::ExtraLarge, "Extra large"),
                        ]
                        .into_iter()
                        .map(|(size, label)| {
                            (
                                SettingsButton::CoverSize(size),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "cover-size-{label}"
                                ))),
                                label.into(),
                                cover_size == size,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    this.choice_row(
                        "Album cards",
                        None,
                        [
                            (AlbumCardStyle::Cards, "Cards"),
                            (AlbumCardStyle::Gallery, "Gallery"),
                        ]
                        .into_iter()
                        .map(|(style, label)| {
                            (
                                SettingsButton::AlbumCardStyle(style),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "album-card-style-{label}"
                                ))),
                                label.into(),
                                album_card_style == style,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    // Gallery tiles have no card chrome to put back.
                    this.switch_row(
                        SettingsSwitch::ClassicAlbumCards,
                        "classic-album-cards",
                        classic_album_cards,
                        album_card_style == AlbumCardStyle::Gallery,
                        "Classic album cards",
                        None,
                        cx,
                    ),
                    this.choice_row(
                        "Timeline groups",
                        None,
                        [
                            (TimelineGrouping::Day, "Day"),
                            (TimelineGrouping::Week, "Week"),
                            (TimelineGrouping::Month, "Month"),
                            (TimelineGrouping::Year, "Year"),
                        ]
                        .into_iter()
                        .map(|(grouping, label)| {
                            (
                                SettingsButton::TimelineGrouping(grouping),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "timeline-grouping-{label}"
                                ))),
                                label.into(),
                                timeline_grouping == grouping,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    this.choice_row(
                        "Artist page covers",
                        None,
                        [
                            ArtistAlbumSize::Match,
                            ArtistAlbumSize::Small,
                            ArtistAlbumSize::Medium,
                            ArtistAlbumSize::Large,
                            ArtistAlbumSize::ExtraLarge,
                        ]
                        .into_iter()
                        .map(|size| {
                            // Prefixed: the cover sizes above carry the same labels,
                            // and an element id is page-wide.
                            (
                                SettingsButton::ArtistAlbumSize(size),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "artist-album-size-{}",
                                    size.label()
                                ))),
                                size.label().into(),
                                artist_album_size == size,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                    this.choice_row(
                        "Track info",
                        Some("Shown next to song titles in album and playlist views"),
                        [
                            (TrackInfoField::Artist, "Artist", track_info.artist),
                            (TrackInfoField::Album, "Album", track_info.album),
                            (TrackInfoField::Year, "Year", track_info.year),
                            (TrackInfoField::Genre, "Genre", track_info.genre),
                            (TrackInfoField::Bitrate, "Bitrate", track_info.bitrate),
                            (TrackInfoField::Plays, "Play count", track_info.plays),
                        ]
                        .into_iter()
                        .map(|(field, label, on)| {
                            (
                                SettingsButton::TrackInfo(field),
                                gpui::ElementId::from(gpui::SharedString::from(format!(
                                    "track-info-{label}"
                                ))),
                                label.into(),
                                on,
                            )
                        })
                        .collect(),
                        cx,
                    ),
                ];
                let browsing_section = browsing_section
                    .child(setting_list(browsing_rows, cx))
                    .child(this.note(COVER_SIZE_NOTE, cx))
                    .child(this.note(CARD_STYLE_NOTE, cx))
                    .child(this.note_if(
                        album_card_style == AlbumCardStyle::Cards,
                        CLASSIC_CARDS_NOTE,
                        cx,
                    ))
                    .child(this.note(TIMELINE_NOTE, cx))
                    .child(this.note(ARTIST_COVERS_NOTE, cx))
                    .child(crate::ui::divider())
                    .child(this.subheading("Keyboard", cx));
                let keyboard_rows = [this.switch_row(
                    SettingsSwitch::ViMode,
                    "vi-mode",
                    vi_mode,
                    false,
                    "Vi-style keyboard navigation",
                    Some(VI_NOTE),
                    cx,
                )];
                browsing_section
                    .child(setting_list(keyboard_rows, cx))
                    .into_any_element()
            },
        );

        // Streaming
        let streaming_section = self.build_section_card(
            8,
            "Streaming",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const TRANSCODE_NOTE: &str = "Transcoding helps low-bandwidth connections but \
             disables accurate seeking. Original streams the source file.";
                let streaming_section = this.section_with_notes("Streaming", &[TRANSCODE_NOTE], cx);
                let streaming_rows = [
                    this.choice_row(
                        "Format",
                        None,
                        vec![
                            choice(SettingsButton::Format(None), "Original", format.is_none()),
                            choice(
                                SettingsButton::Format(Some("mp3")),
                                "MP3",
                                format.as_deref() == Some("mp3"),
                            ),
                            choice(
                                SettingsButton::Format(Some("opus")),
                                "Opus",
                                format.as_deref() == Some("opus"),
                            ),
                        ],
                        cx,
                    ),
                    this.choice_row(
                        "Max bitrate",
                        None,
                        [None, Some(128), Some(192), Some(320)]
                            .into_iter()
                            .map(|rate: Option<u32>| {
                                let label = rate
                                    .map_or_else(|| "No limit".to_string(), |r| format!("{r}k"));
                                (
                                    SettingsButton::Bitrate(rate),
                                    gpui::ElementId::from(gpui::SharedString::from(format!(
                                        "bitrate-{label}"
                                    ))),
                                    label.into(),
                                    bitrate == rate,
                                )
                            })
                            .collect(),
                        cx,
                    ),
                ];
                streaming_section
                    .child(setting_list(streaming_rows, cx))
                    .child(this.note(TRANSCODE_NOTE, cx))
                    .into_any_element()
            },
        );

        // Library: the two maintenance jobs, the local music folders, and the
        // artwork cache.
        let library_section = self.build_section_card(
            9,
            "Library",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const MAINTENANCE_NOTE: &str = "Refresh in the sidebar picks up albums the server \
             already knows about. These maintenance jobs are slower and rarely needed.";
                const PRECACHE_NOTE: &str = "Preloading downloads every album and artist cover in \
             the background, so the grids draw from disk instead of fetching as you scroll. \
             Runs after each library sync and only fetches what is missing. Large libraries \
             will fill the cache above, so raise it if covers start reappearing.";
                let library_section = this
                    .section("Library", cx)
                    .child(this.subheading_with_notes("Maintenance", &[MAINTENANCE_NOTE], cx));
                let maintenance_rows = [
                    this.vi_library_task(
                        SettingsButton::ScanServer,
                        "scan-server",
                        "Scan server library",
                        "Scan",
                        "Have the server re-read its music folders. Needed after adding \
                 files to the server itself. Requires an admin account.",
                        &server_scan_state,
                        cx,
                    ),
                    this.vi_library_task(
                        SettingsButton::RebuildCache,
                        "rebuild-cache",
                        "Rebuild local cache",
                        "Rebuild",
                        "Re-read local metadata and covers, then re-import every album \
                 from the server when connected. Never changes music files.",
                        &rebuild_state,
                        cx,
                    ),
                ];
                let library_section = library_section
                    .child(setting_list(maintenance_rows, cx))
                    .child(this.note(MAINTENANCE_NOTE, cx))
                    .child(crate::ui::divider())
                    .child(this.subheading("Local music", cx));

                // Built after the maintenance rows, so the remove buttons come in
                // document order for j/k navigation.
                let mut local_rows: Vec<Option<gpui::AnyElement>> = Vec::new();
                for (i, p) in local_music_dirs.iter().enumerate() {
                    let p_str = p.to_string_lossy().to_string();
                    local_rows.push(Some(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().min_w_0().text_sm().truncate().child(p_str))
                            .child(
                                this.vi_control(
                                    SettingsAction::Button(SettingsButton::RemoveLocalDir(i)),
                                    Button::new(("rm-local-dir", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(gpui_component::Icon::new(
                                            gpui_component::IconName::Close,
                                        ))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_local_dir(i, cx);
                                        })),
                                    cx,
                                ),
                            )
                            .into_any_element(),
                    ));
                }
                let dir_input = this.vi_control(
                    SettingsAction::DirInput,
                    div().w_full().child(Input::new(&this.dir_input).small()),
                    cx,
                );
                let add_dir = this.vi_control(
                    SettingsAction::Button(SettingsButton::AddLocalDir),
                    Button::new("add-local-dir")
                        .small()
                        .label("Add")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_local_dir(window, cx);
                        })),
                    cx,
                );
                local_rows.push(Some(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w_0().child(dir_input))
                        .child(add_dir)
                        .into_any_element(),
                ));
                let library_section = library_section
                    .child(setting_list(local_rows, cx))
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Artwork cache", &[PRECACHE_NOTE], cx));
                let precache_message = precache_state.message().map(|msg| {
                    div()
                        .text_xs()
                        .text_color(if matches!(precache_state, TaskState::Failed(_)) {
                            cx.theme().danger
                        } else {
                            cx.theme().muted_foreground
                        })
                        .child(msg.to_string())
                        .into_any_element()
                });
                // One list: preloading fills the cache sized right above it.
                let artwork_rows = [
                    this.choice_row(
                        "Cache size",
                        None,
                        [64_u32, 128, 256, 512, 1024]
                            .into_iter()
                            .map(|mb| {
                                (
                                    SettingsButton::Cache(mb),
                                    gpui::ElementId::from(("cache-mb", mb as usize)),
                                    format!("{mb} MB").into(),
                                    artwork_cache_mb == mb,
                                )
                            })
                            .collect(),
                        cx,
                    ),
                    this.switch_row(
                        SettingsSwitch::PrecacheArt,
                        "precache-art",
                        precache_art,
                        false,
                        "Preload all cover art",
                        None,
                        cx,
                    ),
                    precache_message,
                ];
                library_section
                    .child(setting_list(artwork_rows, cx))
                    .child(this.note(PRECACHE_NOTE, cx))
                    .into_any_element()
            },
        );

        // Connections: every outside service the app's features rely on,
        // grouped by the feature — what a service is *for* is the question a
        // user arrives with, and one service can serve several (Last.fm is
        // descriptions, bios and scrobbles). Inside each feature the list says
        // how each is reached and whether it is in use, so "what does this app
        // send where" still has one answer.
        let connections_section = self.build_section_card(
            10,
            "Connections",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                let lb_token = this.lb_input.read(cx).value().to_string();
                let offline = {
                    let session = this.session.read(cx);
                    server_offline(&session.status, session.settings.server.is_some())
                };
                let connected = offline.is_none();
                let lb_server = server_scrobble_status(
                    &this.forwarding,
                    |f| f.listenbrainz,
                    offline,
                    scrobble_enabled,
                );
                let lastfm_server = server_scrobble_status(
                    &this.forwarding,
                    |f| f.lastfm,
                    offline,
                    scrobble_enabled,
                );
                let lb_local = ConnectionState::listenbrainz(listenbrainz_enabled, &lb_token);
                let album_info_cached = this.album_info_cached;
                let artist_info_cached = this.artist_info_cached;
                let lyrics_cached = this.lyrics_cached;
                let live = |on: bool| {
                    if on {
                        cx.theme().success
                    } else {
                        cx.theme().muted_foreground.opacity(0.5)
                    }
                };
                // A row the server answers for says so only while it cannot: its
                // switch covers the rest.
                let server_note = offline.map(|why| (why, live(false)));
                let library_on = lyrics_provider.uses_library();
                let lrclib_on = lyrics_provider.uses_online();

                let album_services = vec![
                    Service {
                        mark: app_icon(icons::BRAND_LASTFM),
                        name: "Last.fm",
                        route: Route::Server,
                        detail: "album notes",
                        status: server_note,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::ServerAlbumNotes,
                            "server-album-notes",
                            album_notes,
                            false,
                            cx,
                        )),
                        lit: album_notes && connected,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::BRAND_WIKIPEDIA),
                        name: "Wikipedia",
                        route: Route::Direct,
                        detail: "wikipedia.org · wikidata.org",
                        status: None,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::AlbumInfoWikipedia,
                            "album-info-wikipedia",
                            album_wikipedia,
                            false,
                            cx,
                        )),
                        lit: album_wikipedia,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::BRAND_MUSICBRAINZ),
                        name: "MusicBrainz",
                        route: Route::Direct,
                        detail: "musicbrainz.org · links to Discogs, AllMusic, Bandcamp",
                        status: None,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::AlbumInfoMusicBrainz,
                            "album-info-musicbrainz",
                            album_musicbrainz,
                            false,
                            cx,
                        )),
                        lit: album_musicbrainz,
                        extra: None,
                    },
                ];
                let album_list = this.service_list(album_services, cx);
                let album_cache = this.cache_row(OnlineCache::AlbumInfo, album_info_cached, cx);

                let lyrics_services = vec![
                    Service {
                        mark: app_icon(icons::LIBRARY),
                        name: "Library",
                        route: Route::Server,
                        detail: "tags and .lrc files · local files read off disk",
                        status: None,
                        // The last source on cannot go off: the panel has no "no
                        // lyrics" setting to fall into.
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::LyricsLibrary,
                            "lyrics-library",
                            library_on,
                            library_on && !lrclib_on,
                            cx,
                        )),
                        lit: library_on,
                        extra: None,
                    },
                    Service {
                        mark: gpui_component::Icon::new(gpui_component::IconName::BookOpen),
                        name: "LRCLIB",
                        route: Route::Direct,
                        detail: "lrclib.net",
                        status: None,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::LyricsOnline,
                            "lyrics-online",
                            lrclib_on,
                            lrclib_on && !library_on,
                            cx,
                        )),
                        lit: lrclib_on,
                        extra: None,
                    },
                ];
                let lyrics_list = this.service_list(lyrics_services, cx);
                let lyrics_first = this.switch_row(
                    SettingsSwitch::LyricsOnlineFirst,
                    "lyrics-online-first",
                    lyrics_provider == LyricsProvider::OnlineFirst,
                    !lyrics_provider.has_fallback(),
                    "Ask LRCLIB first",
                    None,
                    cx,
                );
                let prefer_synced = this.switch_row(
                    SettingsSwitch::PreferSyncedLyrics,
                    "prefer-synced-lyrics",
                    prefer_synced_lyrics,
                    !lyrics_provider.has_fallback(),
                    "Prefer synced lyrics",
                    None,
                    cx,
                );
                let lyrics_order = setting_list([lyrics_first, prefer_synced], cx);
                let lyrics_cache = this.cache_row(OnlineCache::Lyrics, lyrics_cached, cx);

                let lb_switch = this.vi_toggle(
                    SettingsSwitch::ListenBrainz,
                    "listenbrainz",
                    listenbrainz_enabled,
                    false,
                    cx,
                );
                // After the switch, so the vi cursor reaches the token right under
                // the switch that brought it.
                let lb_input = listenbrainz_enabled.then(|| {
                    this.vi_control(
                        SettingsAction::LbInput,
                        div().w_full().child(Input::new(&this.lb_input)),
                        cx,
                    )
                });
                let scrobble_services = vec![
                    Service {
                        mark: app_icon(icons::BRAND_LASTFM),
                        name: "Last.fm",
                        route: Route::Server,
                        detail: "server tracks",
                        status: Some((lastfm_server.0, live(lastfm_server.1))),
                        switch: None,
                        lit: lastfm_server.1,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::HEADPHONES),
                        name: "ListenBrainz",
                        route: Route::Server,
                        detail: "server tracks",
                        status: Some((lb_server.0, live(lb_server.1))),
                        switch: None,
                        lit: lb_server.1,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::HEADPHONES),
                        name: "ListenBrainz",
                        route: Route::Direct,
                        detail: "local files · api.listenbrainz.org",
                        status: (lb_local == ConnectionState::NeedsToken)
                            .then(|| (lb_local.label(), lb_local.dot(cx))),
                        switch: Some(lb_switch),
                        lit: lb_local == ConnectionState::On,
                        extra: lb_input,
                    },
                ];
                let scrobble_list = this.service_list(scrobble_services, cx);

                let bio_services = vec![
                    Service {
                        mark: app_icon(icons::BRAND_LASTFM),
                        name: "Last.fm",
                        route: Route::Server,
                        detail: "artist bios",
                        status: server_note,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::ServerArtistBios,
                            "server-artist-bios",
                            artist_bios,
                            false,
                            cx,
                        )),
                        lit: artist_bios && connected,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::BRAND_WIKIPEDIA),
                        name: "Wikipedia",
                        route: Route::Direct,
                        detail: "wikipedia.org · wikidata.org",
                        status: None,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::ArtistInfoWikipedia,
                            "artist-info-wikipedia",
                            artist_wikipedia,
                            false,
                            cx,
                        )),
                        lit: artist_wikipedia,
                        extra: None,
                    },
                    Service {
                        mark: app_icon(icons::BRAND_MUSICBRAINZ),
                        name: "MusicBrainz",
                        route: Route::Direct,
                        detail: "musicbrainz.org · links to the official site, Discogs, AllMusic, Bandcamp",
                        status: None,
                        switch: Some(this.vi_toggle(
                            SettingsSwitch::ArtistInfoMusicBrainz,
                            "artist-info-musicbrainz",
                            artist_musicbrainz,
                            false,
                            cx,
                        )),
                        lit: artist_musicbrainz,
                        extra: None,
                    },
                ];
                let bio_list = this.service_list(bio_services, cx);
                let artist_cache = this.cache_row(OnlineCache::ArtistInfo, artist_info_cached, cx);

                // Each caption is drawn in place by the scrolling column and moved
                // behind its heading's info icon by the compact grid, so both read
                // the same text.
                const INTRO: &[&str] = &[
                    "What each feature asks outside your library. Services marked \
             with a server are reached by Navidrome; the rest are contacted by \
             Scirè itself, and sent only what their feature says.",
                ];
                const ALBUM_NOTES: &[&str] = &[
                    "Wikipedia and MusicBrainz are sent the album and artist name. \
             Wikipedia is also sent the genre the search page is filtered by.",
                ];
                const ARTIST_NOTES: &[&str] = &[
                    "Wikipedia and MusicBrainz are sent the artist's name, and to tell \
             artists of one name apart, the titles of up to two of their albums.",
                ];
                const LYRICS_NOTES: &[&str] = &[
                    "LRCLIB is sent the track's artist, title, album and length, \
             only while the lyrics panel is open. Prefer synced lyrics lets the \
             second source win when the first has only untimed words.",
                ];
                const CREDITS_NOTES: &[&str] = &[
                    "Genius is sent the track's title and artist when its details open, \
             for producers, writers, engineers, samples and the song's \
             description. Needs a free client access token from \
             genius.com/api-clients; without one nothing is sent.",
                ];
                const SCROBBLE_NOTES: &[&str] = &[
                    "Server tracks are scrobbled to Navidrome, which forwards them to the \
             accounts linked under Personal in its own interface.",
                    "Local files never reach the server, so Scirè sends their plays \
             itself: artist, title, album and length. Needs a free API token \
             from your ListenBrainz profile.",
                ];
                // Song credits, kept to two rows: the token field carries the cache
                // button rather than a cache row of its own — Connections is the
                // tallest card, and one more row loses the grid on a maximized 1440p
                // window.
                let genius_on = this.session.read(cx).settings.genius_credits;
                let genius_has_token = !this.genius_input.read(cx).value().trim().is_empty();
                let genius_switch = this.vi_toggle(
                    SettingsSwitch::GeniusCredits,
                    "genius-credits",
                    genius_on,
                    false,
                    cx,
                );
                let genius_cached = this.genius_cached;
                let genius_field = genius_on.then(|| {
                    // The flex sizing goes outside `vi_control`: its frame is a plain
                    // div, and a field inside it shrinks to nothing.
                    let input = div().flex_1().min_w_0().child(this.vi_control(
                        SettingsAction::GeniusToken,
                        div().w_full().child(Input::new(&this.genius_input).small()),
                        cx,
                    ));
                    let clear = this.vi_control(
                        SettingsAction::Button(SettingsButton::ClearCache(OnlineCache::Genius)),
                        Button::new("clear-genius-cache")
                            .outline()
                            .small()
                            .label("Clear cache")
                            .tooltip(
                                genius_cached
                                    .map_or_else(|| "Counting…".to_string(), cache_entries_label),
                            )
                            .disabled(genius_cached == Some(0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_online_cache(OnlineCache::Genius, cx);
                            })),
                        cx,
                    );
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(input)
                        .child(clear)
                        .into_any_element()
                });
                let genius_list = this.service_list(
                    vec![Service {
                        mark: app_icon(icons::BRAND_GENIUS),
                        name: "Genius",
                        route: Route::Direct,
                        detail: if genius_has_token {
                            "api.genius.com · with your token"
                        } else {
                            "api.genius.com · paste a token below"
                        },
                        status: (genius_on && !genius_has_token)
                            .then(|| ("No token", cx.theme().warning)),
                        switch: Some(genius_switch),
                        lit: genius_on,
                        extra: genius_field,
                    }],
                    cx,
                );

                this.section_with_notes("Connections", INTRO, cx)
                    .child(this.note(INTRO[0], cx))
                    .child(this.subheading_with_notes("Album descriptions", ALBUM_NOTES, cx))
                    .child(album_list)
                    .child(this.note(ALBUM_NOTES[0], cx))
                    .child(album_cache)
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Lyrics", LYRICS_NOTES, cx))
                    .child(lyrics_list)
                    .child(lyrics_order)
                    .child(this.note(LYRICS_NOTES[0], cx))
                    .child(lyrics_cache)
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Scrobbling", SCROBBLE_NOTES, cx))
                    .child(scrobble_list)
                    .child(this.note(SCROBBLE_NOTES[0], cx))
                    .child(this.note(SCROBBLE_NOTES[1], cx))
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Artist bios", ARTIST_NOTES, cx))
                    .child(bio_list)
                    .child(this.note(ARTIST_NOTES[0], cx))
                    .child(artist_cache)
                    .child(crate::ui::divider())
                    .child(this.subheading_with_notes("Song credits", CREDITS_NOTES, cx))
                    .child(genius_list)
                    .child(this.note(CREDITS_NOTES[0], cx))
                    .into_any_element()
            },
        );

        // Lidarr: its own card rather than a fifth group under Connections. It
        // is a server of yours with its own address and key, not a feature's
        // lookup — and in the grid a Connections card that tall was a column
        // on its own the height of the window, which pushed 1440p windows onto
        // the scrolling page.
        let downloads_section = self.build_section_card(
            11,
            "Downloads",
            visible_window,
            vi_section,
            window,
            cx,
            |this, cx| {
                const LIDARR_NOTES: &[&str] = &[
                    "Shows the releases an artist page is missing, searches for them \
             automatically or interactively, and adds a Lidarr page to the \
             sidebar with the download queue. Scirè talks to Lidarr itself; \
             the API key is under Settings → General in Lidarr's interface.",
                ];
                let lidarr_enabled = this.session.read(cx).settings.lidarr_enabled;
                let lidarr_connection =
                    crate::state::lidarr::lidarr(cx).read(cx).connection.clone();
                let lidarr_switch =
                    this.vi_toggle(SettingsSwitch::Lidarr, "lidarr", lidarr_enabled, false, cx);
                let lidarr_fields =
                    lidarr_enabled.then(|| {
                        let failed = match &lidarr_connection {
                            crate::state::lidarr::Connection::Failed(why) => Some(why.clone()),
                            _ => None,
                        };
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(this.vi_control(
                                SettingsAction::LidarrUrl,
                                div().w_full().child(Input::new(&this.lidarr_url_input)),
                                cx,
                            ))
                            .child(this.vi_control(
                                SettingsAction::LidarrKey,
                                div().w_full().child(Input::new(&this.lidarr_key_input)),
                                cx,
                            ))
                            .children(failed.map(|why| {
                                div().text_xs().text_color(cx.theme().danger).child(why)
                            }))
                            .into_any_element()
                    });
                let lidarr_status = {
                    use crate::state::lidarr::Connection;
                    match &lidarr_connection {
                        _ if !lidarr_enabled => None,
                        Connection::Off => Some(("Needs URL and key", cx.theme().warning)),
                        Connection::Checking => Some(("Connecting…", cx.theme().warning)),
                        Connection::Online { .. } => Some(("Connected", cx.theme().success)),
                        Connection::Failed(_) => Some(("Unreachable", cx.theme().danger)),
                    }
                };
                let lidarr_list = this.service_list(
                    vec![Service {
                        mark: app_icon(icons::DOWNLOAD),
                        name: "Lidarr",
                        route: Route::Direct,
                        detail: "your Lidarr server · missing releases, searches, downloads",
                        status: lidarr_status,
                        switch: Some(lidarr_switch),
                        lit: matches!(
                            lidarr_connection,
                            crate::state::lidarr::Connection::Online { .. }
                        ),
                        extra: lidarr_fields,
                    }],
                    cx,
                );
                this.section_with_notes("Downloads", LIDARR_NOTES, cx)
                    .child(lidarr_list)
                    .child(this.note(LIDARR_NOTES[0], cx))
                    .into_any_element()
            },
        );

        // Account (only when connected).
        let account_section = account.map(|(url, user)| {
            self.build_section_card(
                12,
                "Account",
                visible_window,
                vi_section,
                window,
                cx,
                |this, cx| {
                    let sign_out = this.vi_control(
                        SettingsAction::Button(SettingsButton::SignOut),
                        Button::new("sign-out")
                            .outline()
                            .small()
                            .danger()
                            .label("Sign out")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sign_out(cx);
                            })),
                        cx,
                    );
                    let row = h_flex()
                        .w_full()
                        .gap_3()
                        .justify_between()
                        .items_center()
                        .child(
                            v_flex()
                                .gap_1()
                                .min_w_0()
                                .child(div().text_sm().child(user))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .truncate()
                                        .child(url),
                                ),
                        )
                        .child(sign_out)
                        .into_any_element();
                    this.section("Account", cx)
                        .child(setting_list([Some(row)], cx))
                        .into_any_element()
                },
            )
        });

        // About: which build this is. Last, under Account.
        let copied = self.version_copied;
        let about_index = if signed_in { 13 } else { 12 };
        let about_section =
            self.build_section_card(
                about_index,
                "About",
                visible_window,
                vi_section,
                window,
                cx,
                |this, cx| {
                    this.section("About", cx)
                        .child(setting_list(
                            [Some(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .min_w_0()
                                            .child(div().text_sm().child(format!(
                                                "Scirè {}",
                                                env!("CARGO_PKG_VERSION")
                                            )))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .truncate()
                                                    .child(format!(
                                                        "{} · {} · {} License",
                                                        std::env::consts::OS,
                                                        std::env::consts::ARCH,
                                                        env!("CARGO_PKG_LICENSE"),
                                                    )),
                                            ),
                                    )
                                    .child(
                                        this.vi_control(
                                            SettingsAction::Button(SettingsButton::CopyVersion),
                                            Button::new("copy-version")
                                                .outline()
                                                .small()
                                                .label(if copied { "Copied" } else { "Copy" })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.copy_version(cx);
                                                })),
                                            cx,
                                        ),
                                    )
                                    .into_any_element(),
                            )],
                            cx,
                        ))
                        .child(this.note(
                            "A desktop music client for Navidrome and the music on \
                         your disk. Built with GPUI and gpui-component.",
                            cx,
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .children(AboutLink::ALL.map(|link| {
                                    this.vi_control(
                                        SettingsAction::Button(SettingsButton::OpenLink(link)),
                                        Button::new(link.id())
                                            .outline()
                                            .small()
                                            .icon(link.icon())
                                            .label(link.label())
                                            .tooltip(link.url())
                                            .on_click(move |_, _, cx| cx.open_url(&link.url())),
                                        cx,
                                    )
                                })),
                        )
                        .into_any_element()
                },
            );

        // The sections in document order, which is what both layouts and the
        // compact plan index by. `Option` so a column can take its own out
        // without cloning an element.
        let mut cards: Vec<Option<gpui::AnyElement>> = vec![
            Some(window_section),
            Some(appearance_section),
            Some(album_pages_section),
            Some(fullscreen_section),
            Some(player_bar_section),
            Some(audio_section),
            Some(playback_section),
            Some(browsing_section),
            Some(streaming_section),
            Some(library_section),
            Some(connections_section),
            Some(downloads_section),
        ];
        cards.extend(account_section.map(Some));
        cards.push(Some(about_section));

        // Quick-nav pills, built from the sections that were actually
        // registered above — the filled one is whatever the page is scrolled
        // to, or a jump's destination while one is running. The grid has
        // everything on screen at once, so there is nowhere to jump.
        let current_section = self.current_section();
        let mut pills = h_flex().gap_1().flex_wrap();
        if !compact {
            for (i, (_, title)) in self.section_starts.iter().enumerate() {
                pills = pills.child(
                    Button::new(("settings-pill", i))
                        .ghost()
                        .xsmall()
                        .label(*title)
                        .when(i == current_section, |b| b.primary())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.scroll_to_section(i, window, cx);
                        })),
                );
            }
        }

        // Same header shape as the catalog pages: the page name and its nav
        // strip on one row, inset from the window edge, with the scrolling
        // content under it.
        let result = v_flex()
            .id("settings-scroll")
            .size_full()
            .pt_4()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_4()
                    .px_4()
                    .flex_wrap()
                    .child(div().text_lg().child("Settings"))
                    .child(pills),
            )
            .child(
                v_flex()
                    .id("settings-scroll-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    // Nothing is measured on the first frame, so which layout
                    // the window wants is not known yet either — it is laid out
                    // (that is what produces the measurement) and not painted,
                    // rather than showing a column that the next frame may
                    // replace with a grid. Opacity, not `hidden()`: the latter
                    // is `display: none`, which skips the layout this frame
                    // exists for.
                    //
                    // The same goes for a grid whose scale has not been
                    // confirmed to fit: that is precisely the frame that draws
                    // the tallest column's last card under the floating player
                    // bar, and the correction lands a frame later. Laying it
                    // out unseen is what produces the `max_offset` the
                    // calibration above reads, so the wrong layout is never on
                    // screen at all. Only the *grid* waits — the scrolling
                    // column scrolls and cannot be wrong.
                    .when(
                        measured <= 0. || (compact && !self.compact_checked),
                        |body| body.opacity(0.),
                    )
                    // The wheel is the user overruling a jump in flight, and
                    // the highlight has to follow the new position rather than
                    // the target that was abandoned. Notifying here is also
                    // what recomputes it: gpui scrolls the element without
                    // re-rendering the view.
                    .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                        if this.scroll_anim.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .px_4()
                    .gap_4()
                    // The grid is meant to end well short of the bottom, so it
                    // does not need the scrolling column's run-out — only
                    // whatever the floating card is standing on. The column's
                    // own run-out already clears the docked bar, and the
                    // floating card is shorter than it.
                    .pb(px(if compact {
                        COMPACT_RUNOUT + bar_reserve
                    } else {
                        148_f32.max(bar_reserve + 24.)
                    }))
                    .map(|scroll_body| match compact {
                        // Columns are top-aligned rather than stretched: a
                        // short column ending level with a tall one would draw
                        // a card taller than its own contents.
                        //
                        // The scroll stays on the body as a last resort. A
                        // window too short for the grid is still a window the
                        // page has to be usable in, and clipping the bottom
                        // card is worse than the setting not quite keeping its
                        // promise there.
                        true => {
                            scroll_body.child(
                                h_flex()
                                    .items_start()
                                    // The grid is laid out at the width it wants
                                    // rather than the window's, so a wide window
                                    // leaves it centred instead of stretching
                                    // the cards across the whole page.
                                    .justify_center()
                                    .gap(px(COMPACT_GAP))
                                    .children(grid.iter().map(|column| {
                                        v_flex()
                                            .flex_none()
                                            .w(px(column.width))
                                            .gap(px(COMPACT_GAP))
                                            .children(
                                                column
                                                    .sections
                                                    .iter()
                                                    .filter_map(|&i| cards[i].take()),
                                            )
                                    })),
                            )
                        }
                        // The sections have to stay *direct* children here:
                        // `bounds_for_item` is what tells the pills where each
                        // one sits.
                        false => scroll_body.children(cards.iter_mut().filter_map(Option::take)),
                    }),
            );

        if !can_virtualize {
            self.vi_count = self.vi_actions.len();
            if !compact && measured > 0. {
                self.heights_dirty = false;
                self.heights_pending_capture = true;
            }
        }
        self.virtualizing = false;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seven sections 300px apart in a viewport whose top edge is at 100.
    const VIEWPORT_TOP: f32 = 100.;
    fn tops() -> Vec<f32> {
        (0..7).map(|i| VIEWPORT_TOP + 300. * i as f32).collect()
    }

    #[test]
    fn font_menu_contains_every_supported_pixel_size() {
        let options = font_size_options();
        assert_eq!(options.len(), 24);
        assert_eq!(options.first(), Some(&9));
        assert_eq!(options.last(), Some(&32));
    }

    #[test]
    fn unscrolled_marks_the_first_section() {
        assert_eq!(section_for_scroll(&tops(), VIEWPORT_TOP, 0., 1800.), 0);
    }

    #[test]
    fn a_section_takes_over_once_it_passes_the_activation_line() {
        let tops = tops();
        // The second card's top is 300 below the viewport's: one pixel short of
        // the line it is still the first section's, one past it and it is not.
        let just_short = -(300. - SECTION_ACTIVE_LINE) + 1.;
        assert_eq!(
            section_for_scroll(&tops, VIEWPORT_TOP, just_short, 1800.),
            0
        );
        assert_eq!(
            section_for_scroll(&tops, VIEWPORT_TOP, just_short - 2., 1800.),
            1
        );
    }

    #[test]
    fn the_bottom_of_the_page_marks_the_last_section() {
        // A final section too short to ever reach the activation line: without
        // the bottom rule its pill could not be reached by scrolling at all.
        let tops = tops();
        assert_eq!(section_for_scroll(&tops, VIEWPORT_TOP, -1800., 1800.), 6);
        assert_eq!(section_for_scroll(&tops, VIEWPORT_TOP, -1797., 1800.), 6);
    }

    #[test]
    fn a_card_fits_inside_the_scroll_body_at_every_width() {
        // Overrunning it is the failure the definite width exists to avoid, so
        // the arithmetic gets checked rather than trusted.
        for body in [300., 480., 672., 700., 1200., 3000.] {
            let w = section_width(body).expect("a measured body resolves a width");
            assert!(
                w <= body - 2. * SECTION_BODY_PAD || w == SECTION_MIN_W,
                "{body}px body produced a {w}px card"
            );
            assert!(w <= SECTION_MAX_W, "{body}px body produced a {w}px card");
        }
    }

    #[test]
    fn the_about_card_names_this_build() {
        let line = super::version_line();
        // The card draws the version and the platform separately and the
        // button copies this; all three have to say the same thing.
        assert!(line.contains(env!("CARGO_PKG_VERSION")), "{line}");
        assert!(line.contains(std::env::consts::OS), "{line}");
        assert!(line.contains(std::env::consts::ARCH), "{line}");
    }

    #[test]
    fn the_about_links_all_point_into_the_repository() {
        let repo = env!("CARGO_PKG_REPOSITORY");
        assert!(repo.starts_with("https://github.com/"), "{repo}");
        for link in super::AboutLink::ALL {
            assert!(link.url().starts_with(repo), "{link:?}: {}", link.url());
        }
    }

    #[test]
    fn a_roomy_page_caps_the_card_and_a_tight_one_shrinks_it() {
        assert_eq!(section_width(3000.), Some(SECTION_MAX_W));
        // 672 = the cap plus the body's padding: the first width that fills it.
        assert_eq!(section_width(672.), Some(SECTION_MAX_W));
        assert_eq!(section_width(500.), Some(468.));
    }

    #[test]
    fn a_card_never_shrinks_below_the_floor() {
        // Past this the card is allowed to overrun instead: a 40px-wide card
        // would be unreadable, and the window is unusable at that size anyway.
        assert_eq!(section_width(80.), Some(SECTION_MIN_W));
    }

    #[test]
    fn nothing_measured_yet_resolves_no_width() {
        // The first frame has no measurement, and falls back to `w_full`.
        assert_eq!(section_width(0.), None);
        assert_eq!(section_width(-1.), None);
    }

    #[test]
    fn a_page_that_does_not_scroll_marks_the_first_section() {
        // max_offset 0 must not read as "already at the bottom".
        assert_eq!(section_for_scroll(&tops(), VIEWPORT_TOP, 0., 0.), 0);
    }

    #[test]
    fn nothing_measured_yet_marks_the_first_section() {
        assert_eq!(section_for_scroll(&[], VIEWPORT_TOP, 0., 0.), 0);
    }

    #[test]
    fn listenbrainz_without_a_token_is_not_on() {
        use ConnectionState::*;
        assert_eq!(ConnectionState::listenbrainz(false, "abc"), Off);
        assert_eq!(ConnectionState::listenbrainz(true, "  "), NeedsToken);
        assert_eq!(ConnectionState::listenbrainz(true, "abc"), On);
    }

    #[test]
    fn server_scrobbling_needs_the_link_and_the_apps_own_switch() {
        use subsonic::{ScrobbleForwarding, ScrobbleLink};
        let known = |lb| {
            Forwarding::Known(ScrobbleForwarding {
                lastfm: ScrobbleLink::Disabled,
                listenbrainz: lb,
            })
        };
        let lb = |f: &ScrobbleForwarding| f.listenbrainz;
        let live = |fwd, connected: bool, on| {
            server_scrobble_status(&fwd, lb, (!connected).then_some("No server"), on).1
        };
        assert!(live(known(ScrobbleLink::Linked), true, true));
        // Linked on the server, but the app never tells the server a play.
        assert!(!live(known(ScrobbleLink::Linked), true, false));
        assert!(!live(known(ScrobbleLink::NotLinked), true, true));
        assert!(!live(known(ScrobbleLink::Disabled), true, true));
        // Nothing learned from a server that is not there any more.
        assert!(!live(known(ScrobbleLink::Linked), false, true));
        for unknown in [
            Forwarding::Checking,
            Forwarding::Unsupported,
            Forwarding::Insecure,
            Forwarding::Failed,
        ] {
            assert!(!live(unknown, true, true));
        }
    }

    #[test]
    fn a_server_not_answering_yet_is_not_no_server() {
        assert_eq!(server_offline(&ConnectionStatus::Connected, true), None);
        assert_eq!(
            server_offline(&ConnectionStatus::Connecting, true),
            Some("Connecting…")
        );
        let failed = ConnectionStatus::Failed("timed out".into());
        assert_eq!(server_offline(&failed, true), Some("Unreachable"));
        assert_eq!(server_offline(&failed, false), Some("No server"));
        assert_eq!(
            server_offline(&ConnectionStatus::Disconnected, false),
            Some("No server")
        );
    }

    #[test]
    fn cache_count_is_the_cached_answers_only() {
        let dir = std::env::temp_dir().join(format!("scire-conn-cache-{}", std::process::id()));
        // Never looked anything up: an empty cache, not an error.
        assert_eq!(count_cache_entries(&dir), 0);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), "{}").unwrap();
        std::fs::write(dir.join("b.json"), "{}").unwrap();
        // A write still in flight is not an answer.
        std::fs::write(dir.join("c.json.part"), "").unwrap();
        assert_eq!(count_cache_entries(&dir), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every section present, i.e. signed in.
    fn weights() -> Vec<u16> {
        COMPACT_SECTIONS.iter().map(|(_, w)| *w).collect()
    }

    fn placed(grid: &[GridColumn]) -> Vec<usize> {
        grid.iter()
            .flat_map(|c| c.sections.iter().copied())
            .collect()
    }

    fn column_heights(grid: &[GridColumn], weights: &[u16]) -> Vec<f32> {
        grid.iter()
            .map(|c| c.sections.iter().map(|&i| card_height(weights[i])).sum())
            .collect()
    }

    /// A content area tall enough for a roomy compact grid.
    const TALL: f32 = 1800.;
    /// Short, but tall enough for four columns — the tallest being
    /// Connections with Downloads, Account and About under it (~1525px since
    /// Connections gained Song credits).
    const SHORT: f32 = 1550.;

    #[test]
    fn the_grid_places_every_section_in_page_order() {
        for (body, height) in [(1200., TALL), (2600., TALL), (2600., SHORT)] {
            let grid = compact_grid(&weights(), body, height);
            assert!(!grid.is_empty(), "{body}x{height} planned no grid");
            // Flattened column by column, the grid *is* the page in order:
            // read down one column and on to the next and the sections come in
            // the order the scrolling page has them.
            assert_eq!(
                placed(&grid),
                (0..COMPACT_SECTIONS.len()).collect::<Vec<_>>(),
                "{body}x{height} reordered, dropped or duplicated a section"
            );
        }
        // Signed out, the Account card is absent and the rest still fit.
        let signed_out: Vec<u16> = present_sections(false).iter().map(|(_, w)| *w).collect();
        assert_eq!(signed_out.len(), COMPACT_SECTIONS.len() - 1);
        let grid = compact_grid(&signed_out, 1200., TALL);
        assert_eq!(placed(&grid), (0..signed_out.len()).collect::<Vec<_>>());
    }

    #[test]
    fn signing_out_drops_only_account() {
        let titles: Vec<&str> = present_sections(false).iter().map(|(t, _)| *t).collect();
        assert!(!titles.contains(&"Account"));
        assert_eq!(titles.last(), Some(&"About"));
    }

    #[test]
    fn the_slack_goes_to_the_shortest_column_not_the_last() {
        // Too short for four columns, so five: Connections stands alone and
        // the cards after it share the last column, rather than Downloads
        // filling Connections' column and leaving the rest on their own.
        let w = weights();
        let grid = compact_grid(&w, 2600., 1180.);
        assert_eq!(grid.len(), 5);
        let titles: Vec<&str> = grid[4]
            .sections
            .iter()
            .map(|&i| COMPACT_SECTIONS[i].0)
            .collect();
        assert_eq!(titles, ["Downloads", "Account", "About"]);
        assert_eq!(grid[3].sections.len(), 1);
    }

    #[test]
    fn a_maximized_1440p_window_is_a_grid() {
        // 2560x1440 maximized, sidebar folded, docked bar: about 2490px of
        // body and 1150px of room — less again once the calibration has
        // raised its scale a little. Five columns need Window through
        // Fullscreen in one (~1130px) and missed it; the sixth is what holds.
        let w = weights();
        for room in [1150., 1150. / 1.1] {
            let grid = compact_grid(&w, 2490., room);
            assert!(!grid.is_empty(), "2490x{room} fell back to the column");
            for h in column_heights(&grid, &w) {
                assert!(h <= room, "a column came out {h}px tall in {room}px");
            }
        }
    }

    #[test]
    fn split_runs_balances_under_the_cap() {
        // A greedy fill would cut [4, 1] + [1]; both keep the tallest at 5,
        // and [4] + [1, 1] leaves the short column less short.
        assert_eq!(
            split_runs(&[4., 1., 1.], 2, None),
            vec![vec![0], vec![1, 2]]
        );
        // Every run non-empty even where fewer would fit under the cap.
        assert_eq!(
            split_runs(&[1., 1., 1.], 3, None),
            vec![vec![0], vec![1], vec![2]]
        );
    }

    #[test]
    fn a_little_extra_height_buys_a_balanced_split() {
        // Held to the shortest cap (10), the 9 cannot share with the 1s after
        // it and joins the 2; with 3% slack it takes them and the columns even
        // out. Never past the room, though.
        let heights = [8., 2., 9., 0.6, 0.6];
        assert_eq!(
            split_runs(&heights, 3, None),
            vec![vec![0, 1], vec![2], vec![3, 4]]
        );
        assert_eq!(
            split_runs(&heights, 3, Some(100.)),
            vec![vec![0], vec![1], vec![2, 3, 4]]
        );
        assert_eq!(
            split_runs(&heights, 3, Some(10.)),
            vec![vec![0, 1], vec![2], vec![3, 4]]
        );
    }

    #[test]
    fn the_window_decides_the_layout_on_its_own() {
        let w = weights();
        // Room for the whole page at once: the grid.
        assert!(!compact_grid(&w, 1200., TALL).is_empty());
        // Too short for any column count to fit — the scrolling page, captions
        // and all, rather than a grid that has given up the one thing it is
        // for.
        assert!(compact_grid(&w, 2600., 520.).is_empty());
        // Too narrow for a second column. One column is not a grid: it is the
        // scrolling page with its captions taken away.
        assert!(compact_grid(&w, 700., 4000.).is_empty());
        // Nothing measured yet: neither answer is known.
        assert!(compact_grid(&w, 0., TALL).is_empty());
        assert!(compact_grid(&w, 1200., 0.).is_empty());
    }

    #[test]
    fn a_grid_is_never_a_single_column() {
        for body in [400., 700., 900., 1200., 2600.] {
            for height in [300., 700., TALL, 4000.] {
                let grid = compact_grid(&weights(), body, height);
                assert!(
                    grid.len() != 1,
                    "{body}x{height} produced a one-column grid"
                );
            }
        }
    }

    #[test]
    fn the_grid_comes_out_closest_to_square() {
        // The two failures the aspect rule sits between: the widest count the
        // window allows leaves every card in the top strip of a tall window,
        // and the fewest that fit leave one column down the middle of a wide
        // one. Neither end is picked here.
        let w = weights();
        let heights: Vec<f32> = w.iter().copied().map(card_height).collect();
        for (body, height) in [(1200., TALL), (2600., TALL), (1500., 2200.)] {
            let cols = compact_grid(&w, body, height).len();
            assert!(cols >= 2, "{body}x{height} planned no grid");
            let usable = body - 2. * SECTION_BODY_PAD;
            let aspect = |c: usize| {
                let wide = columns_width(c, usable) + COMPACT_GAP * (c - 1) as f32;
                (wide / tallest_run(&heights, c)).ln().abs()
            };
            // Only the counts the window's *width* also allows — a squarer
            // count whose columns would be narrower than `COMPACT_COL_MIN` is
            // not on offer, so picking against it is not a failure.
            let by_width = ((usable + COMPACT_GAP) / (COMPACT_COL_MIN + COMPACT_GAP)) as usize;
            for other in 2..=COMPACT_COL_MAX.min(by_width) {
                if other != cols && tallest_run(&heights, other) <= height {
                    assert!(
                        aspect(cols) <= aspect(other),
                        "{body}x{height} took {cols} columns over a squarer {other}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_taller_window_takes_fewer_columns() {
        let w = weights();
        let tall = compact_grid(&w, 2600., TALL);
        let short = compact_grid(&w, 2600., SHORT);
        assert!(
            tall.len() < short.len(),
            "{} columns in a tall window against {} in a shorter one",
            tall.len(),
            short.len()
        );
        // And every column of either is inside the height it was given —
        // fitting comes before the aspect.
        for (grid, height) in [(&tall, TALL), (&short, SHORT)] {
            for h in column_heights(grid, &w) {
                assert!(h <= height, "a column came out {h}px tall in {height}px");
            }
        }
    }

    #[test]
    fn the_columns_come_out_close_to_the_same_height() {
        // A contiguous split cannot balance as well as packing by size, but it
        // must not leave one column dramatically taller than its neighbour.
        // Playback's token field and Browsing's switches are two indivisible
        // cards larger than most, and they are adjacent in the page's order —
        // whichever column carries them is the tallest the split can produce,
        // which is what the tolerance is sized for.
        let w = weights();
        let heights = column_heights(&compact_grid(&w, 2600., SHORT), &w);
        let min = heights.iter().copied().fold(f32::MAX, f32::min);
        let max = heights.iter().copied().fold(0., f32::max);
        assert!(max <= 1.7 * min, "columns came out at {heights:?}");
    }

    #[test]
    fn the_grid_never_overruns_the_page_and_is_not_stretched_across_it() {
        for (body, height) in [
            (1000., 4000.),
            (1200., TALL),
            (1600., SHORT),
            (2600., SHORT),
        ] {
            let grid = compact_grid(&weights(), body, height);
            let cols = grid.len();
            assert!(cols >= 2, "{body}x{height} planned no grid");
            let spent: f32 = grid.iter().map(|c| c.width).sum::<f32>()
                + COMPACT_GAP * (cols - 1) as f32
                + 2. * SECTION_BODY_PAD;
            assert!(
                spent <= body + 0.5,
                "{cols} columns spent {spent} of a {body}px body"
            );
            for column in &grid {
                // Past the target the cards read as pages side by side; the
                // leftover width is left as margin and the grid is centred in
                // it instead. A single column may still run over it by the
                // asymmetry's share, which only moves width between columns.
                assert!(
                    column.width <= COMPACT_COL_TARGET * COMPACT_SHARE_MAX + 0.5,
                    "{body}x{height} produced a {}px column",
                    column.width
                );
            }
        }
        // A window wide enough to stretch into leaves the grid centred: it
        // spends the target and no more.
        let wide = compact_grid(&weights(), 2600., 900.);
        let spent: f32 = wide.iter().map(|c| c.width).sum();
        assert!(spent <= COMPACT_COL_TARGET * wide.len() as f32 + 0.5);
    }

    #[test]
    fn the_columns_are_asymmetric_but_not_lopsided() {
        // A tall window, where the two runs come out plainly uneven: the wider
        // column is the one carrying more. Where the split is already even the
        // nudge is either nothing or below the label floor, and the widths come
        // back even by design — that is `columns_never_go_under_the_label_floor`.
        //
        // A fixed table rather than `weights()`: whether the live one splits
        // evenly is an accident of what the page holds today, and this is
        // about what the nudge does to a split that is not even.
        let uneven = [4, 14, 9, 7, 11, 14, 16, 5, 16, 3, 3];
        let grid = compact_grid(&uneven, 1000., 4000.);
        let widths: Vec<f32> = grid.iter().map(|c| c.width).collect();
        let min = widths.iter().copied().fold(f32::MAX, f32::min);
        let max = widths.iter().copied().fold(0., f32::max);
        assert!(max > min, "the columns came out even: {widths:?}");
        assert!(
            max / min <= COMPACT_SHARE_MAX / COMPACT_SHARE_MIN,
            "{widths:?} is wider apart than the clamp allows"
        );
    }

    #[test]
    fn columns_never_go_under_the_label_floor() {
        // A column under `COMPACT_COL_MIN` pushes its switch labels out through
        // the card, so the asymmetry gives way to an even split rather than
        // taking one column below it.
        for (body, height) in [(1000., 4000.), (1200., TALL), (1600., 900.), (2600., 700.)] {
            for column in compact_grid(&weights(), body, height) {
                assert!(
                    column.width >= COMPACT_COL_MIN,
                    "{body}x{height} produced a {}px column",
                    column.width
                );
            }
        }
    }

    #[test]
    fn never_more_columns_than_sections() {
        // Two sections cannot fill four columns, and an empty column would be
        // a gap in the middle of the grid.
        let grid = compact_grid(&weights()[..2], 2600., 900.);
        assert_eq!(grid.len(), 2);
        assert!(grid.iter().all(|c| !c.sections.is_empty()));
    }

    #[test]
    fn a_split_keeps_its_runs_contiguous_and_full() {
        // `split_runs` is what the page order rests on: every run a block of
        // consecutive cards, no run empty, however the cap lands.
        let heights: Vec<f32> = weights().iter().copied().map(card_height).collect();
        for cols in 1..=heights.len() {
            let runs = split_runs(&heights, cols, None);
            assert_eq!(runs.len(), cols, "{cols} columns produced {}", runs.len());
            let mut next = 0;
            for run in &runs {
                assert!(!run.is_empty(), "empty run in {runs:?}");
                assert_eq!(run[0], next, "run does not continue the page: {runs:?}");
                assert!(run.windows(2).all(|w| w[1] == w[0] + 1));
                next = run.last().expect("a non-empty run") + 1;
            }
            assert_eq!(next, heights.len());
        }
    }

    #[test]
    fn a_jump_lands_inside_its_own_targets_band() {
        // A jump leaves its section's top `SECTION_SCROLL_LEAD` below the
        // viewport edge, which has to stay short of the activation line: with
        // the two constants the other way round the pill that was just clicked
        // is not the one that ends up filled.
        let tops = tops();
        let landed = -(300. - SECTION_SCROLL_LEAD);
        assert_eq!(section_for_scroll(&tops, VIEWPORT_TOP, landed, 1800.), 1);
    }

    #[test]
    fn section_in_viewport_respects_overdraw_margin() {
        // Viewport [500, 1100] with 240px overdraw => [260, 1340].
        assert!(section_in_viewport(600., 200., 500., 600.));
        // Just inside the top overdraw margin (bottom = 260).
        assert!(section_in_viewport(60., 200., 500., 600.));
        // Clearly above the top overdraw margin (bottom = 259).
        assert!(!section_in_viewport(59., 200., 500., 600.));
        // Just inside the bottom overdraw margin (top = 1340).
        assert!(section_in_viewport(1340., 200., 500., 600.));
        // Clearly below the bottom overdraw margin (top = 1341).
        assert!(!section_in_viewport(1341., 200., 500., 600.));
        // At scroll top 0, vis_top clamps at 0.
        assert!(section_in_viewport(0., 100., 0., 600.));
    }
}
