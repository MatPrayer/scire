//! Root view: main app layout
//! (sidebar | content | optional queue panel / player bar).

use gpui::{
    App, AsyncWindowContext, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent,
    MouseButton, NavigationDirection, Render, SharedString, WeakEntity, Window, div, prelude::*,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{IndentInline, Input, InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Root, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{DefaultPage, PlayerBarStyle, ThemePref};
use crate::services::{
    art_precache, artwork,
    library_db::{self, LibraryDb},
    local_library::LocalScanner,
    navidrome_sync, runtime,
};
use crate::state::lidarr::ImportedAlbum;
use crate::state::maintenance::MaintenanceJobs;
use crate::state::player::{PlayerNotice, PlayerState};
use crate::state::playlists::{PlaylistsEvent, PlaylistsState};
use crate::state::queue::RepeatMode;
use crate::state::radio::RadioState;
use crate::state::session::{ConnectionStatus, Session};
use crate::ui::advanced_search::{AdvancedSearchEvent, AdvancedSearchView};
use crate::ui::album_detail::{AlbumDetailEvent, AlbumDetailView};
use crate::ui::albums::{AlbumsEvent, AlbumsView};
use crate::ui::artists::{ArtistDetailEvent, ArtistDetailView, ArtistsEvent, ArtistsView};
use crate::ui::favorites::{FavoritesEvent, FavoritesView};
use crate::ui::fullscreen_player::{FullscreenEvent, FullscreenPlayer};
use crate::ui::lidarr::LidarrAlbumEvent;
use crate::ui::lidarr::{LidarrAlbumView, LidarrEvent, LidarrView};
use crate::ui::lidarr_add::{LidarrAddEvent, LidarrAddView, LidarrHit};
use crate::ui::lidarr_artist::{LidarrArtistEvent, LidarrArtistView};
use crate::ui::local_album_detail::LocalAlbumDetailView;
use crate::ui::local_artist_detail::{LocalArtistDetailView, LocalArtistEvent};
use crate::ui::local_music::{LocalMusicEvent, LocalMusicView};
use crate::ui::player_bar::{
    PlayerBar, PlayerBarEvent, bar_h, float_bottom, float_margin, float_max_w, float_panel_bottom,
};
use crate::ui::playlist_detail::{PlaylistDetailEvent, PlaylistDetailView};
use crate::ui::playlists::{PlaylistsView, PlaylistsViewEvent};
use crate::ui::queue_panel::{QueuePanel, QueuePanelEvent};
use crate::ui::radio::RadioView;
use crate::ui::recent::RecentView;
use crate::ui::search_bar::{SearchBar, SearchBarEvent};
use crate::ui::settings::SettingsView;
use crate::ui::sidebar::{
    NavSection, SidebarAction, SidebarFocus, SidebarModel, render_sidebar_slot, sidebar_targets,
};

/// How often a running refresh resamples its workers' progress counters.
const REFRESH_POLL: Duration = Duration::from_millis(400);
/// How long after Lidarr reports an import the library refresh waits: the rest
/// of a download is often still being imported, and a burst of imports should
/// share one refresh. Each new import restarts the wait.
const LIDARR_SETTLE: Duration = Duration::from_secs(8);
/// An imported album the library still doesn't list after a refresh (the
/// server's folder watcher hadn't got to it) is looked for again this often,
/// up to `ARRIVAL_RECHECKS` times.
const ARRIVAL_RECHECK: Duration = Duration::from_secs(60);
/// Longest a library refresh holds the album grid's rebuild for the Lidarr
/// covers of albums it brought in (`RootView::arrival_covers_missing`).
const ARRIVAL_COVER_WAIT: Duration = Duration::from_secs(5);
const ARRIVAL_RECHECKS: u32 = 5;

/// How long the window's position has to hold still before it is written to
/// disk. Long enough that a resize drag costs one write rather than one per
/// frame; short enough that a window moved and then quit is still remembered.
const GEOMETRY_FLUSH: Duration = Duration::from_millis(700);
/// How often the root view checks for cover art a sync replaced on disk.
const REPLACED_ART_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq)]
enum FocusRegion {
    Content,
    Sidebar,
    PlayerBar,
}

#[derive(Clone, Copy, PartialEq)]
enum KeyboardMode {
    Normal,
    Insert,
    Command,
}

const VI_COMMANDS: &[&str] = &[
    "albums",
    "artists",
    "favorites",
    "fs",
    "fullscreen",
    "goto",
    "help",
    "local",
    "newpl",
    "newplaylist",
    "next",
    "noshuffle",
    "pl",
    "playlist",
    "playpause",
    "prev",
    "previous",
    "q",
    "queue",
    "quit",
    "radio",
    "recent",
    "refresh",
    "repeat",
    "settings",
    "shuffle",
    "stop",
    "toggle",
    "vol",
    "volume",
];

#[derive(Clone)]
struct CommandCompletion {
    matches: Vec<&'static str>,
    index: usize,
}

/// Complete one command name. Arguments stay untouched: their valid values
/// depend on live app state, while this list is fixed and deterministic.
fn command_completion(input: &str, cycle: &mut Option<CommandCompletion>) -> Option<String> {
    let prefix = input.trim();
    if prefix.chars().any(char::is_whitespace) {
        *cycle = None;
        return None;
    }
    if let Some(active) = cycle {
        if active.matches[active.index].eq_ignore_ascii_case(prefix) {
            active.index = (active.index + 1) % active.matches.len();
            return Some(active.matches[active.index].to_string());
        }
        *cycle = None;
    }
    let prefix = prefix.to_ascii_lowercase();
    if VI_COMMANDS.contains(&prefix.as_str()) {
        return Some(format!("{prefix} "));
    }
    let matches: Vec<_> = VI_COMMANDS
        .iter()
        .copied()
        .filter(|command| command.starts_with(&prefix))
        .collect();
    match matches.as_slice() {
        [] => None,
        [command] => Some(format!("{command} ")),
        _ => {
            let completed = matches[0].to_string();
            *cycle = Some(CommandCompletion { matches, index: 0 });
            Some(completed)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ViHelpLayout {
    width: f32,
    height: f32,
    two_columns: bool,
    compact_header: bool,
}

fn vi_help_layout(viewport_width: f32, viewport_height: f32) -> ViHelpLayout {
    const MARGIN: f32 = 16.;
    const MAX_WIDTH: f32 = 920.;
    const MAX_HEIGHT: f32 = 760.;
    const TWO_COLUMN_MIN: f32 = 848.;
    const COMPACT_HEADER_MAX: f32 = 640.;

    let width = (viewport_width - MARGIN * 2.).clamp(0., MAX_WIDTH);
    let height = (viewport_height - MARGIN * 2.).clamp(0., MAX_HEIGHT);
    ViHelpLayout {
        width,
        height,
        two_columns: width >= TWO_COLUMN_MIN,
        compact_header: width < COMPACT_HEADER_MAX,
    }
}

#[derive(Clone)]
enum NavEntry {
    Section(NavSection),
    Album(String),
    LocalAlbum(String),
    LocalArtist(String),
    Artist(String),
    Playlist(String),
    LidarrAlbum(i64),
    LidarrAdd(LidarrHit),
    LidarrArtist(i64),
}

enum Content {
    Albums(Entity<AlbumsView>),
    Artists(Entity<ArtistsView>),
    Search(Entity<AdvancedSearchView>),
    ArtistDetail(Entity<ArtistDetailView>),
    AlbumDetail(Entity<AlbumDetailView>),
    Favorites(Entity<FavoritesView>),
    LocalAlbumDetail(Entity<LocalAlbumDetailView>),
    LocalArtistDetail(Entity<LocalArtistDetailView>),
    Playlist(Entity<PlaylistDetailView>),
    Playlists(Entity<PlaylistsView>),
    Radio(Entity<RadioView>),
    Settings(Entity<SettingsView>),
    Recent(Entity<RecentView>),
    LocalMusic(Entity<LocalMusicView>),
    Lidarr(Entity<LidarrView>),
    LidarrAlbum(Entity<LidarrAlbumView>),
    LidarrAdd(Entity<LidarrAddView>),
    LidarrArtist(Entity<LidarrArtistView>),
}

fn command_section(name: &str) -> Option<NavSection> {
    match name.to_ascii_lowercase().as_str() {
        "albums" | "album" => Some(NavSection::Albums),
        "artists" | "artist" => Some(NavSection::Artists),
        "search" | "find" => Some(NavSection::Search),
        "favorites" | "favourites" | "favorite" | "favourite" => Some(NavSection::Favorites),
        "recent" => Some(NavSection::Recent),
        "radio" => Some(NavSection::Radio),
        "playlists" => Some(NavSection::Playlists),
        "local" | "localmusic" | "local-music" => Some(NavSection::LocalMusic),
        "lidarr" | "downloads" => Some(NavSection::Lidarr),
        "settings" | "config" => Some(NavSection::Settings),
        _ => None,
    }
}

/// Where a manual library refresh has got to.
///
/// The steps have different shapes — a disk walk with an open-ended file count,
/// a listing pass with nothing to count at all, and a per-album fetch with a
/// real denominator — so the sidebar needs to know which one it is looking at
/// rather than just "busy".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefreshStage {
    #[default]
    Idle,
    /// Walking the local music directories; carries files seen so far.
    LocalScan(usize),
    /// Fetching the album listing and diffing it against the cache. Usually
    /// over in a second or two, and the only stage a refresh that finds nothing
    /// new ever reaches.
    Comparing,
    /// Fetching tracks for the albums that changed; `(done, total)`.
    Import(usize, usize),
}

impl RefreshStage {
    /// Fraction complete, or `None` for the stages with no known total — those
    /// get an indeterminate bar instead of a lying one.
    pub fn fraction(self) -> Option<f32> {
        match self {
            RefreshStage::Import(done, total) if total > 0 => {
                Some((done as f32 / total as f32).clamp(0.0, 1.0))
            }
            _ => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            RefreshStage::Idle => "Refreshing…".into(),
            RefreshStage::LocalScan(0) => "Scanning local files…".into(),
            RefreshStage::LocalScan(n) => format!("Scanning local files… {n}"),
            RefreshStage::Comparing => "Checking for new music…".into(),
            // Zero albums to fetch means the listing found nothing new, so this
            // stage passes straight through without ever showing a count.
            RefreshStage::Import(_, 0) => "Checking for new music…".into(),
            RefreshStage::Import(done, total) => format!("Fetching {done}/{total} albums"),
        }
    }
}

pub struct RootView {
    session: Entity<Session>,
    player: Entity<PlayerState>,
    playlists: Entity<PlaylistsState>,
    radio: Entity<RadioState>,
    player_bar: Entity<PlayerBar>,
    queue_panel: Entity<QueuePanel>,
    fullscreen: Entity<FullscreenPlayer>,
    search_bar: Entity<SearchBar>,
    content: Option<Content>,
    section: Option<NavSection>,
    active_playlist: Option<String>,
    history: Vec<NavEntry>,
    forward_stack: Vec<NavEntry>,
    current_entry: Option<NavEntry>,
    in_history_restore: bool,
    show_queue: bool,
    /// Open/close travel of the queue panel, driven from `show_queue` in
    /// `render` so the two cannot drift apart.
    queue_reveal: crate::ui::Reveal,
    /// Fold travel of the sidebar, open = unfolded. Driven from
    /// `sidebar_collapsed` in `render`.
    sidebar_reveal: crate::ui::Reveal,
    /// The fold was still travelling last frame: its landing owes the grids
    /// one more frame to pick up the final width (`settle_reflow`).
    sidebar_travelling: bool,
    /// Open/close travel of the bottom player bar, behind
    /// `Settings::hide_idle_player_bar`. Driven from the same idle test the bar
    /// is drawn off, so the two cannot drift apart.
    player_bar_reveal: crate::ui::Reveal,
    /// Whether the first frame has set `player_bar_reveal` to match what the
    /// window opens on. Without it the launch state is a *change* from closed
    /// and the bar slides in — or, on an idle launch, slides out — of a window
    /// the user has only just seen.
    player_bar_primed: bool,
    /// Open/close travel of the new-playlist dialog.
    new_playlist_reveal: crate::ui::Reveal,
    /// Open/close travel of the vi-mode help overlay.
    vi_help_reveal: crate::ui::Reveal,
    /// Song details dialog: what it shows (kept through the exit), whether
    /// it is open, and its open/close travel.
    song_info: Option<crate::ui::song_info::SongInfo>,
    song_info_open: bool,
    song_info_reveal: crate::ui::Reveal,
    /// The Lidarr edition picker an album page asked for (kept after close so
    /// the exit can play).
    release_picker: Option<Entity<crate::ui::lidarr_release::ReleasePicker>>,
    release_picker_open: bool,
    release_picker_reveal: crate::ui::Reveal,
    /// Open/close travel of the `:` command bar.
    command_reveal: crate::ui::Reveal,
    show_fullscreen: bool,
    was_connected: bool,
    /// Library selection at last render, to rebuild views on change.
    last_libraries: Vec<String>,
    /// Sidebar library switcher folded away.
    libraries_collapsed: bool,
    /// Sidebar playlist list folded away.
    playlists_collapsed: bool,
    /// Whole sidebar folded down to an icon rail.
    sidebar_collapsed: bool,
    /// Window orientation at the last frame. A window turning portrait folds
    /// the sidebar for itself — there is no room for a 210px rail beside the
    /// content — and turning landscape again restores whatever the user had
    /// persisted, so the automatic fold never eats their choice.
    portrait: Option<bool>,
    /// Where the window was at the last frame, and the deferred write that
    /// persists it. See [`RootView::track_window_geometry`].
    window_geometry: Option<crate::config::WindowGeometry>,
    geometry_flush: Option<gpui::Task<()>>,
    /// Shared music library database.
    library_db: Arc<LibraryDb>,
    /// Status of the Settings page's long maintenance jobs. Held here because
    /// that page is rebuilt on every visit and its own state died with it —
    /// see [`crate::state::maintenance`].
    jobs: Entity<MaintenanceJobs>,
    /// The two heavy catalog views, kept alive across navigation. Rebuilding
    /// them on every tab switch re-fetched the entire listing and dropped the
    /// scroll position; they're dropped only when the data behind them changes
    /// (connect/disconnect, library selection) — see `invalidate_catalog_views`.
    albums_view: Option<Entity<AlbumsView>>,
    /// The search page, kept so the sidebar row and Back/Forward come back to
    /// the last search rather than an empty page. Not dropped with the catalog
    /// views — `search_stale` makes the next visit re-ask instead, keeping the
    /// query, filters and scroll.
    search_view: Option<Entity<AdvancedSearchView>>,
    search_stale: bool,
    artists_view: Option<Entity<ArtistsView>>,
    recent_view: Option<Entity<RecentView>>,
    /// Whether initial local/navidrome sync has been triggered.
    scan_started: bool,
    sync_started: bool,
    /// A manual library refresh is in flight (sidebar row is disabled).
    refreshing: bool,
    /// An artwork precache pass is in flight, so a second trigger (a refresh
    /// finishing while the startup pass still runs) doesn't start another walk
    /// competing with it for the same fetch permits.
    precaching: bool,
    /// What that refresh is doing right now, for the sidebar's progress bar.
    refresh_stage: RefreshStage,
    /// `LidarrState::landed_generation` last acted on.
    lidarr_landed_seen: u64,
    /// Albums Lidarr imported that the next automatic refresh is for.
    lidarr_landed: Vec<ImportedAlbum>,
    /// The pending automatic refresh after a Lidarr import (dropping it
    /// restarts the wait).
    lidarr_refresh: Option<gpui::Task<()>>,
    /// Another library refresh for imported albums not listed yet.
    arrival_recheck: Option<gpui::Task<()>>,
    /// `arrival_recheck` is waiting (the task itself outlives its run).
    arrival_recheck_armed: bool,
    arrival_rechecks: u32,
    /// Albums the running refresh was started for: pages showing them are
    /// reloaded when it finishes.
    reload_after_refresh: Vec<ImportedAlbum>,
    /// Folded rail only: whether the playlist dropdown is showing. The vi
    /// cursor opens it on its way through the playlists, so it cannot be left
    /// to the popover's own internal state.
    rail_playlists_open: bool,
    /// Query handed to the full-page search when it is next built, so opening
    /// it from the palette carries what was already typed. Taken by
    /// `navigate`, which is also reached with nothing pending.
    pending_search_query: Option<String>,
    /// Genre and kind the next search page opens on (`open_genre_search`).
    pending_search_genre: Option<(String, crate::services::advanced_search::SearchKind)>,
    /// New-playlist dialog state.
    new_playlist_open: bool,
    new_pl_name: Entity<InputState>,
    new_pl_desc: Entity<InputState>,
    /// Art key (album-scoped) whose colour the Adaptive theme accent was last
    /// derived from, to avoid re-extracting on every player tick. The outer
    /// `None` means nothing has been resolved yet and the next tick should try
    /// again — distinct from `Some(None)`, a track that genuinely has no cover.
    /// Collapsing the two made a coverless track (a local file with no art, a
    /// radio stream) match the initial state and short-circuit forever, so the
    /// accent was never applied at all.
    adaptive_cover: Option<Option<String>>,
    /// The accent last extracted and applied. Kept because `Theme::change`
    /// resets every colour to the mode's defaults, and nothing re-derives the
    /// accent afterwards — see `restore_adaptive_accent`.
    adaptive_accent: Option<gpui::Hsla>,
    focus_handle: FocusHandle,
    // -- Vi-mode state --
    vi_enabled: bool,
    mode: KeyboardMode,
    focus_region: FocusRegion,
    cmd_input: Entity<InputState>,
    cmd_history: Vec<String>,
    cmd_history_cursor: Option<usize>,
    cmd_completion: Option<CommandCompletion>,
    vi_selected: usize,
    show_vi_help: bool,
    /// Transient feedback for `:` commands, shown next to the mode indicator.
    vi_status: Option<String>,

    // -- First-time setup wizard state --
    setup_enable_navidrome: bool,
    setup_server_url: Entity<InputState>,
    setup_username: Entity<InputState>,
    setup_password: Entity<InputState>,
    setup_enable_local: bool,
    setup_local_dirs: Vec<PathBuf>,
    setup_dir_input: Entity<InputState>,
    setup_error: Option<String>,
    /// Why the last library refresh stopped short, shown on the refresh row.
    refresh_error: Option<String>,
}

/// Ask for one more frame after the chrome around the content changes width.
///
/// `ui::LiveWidth` learns the chrome from the *previous* frame's layout, so the
/// frame that folds the sidebar still lays the content out at the old width —
/// the grids pick the new column count up on the frame after. Nothing else
/// necessarily notifies once the fold has been painted, so without this the
/// wrong column count simply stays on screen until an unrelated redraw comes
/// along, which is the fold's cards visibly jumping a beat later.
///
/// Not `Window::request_animation_frame`: that resolves the view to notify with
/// `rendered_entity_stack.last().unwrap()` behind a paint-or-prepaint debug
/// assert, so it is only callable from inside an element's paint (where the
/// visualizer uses it). From a click handler or from `render` it panics on both
/// counts. `Context::on_next_frame` names the entity outright and has no phase
/// requirement.
/// The library album (folded credit, folded title, server cover id) a Lidarr
/// arrival is: same folded title, credit naming the Lidarr artist.
fn arrival_match<'a>(
    known: &'a [(String, String, Option<String>)],
    artist: &str,
    title: &str,
) -> Option<&'a (String, String, Option<String>)> {
    use crate::services::lidarr::fold;
    let (artist, title) = (fold(artist), fold(title));
    known
        .iter()
        .find(|(credit, name, _)| *name == title && credit.contains(&artist))
}

fn settle_reflow(window: &mut Window, cx: &mut Context<RootView>) {
    cx.on_next_frame(window, |_, _, cx| cx.notify());
}

impl RootView {
    pub fn new(
        session: Entity<Session>,
        player: Entity<PlayerState>,
        playlists: Entity<PlaylistsState>,
        library_db: Arc<LibraryDb>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let player_bar = cx.new(|cx| PlayerBar::new(player.clone(), session.clone(), window, cx));
        let queue_panel = cx.new(|cx| QueuePanel::new(player.clone(), session.clone(), cx));
        let radio = crate::state::radio::init(session.clone(), cx);
        let fullscreen = cx.new(|cx| FullscreenPlayer::new(player.clone(), session.clone(), cx));
        let search_bar = cx.new(|cx| {
            SearchBar::new(
                session.clone(),
                player.clone(),
                library_db.clone(),
                window,
                cx,
            )
        });

        cx.subscribe_in(
            &search_bar,
            window,
            |this: &mut Self, _, event, window, cx| match event {
                SearchBarEvent::OpenAlbum(id) => this.open_album(id.clone(), cx),
                SearchBarEvent::OpenLocalAlbum(id) => this.open_local_album(id.clone(), cx),
                SearchBarEvent::OpenArtist(id) => this.open_artist(id.clone(), cx),
                SearchBarEvent::OpenLocalArtist(id) => this.open_local_artist(id.clone(), cx),
                SearchBarEvent::OpenAdvancedSearch(query) => {
                    this.open_advanced_search(query.clone(), window, cx)
                }
                SearchBarEvent::OpenLidarr(hit) => this.open_lidarr_hit(hit.clone(), cx),
            },
        )
        .detach();

        cx.subscribe(&queue_panel, |this: &mut Self, _, event, cx| match event {
            QueuePanelEvent::Close => {
                this.show_queue = false;
                cx.notify();
            }
        })
        .detach();

        let cmd_input = cx.new(|cx| InputState::new(window, cx));

        cx.subscribe(&player_bar, |this: &mut Self, _, event, cx| {
            match event {
                PlayerBarEvent::ToggleQueue => this.show_queue = !this.show_queue,
                PlayerBarEvent::ToggleFullscreen => {
                    if this.show_fullscreen {
                        // Animate out; the Close event flips the flag off.
                        this.fullscreen.update(cx, |f, cx| f.begin_close(cx));
                    } else {
                        this.show_fullscreen = true;
                        this.fullscreen.update(cx, |f, cx| f.reset_for_open(cx));
                    }
                }
                PlayerBarEvent::OpenAlbum(id) => {
                    this.show_fullscreen = false;
                    this.open_any_album(id.clone(), cx);
                }
                PlayerBarEvent::OpenArtist(id) => {
                    this.show_fullscreen = false;
                    this.open_any_artist(id.clone(), cx);
                }
            }
            cx.notify();
        })
        .detach();

        cx.subscribe(&fullscreen, |this: &mut Self, fullscreen, event, cx| {
            match event {
                FullscreenEvent::Close => this.show_fullscreen = false,
                // Navigate underneath, then animate the overlay away so the
                // page is what it uncovers.
                FullscreenEvent::OpenAlbum(id) => {
                    this.open_any_album(id.clone(), cx);
                    fullscreen.update(cx, |f, cx| f.begin_close(cx));
                }
                FullscreenEvent::OpenArtist(id) => {
                    this.open_any_artist(id.clone(), cx);
                    fullscreen.update(cx, |f, cx| f.begin_close(cx));
                }
            }
            cx.notify();
        })
        .detach();

        // Re-render the sidebar's playlist list when playlists change.
        cx.observe(&playlists, |_, _, cx| cx.notify()).detach();
        // The sidebar's Lidarr row, and the library refresh after an import;
        // the state notifies only on change.
        cx.observe_in(
            &crate::state::lidarr::lidarr(cx),
            window,
            |this, state, window, cx| {
                let (generation, landed) = {
                    let state = state.read(cx);
                    (state.landed_generation, state.landed.clone())
                };
                if generation != this.lidarr_landed_seen {
                    this.lidarr_landed_seen = generation;
                    this.lidarr_imported(landed, window, cx);
                }
                // A download left the queue finished: look for it in the
                // library in a while, in case no import refresh finds it.
                if state.read(cx).has_arrived() {
                    this.schedule_arrival_recheck(window, cx);
                }
                cx.notify();
            },
        )
        .detach();

        // Any view asks for the song details dialog through this global.
        cx.set_global(crate::ui::song_info::SongInfoRequest::default());
        cx.observe_global::<crate::ui::song_info::SongInfoRequest>(|this: &mut Self, cx| {
            // `global_mut` notifies this observer again, so only take when
            // there is something to take — otherwise the effect loop spins.
            if cx
                .global::<crate::ui::song_info::SongInfoRequest>()
                .0
                .is_none()
            {
                return;
            }
            if let Some(song) = cx
                .global_mut::<crate::ui::song_info::SongInfoRequest>()
                .0
                .take()
            {
                this.open_song_info(song, cx);
            }
        })
        .detach();

        // Genre chips ask for the search page through this global; observed
        // with the window, which building the page's query field needs.
        cx.set_global(crate::ui::advanced_search::GenreSearchRequest::default());
        cx.observe_global_in::<crate::ui::advanced_search::GenreSearchRequest>(
            window,
            |this: &mut Self, window, cx| {
                // As above: take only when there is something to take.
                if cx
                    .global::<crate::ui::advanced_search::GenreSearchRequest>()
                    .0
                    .is_none()
                {
                    return;
                }
                if let Some((genre, kind)) = cx
                    .global_mut::<crate::ui::advanced_search::GenreSearchRequest>()
                    .0
                    .take()
                {
                    this.open_genre_search(genre, kind, window, cx);
                }
            },
        )
        .detach();

        // -- First-time setup inputs --
        let setup_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://music.example.com"));
        let setup_user = cx.new(|cx| InputState::new(window, cx).placeholder("username"));
        let setup_pass = cx.new(|cx| InputState::new(window, cx).placeholder("password"));
        let setup_dir = cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/music"));

        // Enter in command-mode input runs the command.
        cx.subscribe_in(
            &cmd_input,
            window,
            |this: &mut Self, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.execute_command(window, cx);
                }
            },
        )
        .detach();

        // Adaptive theme: recolour accents when the playing track changes.
        cx.observe(&player, |this: &mut Self, _, cx| {
            this.maybe_update_adaptive_accent(cx);
        })
        .detach();

        // Playback failures come up as toasts: they are events, not state, and
        // the player-bar line that used to carry them outlived its cause.
        cx.subscribe_in(
            &player,
            window,
            |this: &mut Self, _, notice: &PlayerNotice, window, cx| {
                this.raise_player_notice(notice, window, cx);
            },
        )
        .detach();

        // A duplicated playlist opens once the server has made it.
        cx.subscribe_in(
            &playlists,
            window,
            |this: &mut Self, _, event: &PlaylistsEvent, window, cx| {
                let PlaylistsEvent::Duplicated(id) = event;
                this.open_playlist(id.clone(), window, cx);
            },
        )
        .detach();

        let new_pl_name = cx.new(|cx| InputState::new(window, cx).placeholder("Playlist name"));
        let new_pl_desc =
            cx.new(|cx| InputState::new(window, cx).placeholder("Description (optional)"));
        // Enter in the name field creates the playlist.
        cx.subscribe(
            &new_pl_name,
            |this: &mut Self, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_new_playlist(cx);
                }
            },
        )
        .detach();

        // React to connect/disconnect and library switches: build/tear down
        // content views and keep the player's API client fresh.
        cx.observe(&session, |this: &mut Self, session, cx| {
            let connected = session.read(cx).status == ConnectionStatus::Connected;
            let libraries = session.read(cx).library_ids.clone();
            if connected != this.was_connected {
                this.was_connected = connected;
                let client = session.read(cx).client.clone();
                this.player.update(cx, |p, cx| p.set_client(client, cx));
                if connected {
                    this.last_libraries = libraries;
                    // The catalog views were built before the connect and are
                    // already painting the cached listing; hand them the client
                    // instead of rebuilding. A rebuild would blank their covers
                    // and reset the scroll a second after the window appeared.
                    this.resume_catalog_views(cx);
                } else {
                    this.content = None;
                    this.invalidate_catalog_views();
                }
            } else if connected && libraries != this.last_libraries {
                // Library selection changed: rebuild the current catalog view.
                this.last_libraries = libraries;
                let on_catalog_page = this.on_catalog_page();
                this.invalidate_catalog_views();
                // Only re-navigate when a listing is showing. `self.section`
                // survives into the detail pages opened from it, so navigating
                // unconditionally threw the user off an artist page and back to
                // the grid every time they ticked a library checkbox.
                if on_catalog_page {
                    if let Some(section) = this.section {
                        this.navigate(section, None, cx);
                    }
                } else {
                    this.reload_content_libraries(cx);
                }
            }

            // Pick up vi-mode toggle from settings.
            this.sync_vi_mode(session.read(cx).settings.vi_mode, cx);

            let has_local = !session.read(cx).settings.local_music_dirs.is_empty();
            // Kick off the local scanner once. When server + local dirs are
            // both configured, the local scan starts immediately without
            // waiting for the Navidrome connect.
            let should_scan = connected || has_local;
            if should_scan && !this.scan_started {
                this.scan_started = true;
                let dirs: Vec<_> = session.read(cx).settings.local_music_dirs.clone();
                if !dirs.is_empty() {
                    let lib_db = this.library_db.clone();
                    cx.spawn(async move |this, cx| {
                        let scanner = Arc::new(LocalScanner::new(lib_db));
                        loop {
                            let s = scanner.clone();
                            let d = dirs.clone();
                            // The scan is synchronous (walkdir + tag parse +
                            // SQLite): it must go to the blocking pool, or it
                            // holds an IO worker for its whole duration and
                            // the first catalog request queues behind it.
                            let _ = runtime::spawn_blocking_io(move || s.scan(&d)).await;
                            let _ = this.update(cx, |_, _| {});
                            // Periodic background rescan every 5 minutes. Timed
                            // on gpui's executor — this task has no tokio
                            // reactor, so `tokio::time::sleep` would panic here.
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(300))
                                .await;
                        }
                    })
                    .detach();
                }
            }

            // Navidrome sync is gated separately from the local scan: it needs
            // a live client, and the scan flag flips on the pre-connect pass
            // whenever local dirs are configured — sharing one flag meant the
            // sync never ran at all for those users.
            if connected
                && !this.sync_started
                && let Some(client) = session.read(cx).client.clone()
            {
                this.sync_started = true;
                let db = this.library_db.clone();
                cx.spawn(async move |this, cx| {
                    // Held back so it doesn't compete with the album grid's own
                    // first page. The grid renders the rows this wrote on the
                    // *previous* run while it waits. Incremental, so on a
                    // settled library it costs the listing and nothing else —
                    // the first run against an empty cache is the expensive one.
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(30))
                        .await;
                    let progress = Arc::new(navidrome_sync::SyncProgress::default());
                    let _ = runtime::spawn_io(async move {
                        navidrome_sync::sync_navidrome(
                            db,
                            &client,
                            None,
                            progress,
                            navidrome_sync::SyncMode::Incremental,
                        )
                        .await
                    })
                    .await;
                    let _ = this.update(cx, |this, cx| {
                        // The retained grids computed their header totals
                        // from the cache at construction; the sync may have
                        // filled what was empty then (track sizes after a
                        // migration wipe), so re-read them in place.
                        if let Some(view) = &this.albums_view {
                            view.update(cx, |v, cx| {
                                v.refresh_stats(cx);
                                cx.notify();
                            });
                        }
                        if let Some(view) = &this.artists_view {
                            view.update(cx, |v, cx| {
                                v.refresh_stats(cx);
                                cx.notify();
                            });
                        }
                        // The catalog is as fresh as it gets this session;
                        // warm its art if the user asked for that.
                        this.maybe_precache_art(cx);
                    });
                })
                .detach();
            }

            this.open_default_page(None, cx);

            // Pick up theme switches (e.g. to/from Adaptive) from Settings.
            this.maybe_update_adaptive_accent(cx);
            cx.notify();
        })
        .detach();

        // Paint the start page on the first frame. The session observer would
        // also open it, but it only fires when the connect resolves — which is
        // a network round-trip away, and until then the window sat empty even
        // though the cached catalog was right there to draw.
        cx.defer_in(window, |this: &mut Self, window, cx| {
            this.open_default_page(Some(window), cx);
            // Same reason: the queue is restored inside the player's own
            // constructor, before this view exists, so no notify ever reaches
            // the observer above and the restored track's accent was missing
            // until the user touched playback.
            this.maybe_update_adaptive_accent(cx);
        });

        // Covers a sync found replaced on the server are rewritten in place,
        // and gpui caches decoded images by path — so each one is evicted
        // here, or the old picture would stay on screen until a restart.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REPLACED_ART_POLL).await;
                let replaced = artwork::take_replaced();
                if replaced.is_empty() {
                    continue;
                }
                let alive = this.update(cx, |this, cx| {
                    for path in replaced {
                        gpui::ImageSource::from(path).remove_asset(cx);
                    }
                    // The accent was derived from the old art.
                    this.adaptive_cover = None;
                    this.maybe_update_adaptive_accent(cx);
                    cx.refresh_windows();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Sidebar fold state is persisted, so restore it instead of reopening
        // every section on each start.
        let libraries_collapsed = session.read(cx).settings.sidebar_libraries_collapsed;
        let playlists_collapsed = session.read(cx).settings.sidebar_playlists_collapsed;
        let sidebar_collapsed = session.read(cx).settings.sidebar_collapsed;

        let vi_enabled = session.read(cx).settings.vi_mode;
        Self {
            session,
            player,
            playlists,
            radio,
            player_bar,
            queue_panel,
            fullscreen,
            search_bar,
            vi_enabled,
            mode: KeyboardMode::Normal,
            focus_region: FocusRegion::Content,
            cmd_input,
            cmd_history: Vec::new(),
            cmd_history_cursor: None,
            cmd_completion: None,
            vi_selected: 0,
            show_vi_help: false,
            vi_status: None,
            content: None,
            section: None,
            active_playlist: None,
            history: Vec::new(),
            forward_stack: Vec::new(),
            current_entry: None,
            in_history_restore: false,
            show_queue: false,
            queue_reveal: crate::ui::Reveal::new(220, 150),
            sidebar_reveal: if sidebar_collapsed {
                crate::ui::Reveal::new(220, 170)
            } else {
                crate::ui::Reveal::opened(220, 170)
            },
            sidebar_travelling: false,
            player_bar_reveal: crate::ui::Reveal::new(220, 160),
            player_bar_primed: false,
            // A dialog is read the moment it lands, so it is given a little
            // less time than a panel that slides in beside the content.
            new_playlist_reveal: crate::ui::Reveal::new(170, 120),
            song_info: None,
            song_info_open: false,
            song_info_reveal: crate::ui::Reveal::new(170, 120),
            release_picker: None,
            release_picker_open: false,
            release_picker_reveal: crate::ui::Reveal::new(170, 120),
            vi_help_reveal: crate::ui::Reveal::new(170, 120),
            command_reveal: crate::ui::Reveal::new(150, 110),
            show_fullscreen: false,
            was_connected: false,
            library_db,
            jobs: cx.new(|_| MaintenanceJobs::default()),
            albums_view: None,
            search_view: None,
            search_stale: false,
            artists_view: None,
            recent_view: None,
            scan_started: false,
            sync_started: false,
            refreshing: false,
            precaching: false,
            refresh_stage: RefreshStage::Idle,
            lidarr_landed_seen: crate::state::lidarr::lidarr(cx).read(cx).landed_generation,
            lidarr_landed: Vec::new(),
            lidarr_refresh: None,
            arrival_recheck: None,
            arrival_recheck_armed: false,
            arrival_rechecks: 0,
            reload_after_refresh: Vec::new(),
            last_libraries: Vec::new(),
            libraries_collapsed,
            playlists_collapsed,
            sidebar_collapsed,
            portrait: None,
            window_geometry: None,
            geometry_flush: None,
            rail_playlists_open: false,
            pending_search_query: None,
            pending_search_genre: None,
            new_playlist_open: false,
            new_pl_name,
            new_pl_desc,
            adaptive_cover: None,
            adaptive_accent: None,
            focus_handle: cx.focus_handle(),
            setup_enable_navidrome: true,
            setup_server_url: setup_url,
            setup_username: setup_user,
            setup_password: setup_pass,
            setup_enable_local: true,
            setup_local_dirs: Vec::new(),
            setup_dir_input: setup_dir,
            setup_error: None,
            refresh_error: None,
        }
    }

    /// Fold the sidebar down to its icon rail, or unfold it, and remember the
    /// choice. Persisted even in a portrait window: the value is what a return
    /// to landscape restores.
    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        // The dropdown belongs to the folded rail; unfolding puts the same
        // playlists back in rows and leaving it open would stack the two.
        self.rail_playlists_open = false;
        let collapsed = self.sidebar_collapsed;
        self.session.update(cx, |session, _| {
            session.settings.sidebar_collapsed = collapsed;
            session.persist_settings();
        });
        cx.notify();
        settle_reflow(window, cx);
    }

    /// Fold the sidebar when the window turns portrait, unfold it back to the
    /// persisted preference when it turns landscape again.
    ///
    /// Only the *transition* acts, never every frame: otherwise the automatic
    /// fold would fight the user the moment they unfolded it in a portrait
    /// window. A landscape start therefore keeps the persisted value rather
    /// than forcing the sidebar open.
    fn apply_orientation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = window.viewport_size();
        // A zero-sized viewport is a frame laid out before the window has one;
        // treating it as landscape would fire a spurious transition.
        if size.width <= px(0.) || size.height <= px(0.) {
            return;
        }
        let portrait = size.height > size.width;
        if self.portrait == Some(portrait) {
            return;
        }
        let first_frame = self.portrait.is_none();
        self.portrait = Some(portrait);
        let was = self.sidebar_collapsed;
        if portrait {
            self.sidebar_collapsed = true;
            // Launched portrait: folded from the first frame, not folding.
            if first_frame {
                self.sidebar_reveal = crate::ui::Reveal::new(220, 170);
            }
        } else if !first_frame {
            self.sidebar_collapsed = self.session.read(cx).settings.sidebar_collapsed;
        }
        if self.sidebar_collapsed != was {
            settle_reflow(window, cx);
        }
    }

    /// Remember where the window is, so the next launch opens there.
    ///
    /// gpui publishes no bounds-changed callback, so this rides `render`: a
    /// move or a resize repaints anyway, and a frame that is not one leaves
    /// after the comparison.
    ///
    /// The write is deferred by [`GEOMETRY_FLUSH`] rather than made on the
    /// spot. A resize drag is hundreds of frames and each would otherwise
    /// rewrite `settings.toml` — and the only rect worth keeping is the one
    /// the drag ends on. It cannot ride `render` either: the last frame of a
    /// drag is the last frame, and nothing repaints afterwards to flush it.
    fn track_window_geometry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = window.window_bounds();
        let rect = bounds.get_bounds();
        let geometry = crate::config::WindowGeometry {
            x: f32::from(rect.origin.x),
            y: f32::from(rect.origin.y),
            width: f32::from(rect.size.width),
            height: f32::from(rect.size.height),
            // Fullscreen is not persisted as a state: its rect is the one the
            // window goes back to, and a session left fullscreen should not
            // reopen with no way out but the keyboard.
            maximized: matches!(bounds, gpui::WindowBounds::Maximized(_)),
        };
        if self.window_geometry == Some(geometry) {
            return;
        }
        self.window_geometry = Some(geometry);
        // A flush already scheduled will read whatever the latest rect is when
        // it fires, so a drag schedules exactly one write.
        if self.geometry_flush.is_some() {
            return;
        }
        self.geometry_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GEOMETRY_FLUSH).await;
            let _ = this.update(cx, |this, cx| {
                this.geometry_flush = None;
                let Some(geometry) = this.window_geometry else {
                    return;
                };
                this.session.update(cx, |session, _| {
                    if session.settings.window == Some(geometry) {
                        return;
                    }
                    session.settings.window = Some(geometry);
                    session.persist_settings();
                });
            });
        }));
    }

    /// Rescan everything on demand: the server's own media scan, the local
    /// directories, then the catalog re-import.
    ///
    /// The background schedules (5 min local rescan, one Navidrome resync per
    /// session) are the only thing that ever refreshed the DB, so music added
    /// after launch needed a restart to appear.
    ///
    /// This deliberately does *not* ask the server to rescan its disk. That is
    /// the slow, occasional operation and it lives in Settings; refreshing the
    /// local cache against what the server already knows is the fast, frequent
    /// one, and pairing them made every refresh cost a full server walk.
    ///
    /// The steps run in sequence — the local scan is blocking work and the
    /// import issues one `getAlbum` per changed album, and letting them overlap
    /// starves the two IO workers.
    /// Pull the whole catalog's cover art into the artwork cache, if
    /// `Settings::precache_art` is on.
    ///
    /// Silent by design — background work with no deadline, whose progress line
    /// lives next to the switch in Settings. Triggered *after* a sync rather
    /// than on startup so it sees the albums that sync just wrote, and it skips
    /// covers already on disk, so on a warm cache the whole pass is a walk of
    /// the album and artist tables and no requests at all.
    fn maybe_precache_art(&mut self, cx: &mut Context<Self>) {
        if self.precaching || !self.session.read(cx).settings.precache_art {
            return;
        }
        let Some(client) = self.session.read(cx).client.clone() else {
            return;
        };
        // The rung the grids ask for, so what lands is what they look up.
        let size = artwork::bucket(self.session.read(cx).settings.cover_size.art_px());
        self.precaching = true;
        let db = self.library_db.clone();
        cx.spawn(async move |this, cx| {
            let progress = Arc::new(art_precache::PrecacheProgress::default());
            let _ = runtime::spawn_io(async move {
                art_precache::precache_art(db, client, size, progress).await
            })
            .await;
            let _ = this.update(cx, |this, _| this.precaching = false);
        })
        .detach();
    }

    fn refresh_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        self.refresh_stage = RefreshStage::Idle;
        self.refresh_error = None;
        cx.notify();
        let dirs: Vec<PathBuf> = self.session.read(cx).settings.local_music_dirs.clone();
        let client = self.session.read(cx).client.clone();
        let db = self.library_db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut failure: Option<String> = None;
            if !dirs.is_empty() {
                let scanner = Arc::new(LocalScanner::new(db.clone()));
                let watched = scanner.clone();
                let scan = runtime::spawn_blocking_io(move || scanner.scan(&dirs));
                failure = Self::drive_progress(&this, cx, scan, move || {
                    RefreshStage::LocalScan(watched.progress())
                })
                .await;
            }
            if let Some(client) = client {
                let _ = this.update(cx, |this, cx| {
                    this.refresh_stage = RefreshStage::Comparing;
                    cx.notify();
                });
                let progress = Arc::new(navidrome_sync::SyncProgress::default());
                let watched = progress.clone();
                let sync = runtime::spawn_io(async move {
                    navidrome_sync::sync_navidrome(
                        db,
                        &client,
                        None,
                        progress,
                        navidrome_sync::SyncMode::Incremental,
                    )
                    .await
                });
                let sync_failure = Self::drive_progress(&this, cx, sync, move || {
                    let (done, total) = watched.snapshot();
                    // `total` is 0 until the listing pass finishes; showing
                    // "0/0 albums" for that stretch reads as broken.
                    if total == 0 {
                        RefreshStage::Comparing
                    } else {
                        RefreshStage::Import(done, total)
                    }
                })
                .await;
                // The server step is the one a user is usually waiting on, so
                // its failure wins over the local scan's.
                failure = sync_failure.or(failure);
            }
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                this.refresh_stage = RefreshStage::Idle;
                this.refresh_error = failure;
                cx.notify();
            });
            // Albums Lidarr imported that the library now lists take over
            // their download card's cover; one the card never fetched is
            // fetched first (bounded), so the rebuilt grid doesn't ask the
            // server, which may not have the art yet, and keep its answer.
            let waits = this
                .update(cx, |this, cx| this.arrival_covers_missing(cx))
                .unwrap_or_default();
            if !waits.is_empty() {
                let _ = runtime::spawn_io(async move {
                    let _ = tokio::time::timeout(ARRIVAL_COVER_WAIT, async {
                        for wait in waits {
                            let _ = wait.await;
                        }
                    })
                    .await;
                    Ok(())
                })
                .await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                // The catalog views hold the rows they were built from and
                // never reload on their own; drop them so the next visit
                // re-seeds from what the refresh just wrote.
                let on_catalog_page = this.on_catalog_page();
                // Download cards for albums the library now lists go; their
                // covers are handed to the albums first.
                this.settle_lidarr_arrivals(window, cx);
                this.invalidate_catalog_views();
                // Redraw the current page only if it is one of those listings —
                // a detail page the user opened meanwhile must not be replaced
                // by a grid because a background refresh finished.
                if on_catalog_page && let Some(section) = this.section {
                    this.navigate(section, Some(window), cx);
                }
                // Pages showing what Lidarr just imported.
                let imported = std::mem::take(&mut this.reload_after_refresh);
                this.reload_imported(&imported, cx);
                // Covers for whatever the refresh just added.
                this.maybe_precache_art(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Lidarr put `albums` in the music folder: after `LIDARR_SETTLE`, ask the
    /// server to scan (admin only — otherwise Navidrome's own folder watcher
    /// has to have seen them), then run the sidebar's library refresh and
    /// reload a page showing one of them.
    fn lidarr_imported(
        &mut self,
        albums: Vec<ImportedAlbum>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.arrival_rechecks = 0;
        for album in albums {
            if !self.lidarr_landed.contains(&album) {
                self.lidarr_landed.push(album);
            }
        }
        self.lidarr_refresh = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LIDARR_SETTLE).await;
            let client = this
                .update(cx, |this, cx| this.session.read(cx).client.clone())
                .ok()
                .flatten();
            if let Some(client) = client {
                let files = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let scan = runtime::spawn_io(async move {
                    navidrome_sync::run_server_scan(&client, files).await
                })
                .await;
                if let Err(e) = scan {
                    tracing::info!("server scan after a Lidarr import: {e:#}");
                }
            }
            // A refresh already running may have read the server before the
            // files were there; wait it out and run another.
            loop {
                let Ok(busy) = this.update(cx, |this, _| this.refreshing) else {
                    return;
                };
                if !busy {
                    break;
                }
                cx.background_executor().timer(REFRESH_POLL).await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.reload_after_refresh = std::mem::take(&mut this.lidarr_landed);
                this.refresh_library(window, cx);
            });
        }));
    }

    /// Drops the album grid's "waiting for library" cards for albums the
    /// refresh just wrote, and looks again later for the rest.
    /// The library's albums as `settle_lidarr_arrivals` matches them:
    /// (folded credit, folded title, server cover id).
    fn arrival_index(&self) -> Vec<(String, String, Option<String>)> {
        use crate::services::lidarr::fold;
        [library_db::SOURCE_NAVIDROME, library_db::SOURCE_LOCAL]
            .into_iter()
            .flat_map(|source| self.library_db.albums_by_source(source).unwrap_or_default())
            .map(|row| {
                let cover = (row.source == library_db::SOURCE_NAVIDROME)
                    .then_some(row.cover_art)
                    .flatten();
                (
                    fold(row.artist.as_deref().unwrap_or_default()),
                    fold(&row.title),
                    cover,
                )
            })
            .collect()
    }

    /// Downloads of the Lidarr covers `settle_lidarr_arrivals` is about to
    /// hand to server albums but finds no copy of on disk.
    fn arrival_covers_missing(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<impl Future<Output = anyhow::Result<std::path::PathBuf>> + Send + use<>> {
        let lidarr = crate::state::lidarr::lidarr(cx);
        let state = lidarr.read(cx);
        let Some(client) = state.client.clone() else {
            return Vec::new();
        };
        if !state.has_arrived() {
            return Vec::new();
        }
        let known = self.arrival_index();
        state
            .arrived()
            .filter(|(album, artist)| {
                matches!(
                    arrival_match(&known, artist, &album.title),
                    Some((_, _, Some(_)))
                )
            })
            .filter(|(album, _)| {
                artwork::cached_best(&album.cover_key(), crate::state::lidarr::ARRIVAL_COVER_PX)
                    .is_none()
            })
            .filter_map(|(album, _)| {
                client.cover_fetch(album, crate::state::lidarr::ARRIVAL_COVER_PX)
            })
            .collect()
    }

    fn settle_lidarr_arrivals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lidarr = crate::state::lidarr::lidarr(cx);
        if !lidarr.read(cx).has_arrived() {
            return;
        }
        let known = self.arrival_index();
        let settled = lidarr.update(cx, |state, cx| {
            state.settle_arrived(
                |artist, title| arrival_match(&known, artist, title).is_some(),
                cx,
            )
        });
        // The download card's cover becomes the album's until the server's
        // own is known: the server lists an import before its art settles.
        // Before the catalog views are rebuilt, so their first lookup hits it.
        for (album, artist) in &settled {
            if let Some((_, _, Some(cover_id))) = arrival_match(&known, artist, &album.title) {
                artwork::seed_album_cover(cover_id, &album.cover_key());
            }
        }
        if lidarr.read(cx).has_arrived() {
            self.schedule_arrival_recheck(window, cx);
        }
    }

    /// A library refresh in `ARRIVAL_RECHECK`, unless one is already waiting
    /// or the imports have been looked for `ARRIVAL_RECHECKS` times.
    fn schedule_arrival_recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.arrival_recheck_armed || self.arrival_rechecks >= ARRIVAL_RECHECKS {
            return;
        }
        self.arrival_recheck_armed = true;
        self.arrival_rechecks += 1;
        self.arrival_recheck = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(ARRIVAL_RECHECK).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.arrival_recheck_armed = false;
                this.refresh_library(window, cx);
            });
        }));
    }

    /// Reload the album or artist page on screen if it shows one of `albums`.
    fn reload_imported(&mut self, albums: &[ImportedAlbum], cx: &mut Context<Self>) {
        if albums.is_empty() {
            return;
        }
        match &self.content {
            Some(Content::AlbumDetail(view))
                if albums
                    .iter()
                    .any(|a| view.read(cx).shows_album(&a.artist, &a.title)) =>
            {
                view.update(cx, |view, cx| view.reload(cx));
            }
            Some(Content::ArtistDetail(view))
                if albums.iter().any(|a| view.read(cx).shows_artist(&a.artist)) =>
            {
                view.update(cx, |view, cx| view.reload_libraries(cx));
            }
            _ => {}
        }
    }

    /// Await `work` while republishing `stage()` into the sidebar a few times a
    /// second. Returns the failure, if the step had one, for the caller to put
    /// on the refresh row — a step that fails silently is a refresh that looks
    /// like it simply found nothing.
    async fn drive_progress<T: Send + 'static>(
        this: &WeakEntity<Self>,
        cx: &mut AsyncWindowContext,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
        stage: impl Fn() -> RefreshStage,
    ) -> Option<String> {
        let result = crate::ui::poll_until_done(cx, REFRESH_POLL, work, |cx| {
            let stage = stage();
            let _ = this.update(cx, |this, cx| {
                if this.refresh_stage != stage {
                    this.refresh_stage = stage;
                    cx.notify();
                }
            });
        })
        .await;
        match result {
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("library refresh step failed: {e:#}");
                Some(crate::errors::error_text(&e))
            }
        }
    }

    /// When the Adaptive theme is active, derive the accent colour from the
    /// current track's cover art and recolour the interactive surfaces. Cheap
    /// no-op for other themes or when the cover hasn't changed.
    ///
    /// This is always the *playing* track: the app's chrome — sidebar, player
    /// bar, sliders, fullscreen overlay — belongs to playback. An album page
    /// showing a different album tints itself locally instead
    /// (`Settings::adaptive_from_page`, handled in `album_detail.rs`).
    /// Shows a [`PlayerNotice`] as a toast. Each kind holds one slot, so a run
    /// of failures (the network gone, the queue skipping track after track)
    /// updates one toast rather than stacking them.
    fn raise_player_notice(
        &mut self,
        notice: &PlayerNotice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct FailedToast;
        struct NextTrackToast;
        struct StoppedToast;
        let note = match notice {
            PlayerNotice::Failed(msg) => Notification::warning(msg.clone()).id::<FailedToast>(),
            PlayerNotice::NextUnavailable(msg) => {
                Notification::warning(msg.clone()).id::<NextTrackToast>()
            }
            // Playback has given up: this one waits for the user (or for
            // something to play again) rather than fading on its own.
            PlayerNotice::Stopped(msg) => {
                window.remove_notification::<FailedToast>(cx);
                let player = self.player.clone();
                Notification::error(msg.clone())
                    .title("Playback stopped")
                    .id::<StoppedToast>()
                    .autohide(false)
                    .action(move |_, _, _| {
                        let player = player.clone();
                        Button::new("retry-playback")
                            .label("Retry")
                            .on_click(move |_, _, cx| {
                                player.update(cx, |p, cx| p.toggle_play(cx));
                            })
                    })
            }
            PlayerNotice::Recovered => {
                window.remove_notification::<StoppedToast>(cx);
                return;
            }
        };
        window.push_notification(note, cx);
    }

    fn maybe_update_adaptive_accent(&mut self, cx: &mut Context<Self>) {
        if self.session.read(cx).settings.theme != ThemePref::Adaptive {
            self.adaptive_cover = None;
            self.adaptive_accent = None;
            return;
        }
        // Before any of the short-circuits below, since every one of them would
        // otherwise leave a wiped theme wiped.
        self.restore_adaptive_accent(cx);
        let song = self.player.read(cx).current_song().cloned();
        // Local tracks carry a cache hash instead of a server cover id, and no
        // client to fetch from — resolve those straight off disk, or the accent
        // would keep whatever the last streamed album left behind.
        if let Some(song) = song.as_ref()
            && song.local_path.is_some()
        {
            let path = song
                .cover_art
                .as_deref()
                .and_then(crate::services::local_library::local_art_path)
                .filter(|p| p.exists());
            let key = song.cover_art.clone();
            if self.adaptive_cover.as_ref() == Some(&key) {
                return;
            }
            self.adaptive_cover = Some(key);
            // No art on disk: the accent restored above stays. Dropping to the
            // theme default would repaint the whole UI stock near-white, which
            // reads as the feature having broken.
            let Some(path) = path else { return };
            self.accent_from_file(path, cx);
            return;
        }

        // Album-scoped key: per-song cover ids would re-extract the accent (and
        // recolour the whole UI) on every track of the same album.
        let cover = song.as_ref().and_then(artwork::song_cover);
        let key = cover.as_ref().map(|(_, key)| key.clone());
        if self.adaptive_cover.as_ref() == Some(&key) {
            return;
        }
        self.adaptive_cover = Some(key);
        // Nothing playing, or a track with no cover: keep the last accent.
        let Some((cover_id, key)) = cover else { return };
        let Some(client) = self.session.read(cx).client.clone() else {
            // Pre-connect. Leave the key unresolved or the session observer's
            // pass once the client lands would short-circuit on it and the
            // accent would never be derived for the restored track.
            self.adaptive_cover = None;
            return;
        };
        cx.spawn(async move |this, cx| {
            let accent = runtime::spawn_io(async move {
                let path =
                    artwork::fetch_as(client, cover_id, key, crate::ui::ACCENT_ART_SIZE).await?;
                let bytes = std::fs::read(&path)?;
                crate::ui::accent_from_cover_bytes(&bytes)
                    .ok_or_else(|| anyhow::anyhow!("cover art did not decode"))
            })
            .await;
            Self::apply_or_retry(this, accent, cx).await;
        })
        .detach();
    }

    /// Extract an accent from a cover already on disk. The read and the decode
    /// both block, so they go to the blocking pool.
    fn accent_from_file(&self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let accent = runtime::spawn_blocking_io(move || {
                let bytes = std::fs::read(&path)?;
                crate::ui::accent_from_cover_bytes(&bytes)
                    .ok_or_else(|| anyhow::anyhow!("cover art did not decode"))
            })
            .await;
            Self::apply_or_retry(this, accent, cx).await;
        })
        .detach();
    }

    /// Put the last extracted accent back if the global theme has drifted off
    /// it. `Theme::change` — which every theme re-apply goes through, including
    /// picking Adaptive in Settings — resets *every* colour to the mode's
    /// defaults, and nothing else re-derives the accent: the UI sat on the
    /// stock near-white primary until the playing track changed. Comparing
    /// against the stored accent keeps this a no-op (and skips the window
    /// refresh) on the ticks where nothing was wiped.
    fn restore_adaptive_accent(&self, cx: &mut Context<Self>) {
        if let Some(accent) = self.adaptive_accent
            && cx.theme().primary != accent
        {
            crate::ui::apply_adaptive_accent(cx, accent);
        }
    }

    /// Apply an extracted accent, or clear the remembered cover key so the next
    /// player notify retries. Without the reset a single failed fetch pinned the
    /// UI to the previous album's colour until the track changed again.
    async fn apply_or_retry(
        this: gpui::WeakEntity<Self>,
        accent: anyhow::Result<gpui::Hsla>,
        cx: &mut gpui::AsyncApp,
    ) {
        match accent {
            Ok(accent) => {
                let _ = this.update(cx, |view, _| view.adaptive_accent = Some(accent));
                let _ = cx.update(|cx| crate::ui::apply_adaptive_accent(cx, accent));
            }
            Err(_) => {
                let _ = this.update(cx, |view, _| view.adaptive_cover = None);
            }
        }
    }

    /// Drop the retained catalog views so the next visit rebuilds and refetches
    /// them. Call whenever what they'd fetch changes — connect/disconnect or a
    /// library-selection change — since they never reload on their own.
    fn invalidate_catalog_views(&mut self) {
        self.albums_view = None;
        self.artists_view = None;
        self.recent_view = None;
        self.search_stale = true;
    }

    /// Whether the page showing is one of the listings `invalidate_catalog_views`
    /// drops — i.e. one that can be replaced by re-navigating to `self.section`.
    /// A detail page keeps the section it was opened from, so this is the only
    /// thing that tells the two apart.
    fn on_catalog_page(&self) -> bool {
        matches!(
            self.content,
            Some(
                Content::Albums(_)
                    | Content::Artists(_)
                    | Content::Recent(_)
                    | Content::LocalMusic(_)
            )
        )
    }

    /// Re-apply the library selection to a detail page in place.
    ///
    /// The artist page is the only one the selection reaches — `getArtist`
    /// takes no `musicFolderId`, so the filtering happens client-side and has
    /// to be redone — and the rest depend on an id the selection cannot change.
    fn reload_content_libraries(&mut self, cx: &mut Context<Self>) {
        if let Some(Content::ArtistDetail(view)) = &self.content {
            let view = view.clone();
            view.update(cx, |v, cx| v.reload_libraries(cx));
        }
    }

    /// Tell the retained catalog views a client exists now. They fetch once at
    /// construction and never again on their own, so a view built during the
    /// pre-connect window would otherwise sit on its cached rows forever.
    fn resume_catalog_views(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.albums_view.clone() {
            view.update(cx, |v, cx| v.client_ready(cx));
        }
        if let Some(view) = self.artists_view.clone() {
            view.update(cx, |v, cx| v.client_ready(cx));
        }
    }

    /// Open the configured start page if nothing is showing yet.
    ///
    /// Called once at construction *and* from the session observer: the connect
    /// is async, so waiting for the observer to fire left the window empty for
    /// as long as the ping took. Gated on a configured server or local dirs —
    /// with neither, `render` shows the setup wizard instead.
    fn open_default_page(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.content.is_some() {
            return;
        }
        let s = self.session.read(cx);
        let has_local = !s.settings.local_music_dirs.is_empty();
        let has_server = s.settings.server.is_some();
        if !has_local && !has_server {
            return;
        }
        let start = if has_local && !has_server {
            NavSection::LocalMusic
        } else {
            match s.settings.default_page {
                DefaultPage::Albums => NavSection::Albums,
                DefaultPage::Artists => NavSection::Artists,
                DefaultPage::Favorites => NavSection::Favorites,
                DefaultPage::Recent => NavSection::Recent,
                DefaultPage::Radio => NavSection::Radio,
            }
        };
        self.navigate(start, window, cx);
    }

    fn navigate(
        &mut self,
        section: NavSection,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.vi_clear_cursors(cx);
        self.current_entry = Some(NavEntry::Section(section));
        self.section = Some(section);
        self.active_playlist = None;
        self.content = Some(match section {
            // Reused across visits: subscribe only on first construction,
            // otherwise every switch would stack another event handler.
            NavSection::Albums => Content::Albums(match self.albums_view.clone() {
                Some(view) => view,
                None => {
                    let view = cx.new(|cx| {
                        AlbumsView::new(
                            self.session.clone(),
                            self.player.clone(),
                            self.playlists.clone(),
                            self.library_db.clone(),
                            cx,
                        )
                    });
                    cx.subscribe(&view, |this: &mut Self, _, event, cx| match event {
                        AlbumsEvent::OpenAlbum(id) => this.open_album(id.clone(), cx),
                        AlbumsEvent::OpenArtist(id) => this.open_artist(id.clone(), cx),
                        AlbumsEvent::OpenLidarrAlbum(id) => this.open_lidarr_album(*id, cx),
                    })
                    .detach();
                    self.albums_view = Some(view.clone());
                    view
                }
            }),
            NavSection::Artists => Content::Artists(match self.artists_view.clone() {
                Some(view) => view,
                None => {
                    let view = cx.new(|cx| {
                        ArtistsView::new(self.session.clone(), self.library_db.clone(), cx)
                    });
                    cx.subscribe(&view, |this: &mut Self, _, event, cx| {
                        let ArtistsEvent::OpenArtist(id) = event;
                        this.open_artist(id.clone(), cx);
                    })
                    .detach();
                    self.artists_view = Some(view.clone());
                    view
                }
            }),
            NavSection::Favorites => {
                let view =
                    cx.new(|cx| FavoritesView::new(self.session.clone(), self.player.clone(), cx));
                cx.subscribe(&view, |this: &mut Self, _, event, cx| match event {
                    FavoritesEvent::OpenAlbum(id) => this.open_album(id.clone(), cx),
                    FavoritesEvent::OpenArtist(id) => this.open_artist(id.clone(), cx),
                })
                .detach();
                Content::Favorites(view)
            }
            NavSection::Recent => Content::Recent(match self.recent_view.clone() {
                Some(view) => view,
                None => {
                    let view =
                        cx.new(|cx| RecentView::new(self.player.clone(), self.session.clone(), cx));
                    self.recent_view = Some(view.clone());
                    view
                }
            }),
            NavSection::Search => {
                let Some(window) = window else {
                    return; // the query field needs a window to be built in
                };
                // The query is carried in rather than passed as an argument:
                // `navigate` is also how the sidebar row and `:search` reach
                // this page, and those arrive with nothing typed.
                let query = self.pending_search_query.take().unwrap_or_default();
                if let Some(view) = self.search_view.clone() {
                    let stale = std::mem::take(&mut self.search_stale);
                    view.update(cx, |v, cx| {
                        if let Some((genre, kind)) = self.pending_search_genre.take() {
                            v.show_genre(genre, kind, window, cx);
                            return;
                        }
                        v.revisit(stale, cx);
                        // Something typed in the palette is a new question;
                        // nothing typed (sidebar, `:search`, an empty palette)
                        // comes back to the last one.
                        if !query.is_empty() {
                            v.set_query(query, window, cx);
                            v.focus_query(window, cx);
                        }
                    });
                    self.content = Some(Content::Search(view));
                    cx.notify();
                    return;
                }
                self.search_stale = false;
                let view = cx.new(|cx| {
                    AdvancedSearchView::new(
                        self.session.clone(),
                        self.player.clone(),
                        self.library_db.clone(),
                        query,
                        window,
                        cx,
                    )
                });
                cx.subscribe(&view, |this: &mut Self, _, event, cx| match event {
                    AdvancedSearchEvent::OpenAlbum(id) => this.open_album(id.clone(), cx),
                    AdvancedSearchEvent::OpenLocalAlbum(id) => {
                        this.open_local_album(id.clone(), cx)
                    }
                    AdvancedSearchEvent::OpenArtist(id) => this.open_artist(id.clone(), cx),
                    AdvancedSearchEvent::OpenLidarr(hit) => this.open_lidarr_hit(hit.clone(), cx),
                })
                .detach();
                if let Some((genre, kind)) = self.pending_search_genre.take() {
                    // Opened by a genre chip: the list is the answer, so the
                    // query field is left unfocused (vi keys walk the rows).
                    view.update(cx, |v, cx| v.show_genre(genre, kind, window, cx));
                } else {
                    // A page whose whole point is a query field starts with the
                    // cursor in it; reaching it from the palette especially,
                    // where the user was already typing.
                    view.update(cx, |v, cx| v.focus_query(window, cx));
                }
                self.search_view = Some(view.clone());
                Content::Search(view)
            }
            NavSection::Playlists => {
                let Some(window) = window else {
                    return; // its events open pages that build text fields
                };
                let view = cx
                    .new(|cx| PlaylistsView::new(self.session.clone(), self.playlists.clone(), cx));
                cx.subscribe_in(
                    &view,
                    window,
                    |this: &mut Self, _, event, window, cx| match event {
                        PlaylistsViewEvent::Open(id) => this.open_playlist(id.clone(), window, cx),
                        PlaylistsViewEvent::New => this.open_new_playlist(window, cx),
                    },
                )
                .detach();
                Content::Playlists(view)
            }
            NavSection::Radio => {
                let Some(window) = window else {
                    return; // radio's add-station form needs a window
                };
                let view = cx.new(|cx| {
                    RadioView::new(
                        self.radio.clone(),
                        self.player.clone(),
                        self.session.clone(),
                        window,
                        cx,
                    )
                });
                Content::Radio(view)
            }
            NavSection::Lidarr => {
                let view = cx.new(|cx| LidarrView::new(self.session.clone(), cx));
                cx.subscribe(&view, |this: &mut Self, _, event, cx| {
                    let LidarrEvent::OpenAlbum(id) = event;
                    this.open_lidarr_album(*id, cx);
                })
                .detach();
                Content::Lidarr(view)
            }
            NavSection::LocalMusic => {
                let view = cx.new(|cx| {
                    LocalMusicView::new(
                        self.session.clone(),
                        self.library_db.clone(),
                        self.player.clone(),
                        cx,
                    )
                });
                cx.subscribe(&view, |this: &mut Self, _, event, cx| {
                    let LocalMusicEvent::OpenAlbum(id) = event;
                    this.open_local_album(id.clone(), cx);
                })
                .detach();
                Content::LocalMusic(view)
            }
            NavSection::Settings => {
                let Some(window) = window else {
                    return;
                };
                let view = cx.new(|cx| {
                    SettingsView::new(
                        self.session.clone(),
                        self.player.clone(),
                        self.library_db.clone(),
                        self.jobs.clone(),
                        window,
                        cx,
                    )
                });
                Content::Settings(view)
            }
        });
        cx.notify();
    }

    fn push_history(&mut self) {
        if self.in_history_restore {
            return;
        }
        if let Some(entry) = self.current_entry.clone() {
            self.history.push(entry);
            self.forward_stack.clear();
        }
    }

    /// Open the full-page search, carrying whatever was typed in the palette.
    ///
    /// The page is kept across visits (`search_view`); a non-empty query
    /// replaces the one it shows, filters stay.
    fn open_advanced_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_search_query = Some(query);
        self.navigate_push(NavSection::Search, window, cx);
    }

    /// Open the search page on the `kind` rows tagged `genre` — a genre
    /// chip's click, through `advanced_search::GenreSearchRequest`. Pushed like
    /// `open_advanced_search`, so Back returns to the chip's page.
    fn open_genre_search(
        &mut self,
        genre: String,
        kind: crate::services::advanced_search::SearchKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_search_query = None;
        self.pending_search_genre = Some((genre, kind));
        self.navigate_push(NavSection::Search, window, cx);
    }

    fn navigate_push(&mut self, section: NavSection, window: &mut Window, cx: &mut Context<Self>) {
        self.push_history();
        self.navigate(section, Some(window), cx);
    }

    fn nav_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prev) = self.history.pop() else {
            return;
        };
        if let Some(current) = self.current_entry.take() {
            self.forward_stack.push(current);
        }
        self.restore_entry(prev, window, cx);
    }

    fn nav_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.forward_stack.pop() else {
            return;
        };
        if let Some(current) = self.current_entry.take() {
            self.history.push(current);
        }
        self.restore_entry(next, window, cx);
    }

    /// Back/forward history buttons drawn above the content area.
    ///
    /// Purely a second way in to `nav_back`/`nav_forward` — the mouse's
    /// navigation buttons and the `[`/`]` keys stay wired whether or not this
    /// row is shown, so hiding it costs no navigation.
    fn render_nav_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward_stack.is_empty();
        h_flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .pt_2()
            .child(
                Button::new("nav-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .tooltip("Back")
                    .disabled(!can_back)
                    .on_click(cx.listener(|this, _, window, cx| this.nav_back(window, cx))),
            )
            .child(
                Button::new("nav-forward")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowRight))
                    .tooltip("Forward")
                    .disabled(!can_forward)
                    .on_click(cx.listener(|this, _, window, cx| this.nav_forward(window, cx))),
            )
    }

    fn restore_entry(&mut self, entry: NavEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.in_history_restore = true;
        self.current_entry = Some(entry.clone());
        match entry {
            NavEntry::Section(section) => self.navigate(section, Some(window), cx),
            NavEntry::Album(id) => self.open_album(id, cx),
            NavEntry::LocalAlbum(id) => self.open_local_album(id, cx),
            NavEntry::LocalArtist(id) => self.open_local_artist(id, cx),
            NavEntry::Artist(id) => self.open_artist(id, cx),
            NavEntry::Playlist(id) => self.open_playlist(id, window, cx),
            NavEntry::LidarrAlbum(id) => self.open_lidarr_album(id, cx),
            NavEntry::LidarrAdd(hit) => self.open_lidarr_add(hit, cx),
            NavEntry::LidarrArtist(id) => self.open_lidarr_artist(id, false, cx),
        }
        self.in_history_restore = false;
    }

    fn open_album(&mut self, id: String, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::Album(id.clone()));
        let view = cx.new(|cx| {
            AlbumDetailView::new(
                self.session.clone(),
                self.player.clone(),
                self.playlists.clone(),
                self.library_db.clone(),
                id,
                cx,
            )
        });
        cx.subscribe(&view, |this: &mut Self, _, event, cx| match event {
            AlbumDetailEvent::OpenArtist(id) => this.open_artist(id.clone(), cx),
            AlbumDetailEvent::ChangeRelease { artists, title } => {
                this.open_release_picker(artists.clone(), title.clone(), cx)
            }
        })
        .detach();
        self.content = Some(Content::AlbumDetail(view));
        cx.notify();
    }

    /// Open an album from a song's `album_id`, which for a local track is a
    /// local album key (`local:album:…`) rather than a server id.
    fn open_any_album(&mut self, id: String, cx: &mut Context<Self>) {
        if id.starts_with("local:") {
            self.open_local_album(id, cx);
        } else {
            self.open_album(id, cx);
        }
    }

    /// [`Self::open_any_album`] for artists (`local:artist:…`).
    fn open_any_artist(&mut self, id: String, cx: &mut Context<Self>) {
        if id.starts_with("local:") {
            self.open_local_artist(id, cx);
        } else {
            self.open_artist(id, cx);
        }
    }

    fn open_local_album(&mut self, id: String, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::LocalAlbum(id.clone()));
        let view = cx.new(|cx| {
            LocalAlbumDetailView::new(
                self.library_db.clone(),
                self.player.clone(),
                self.session.clone(),
                id,
                cx,
            )
        });
        self.content = Some(Content::LocalAlbumDetail(view));
        cx.notify();
    }

    fn open_local_artist(&mut self, id: String, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::LocalArtist(id.clone()));
        let view = cx.new(|cx| {
            LocalArtistDetailView::new(
                self.library_db.clone(),
                self.player.clone(),
                self.session.clone(),
                id,
                cx,
            )
        });
        cx.subscribe(&view, |this: &mut Self, _, event, cx| {
            let LocalArtistEvent::OpenAlbum(id) = event;
            this.open_local_album(id.clone(), cx);
        })
        .detach();
        self.content = Some(Content::LocalArtistDetail(view));
        cx.notify();
    }

    fn open_artist(&mut self, id: String, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::Artist(id.clone()));
        let view = cx.new(|cx| {
            ArtistDetailView::new(
                self.session.clone(),
                self.player.clone(),
                self.library_db.clone(),
                id,
                cx,
            )
        });
        cx.subscribe(&view, |this: &mut Self, _, event, cx| match event {
            ArtistDetailEvent::OpenAlbum(id) => this.open_album(id.clone(), cx),
            ArtistDetailEvent::OpenLidarrAlbum(id) => this.open_lidarr_album(*id, cx),
        })
        .detach();
        self.content = Some(Content::ArtistDetail(view));
        cx.notify();
    }

    fn open_lidarr_album(&mut self, id: i64, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::LidarrAlbum(id));
        let view = cx.new(|cx| LidarrAlbumView::new(self.session.clone(), id, cx));
        cx.subscribe(&view, |this: &mut Self, _, event, cx| {
            let LidarrAlbumEvent::OpenArtist(id) = event;
            this.open_lidarr_artist(*id, false, cx);
        })
        .detach();
        self.content = Some(Content::LidarrAlbum(view));
        cx.notify();
    }

    /// `fresh`: just added, so the page waits for Lidarr's discography.
    fn open_lidarr_artist(&mut self, id: i64, fresh: bool, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::LidarrArtist(id));
        let view = cx.new(|cx| LidarrArtistView::new(self.session.clone(), id, fresh, cx));
        cx.subscribe(&view, |this: &mut Self, _, event, cx| {
            let LidarrArtistEvent::OpenAlbum(id) = event;
            this.open_lidarr_album(*id, cx);
        })
        .detach();
        self.content = Some(Content::LidarrArtist(view));
        cx.notify();
    }

    /// A palette Lidarr hit: an album Lidarr has already opens its page,
    /// anything else the add page.
    fn open_lidarr_hit(&mut self, hit: LidarrHit, cx: &mut Context<Self>) {
        match &hit {
            LidarrHit::Album(album) if album.item.in_lidarr() => {
                self.open_lidarr_album(album.item.id, cx)
            }
            LidarrHit::Artist(artist) if artist.item.in_lidarr() => {
                self.open_lidarr_artist(artist.item.id, false, cx)
            }
            _ => self.open_lidarr_add(hit, cx),
        }
    }

    fn open_lidarr_add(&mut self, hit: LidarrHit, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::LidarrAdd(hit.clone()));
        let view = cx.new(|cx| LidarrAddView::new(self.session.clone(), hit, cx));
        cx.subscribe(&view, |this: &mut Self, _, event, cx| {
            // What was added replaces its add page in history: going back
            // to a form for something Lidarr now has would offer it again.
            this.current_entry = None;
            match event {
                LidarrAddEvent::OpenAlbum(id) => this.open_lidarr_album(*id, cx),
                LidarrAddEvent::OpenArtist(id) => this.open_lidarr_artist(*id, true, cx),
            }
        })
        .detach();
        self.content = Some(Content::LidarrAdd(view));
        cx.notify();
    }

    fn open_playlist(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.push_history();
        self.current_entry = Some(NavEntry::Playlist(id.clone()));
        self.section = None;
        self.active_playlist = Some(id.clone());
        let view = cx.new(|cx| {
            PlaylistDetailView::new(
                self.session.clone(),
                self.player.clone(),
                self.playlists.clone(),
                id,
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &view,
            window,
            |this: &mut Self, _, event, window, cx| match event {
                PlaylistDetailEvent::Deleted => {
                    this.navigate(NavSection::Playlists, Some(window), cx)
                }
                PlaylistDetailEvent::OpenAlbum(id) => this.open_any_album(id.clone(), cx),
                PlaylistDetailEvent::OpenArtist(id) => this.open_any_artist(id.clone(), cx),
            },
        )
        .detach();
        self.content = Some(Content::Playlist(view));
        cx.notify();
    }

    fn open_new_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_pl_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.new_pl_desc
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.new_playlist_open = true;
        self.new_pl_name.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn submit_new_playlist(&mut self, cx: &mut Context<Self>) {
        let name = self.new_pl_name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let desc = self.new_pl_desc.read(cx).value().trim().to_string();
        let description = (!desc.is_empty()).then_some(desc);
        self.playlists
            .update(cx, |p, cx| p.create(name, description, Vec::new(), cx));
        self.new_playlist_open = false;
        cx.notify();
    }

    fn cancel_new_playlist(&mut self, cx: &mut Context<Self>) {
        self.new_playlist_open = false;
        cx.notify();
    }

    /// Show the details dialog for `song` straight away from what the caller
    /// holds, then fill in what it lacks: the whole `getSong` record for a
    /// server track (a cached or queued copy may be thin), every tag in the
    /// file for a local one.
    fn open_song_info(&mut self, song: subsonic::Song, cx: &mut Context<Self>) {
        let generation = self.song_info.as_ref().map_or(0, |i| i.generation) + 1;
        let local_path = song.local_path.clone();
        let client = self.session.read(cx).client.clone();
        let id = song.id.clone();
        let loading = local_path.is_some() || client.is_some();
        let cover = song_info_cover(&song);
        let missing_cover = match (&cover, local_path.is_some(), &client) {
            (SongCover::Fetch(id, key), false, Some(client)) => {
                Some((client.clone(), id.clone(), key.clone()))
            }
            _ => None,
        };
        let mut info = crate::ui::song_info::SongInfo::new(song, loading, generation);
        if let SongCover::Cached(path) = cover {
            info.cover = Some(path);
        }
        self.song_info = Some(info);
        self.song_info_open = true;
        cx.notify();

        if let Some((client, cover_id, key)) = missing_cover {
            cx.spawn(async move |this, cx| {
                let fetched = artwork::fetch_as(client, cover_id, key, SONG_INFO_COVER_PX).await;
                let _ = this.update(cx, |this, cx| {
                    if let (Ok(path), Some(info)) = (fetched, this.song_info.as_mut())
                        && info.generation == generation
                    {
                        info.cover = Some(path);
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        if let Some(path) = local_path {
            cx.spawn(async move |this, cx| {
                let tags =
                    runtime::spawn_blocking_io(move || crate::ui::song_info::read_file_tags(&path))
                        .await;
                if let Err(e) = &tags {
                    tracing::warn!("song details: reading tags failed: {e:#}");
                }
                let _ = this.update(cx, |this, cx| {
                    if let Some(info) = this.song_info.as_mut()
                        && info.generation == generation
                    {
                        info.file_tags = tags.ok();
                        info.loading = false;
                        cx.notify();
                    }
                });
            })
            .detach();
            self.load_song_credits(generation, cx);
        } else if let Some(client) = client {
            cx.spawn(async move |this, cx| {
                let fresh = runtime::spawn_io(async move {
                    client.get_song(&id).await.map_err(anyhow::Error::from)
                })
                .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(info) = this.song_info.as_mut()
                        && info.generation == generation
                    {
                        // A failure keeps what was already shown.
                        if let Ok(song) = fresh {
                            info.song = song;
                        }
                        info.loading = false;
                        cx.notify();
                    }
                    // Credits are asked of the full record, not a thin copy.
                    this.load_song_credits(generation, cx);
                });
            })
            .detach();
        } else {
            self.load_song_credits(generation, cx);
        }
    }

    /// Fill the details dialog's Credits tab: ask Genius (when on), then tie
    /// every name and related song to the cache's artist and album pages.
    fn load_song_credits(&mut self, generation: u64, cx: &mut Context<Self>) {
        use crate::services::genius;
        use crate::ui::song_info::{GeniusState, related_key};

        let settings = self.session.read(cx).settings.clone();
        let enabled = settings.genius_credits;
        let Some(info) = self
            .song_info
            .as_mut()
            .filter(|i| i.generation == generation)
        else {
            return;
        };
        let song = info.song.clone();
        info.genius = if enabled {
            GeniusState::Loading(Instant::now())
        } else {
            GeniusState::Off
        };
        info.token_rejected = None;
        info.genius_blocked = false;
        cx.notify();
        if enabled {
            // Grey the placeholder in once it has been waiting a moment.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::ui::PLACEHOLDER_DELAY)
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }

        let db = self.library_db.clone();
        cx.spawn(async move |this, cx| {
            let credits = song.credits();
            let answer = if enabled {
                let query = genius::Query {
                    title: song.title.clone(),
                    artists: credits
                        .iter()
                        .filter(|c| c.role == subsonic::CreditRole::Main)
                        .map(|c| c.name.clone())
                        .collect(),
                };
                let fetched = runtime::spawn_io(async move {
                    // The keyring can block; read it off the UI thread.
                    let token = tokio::task::spawn_blocking(move || {
                        crate::config::load_genius_token(&settings)
                    })
                    .await
                    .ok()
                    .flatten()
                    .filter(|t| !t.trim().is_empty());
                    // Without a token nothing is asked.
                    match token {
                        Some(token) => genius::fetch(query, &token).await.map(Some),
                        None => Ok(None),
                    }
                })
                .await;
                Some(fetched)
            } else {
                None
            };

            // Names and related songs to look up in the cache.
            let mut names: Vec<String> = credits.iter().map(|c| c.name.clone()).collect();
            names.extend(song.details.composers().into_iter().map(|(_, n)| n));
            let mut related: Vec<(String, String)> = Vec::new();
            if let Some(Ok(Some(genius::Answer {
                song: Some(found), ..
            }))) = &answer
            {
                names.extend(
                    found
                        .credits
                        .iter()
                        .flat_map(|(_, people)| people.iter().map(|p| p.name.clone())),
                );
                related.extend(
                    found
                        .relations
                        .iter()
                        .flat_map(|r| r.songs.iter().map(|s| (s.title.clone(), s.artist.clone()))),
                );
            }
            let local = song.local_path.is_some();
            let lookups = runtime::spawn_blocking_io(move || {
                let sources: [&str; 2] = if local {
                    ["local", "navidrome"]
                } else {
                    ["navidrome", "local"]
                };
                // Pages take server ids bare and local ones namespaced.
                let page_id = |id: String| -> String {
                    id.strip_prefix("navidrome:artist:")
                        .or_else(|| id.strip_prefix("navidrome:album:"))
                        .map(str::to_string)
                        .unwrap_or(id)
                };
                let mut ids = std::collections::HashMap::new();
                for name in names {
                    let key = subsonic::credits::fold(&name);
                    if ids.contains_key(&key) {
                        continue;
                    }
                    if let Some(id) = sources
                        .iter()
                        .find_map(|src| db.artist_id_by_name(src, &name).ok().flatten())
                    {
                        ids.insert(key, page_id(id));
                    }
                }
                let mut albums = std::collections::HashMap::new();
                for (title, artist) in related {
                    if let Some(id) = sources
                        .iter()
                        .find_map(|src| db.album_for_song(src, &title, &artist).ok().flatten())
                    {
                        albums.insert(related_key(&title, &artist), page_id(id));
                    }
                }
                Ok((ids, albums))
            })
            .await;

            let _ = this.update(cx, |this, cx| {
                let Some(info) = this
                    .song_info
                    .as_mut()
                    .filter(|i| i.generation == generation)
                else {
                    return;
                };
                if let Ok((ids, albums)) = lookups {
                    info.credit_ids = ids;
                    info.related_albums = albums;
                }
                match answer {
                    None => {}
                    Some(Ok(None)) => info.genius = GeniusState::NeedsToken,
                    Some(Ok(Some(a))) => {
                        info.token_rejected = a.token_rejected;
                        info.genius_blocked = a.blocked;
                        info.genius = match a.song {
                            Some(song) => GeniusState::Found(Box::new(song)),
                            // A refused token or a bot check has its own line.
                            None if info.token_rejected.is_some() || a.blocked => GeniusState::Off,
                            None => GeniusState::Missing,
                        };
                    }
                    Some(Err(e)) => {
                        tracing::warn!("genius lookup failed: {e:#}");
                        info.genius = GeniusState::Failed(crate::errors::ErrorNote::new(&e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn song_info_action(
        &mut self,
        action: crate::ui::song_info::SongInfoAction,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::song_info::SongInfoAction;
        match action {
            SongInfoAction::Close => self.close_song_info(cx),
            SongInfoAction::Tab(tab) => {
                if let Some(info) = self.song_info.as_mut() {
                    info.tab = tab;
                    cx.notify();
                }
            }
            SongInfoAction::OpenArtist(id) => {
                self.close_song_info(cx);
                self.open_any_artist(id, cx);
            }
            SongInfoAction::OpenAlbum(id) => {
                self.close_song_info(cx);
                self.open_any_album(id, cx);
            }
            SongInfoAction::OpenGenre(genre) => {
                self.close_song_info(cx);
                crate::ui::advanced_search::open_genre(
                    genre,
                    crate::services::advanced_search::SearchKind::Albums,
                    cx,
                );
            }
            SongInfoAction::ToggleAbout => {
                if let Some(info) = self.song_info.as_mut() {
                    info.about_expanded = !info.about_expanded;
                    cx.notify();
                }
            }
            SongInfoAction::RetryGenius => {
                if let Some(generation) = self.song_info.as_ref().map(|i| i.generation) {
                    self.load_song_credits(generation, cx);
                }
            }
        }
    }

    /// Flip the details dialog between Credits and Details (Tab, `[`, `]`).
    fn toggle_song_info_tab(&mut self, cx: &mut Context<Self>) {
        use crate::ui::song_info::{SongInfoAction, SongInfoTab};
        let next = match self.song_info.as_ref().map(|i| i.tab) {
            Some(SongInfoTab::Credits) => SongInfoTab::Details,
            _ => SongInfoTab::Credits,
        };
        self.song_info_action(SongInfoAction::Tab(next), cx);
    }

    fn close_song_info(&mut self, cx: &mut Context<Self>) {
        self.song_info_open = false;
        cx.notify();
    }

    fn open_release_picker(&mut self, artists: Vec<String>, title: String, cx: &mut Context<Self>) {
        use crate::ui::lidarr_release::{self, ReleasePickerEvent};
        let picker = lidarr_release::open(artists, title, cx);
        cx.subscribe(&picker, |this: &mut Self, _, event, cx| {
            let ReleasePickerEvent::OpenLidarrAlbum(id) = event;
            this.close_release_picker(cx);
            this.open_lidarr_album(*id, cx);
        })
        .detach();
        // Drawn by this view, so its changes repaint this view.
        cx.observe(&picker, |_, _, cx| cx.notify()).detach();
        self.release_picker = Some(picker);
        self.release_picker_open = true;
        cx.notify();
    }

    fn close_release_picker(&mut self, cx: &mut Context<Self>) {
        self.release_picker_open = false;
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Vi-mode handling
    // ------------------------------------------------------------------

    fn sync_vi_mode(&mut self, vi_mode: bool, cx: &mut Context<Self>) {
        let was = self.vi_enabled;
        self.vi_enabled = vi_mode;
        if !self.vi_enabled {
            self.mode = KeyboardMode::Normal;
            if was {
                self.vi_clear_cursors(cx);
            }
        }
    }

    /// The sidebar j/k target list for this frame's shape (collapsed rail vs.
    /// expanded with playlists).
    fn current_sidebar_targets(&self, cx: &App) -> Vec<SidebarFocus> {
        let playlists: Vec<(String, String)> = self
            .playlists
            .read(cx)
            .playlists
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let lidarr = crate::state::lidarr::lidarr(cx).read(cx).enabled();
        sidebar_targets(self.sidebar_collapsed, lidarr, &playlists)
    }

    fn sidebar_select_next(&mut self, cx: &mut Context<Self>) {
        let len = self.current_sidebar_targets(cx).len();
        if len == 0 {
            self.vi_selected = 0;
            return;
        }
        self.vi_selected = (self.vi_selected + 1) % len;
        self.sync_rail_playlists(cx);
    }

    fn sidebar_select_prev(&mut self, cx: &mut Context<Self>) {
        let len = self.current_sidebar_targets(cx).len();
        if len == 0 {
            self.vi_selected = 0;
            return;
        }
        self.vi_selected = if self.vi_selected == 0 {
            len - 1
        } else {
            self.vi_selected - 1
        };
        self.sync_rail_playlists(cx);
    }

    /// Show the folded rail's playlist dropdown while the cursor is inside it.
    ///
    /// Collapsed there are no playlist rows to mark, so the dropdown standing
    /// in for them is what the cursor is walking; it opens on the way in and
    /// closes on the way out. Nothing happens while the sidebar is expanded,
    /// where the rows are on screen already.
    fn sync_rail_playlists(&mut self, cx: &mut Context<Self>) {
        let on_playlist = matches!(
            self.current_sidebar_targets(cx).get(self.vi_selected),
            Some(SidebarFocus::Playlist(_))
        );
        self.rail_playlists_open = self.sidebar_collapsed && on_playlist;
    }

    fn content_vi_move(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Artists(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::ArtistDetail(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::AlbumDetail(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Favorites(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::LocalAlbumDetail(v)) => {
                v.update(cx, |v, cx| v.vi_move(delta, window, cx))
            }
            Some(Content::LocalArtistDetail(v)) => {
                v.update(cx, |v, cx| v.vi_move(delta, window, cx))
            }
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Playlists(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Radio(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Settings(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Recent(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::LocalMusic(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::Lidarr(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::LidarrAlbum(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::LidarrAdd(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            Some(Content::LidarrArtist(v)) => v.update(cx, |v, cx| v.vi_move(delta, window, cx)),
            None => {}
        }
    }

    /// Enter: open/play the focused item in the content region.
    fn content_vi_activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Artists(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::ArtistDetail(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::AlbumDetail(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Favorites(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LocalAlbumDetail(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LocalArtistDetail(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Playlists(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Radio(v)) => v.update(cx, |v, cx| v.vi_activate(window, cx)),
            Some(Content::Settings(v)) => v.update(cx, |v, cx| v.vi_activate(window, cx)),
            Some(Content::Recent(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LocalMusic(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::Lidarr(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LidarrAlbum(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LidarrAdd(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            Some(Content::LidarrArtist(v)) => v.update(cx, |v, cx| v.vi_activate(cx)),
            None => {}
        }
    }

    fn content_vi_play(&mut self, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::AlbumDetail(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::Favorites(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::LocalAlbumDetail(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::LocalArtistDetail(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            Some(Content::LocalMusic(v)) => v.update(cx, |v, cx| v.vi_play(cx)),
            _ => {}
        }
    }

    fn content_vi_shuffle(&mut self, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::AlbumDetail(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::Favorites(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::LocalAlbumDetail(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::LocalArtistDetail(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            Some(Content::LocalMusic(v)) => v.update(cx, |v, cx| v.vi_shuffle(cx)),
            _ => {}
        }
    }

    fn toggle_fullscreen(&mut self, cx: &mut Context<Self>) {
        if self.show_fullscreen {
            self.fullscreen.update(cx, |f, cx| f.begin_close(cx));
        } else {
            self.show_fullscreen = true;
            self.fullscreen.update(cx, |f, cx| f.reset_for_open(cx));
        }
        cx.notify();
    }

    /// `i` on a content page with its own text field: focus that field.
    fn content_vi_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_insert(window, cx)),
            Some(Content::Radio(v)) => v.update(cx, |v, cx| v.vi_insert(window, cx)),
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_insert(window, cx)),
            Some(Content::Settings(v)) => v.update(cx, |v, cx| v.vi_insert(window, cx)),
            _ => {}
        }
    }

    /// Cycle the album filter tab or the Settings sections (`[`/`]`).
    fn content_vi_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_tab(delta, cx)),
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_tab(delta, cx)),
            Some(Content::Playlists(v)) => v.update(cx, |v, cx| v.vi_tab(delta, cx)),
            Some(Content::Settings(v)) => v.update(cx, |v, cx| v.vi_tab(delta, window, cx)),
            _ => {}
        }
    }

    /// Forget the per-view vi cursor when the mode is turned off, so no
    /// stale highlight survives a settings toggle.
    fn vi_clear_cursors(&mut self, cx: &mut Context<Self>) {
        // The folded rail's dropdown is a cursor of sorts as well: only vi mode
        // opens it from the keyboard, so it must not be left hanging over the
        // rail once the mode is gone.
        self.rail_playlists_open = false;
        match &self.content {
            Some(Content::Albums(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Artists(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Search(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::ArtistDetail(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::AlbumDetail(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Favorites(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LocalAlbumDetail(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LocalArtistDetail(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Playlist(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Playlists(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Radio(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Settings(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Recent(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LocalMusic(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::Lidarr(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LidarrAlbum(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LidarrAdd(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            Some(Content::LidarrArtist(v)) => v.update(cx, |v, cx| v.vi_clear(cx)),
            None => {}
        }
    }

    fn sidebar_activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .current_sidebar_targets(cx)
            .get(self.vi_selected)
            .cloned()
        else {
            return;
        };
        match target {
            SidebarFocus::Section(section) => self.navigate_push(section, window, cx),
            SidebarFocus::Playlist(id) => {
                // The pick is made; the dropdown has served its purpose, same
                // as when one of its rows is clicked.
                self.rail_playlists_open = false;
                self.open_playlist(id, window, cx);
            }
            SidebarFocus::Refresh => self.refresh_library(window, cx),
        }
    }

    /// Whether a text field is taking the keys, so the vi shortcuts must not.
    ///
    /// In insert mode the focused thing is a field a view put the cursor in, so
    /// anything holding focus other than this view's own handle counts.
    ///
    /// Normal mode cannot use that test: gpui-component's buttons are focusable
    /// and gpui focuses anything with a tracked handle on mouse-down, so "focus
    /// is not mine" would read as "the user is typing" from the first button
    /// click onwards and j/k would go dead for the rest of the session. Every
    /// field is therefore asked directly — reachable in normal mode by clicking
    /// into it, which is how a space ends up wanted rather than a shortcut.
    fn vi_typing(&self, window: &Window, cx: &App) -> bool {
        if self.mode == KeyboardMode::Insert {
            return window
                .focused(cx)
                .is_some_and(|focused| focused != self.focus_handle);
        }
        let mine = [
            &self.new_pl_name,
            &self.new_pl_desc,
            &self.cmd_input,
            &self.setup_server_url,
            &self.setup_username,
            &self.setup_password,
            &self.setup_dir_input,
        ];
        if mine
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
        {
            return true;
        }
        self.search_bar.read(cx).is_typing(window, cx)
            || self.player_bar.read(cx).is_typing()
            || self.content_typing(window, cx)
    }

    /// The current page's own text fields, for `vi_typing`. Only the three
    /// views that have any are listed.
    fn content_typing(&self, window: &Window, cx: &App) -> bool {
        match &self.content {
            Some(Content::Search(v)) => v.read(cx).is_typing(window, cx),
            Some(Content::Settings(v)) => v.read(cx).is_typing(window, cx),
            Some(Content::Radio(v)) => v.read(cx).is_typing(window, cx),
            Some(Content::Playlist(v)) => v.read(cx).is_typing(window, cx),
            _ => false,
        }
    }

    fn handle_vi_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
        is_text_input: bool,
    ) {
        match self.mode {
            KeyboardMode::Normal => self.handle_vi_normal(event, window, cx, is_text_input),
            KeyboardMode::Insert => self.handle_vi_insert(event, window, cx, is_text_input),
            KeyboardMode::Command => self.handle_vi_command(event, window, cx),
        }
    }

    fn handle_vi_normal(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
        is_text_input: bool,
    ) {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        // A focused query box owns the keyboard: every one of these shortcuts
        // is a printable character, and claiming the key here also swallows it
        // (gpui only inserts text for a keystroke nothing else took). Escape is
        // the exception, since dismissing the box is how the shortcuts return.
        if is_text_input && key != "escape" {
            return;
        }
        // Shift+/ → "?" help toggle (some layouts report "/" with shift)
        if !ctrl && key == "/" && event.keystroke.modifiers.shift {
            self.show_vi_help = !self.show_vi_help;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        match (ctrl, key) {
            // Region switching (vim-window style)
            (true, "h") => {
                self.focus_region = FocusRegion::Sidebar;
                self.sync_rail_playlists(cx);
                cx.notify();
                cx.stop_propagation();
            }
            (true, "j") => {
                self.focus_region = FocusRegion::PlayerBar;
                cx.notify();
                cx.stop_propagation();
            }
            (true, "k") | (true, "l") => {
                self.focus_region = FocusRegion::Content;
                cx.notify();
                cx.stop_propagation();
            }
            // j/k dispatch by current region
            (false, "j") => match self.focus_region {
                FocusRegion::Sidebar => {
                    self.sidebar_select_next(cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                FocusRegion::Content => {
                    self.content_vi_move(1, window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                FocusRegion::PlayerBar => {
                    self.player.update(cx, |p, cx| p.next(cx));
                    cx.stop_propagation();
                }
            },
            (false, "k") => match self.focus_region {
                FocusRegion::Sidebar => {
                    self.sidebar_select_prev(cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                FocusRegion::Content => {
                    self.content_vi_move(-1, window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                FocusRegion::PlayerBar => {
                    self.player.update(cx, |p, cx| p.previous(cx));
                    cx.stop_propagation();
                }
            },
            // h/l seek in the player bar, history elsewhere.
            (false, "h") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, _| {
                    p.seek(p.position.saturating_sub(Duration::from_secs(5)));
                });
                cx.stop_propagation();
            }
            (false, "l") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, _| {
                    let position = p.position.saturating_add(Duration::from_secs(5));
                    p.seek(
                        p.duration
                            .map_or(position, |duration| position.min(duration)),
                    );
                });
                cx.stop_propagation();
            }
            (false, "h") => {
                self.nav_back(window, cx);
                cx.stop_propagation();
            }
            (false, "l") => {
                self.nav_forward(window, cx);
                cx.stop_propagation();
            }
            // Enter dispatches by region
            (false, "enter") => match self.focus_region {
                FocusRegion::Sidebar => {
                    self.sidebar_activate(window, cx);
                    cx.stop_propagation();
                }
                FocusRegion::Content => {
                    self.content_vi_activate(window, cx);
                    cx.stop_propagation();
                }
                FocusRegion::PlayerBar => {}
            },
            (false, "p") if self.focus_region == FocusRegion::Content => {
                self.content_vi_play(cx);
                cx.stop_propagation();
            }
            (false, "s") if self.focus_region == FocusRegion::Content => {
                self.content_vi_shuffle(cx);
                cx.stop_propagation();
            }
            (false, "s") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, cx| p.toggle_shuffle(cx));
                cx.stop_propagation();
            }
            (false, "r") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, cx| p.cycle_repeat(cx));
                cx.stop_propagation();
            }
            (false, "m") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, cx| p.toggle_mute(cx));
                cx.stop_propagation();
            }
            (false, "+") | (false, "=")
                if self.focus_region == FocusRegion::PlayerBar
                    && (key == "+" || event.keystroke.modifiers.shift) =>
            {
                self.player.update(cx, |p, cx| {
                    p.set_volume((p.volume + 0.05).min(1.0), cx);
                });
                cx.stop_propagation();
            }
            (false, "-") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, cx| {
                    p.set_volume((p.volume - 0.05).max(0.0), cx);
                });
                cx.stop_propagation();
            }
            (false, "0") if self.focus_region == FocusRegion::PlayerBar => {
                self.player.update(cx, |p, _| p.seek(Duration::ZERO));
                cx.stop_propagation();
            }
            (false, "$") | (false, "4")
                if self.focus_region == FocusRegion::PlayerBar
                    && (key == "$" || event.keystroke.modifiers.shift) =>
            {
                self.player.update(cx, |p, _| {
                    if let Some(duration) = p.duration {
                        p.seek(duration);
                    }
                });
                cx.stop_propagation();
            }
            (false, "f") => {
                self.toggle_fullscreen(cx);
                cx.stop_propagation();
            }
            // Media keys
            (false, "space") => {
                if self.focus_region == FocusRegion::PlayerBar {
                    self.player.update(cx, |p, cx| p.toggle_play(cx));
                } else if matches!(self.content, Some(Content::Settings(_))) {
                    self.content_vi_activate(window, cx);
                } else {
                    self.player.update(cx, |p, cx| p.toggle_play(cx));
                }
                cx.stop_propagation();
            }
            (false, "left") => {
                self.player.update(cx, |p, cx| p.previous(cx));
                cx.stop_propagation();
            }
            (false, "right") => {
                self.player.update(cx, |p, cx| p.next(cx));
                cx.stop_propagation();
            }
            // Album filter tabs (new/random/...) in the grid.
            (false, "[") => {
                self.content_vi_tab(-1, window, cx);
                cx.stop_propagation();
            }
            (false, "]") => {
                self.content_vi_tab(1, window, cx);
                cx.stop_propagation();
            }
            (false, "i") => {
                if matches!(self.content, Some(Content::Settings(_) | Content::Radio(_))) {
                    self.content_vi_insert(window, cx);
                }
                self.mode = KeyboardMode::Insert;
                cx.notify();
                cx.stop_propagation();
            }
            (false, ":") => {
                self.mode = KeyboardMode::Command;
                self.cmd_history_cursor = None;
                self.cmd_completion = None;
                self.cmd_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.cmd_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
                cx.stop_propagation();
            }
            (false, "/") => {
                self.search_bar
                    .update(cx, |sb, cx| sb.open_palette(window, cx));
                cx.stop_propagation();
            }
            (false, "?") => {
                self.show_vi_help = !self.show_vi_help;
                cx.notify();
                cx.stop_propagation();
            }
            (false, "escape") => {
                if self.song_info_open {
                    self.close_song_info(cx);
                    cx.stop_propagation();
                } else if self.release_picker_open {
                    self.close_release_picker(cx);
                    cx.stop_propagation();
                } else if let Some(Content::LidarrAlbum(view)) = &self.content
                    && view.update(cx, |view, cx| view.close_dialog(cx))
                {
                    cx.stop_propagation();
                } else if self.show_vi_help {
                    self.show_vi_help = false;
                    cx.notify();
                    cx.stop_propagation();
                } else if self.new_playlist_open {
                    self.cancel_new_playlist(cx);
                    cx.stop_propagation();
                } else if self.show_fullscreen {
                    self.fullscreen.update(cx, |f, cx| f.begin_close(cx));
                    cx.stop_propagation();
                } else if self.search_bar.read(cx).is_palette()
                    || self.search_bar.read(cx).is_open()
                {
                    self.search_bar.update(cx, |sb, cx| sb.dismiss(window, cx));
                    cx.stop_propagation();
                } else if self.close_artist_bio(cx) {
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn handle_vi_insert(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
        is_text_input: bool,
    ) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.mode = KeyboardMode::Normal;
                cx.notify();
                cx.stop_propagation();
            }
            // Media keys still work in insert mode — but not while a field has
            // the keyboard. Space belongs to the text being typed there, and
            // the arrows to its caret.
            "space" if !is_text_input => {
                self.player.update(cx, |p, cx| p.toggle_play(cx));
                cx.stop_propagation();
            }
            "left" if !is_text_input => {
                self.player.update(cx, |p, cx| p.previous(cx));
                cx.stop_propagation();
            }
            "right" if !is_text_input => {
                self.player.update(cx, |p, cx| p.next(cx));
                cx.stop_propagation();
            }
            "f" if !is_text_input => {
                self.toggle_fullscreen(cx);
                cx.stop_propagation();
            }
            "up" if !is_text_input => {
                self.player.update(cx, |p, cx| {
                    p.set_volume((p.volume + 0.05).min(1.0), cx);
                });
                cx.stop_propagation();
            }
            "down" if !is_text_input => {
                self.player.update(cx, |p, cx| {
                    p.set_volume((p.volume - 0.05).max(0.0), cx);
                });
                cx.stop_propagation();
            }
            _ => {} // pass through to text input
        }
    }

    fn handle_vi_command(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.mode = KeyboardMode::Normal;
                self.cmd_history_cursor = None;
                self.cmd_completion = None;
                cx.notify();
                cx.stop_propagation();
            }
            "up" => {
                self.command_history_move(-1, window, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.command_history_move(1, window, cx);
                cx.stop_propagation();
            }
            "tab" => {
                window.prevent_default();
                self.complete_command(window, cx);
                cx.stop_propagation();
            }
            _ => self.cmd_completion = None,
        }
        // InputState handles text entry
    }

    fn complete_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.cmd_input.read(cx).value().to_string();
        let completed = command_completion(&value, &mut self.cmd_completion);
        if completed.is_some() {
            self.cmd_history_cursor = None;
        }
        self.cmd_input.update(cx, |input, cx| {
            if let Some(completed) = completed {
                input.set_value(completed, window, cx);
            }
            input.focus(window, cx);
        });
    }

    fn command_history_move(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.cmd_history.is_empty() {
            return;
        }
        self.cmd_completion = None;
        let next = match (self.cmd_history_cursor, delta.is_negative()) {
            (None, true) => Some(self.cmd_history.len() - 1),
            (None, false) => None,
            (Some(0), true) => Some(0),
            (Some(index), true) => Some(index - 1),
            (Some(index), false) if index + 1 < self.cmd_history.len() => Some(index + 1),
            (Some(_), false) => None,
        };
        self.cmd_history_cursor = next;
        let value = next
            .and_then(|index| self.cmd_history.get(index))
            .cloned()
            .unwrap_or_default();
        self.cmd_input
            .update(cx, |input, cx| input.set_value(value, window, cx));
    }

    fn execute_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let trimmed = self.cmd_input.read(cx).value().trim().to_string();
        self.mode = KeyboardMode::Normal;
        self.cmd_history_cursor = None;
        self.cmd_completion = None;
        window.focus(&self.focus_handle);
        cx.notify();
        if trimmed.is_empty() {
            return;
        }
        if self.cmd_history.last() != Some(&trimmed) {
            self.cmd_history.push(trimmed.clone());
        }
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next().unwrap_or_default().to_lowercase();
        let args: Vec<&str> = parts.collect();
        match cmd.as_str() {
            "q" | "quit" => cx.quit(),
            "help" => {
                self.show_vi_help = true;
            }
            "fs" | "fullscreen" => self.toggle_fullscreen(cx),
            "vol" | "volume" => {
                let volume = args
                    .first()
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|value| (0.0..=100.0).contains(value));
                match volume {
                    Some(volume) => {
                        self.player
                            .update(cx, |player, cx| player.set_volume(volume / 100.0, cx));
                        self.set_vi_status(format!("Volume: {volume:.0}%"), cx);
                    }
                    None => self.set_vi_status("Usage: :vol <0-100>".into(), cx),
                }
            }
            "shuffle" | "noshuffle" => {
                let enabled = cmd == "shuffle";
                if self.player.read(cx).queue.shuffle != enabled {
                    self.player
                        .update(cx, |player, cx| player.toggle_shuffle(cx));
                }
                self.set_vi_status(
                    format!("Shuffle: {}", if enabled { "on" } else { "off" }),
                    cx,
                );
            }
            "repeat" => {
                let desired = match args.first().copied() {
                    None => None,
                    Some("off") => Some(RepeatMode::Off),
                    Some("all") => Some(RepeatMode::All),
                    Some("one") => Some(RepeatMode::One),
                    Some(_) => {
                        self.set_vi_status("Usage: :repeat [off|all|one]".into(), cx);
                        return;
                    }
                };
                self.player.update(cx, |player, cx| match desired {
                    Some(mode) => {
                        while player.queue.repeat != mode {
                            player.cycle_repeat(cx);
                        }
                    }
                    None => player.cycle_repeat(cx),
                });
                let mode = match self.player.read(cx).queue.repeat {
                    RepeatMode::Off => "off",
                    RepeatMode::All => "all",
                    RepeatMode::One => "one",
                };
                self.set_vi_status(format!("Repeat: {mode}"), cx);
            }
            "next" => self.player.update(cx, |player, cx| player.next(cx)),
            "prev" | "previous" => self.player.update(cx, |player, cx| player.previous(cx)),
            "toggle" | "playpause" => self.player.update(cx, |player, cx| player.toggle_play(cx)),
            "stop" => self.player.update(cx, |player, cx| player.stop(cx)),
            "queue" => {
                self.show_queue = !self.show_queue;
                cx.notify();
            }
            "refresh" => self.refresh_library(window, cx),
            "goto" => match args.first().and_then(|name| command_section(name)) {
                Some(section) => self.navigate_push(section, window, cx),
                None => self.set_vi_status(
                    "Usage: :goto <albums|artists|favorites|recent|radio|local|settings>".into(),
                    cx,
                ),
            },
            "albums" | "artists" | "favorites" | "recent" | "radio" | "local" | "settings"
            | "playlists" => {
                if let Some(section) = command_section(&cmd) {
                    self.navigate_push(section, window, cx);
                }
            }
            "newpl" | "newplaylist" => {
                if !args.is_empty() {
                    let name = args.join(" ");
                    self.playlists
                        .update(cx, |p, cx| p.create(name.clone(), None, Vec::new(), cx));
                    self.set_vi_status(format!("Created playlist \"{name}\""), cx);
                } else {
                    self.set_vi_status("Usage: :newpl <name>".into(), cx);
                }
            }
            "pl" | "playlist" => match args.first().copied() {
                Some("add") if args.len() >= 2 => {
                    let pl_name = args[1..].join(" ");
                    let song = self.player.read(cx).current_song().map(|s| s.id.clone());
                    let found = self
                        .playlists
                        .read(cx)
                        .playlists
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case(&pl_name))
                        .cloned();
                    match (song, found) {
                        (Some(song_id), Some(pl)) => {
                            self.playlists
                                .update(cx, |p, cx| p.add_song(pl.id.clone(), song_id, cx));
                            self.set_vi_status(
                                format!("Added current song to \"{}\"", pl.name),
                                cx,
                            );
                        }
                        (None, _) => self.set_vi_status("No current song".into(), cx),
                        (_, None) => {
                            self.set_vi_status(format!("Playlist \"{pl_name}\" not found"), cx)
                        }
                    }
                }
                Some("list") => {
                    let names: Vec<String> = self
                        .playlists
                        .read(cx)
                        .playlists
                        .iter()
                        .map(|p| p.name.clone())
                        .collect();
                    self.set_vi_status(
                        if names.is_empty() {
                            "No playlists".into()
                        } else {
                            format!("Playlists: {}", names.join(", "))
                        },
                        cx,
                    );
                }
                Some("rename") if args.len() >= 2 => {
                    let name = args[1..].join(" ");
                    match &self.content {
                        Some(Content::Playlist(v)) => {
                            v.update(cx, |v, cx| v.rename(name.clone(), cx));
                            self.set_vi_status(format!("Renamed to \"{name}\""), cx);
                        }
                        _ => self.set_vi_status("Open a playlist first".into(), cx),
                    }
                }
                Some("dup" | "duplicate") => match &self.content {
                    Some(Content::Playlist(v)) => {
                        v.update(cx, |v, cx| v.vi_duplicate(cx));
                        self.set_vi_status("Duplicating playlist…".into(), cx);
                    }
                    _ => self.set_vi_status("Open a playlist first".into(), cx),
                },
                Some(which @ ("public" | "private")) => match &self.content {
                    Some(Content::Playlist(v)) => {
                        let public = which == "public";
                        v.update(cx, |v, cx| v.set_public(public, cx));
                        self.set_vi_status(format!("Playlist is now {which}"), cx);
                    }
                    _ => self.set_vi_status("Open a playlist first".into(), cx),
                },
                Some("delete") => match &self.content {
                    Some(Content::Playlist(v)) => {
                        let id = v.read(cx).playlist_id().to_string();
                        self.playlists.update(cx, |p, cx| p.delete(id, cx));
                        self.set_vi_status("Playlist deleted".into(), cx);
                        self.navigate(NavSection::Playlists, Some(window), cx);
                    }
                    _ => self.set_vi_status("Open a playlist first".into(), cx),
                },
                None => self.navigate_push(NavSection::Playlists, window, cx),
                _ => self.set_vi_status(
                    "Usage: :pl [add <name> | list | rename <name> | dup | public | private | delete]"
                        .into(),
                    cx,
                ),
            },
            _ => {
                self.set_vi_status(format!("Unknown command: {cmd} - try :help"), cx);
            }
        }
    }

    fn set_vi_status(&mut self, msg: String, cx: &mut Context<Self>) {
        self.vi_status = Some(msg);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(4))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.vi_status = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn render_mode_indicator(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = match self.mode {
            KeyboardMode::Normal => "NORMAL",
            KeyboardMode::Insert => "INSERT",
            KeyboardMode::Command => "COMMAND",
        };
        div()
            .text_xs()
            .font_bold()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().muted)
            .text_color(cx.theme().primary)
            .child(label)
    }

    /// `t` is the open/close travel (see [`Reveal`](crate::ui::Reveal)), `active`
    /// the mode flag itself: a bar on its way out is still on screen and must
    /// not keep capturing keys that now belong to the page behind it.
    fn render_command_bar(
        &self,
        t: f32,
        active: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let suggestions = self.cmd_completion.as_ref().map(|completion| {
            const VISIBLE_MATCHES: usize = 7;
            let count = completion.matches.len();
            let start = completion
                .index
                .saturating_sub(VISIBLE_MATCHES / 2)
                .min(count.saturating_sub(VISIBLE_MATCHES));
            let end = (start + VISIBLE_MATCHES).min(count);
            v_flex()
                .absolute()
                .left(px(12.))
                .bottom(px(48.))
                .w(px(320.))
                .occlude()
                .p_2()
                .gap_1()
                .rounded_xl()
                .border_1()
                .border_color(gpui::hsla(0., 0., 0.5, 0.15))
                .bg(cx.theme().background)
                .shadow_xl()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .child(
                            div()
                                .text_xs()
                                .font_bold()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{count} MATCHING COMMANDS")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Tab to cycle"),
                        ),
                )
                .children(completion.matches[start..end].iter().enumerate().map(
                    |(index, command)| {
                        let selected = start + index == completion.index;
                        h_flex()
                            .px_2()
                            .py_1p5()
                            .gap_2()
                            .rounded_md()
                            .when(selected, |this| this.bg(cx.theme().muted))
                            .child(div().text_color(cx.theme().primary).font_bold().child(":"))
                            .child(
                                div()
                                    .text_sm()
                                    .when(selected, |this| this.font_semibold())
                                    .child(*command),
                            )
                            .when(selected, |this| {
                                this.child(div().flex_1()).child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("selected"),
                                )
                            })
                    },
                ))
                .into_any_element()
        });
        div()
            .absolute()
            // Slides up out of the window's bottom edge rather than appearing
            // on it; the fade alone reads as a flicker on a 40px strip.
            .bottom(px(-40. * (1. - t)))
            .left_0()
            .w_full()
            .h(px(40.))
            .opacity(t)
            .bg(cx.theme().background)
            .border_t_1()
            .border_color(gpui::hsla(0., 0., 0.5, 0.15))
            .flex()
            .items_center()
            .px_3()
            .gap_2()
            .when(active, |this| {
                this.on_action(cx.listener(|this, _: &IndentInline, window, cx| {
                    // Input maps Tab to this action before raw key events.
                    // Handling it here prevents focus traversal and lets the
                    // command prompt own completion.
                    window.prevent_default();
                    this.complete_command(window, cx);
                    cx.stop_propagation();
                }))
                .capture_key_down(cx.listener(
                    move |this, e: &KeyDownEvent, window, cx| {
                        match e.keystroke.key.as_str() {
                            "enter" => {
                                this.execute_command(window, cx);
                                window.focus(&this.focus_handle);
                                cx.stop_propagation();
                            }
                            "escape" => {
                                this.mode = KeyboardMode::Normal;
                                this.cmd_history_cursor = None;
                                this.cmd_completion = None;
                                this.cmd_input
                                    .update(cx, |s, cx| s.set_value("", window, cx));
                                window.focus(&this.focus_handle);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            "up" => {
                                this.command_history_move(-1, window, cx);
                                cx.stop_propagation();
                            }
                            "down" => {
                                this.command_history_move(1, window, cx);
                                cx.stop_propagation();
                            }
                            "tab" => {
                                // Fallback for platforms that deliver Tab as a
                                // raw key instead of the input action above.
                                window.prevent_default();
                                this.complete_command(window, cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    },
                ))
            })
            .when_some(suggestions, |this, suggestions| this.child(suggestions))
            .child(
                div()
                    .text_sm()
                    .font_bold()
                    .text_color(cx.theme().primary)
                    .child(":"),
            )
            .child(div().flex_1().child(Input::new(&self.cmd_input)))
            .into_any_element()
    }

    /// `t` is the open/close travel. The overlay takes no input of its own, so
    /// unlike the other two it needs no `active` flag.
    fn render_vi_help(&self, t: f32, window: &Window, cx: &Context<Self>) -> gpui::AnyElement {
        let viewport = window.viewport_size();
        let layout = vi_help_layout(f32::from(viewport.width), f32::from(viewport.height));
        let key = |label: &'static str, desc: &'static str| {
            h_flex()
                .items_center()
                .gap_2()
                .min_h(px(30.))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(126.))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(cx.theme().muted)
                        .text_xs()
                        .font_bold()
                        .text_color(cx.theme().primary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child(desc),
                )
                .into_any_element()
        };
        let section = |title: &'static str, rows: &[(&'static str, &'static str)]| {
            v_flex()
                .gap_2p5()
                .p_4()
                .rounded_xl()
                .border_1()
                .border_color(gpui::hsla(0., 0., 0.5, 0.15))
                .bg(cx.theme().sidebar)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .pb_1()
                        .child(
                            div()
                                .w(px(3.))
                                .h(px(14.))
                                .rounded_full()
                                .bg(cx.theme().primary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_bold()
                                .text_color(cx.theme().muted_foreground)
                                .child(title),
                        ),
                )
                .children(rows.iter().map(|(label, desc)| key(label, desc)))
                .into_any_element()
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            // Padding on a centred container moves the card by half of it, so
            // the card rises into place while the backdrop dims behind it.
            .pt(px(28. * (1. - t)))
            .occlude()
            .bg(gpui::hsla(0., 0., 0., 0.6 * t))
            .child(
                v_flex()
                    .id("vi-help-scroll")
                    .w(px(layout.width))
                    .h(px(layout.height))
                    .overflow_y_scroll()
                    .occlude()
                    .opacity(t)
                    .gap_4()
                    .p_4()
                    .rounded_2xl()
                    .border_1()
                    .border_color(gpui::hsla(0., 0., 0.5, 0.15))
                    .bg(cx.theme().background)
                    .shadow_xl()
                    .child(
                        div()
                            .flex()
                            .when(layout.compact_header, |this| {
                                this.flex_col().items_start().gap_3()
                            })
                            .when(!layout.compact_header, |this| {
                                this.flex_row().items_center().justify_between()
                            })
                            .px_2()
                            .pb_4()
                            .border_b_1()
                            .border_color(gpui::hsla(0., 0., 0.5, 0.15))
                            .child(
                                div()
                                    .flex()
                                    .when(layout.compact_header, |this| {
                                        this.flex_col().items_start().gap_2()
                                    })
                                    .when(!layout.compact_header, |this| {
                                        this.flex_row().items_center().gap_3()
                                    })
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(cx.theme().muted)
                                            .text_xs()
                                            .font_bold()
                                            .text_color(cx.theme().primary)
                                            .child("VI MODE"),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xl()
                                                    .font_semibold()
                                                    .child("Keyboard reference"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(
                                                        "Navigate Scirè without leaving keyboard",
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(gpui::hsla(0., 0., 0.5, 0.15))
                                            .bg(cx.theme().muted)
                                            .text_xs()
                                            .font_bold()
                                            .child("? / Esc"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Close"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_4()
                            .when(layout.two_columns, |this| this.flex_row())
                            .when(!layout.two_columns, |this| this.flex_col())
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .when(layout.two_columns, |this| this.flex_1())
                                    .when(!layout.two_columns, |this| this.w_full())
                                    .gap_4()
                                    .child(section(
                                        "NAVIGATION",
                                        &[
                                            ("j / k", "Move focused item"),
                                            ("Enter", "Open or activate focused item"),
                                            ("h / l", "Back / forward outside player bar"),
                                            ("p / s", "Play / shuffle focused album or list"),
                                            ("[ / ]", "Cycle album tabs or Settings sections"),
                                            ("Ctrl+B", "Collapse / expand sidebar"),
                                        ],
                                    ))
                                    .child(section(
                                        "PLAYBACK",
                                        &[
                                            ("Space", "Play / pause"),
                                            ("← / →", "Previous / next track"),
                                            ("f", "Toggle fullscreen player"),
                                        ],
                                    ))
                                    .child(section(
                                        "PLAYER BAR",
                                        &[
                                            ("j / k", "Next / previous track"),
                                            ("h / l", "Seek backward / forward 5 seconds"),
                                            ("0 / $", "Seek to track start / end"),
                                            ("Space", "Play / pause"),
                                            ("s", "Toggle shuffle"),
                                            ("r", "Cycle repeat: off → all → one"),
                                            ("m", "Mute / unmute"),
                                            ("+ / -", "Volume up / down 5%"),
                                        ],
                                    )),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .when(layout.two_columns, |this| this.flex_1())
                                    .when(!layout.two_columns, |this| this.w_full())
                                    .gap_4()
                                    .child(section(
                                        "COMMANDS",
                                        &[
                                            ("↑ / ↓", "Previous / next command in history"),
                                            (
                                                "Tab",
                                                "Show matches, complete, then cycle suggestions",
                                            ),
                                            (":q / :help", "Quit / open this help"),
                                            (":fs / :queue", "Toggle fullscreen / queue"),
                                            (":refresh", "Refresh local and server libraries"),
                                            (":vol <0-100>", "Set volume percent"),
                                            (":shuffle", "Enable shuffle"),
                                            (":noshuffle", "Disable shuffle"),
                                            (":repeat [mode]", "Cycle or set off / all / one"),
                                            (":next / :prev", "Next / previous track"),
                                            (":toggle / :stop", "Play-pause / stop"),
                                            (":goto <section>", "Go to named sidebar section"),
                                            (
                                                ":albums … :settings",
                                                "Section aliases; includes :local",
                                            ),
                                            (":newpl <name>", "Create playlist"),
                                            (":pl add <name>", "Add current song to playlist"),
                                            (":pl list", "List playlists"),
                                            (":pl", "Open the playlists page"),
                                            (":pl rename <name>", "Rename the open playlist"),
                                            (":pl dup / delete", "Duplicate / delete it"),
                                            (":pl public / private", "Share it or not"),
                                        ],
                                    ))
                                    .child(section(
                                        "REGIONS & SEARCH",
                                        &[
                                            ("Ctrl+h", "Focus sidebar"),
                                            ("Ctrl+j", "Focus player bar"),
                                            ("Ctrl+k / Ctrl+l", "Focus content"),
                                            ("/", "Open search"),
                                            ("i", "Enter INSERT mode"),
                                            (":", "Enter COMMAND mode"),
                                            ("Esc", "Return to NORMAL or dismiss overlay"),
                                        ],
                                    ))
                                    .child(section(
                                        "MODE INDICATORS",
                                        &[
                                            ("NORMAL", "Navigation shortcuts active"),
                                            ("INSERT", "Text input and global media keys"),
                                            ("COMMAND", "Colon command prompt active"),
                                        ],
                                    )),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // First-time setup wizard
    // ------------------------------------------------------------------

    fn handle_setup_add_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let val = self.setup_dir_input.read(cx).value().trim().to_string();
        if !val.is_empty() {
            self.setup_local_dirs.push(PathBuf::from(val));
            self.setup_dir_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.setup_error = None;
        }
    }

    fn handle_setup_remove_dir(&mut self, idx: usize) {
        self.setup_local_dirs.remove(idx);
    }

    fn handle_setup_submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.setup_enable_navidrome && !self.setup_enable_local {
            self.setup_error = Some("Select at least Navidrome or Local Music".into());
            cx.notify();
            return;
        }

        if self.setup_enable_navidrome {
            let url = self.setup_server_url.read(cx).value().trim().to_string();
            let username = self.setup_username.read(cx).value().trim().to_string();
            let password = self.setup_password.read(cx).value().to_string();
            if url.is_empty() {
                self.setup_error = Some("Enter a Navidrome server URL".into());
                cx.notify();
                return;
            }
            let mut settings = self.session.read(cx).settings.clone();
            settings.local_music_dirs = self.setup_local_dirs.clone();
            self.session.update(cx, |s, cx| {
                s.settings = settings;
                s.persist_settings(); // write NOW so first_run becomes false
                s.connect(url, username, password, true, cx);
            });
        } else {
            let dirs = self.setup_local_dirs.clone();
            self.session.update(cx, |s, cx| {
                let mut settings = s.settings.clone();
                settings.local_music_dirs = dirs;
                s.settings = settings;
                s.persist_settings();
                cx.notify();
            });
        }
    }

    fn render_setup(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let client_titlebar = self.session.read(cx).settings.client_titlebar;
        let minimal_titlebar = self.session.read(cx).settings.minimal_titlebar;
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .child(Input::new(input))
        };

        let nav_btn_label = if self.setup_enable_navidrome {
            "✓ Enable Navidrome streaming"
        } else {
            "  Enable Navidrome streaming"
        };
        let local_btn_label = if self.setup_enable_local {
            "✓ Enable Local Music"
        } else {
            "  Enable Local Music"
        };

        let dir_rows: Vec<gpui::AnyElement> = self
            .setup_local_dirs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let idx = i;
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .flex_1()
                            .child(p.to_string_lossy().to_string()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-dir-{i}")))
                            .ghost()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.handle_setup_remove_dir(idx);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            })
            .collect();

        let content = v_flex()
            .gap_5()
            .max_w(px(560.))
            .w_full()
            .child(
                v_flex().gap_1().child(
                    div()
                        .text_2xl()
                        .font_semibold()
                        .child("Welcome to Scirè"),
                ).child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Choose how you want to use Scirè. You can change these later in Settings."),
                ),
            )
            // Navidrome section
            .child(
                v_flex()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("toggle-nav")
                                    .ghost()
                                    .label(nav_btn_label)
                                    .when(self.setup_enable_navidrome, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.setup_enable_navidrome = !this.setup_enable_navidrome;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.setup_enable_navidrome, |this| {
                        this.child(field("Server URL", &self.setup_server_url))
                            .child(field("Username", &self.setup_username))
                            .child(field("Password", &self.setup_password))
                    }),
            )
            // Local music section
            .child(
                v_flex()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("toggle-local")
                            .ghost()
                            .label(local_btn_label)
                            .when(self.setup_enable_local, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.setup_enable_local = !this.setup_enable_local;
                                cx.notify();
                            })),
                    )
                    .when(self.setup_enable_local, |this| {
                        this
                            .child(Input::new(&self.setup_dir_input))
                            .child(
                                Button::new("setup-add-dir")
                                    .ghost()
                                    .label("Add directory")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.handle_setup_add_dir(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .children(dir_rows)
                    }),
            )
            // Error
            .when_some(self.setup_error.clone(), |this, err| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(gpui::red())
                        .child(err),
                )
            })
            // Submit
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("setup-submit")
                            .primary()
                            .label("Get Started")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.handle_setup_submit(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("You can change these settings anytime in Settings → Account / Local Music."),
            );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when(client_titlebar, |this| {
                this.child(crate::ui::title_bar(minimal_titlebar, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(content),
            )
            .into_any_element()
    }

    /// `t` is the open/close travel, `active` whether the dialog is still open:
    /// its buttons keep working for the length of the exit otherwise, and a
    /// click landing on "Create" after Cancel would create the playlist anyway.
    /// Close the artist page's bio popup, if that is what is on screen.
    fn close_artist_bio(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.content {
            Some(Content::ArtistDetail(view)) => view.update(cx, |v, cx| v.close_bio(cx)),
            _ => false,
        }
    }

    fn render_new_playlist_modal(
        &self,
        t: f32,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .child(Input::new(input))
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            // Half of it, the container being centred: the card rises into
            // place while the backdrop dims behind it.
            .pt(px(28. * (1. - t)))
            .occlude()
            .bg(gpui::hsla(0., 0., 0., 0.6 * t))
            .child(
                v_flex()
                    // Clamped so the dialog cannot overrun a narrow window.
                    .w(px(440.))
                    .max_w_full()
                    .opacity(t)
                    .gap_4()
                    .p_5()
                    .rounded_xl()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(div().text_lg().font_semibold().child("New playlist"))
                    .child(field("Name", &self.new_pl_name))
                    .child(field("Description", &self.new_pl_desc))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("np-cancel").ghost().label("Cancel").when(
                                active,
                                |b| {
                                    b.on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_new_playlist(cx)),
                                    )
                                },
                            ))
                            .child(Button::new("np-create").primary().label("Create").when(
                                active,
                                |b| {
                                    b.on_click(
                                        cx.listener(|this, _, _, cx| this.submit_new_playlist(cx)),
                                    )
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_orientation(window, cx);
        self.track_window_geometry(window, cx);
        let connected = self.session.read(cx).status == ConnectionStatus::Connected;
        let palette_open = self.search_bar.read(cx).is_palette();
        // The backdrop belongs to the palette and has to leave with it, so it
        // is drawn off the search bar's own open/close travel rather than off
        // the flag, which flips the instant Escape is pressed.
        let palette_fade = self.search_bar.read(cx).palette_reveal(cx);
        if self.search_bar.read(cx).palette_settling(cx) {
            window.request_animation_frame();
        }
        let modal_open = self.new_playlist_open
            || self.song_info_open
            || self.release_picker_open
            || self.show_fullscreen
            || palette_open
            || self.mode == KeyboardMode::Command
            || (self.vi_enabled && self.show_vi_help);
        // Grab focus so key handlers fire immediately when the app is visible
        // and no text input has claimed it.
        let grab_focus = self.mode != KeyboardMode::Insert;
        if connected && !modal_open && grab_focus && !self.focus_handle.contains_focused(window, cx)
        {
            window.focus(&self.focus_handle);
        }

        // First launch: show setup until the user has configured either a
        // server or local dirs.  Uses in-memory content (not just file existence)
        // so a failed persist doesn't force the wizard on every restart.
        let s = self.session.read(cx);
        let has_server = s.settings.server.is_some();
        let has_local = !s.settings.local_music_dirs.is_empty();
        let configured = has_server || has_local;
        if !connected && !configured {
            return self.render_setup(window, cx);
        }
        // Not connected but configured → show main layout (sidebar + empty
        // content).  The user can reach Settings via sidebar to fix credentials.

        let content: gpui::AnyElement = match &self.content {
            Some(Content::Albums(v)) => v.clone().into_any_element(),
            Some(Content::Artists(v)) => v.clone().into_any_element(),
            Some(Content::Search(v)) => v.clone().into_any_element(),
            Some(Content::ArtistDetail(v)) => v.clone().into_any_element(),
            Some(Content::AlbumDetail(v)) => v.clone().into_any_element(),
            Some(Content::LocalAlbumDetail(v)) => v.clone().into_any_element(),
            Some(Content::LocalArtistDetail(v)) => v.clone().into_any_element(),
            Some(Content::Favorites(v)) => v.clone().into_any_element(),
            Some(Content::Playlist(v)) => v.clone().into_any_element(),
            Some(Content::Playlists(v)) => v.clone().into_any_element(),
            Some(Content::Radio(v)) => v.clone().into_any_element(),
            Some(Content::Settings(v)) => v.clone().into_any_element(),
            Some(Content::Recent(v)) => v.clone().into_any_element(),
            Some(Content::LocalMusic(v)) => v.clone().into_any_element(),
            Some(Content::Lidarr(v)) => v.clone().into_any_element(),
            Some(Content::LidarrAlbum(v)) => v.clone().into_any_element(),
            Some(Content::LidarrAdd(v)) => v.clone().into_any_element(),
            Some(Content::LidarrArtist(v)) => v.clone().into_any_element(),
            None => div().into_any_element(),
        };

        // Playlists whose owner differs from the logged-in user are "shared".
        let current_user = self
            .session
            .read(cx)
            .settings
            .server
            .as_ref()
            .map(|s| s.username.clone());
        let sidebar_targets = self.current_sidebar_targets(cx);
        if !sidebar_targets.is_empty() {
            self.vi_selected = self.vi_selected.min(sidebar_targets.len() - 1);
        }
        let vi_selected = if self.vi_enabled
            && self.mode == KeyboardMode::Normal
            && self.focus_region == FocusRegion::Sidebar
        {
            sidebar_targets.get(self.vi_selected).cloned()
        } else {
            None
        };
        let lidarr = {
            let state = crate::state::lidarr::lidarr(cx);
            let state = state.read(cx);
            state.enabled().then(|| crate::ui::sidebar::LidarrBadge {
                downloads: state.active_downloads(),
                problems: state.queue_problems(),
                online: !matches!(
                    state.connection,
                    crate::state::lidarr::Connection::Failed(_)
                ),
            })
        };
        let sidebar_model = SidebarModel {
            active: self.section,
            lidarr,
            refresh_error: self.refresh_error.clone(),
            active_playlist: self.active_playlist.clone(),
            playlists: self
                .playlists
                .read(cx)
                .playlists
                .iter()
                .map(|p| {
                    let shared = match (p.owner.as_ref(), current_user.as_ref()) {
                        (Some(owner), Some(me)) => owner != me,
                        _ => false,
                    };
                    (p.id.clone(), p.name.clone(), shared)
                })
                .collect(),
            libraries: self
                .session
                .read(cx)
                .music_folders
                .iter()
                .map(|f| (f.id(), f.name.clone().unwrap_or_else(|| f.id())))
                .collect(),
            selected_libraries: self.session.read(cx).library_ids.clone(),
            libraries_collapsed: self.libraries_collapsed,
            playlists_collapsed: self.playlists_collapsed,
            refreshing: self.refreshing,
            refresh_stage: self.refresh_stage,
            collapsed: self.sidebar_collapsed,
            vi_selected,
            playlist_menu_open: self.rail_playlists_open,
        };

        let this = cx.entity();
        let fullscreen = self.fullscreen.clone();
        let show_fullscreen = self.show_fullscreen;
        let client_titlebar = self.session.read(cx).settings.client_titlebar;
        let minimal_titlebar = self.session.read(cx).settings.minimal_titlebar;
        let reduced_motion = self.session.read(cx).settings.reduced_motion;
        let fullscreen_opaque =
            show_fullscreen && self.fullscreen.read(cx).covers_window(reduced_motion);
        let show_nav_buttons = self.session.read(cx).settings.show_nav_buttons;
        // A bar with no track in it is a strip of disabled buttons; the content
        // above it gets the height instead. `RootView` observes the player, so
        // the first track queued brings it straight back.
        let show_player_bar = {
            let p = self.player.read(cx);
            !self.session.read(cx).settings.hide_idle_player_bar
                || !player_bar_idle(p.playing, p.now_playing().is_some(), p.queue.is_empty())
        };
        let floating_bar =
            self.session.read(cx).settings.player_bar_style == PlayerBarStyle::Floating;
        // The bar slides down out of a shrinking clip rather than vanishing:
        // its height is the content's, so a cut would jump the page under the
        // pointer either way — this way the movement says where it went.
        if self.player_bar_primed {
            self.player_bar_reveal.set(show_player_bar, reduced_motion);
        } else {
            self.player_bar_primed = true;
            if show_player_bar {
                self.player_bar_reveal = crate::ui::Reveal::opened(220, 160);
            }
        }
        let bar_open = self.player_bar_reveal.openness(reduced_motion);
        let bar_visible = self.player_bar_reveal.visible(reduced_motion);
        if self.player_bar_reveal.settling(reduced_motion) {
            window.request_animation_frame();
        }

        // Sidebar fold: the slot's width and the rail/full cross-fade ride one
        // clock. The grids learn the content width a frame late
        // (`ui::LiveWidth`), so the landing asks for one frame more.
        self.sidebar_reveal
            .set(!self.sidebar_collapsed, reduced_motion);
        let sidebar_t = self.sidebar_reveal.openness(reduced_motion);
        let sidebar_travelling = self.sidebar_reveal.settling(reduced_motion);
        if sidebar_travelling {
            window.request_animation_frame();
        } else if self.sidebar_travelling {
            settle_reflow(window, cx);
        }
        self.sidebar_travelling = sidebar_travelling;

        // Queue panel: the travel is state, not a `with_animation` wrapper, so
        // it plays in both directions — an element dropped from the tree on
        // close animates nothing. gpui redraws on demand, so a travel in
        // flight has to ask for its own next frame.
        self.queue_reveal.set(self.show_queue, reduced_motion);
        let queue_open = self.queue_reveal.openness(reduced_motion);
        let queue_visible = self.queue_reveal.visible(reduced_motion);
        if self.queue_reveal.settling(reduced_motion) {
            window.request_animation_frame();
        }

        // The modals ride the same clock, for the same reason: dropped from
        // the tree the moment their flag flips they would have no exit at all.
        // `visible` keeps them up for the length of it, and the flag itself is
        // passed alongside as `active` — one on its way out must not still take
        // a click or swallow a keystroke.
        self.new_playlist_reveal
            .set(self.new_playlist_open, reduced_motion);
        self.vi_help_reveal.set(self.show_vi_help, reduced_motion);
        self.song_info_reveal
            .set(self.song_info_open, reduced_motion);
        self.release_picker_reveal
            .set(self.release_picker_open, reduced_motion);
        self.command_reveal
            .set(self.mode == KeyboardMode::Command, reduced_motion);
        let new_playlist_t = self.new_playlist_reveal.openness(reduced_motion);
        let new_playlist_visible = self.new_playlist_reveal.visible(reduced_motion);
        let vi_help_t = self.vi_help_reveal.openness(reduced_motion);
        let song_info_t = self.song_info_reveal.openness(reduced_motion);
        let song_info_visible = self.song_info_reveal.visible(reduced_motion);
        let release_picker_t = self.release_picker_reveal.openness(reduced_motion);
        let release_picker_visible = self.release_picker_reveal.visible(reduced_motion);
        let vi_help_visible = self.vi_help_reveal.visible(reduced_motion);
        let command_t = self.command_reveal.openness(reduced_motion);
        let command_visible = self.command_reveal.visible(reduced_motion);
        if self.new_playlist_reveal.settling(reduced_motion)
            || self.vi_help_reveal.settling(reduced_motion)
            || self.song_info_reveal.settling(reduced_motion)
            || self.release_picker_reveal.settling(reduced_motion)
            || self.command_reveal.settling(reduced_motion)
        {
            window.request_animation_frame();
        }

        v_flex()
            .size_full()
            .relative()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // Keyboard navigation: track focus so on_key_down fires.
            .track_focus(&self.focus_handle)
            // Mouse back/forward buttons mirror the [ and ] history keys.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.nav_back(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.nav_forward(window, cx)),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // Fold the sidebar. Ahead of the mode split so it works the
                // same in vi mode, but not while a text input has focus —
                // Ctrl+B is a cursor key there.
                if event.keystroke.key == "b"
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                    && window.focused(cx).is_none_or(|f| f == this.focus_handle)
                {
                    this.toggle_sidebar(window, cx);
                    cx.stop_propagation();
                    return;
                }
                // The details dialog's tabs, in either keyboard mode.
                if this.song_info_open
                    && matches!(event.keystroke.key.as_str(), "tab" | "[" | "]")
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.platform
                {
                    this.toggle_song_info_tab(cx);
                    cx.stop_propagation();
                    return;
                }
                if this.vi_enabled {
                    let typing = this.vi_typing(window, cx);
                    this.handle_vi_key(event, window, cx, typing);
                } else {
                    // Ctrl+K (Cmd+K) opens the command palette (vi-mode excluded).
                    if event.keystroke.key == "k"
                        && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                    {
                        this.search_bar
                            .update(cx, |sb, cx| sb.open_palette(window, cx));
                        cx.stop_propagation();
                        return;
                    }
                    let focused = window.focused(cx);
                    let is_text_input = focused.is_some_and(|focus| focus != this.focus_handle);
                    match event.keystroke.key.as_str() {
                        "space" if !is_text_input => {
                            this.player.update(cx, |p, cx| p.toggle_play(cx));
                            cx.stop_propagation();
                        }
                        "left" if !is_text_input => {
                            this.player.update(cx, |p, cx| p.previous(cx));
                            cx.stop_propagation();
                        }
                        "right" if !is_text_input => {
                            this.player.update(cx, |p, cx| p.next(cx));
                            cx.stop_propagation();
                        }
                        "up" if !is_text_input => {
                            this.player.update(cx, |p, cx| {
                                p.set_volume((p.volume + 0.05).min(1.0), cx);
                            });
                            cx.stop_propagation();
                        }
                        "down" if !is_text_input => {
                            this.player.update(cx, |p, cx| {
                                p.set_volume((p.volume - 0.05).max(0.0), cx);
                            });
                            cx.stop_propagation();
                        }
                        "escape" => {
                            if this.song_info_open {
                                this.close_song_info(cx);
                                cx.stop_propagation();
                            } else if this.release_picker_open {
                                this.close_release_picker(cx);
                                cx.stop_propagation();
                            } else if let Some(Content::LidarrAlbum(view)) = &this.content
                                && view.update(cx, |view, cx| view.close_dialog(cx))
                            {
                                cx.stop_propagation();
                            } else if this.new_playlist_open {
                                this.cancel_new_playlist(cx);
                                cx.stop_propagation();
                            } else if this.show_fullscreen {
                                this.fullscreen.update(cx, |f, cx| f.begin_close(cx));
                                cx.stop_propagation();
                            } else if this.search_bar.read(cx).is_palette()
                                || this.search_bar.read(cx).is_open()
                            {
                                this.search_bar.update(cx, |sb, cx| sb.dismiss(window, cx));
                                cx.stop_propagation();
                            } else if this.close_artist_bio(cx) {
                                cx.stop_propagation();
                            }
                        }
                        "[" => {
                            this.nav_back(window, cx);
                            cx.stop_propagation();
                        }
                        "]" => {
                            this.nav_forward(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            }))
            .when(!fullscreen_opaque && client_titlebar, |this| {
                this.child(crate::ui::title_bar(minimal_titlebar, cx))
            })
            .when(!fullscreen_opaque, |el| {
                el.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(render_sidebar_slot(
                            sidebar_model,
                            sidebar_t,
                            move |action, window, cx| {
                                this.update(cx, |root, cx| match action {
                                    SidebarAction::Select(section) => {
                                        root.navigate_push(section, window, cx)
                                    }
                                    SidebarAction::OpenPlaylist(id) => {
                                        root.open_playlist(id, window, cx)
                                    }
                                    SidebarAction::NewPlaylist => {
                                        root.open_new_playlist(window, cx);
                                    }
                                    SidebarAction::ToggleLibrary(id) => {
                                        root.session.update(cx, |s, cx| s.toggle_library(id, cx));
                                    }
                                    SidebarAction::AllLibraries => {
                                        root.session.update(cx, |s, cx| s.select_all_libraries(cx));
                                    }
                                    SidebarAction::ToggleLibrarySection => {
                                        root.libraries_collapsed = !root.libraries_collapsed;
                                        let collapsed = root.libraries_collapsed;
                                        root.session.update(cx, |session, _| {
                                            session.settings.sidebar_libraries_collapsed =
                                                collapsed;
                                            session.persist_settings();
                                        });
                                        cx.notify();
                                    }
                                    SidebarAction::RefreshLibrary => {
                                        root.refresh_library(window, cx);
                                    }
                                    SidebarAction::ToggleSidebar => {
                                        root.toggle_sidebar(window, cx);
                                    }
                                    SidebarAction::PlaylistMenu(open) => {
                                        root.rail_playlists_open = open;
                                        cx.notify();
                                    }
                                    SidebarAction::TogglePlaylistSection => {
                                        root.playlists_collapsed = !root.playlists_collapsed;
                                        let collapsed = root.playlists_collapsed;
                                        root.session.update(cx, |session, _| {
                                            session.settings.sidebar_playlists_collapsed =
                                                collapsed;
                                            session.persist_settings();
                                        });
                                        cx.notify();
                                    }
                                });
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(
                                    // The nav row sits above the page rather than
                                    // floating over it: every content view draws
                                    // its own header in the top-left corner, so an
                                    // overlay would land on one.
                                    v_flex()
                                        .size_full()
                                        .when(show_nav_buttons, |this| {
                                            this.child(self.render_nav_buttons(cx))
                                        })
                                        .child(div().flex_1().min_h_0().child(content)),
                                )
                                // Mode indicator + transient command feedback
                                // (replaces the old inline search bar).
                                .when(!palette_open && self.vi_enabled, |this| {
                                    this.child(
                                        div()
                                            .absolute()
                                            .top(px(14.))
                                            .right(px(16.))
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(self.render_mode_indicator(cx))
                                            .when_some(self.vi_status.clone(), |this, msg| {
                                                this.child(
                                                    div()
                                                        .text_xs()
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_md()
                                                        .bg(cx.theme().muted)
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(msg),
                                                )
                                            }),
                                    )
                                })
                                // Floating style: the panel hovers over the page
                                // like the bar it was opened from, clearing the
                                // card below it by `float_panel_bottom`, and
                                // travels in from the right edge rather than
                                // pushing the content aside — nothing is reserved
                                // for it, which is the point of the style.
                                .when(queue_visible && floating_bar, |this| {
                                    this.child(
                                        div()
                                            .absolute()
                                            .top(px(float_margin()))
                                            // The travel is in `right`, not a
                                            // margin: `left` is auto here, so a
                                            // margin moves nothing.
                                            .right(px(float_margin() - 20. * (1. - queue_open)))
                                            .bottom(px(float_panel_bottom(bar_open)))
                                            .flex()
                                            .opacity(queue_open)
                                            .child(self.queue_panel.clone()),
                                    )
                                }),
                        )
                        .when(queue_visible && !floating_bar, |this| {
                            // `h_full()` on the wrapper, not only on the panel:
                            // the row is an `h_flex`, which centres its children
                            // rather than stretching them, so without a definite
                            // height here the panel's own `h_full()` resolves
                            // against nothing and its track list collapses.
                            //
                            // The slot grows with the travel rather than standing
                            // at full width from the first frame: the page beside
                            // it narrows as the panel arrives and widens as it
                            // leaves, instead of jumping at the start of one and
                            // the end of the other. Pinned to the slot's right
                            // edge, the panel slides in from the window's edge;
                            // clipped only in transit.
                            this.child(
                                div()
                                    .h_full()
                                    .flex()
                                    .flex_none()
                                    .justify_end()
                                    .when(queue_open < 1., |this| {
                                        this.w(px(crate::ui::queue_panel::PANEL_W * queue_open))
                                            .overflow_hidden()
                                    })
                                    .child(
                                        div()
                                            .h_full()
                                            .flex()
                                            .flex_none()
                                            .opacity(queue_open)
                                            .child(self.queue_panel.clone()),
                                    ),
                            )
                        }),
                )
            })
            .when(!fullscreen_opaque && bar_visible && !floating_bar, |this| {
                // The clip is what animates; the bar keeps its own height
                // inside it, translated down by whatever the clip has given
                // up, so it leaves through the bottom edge rather than being
                // squashed flat.
                this.child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(bar_h() * bar_open))
                        .relative()
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .top(px(bar_h() * (1. - bar_open)))
                                .w_full()
                                .h(px(bar_h()))
                                .child(self.player_bar.clone()),
                        ),
                )
            })
            // Floating style: no row of its own and no room reserved for it —
            // the page runs the full height of the window and the bar hovers
            // over it as a translucent card, centred and inset by
            // `float_margin()`, the same card treatment as the fullscreen
            // overlay's panels. It leaves through the bottom edge on the same
            // `bar_open`/`bar_visible` the docked bar uses.
            .when(!fullscreen_opaque && bar_visible && floating_bar, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(px(float_margin()))
                        .right(px(float_margin()))
                        .bottom(px(float_bottom(bar_open)))
                        .flex()
                        .justify_center()
                        .opacity(bar_open)
                        .child(
                            div()
                                .w_full()
                                .max_w(px(float_max_w()))
                                .child(self.player_bar.clone()),
                        ),
                )
            })
            // Fullscreen overlay — rendered last so it sits on top.
            .when(show_fullscreen, |this| this.child(fullscreen))
            // New-playlist dialog on top of everything.
            .when(new_playlist_visible, |this| {
                this.child(self.render_new_playlist_modal(
                    new_playlist_t,
                    self.new_playlist_open,
                    cx,
                ))
            })
            // Song details dialog.
            .when_some(
                self.song_info.as_ref().filter(|_| song_info_visible),
                |this, info| {
                    this.child(crate::ui::song_info::render(
                        info,
                        song_info_t,
                        self.song_info_open,
                        |this: &mut Self, action, cx| this.song_info_action(action, cx),
                        window,
                        cx,
                    ))
                },
            )
            // Lidarr edition picker.
            .when_some(
                self.release_picker
                    .as_ref()
                    .filter(|_| release_picker_visible),
                |this, picker| {
                    this.child(crate::ui::lidarr_release::render(
                        picker,
                        release_picker_t,
                        self.release_picker_open,
                        |this: &mut Self, cx| this.close_release_picker(cx),
                        window,
                        cx,
                    ))
                },
            )
            // Command-mode input bar at bottom.
            .when(command_visible, |this| {
                this.child(self.render_command_bar(
                    command_t,
                    self.mode == KeyboardMode::Command,
                    window,
                    cx,
                ))
            })
            // Vi-mode help overlay.
            .when(vi_help_visible, |this| {
                this.child(self.render_vi_help(vi_help_t, window, cx))
            })
            // Centered command palette (Ctrl/Cmd+K): dimmed full-window backdrop
            // with the search box near the top. Backdrop click dismisses; the
            // box itself occludes so inner clicks don't fall through.
            .when_some(palette_fade, |this, fade| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .bg(gpui::hsla(0., 0., 0., 0.55 * fade))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.search_bar.update(cx, |sb, cx| sb.dismiss(window, cx));
                            }),
                        )
                        // Drops into place rather than only fading: the box is
                        // the one thing on screen at that moment, and every
                        // other panel in the app moves as it arrives.
                        .child(
                            div()
                                .mt(px(96. - 14. * (1. - fade)))
                                .child(self.search_bar.clone()),
                        ),
                )
            })
            // Toasts over everything, the fullscreen player included.
            .children(Root::render_notification_layer(window, cx))
            .into_any_element()
    }
}

/// Whether the bottom player bar has nothing to say, behind
/// `Settings::hide_idle_player_bar`.
///
/// Idle is all three at once: nothing playing, nothing loaded (`now_playing`
/// covers radio as well as the queue's current song) and an empty queue. A
/// paused track still has a bar — it is what resumes it — and a queue with
/// tracks in it but no current song keeps one too, since the transport can
/// still start it.
pub fn player_bar_idle(playing: bool, has_now_playing: bool, queue_empty: bool) -> bool {
    !playing && !has_now_playing && queue_empty
}

/// The song details dialog's cover edge, in px at 2× for its 64px thumbnail.
const SONG_INFO_COVER_PX: u32 = 128;

enum SongCover {
    Cached(std::path::PathBuf),
    /// Not on disk yet: the server cover id and its cache key.
    Fetch(String, String),
    None,
}

/// Where the song details dialog's cover comes from: the scanner's art for a
/// local track, else any cached rung of the album's cover, else a download.
fn song_info_cover(song: &subsonic::Song) -> SongCover {
    if song.local_path.is_some() {
        return song
            .cover_art
            .as_deref()
            .and_then(crate::services::local_library::local_art_path)
            .filter(|p| p.exists())
            .map_or(SongCover::None, SongCover::Cached);
    }
    match artwork::song_cover(song) {
        Some((id, key)) => match artwork::cached_best(&key, SONG_INFO_COVER_PX) {
            Some(path) => SongCover::Cached(path),
            None => SongCover::Fetch(id, key),
        },
        None => SongCover::None,
    }
}

#[cfg(test)]
mod tests {
    use super::{RefreshStage, VI_COMMANDS, command_completion, player_bar_idle, vi_help_layout};
    use crate::ui::sidebar::{NavSection, SIDEBAR_SECTIONS, SidebarFocus, sidebar_targets};

    #[test]
    fn player_bar_is_idle_only_with_nothing_playing_loaded_or_queued() {
        assert!(player_bar_idle(false, false, true));
        // Paused on a track, mid-radio, or a queue waiting to be started.
        assert!(!player_bar_idle(false, true, true));
        assert!(!player_bar_idle(true, false, true));
        assert!(!player_bar_idle(false, false, false));
    }

    #[test]
    fn tab_completes_unique_and_exact_commands() {
        let mut cycle = None;
        assert_eq!(
            command_completion("ref", &mut cycle).as_deref(),
            Some("refresh ")
        );
        assert!(cycle.is_none());
        assert_eq!(command_completion("Q", &mut cycle).as_deref(), Some("q "));
    }

    #[test]
    fn repeated_tab_cycles_ambiguous_commands() {
        let mut cycle = None;
        assert_eq!(
            command_completion("f", &mut cycle).as_deref(),
            Some("favorites")
        );
        assert!(cycle.is_some());
        assert_eq!(
            command_completion("favorites", &mut cycle).as_deref(),
            Some("fs")
        );
        assert_eq!(
            command_completion("fs", &mut cycle).as_deref(),
            Some("fullscreen")
        );
        assert_eq!(
            command_completion("fullscreen", &mut cycle).as_deref(),
            Some("favorites")
        );
    }

    #[test]
    fn tab_from_empty_prompt_opens_command_catalog() {
        let mut cycle = None;
        assert_eq!(
            command_completion("", &mut cycle).as_deref(),
            Some("albums")
        );
        assert_eq!(
            cycle.as_ref().map(|cycle| cycle.matches.len()),
            Some(VI_COMMANDS.len())
        );
    }

    #[test]
    fn editing_text_resets_an_old_completion_cycle() {
        let mut cycle = None;
        assert_eq!(
            command_completion("f", &mut cycle).as_deref(),
            Some("favorites")
        );
        assert_eq!(
            command_completion("ref", &mut cycle).as_deref(),
            Some("refresh ")
        );
        assert!(cycle.is_none());
    }

    #[test]
    fn tab_leaves_arguments_and_unknown_commands_alone() {
        let mut cycle = None;
        assert_eq!(command_completion("goto art", &mut cycle), None);
        assert_eq!(command_completion("wat", &mut cycle), None);
    }

    #[test]
    fn vi_help_layout_is_bounded_and_reflows() {
        let large = vi_help_layout(1_200., 900.);
        assert_eq!((large.width, large.height), (920., 760.));
        assert!(large.two_columns);
        assert!(!large.compact_header);

        let small = vi_help_layout(600., 480.);
        assert_eq!((small.width, small.height), (568., 448.));
        assert!(!small.two_columns);
        assert!(small.compact_header);
        assert!(small.width <= 600. - 32.);
        assert!(small.height <= 480. - 32.);
    }

    #[test]
    fn sidebar_targets_expanded_walk_sections_playlists_refresh_settings() {
        let targets = sidebar_targets(
            false,
            false,
            &[("pl-a".into(), "A".into()), ("pl-b".into(), "B".into())],
        );
        // Counted off `SIDEBAR_SECTIONS` rather than written out: what the
        // walk must get right is the *order* of its three parts, and a literal
        // index here breaks every time a nav row is added.
        let n = SIDEBAR_SECTIONS.len();
        assert_eq!(targets[0], SidebarFocus::Section(NavSection::Albums));
        assert_eq!(
            targets[n - 1],
            SidebarFocus::Section(NavSection::LocalMusic)
        );
        assert_eq!(targets[n], SidebarFocus::Playlist("pl-a".into()));
        assert_eq!(targets[n + 1], SidebarFocus::Playlist("pl-b".into()));
        assert_eq!(targets[n + 2], SidebarFocus::Refresh);
        assert_eq!(targets[n + 3], SidebarFocus::Section(NavSection::Settings));
        assert_eq!(targets.len(), n + 4);
    }

    #[test]
    fn sidebar_targets_include_playlists_when_collapsed() {
        // Folded, the playlists live in the rail's dropdown rather than in
        // rows — but they are still there, so the walk is the same one and the
        // cursor entering their range is what opens the dropdown.
        let playlists = [("pl-a".into(), "A".into()), ("pl-b".into(), "B".into())];
        let collapsed = sidebar_targets(true, false, &playlists);
        let n = SIDEBAR_SECTIONS.len();
        assert_eq!(collapsed, sidebar_targets(false, false, &playlists));
        assert_eq!(collapsed[n], SidebarFocus::Playlist("pl-a".into()));
        assert_eq!(collapsed[n + 1], SidebarFocus::Playlist("pl-b".into()));
        assert_eq!(collapsed[n + 2], SidebarFocus::Refresh);
        assert_eq!(
            collapsed[n + 3],
            SidebarFocus::Section(NavSection::Settings)
        );
        assert_eq!(collapsed.len(), n + 4);
    }

    #[test]
    fn sidebar_targets_without_playlists_are_sections_refresh_settings() {
        // Nothing to walk into, so the cursor can never sit on a playlist and
        // the folded rail's dropdown is never opened by j/k.
        let targets = sidebar_targets(true, false, &[]);
        let n = SIDEBAR_SECTIONS.len();
        assert_eq!(targets.len(), n + 2); // the sections + Refresh + Settings
        assert_eq!(targets[n], SidebarFocus::Refresh);
        assert_eq!(targets[n + 1], SidebarFocus::Section(NavSection::Settings));
    }

    #[test]
    fn sidebar_targets_walk_lidarr_after_the_sections_when_on() {
        let n = SIDEBAR_SECTIONS.len();
        let targets = sidebar_targets(false, true, &[("pl-a".into(), "A".into())]);
        assert_eq!(targets[n], SidebarFocus::Section(NavSection::Lidarr));
        assert_eq!(targets[n + 1], SidebarFocus::Playlist("pl-a".into()));
        assert_eq!(targets.len(), n + 4);
        assert!(
            !sidebar_targets(false, false, &[])
                .contains(&SidebarFocus::Section(NavSection::Lidarr))
        );
    }

    #[test]
    fn only_the_import_stage_has_a_fraction() {
        // The others count upward against no known total, so a bar drawn for
        // them could only be guessing.
        assert_eq!(RefreshStage::Idle.fraction(), None);
        assert_eq!(RefreshStage::Comparing.fraction(), None);
        assert_eq!(RefreshStage::LocalScan(120).fraction(), None);
        assert_eq!(RefreshStage::Import(1, 4).fraction(), Some(0.25));
    }

    #[test]
    fn import_fraction_survives_a_zero_or_overshooting_total() {
        // `total` is 0 for the whole listing pass, and `done` can reach it
        // exactly — neither may produce NaN or a bar wider than its track.
        assert_eq!(RefreshStage::Import(0, 0).fraction(), None);
        assert_eq!(RefreshStage::Import(7, 0).fraction(), None);
        assert_eq!(RefreshStage::Import(9, 4).fraction(), Some(1.0));
    }

    #[test]
    fn labels_drop_a_zero_count_instead_of_showing_it() {
        assert_eq!(RefreshStage::LocalScan(0).label(), "Scanning local files…");
        assert_eq!(
            RefreshStage::LocalScan(42).label(),
            "Scanning local files… 42"
        );
        // A refresh that finds nothing new never leaves this wording.
        assert_eq!(RefreshStage::Comparing.label(), "Checking for new music…");
        assert_eq!(
            RefreshStage::Import(0, 0).label(),
            "Checking for new music…"
        );
        assert_eq!(RefreshStage::Import(3, 10).label(), "Fetching 3/10 albums");
    }
}
