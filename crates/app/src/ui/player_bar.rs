//! Bottom transport bar: track info, play/pause/next/prev, seek, volume.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, Context, ElementId, Entity, EventEmitter, Hsla, IntoElement,
    Render, SharedString, Window, div, ease_out_quint, hsla, img, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};

use crate::assets::{app_icon, icons};
use crate::config::{PlayerBarStyle, ReplayGainMode, ThemePref};
use crate::services::{runtime, waveform};
use crate::state::player::PlayerState;
use crate::state::queue::RepeatMode;
use crate::state::session::Session;
use crate::ui::format_duration;

/// The bar's own height. Public because the root animates the bar in and out
/// (`Settings::hide_idle_player_bar`) by shrinking a clip around it, and a box
/// sized off anything but the bar's real height clips it in the wrong place.
const BAR_H_BASE: f32 = 124.;

/// [`BAR_H_BASE`] at the current UI scale.
pub fn bar_h() -> f32 {
    crate::ui::scaled(BAR_H_BASE)
}

/// Gap the floating style leaves between the card and every window edge.
/// Public because the root places the card by it.
const FLOAT_MARGIN_BASE: f32 = 12.;

pub fn float_margin() -> f32 {
    crate::ui::scaled(FLOAT_MARGIN_BASE)
}

/// The floating card's own height. Deliberately well under `BAR_H`: it is drawn
/// *over* the page rather than beside it, so every pixel it takes is a pixel of
/// the album grid it is standing on.
const FLOAT_BAR_H_BASE: f32 = 84.;

pub fn float_bar_h() -> f32 {
    crate::ui::scaled(FLOAT_BAR_H_BASE)
}

/// Widest the floating card is drawn. Stretched edge to edge it reads as a
/// docked bar that has merely been rounded off; a card the window is visibly
/// wider than is what makes it read as floating over the page.
const FLOAT_MAX_W_BASE: f32 = 1040.;

pub fn float_max_w() -> f32 {
    crate::ui::scaled(FLOAT_MAX_W_BASE)
}

/// Fill alpha of the floating card with `Settings::player_bar_translucent` on.
///
/// The fullscreen panels are `background` at 0.72 and **look** darker and more
/// solid than that number sounds, which is the trap: what is behind them is the
/// overlay's own dimmed, blurred cover, so 28% of a near-black backdrop is
/// composited into every one of them. The card here stands on an album grid at
/// full brightness instead, so the same 0.72 lets cover art through at full
/// strength and the title is set on top of it.
///
/// So the panels' *appearance* is reproduced rather than their constants: the
/// backdrop they borrow their darkness from is folded into the fill
/// (`float_fill`), and the alpha is raised to what is left of the show-through.
/// Even that much show-through is a preference rather than the default, since
/// what it shows through to is whatever cover art the grid happens to be
/// scrolled to — see `player_bar_translucent`.
const FLOAT_FILL_ALPHA: f32 = 0.92;

/// How far the floating card's fill is pulled toward black, standing in for the
/// dark backdrop the fullscreen panels composite in for free.
///
/// Applied in both modes, so turning the translucency on and off changes what
/// shows through and nothing else — an opaque card of a different colour would
/// read as a second style rather than as the same card with the glass taken
/// out.
const FLOAT_DARKEN: f32 = 0.22;

/// The floating card's fill, from the colour the docked bar would use.
///
/// Darkened, and translucent only when asked for — see `FLOAT_FILL_ALPHA`. The
/// hue and saturation are untouched, so the adaptive theme's cover accent
/// survives it; only lightness and alpha move, which is what keeps a light
/// theme's card light (a grey card rather than a white one) instead of turning
/// it into a dark one.
pub fn float_fill(base: Hsla, translucent: bool) -> Hsla {
    Hsla {
        l: base.l * (1. - FLOAT_DARKEN),
        a: if translucent { FLOAT_FILL_ALPHA } else { 1. },
        ..base
    }
}

/// Widest the now-playing and volume columns flanking the transport are drawn.
const SIDE_WIDTH_BASE: f32 = 348.;
/// Narrowest they shrink to: the cover, its gap, and enough room for a title
/// to scroll through.
const SIDE_MIN_BASE: f32 = 170.;
/// Room the transport needs between them (buttons plus a usable seek bar).
const TRANSPORT_MIN_BASE: f32 = 300.;
/// The bar's own horizontal padding (`px_4`) and the gaps either side of the
/// transport (`gap_4`).
const BAR_CHROME_BASE: f32 = 32. + 32.;

/// The bar's own metrics at the current UI scale. `bar_inset` is half of the
/// `px_4`/`gap_4` pair `BAR_CHROME_BASE` counts, and the render uses it for
/// both — the column maths and the element have to agree, or the transport
/// stops being centred at any scale but 100%.
fn side_width_max() -> f32 {
    crate::ui::scaled(SIDE_WIDTH_BASE)
}

fn side_min() -> f32 {
    crate::ui::scaled(SIDE_MIN_BASE)
}

fn transport_min() -> f32 {
    crate::ui::scaled(TRANSPORT_MIN_BASE)
}

fn bar_chrome() -> f32 {
    crate::ui::scaled(BAR_CHROME_BASE)
}

/// The bar's horizontal padding, which is also the gap either side of the
/// transport — a quarter of `bar_chrome()`, which counts both of both.
pub fn bar_inset() -> f32 {
    bar_chrome() / 4.
}

/// Width of the columns flanking the transport, at a given window width.
///
/// Both shrink together: a fixed width pushes the volume block off the edge of
/// a narrow window, and shrinking only one puts the transport off centre, which
/// is the reason the volume column is width-matched to the now-playing block in
/// the first place.
fn side_width(window_width: f32) -> f32 {
    let free = window_width - transport_min() - bar_chrome();
    (free / 2.).clamp(side_min(), side_width_max())
}

/// Where the floating card's bottom edge sits at a given reveal openness.
///
/// The travel is the card's whole height plus its margin, so a closed bar is
/// off the window rather than a low, faint ghost of one still catching the eye
/// through the last of the fade.
pub fn float_bottom(open: f32) -> f32 {
    float_margin() - (float_bar_h() + float_margin()) * (1. - open)
}

/// Where a panel floating *above* the player card sits, at a given bar
/// openness.
///
/// The queue panel takes the floating style with the bar (a docked strip beside
/// a page with a card hovering over it is two designs at once), and it has to
/// clear the card underneath it — which is itself travelling. Tying the panel's
/// bottom to the same `open` keeps the gap between the two constant for the
/// whole of the bar's slide, and a hidden bar (`hide_idle_player_bar`) leaves
/// the panel sitting on the window's own margin rather than on a gap held for
/// something that is not there.
pub fn float_panel_bottom(bar_open: f32) -> f32 {
    float_margin() + (float_bar_h() + float_margin()) * bar_open
}

/// Height at the bottom of the content area the floating card stands over.
///
/// Nothing is *reserved* for the card — a grid scrolling under it is the point
/// of the style — but a page laid out to **fit** the window rather than scroll
/// (the settings grid), and the run-out at the end of one that does scroll,
/// both have to clear it or their last row is unreachable behind the card.
/// Zero for the docked bar, which has a row of its own, and zero while the bar
/// is hidden (`hide_idle_player_bar`), where the space would be held for
/// nothing.
pub fn float_reserve(floating: bool, shown: bool) -> f32 {
    if floating && shown {
        float_bar_h() + float_margin() * 2.
    } else {
        0.
    }
}

/// Width the floating card is drawn at, in a window of `window_width`.
pub fn float_width(window_width: f32) -> f32 {
    (window_width - float_margin() * 2.).min(float_max_w())
}

/// Bubbled to RootView.
pub enum PlayerBarEvent {
    ToggleQueue,
    ToggleFullscreen,
    OpenAlbum(String),
    OpenArtist(String),
}

impl EventEmitter<PlayerBarEvent> for PlayerBar {}

pub struct PlayerBar {
    player: Entity<PlayerState>,
    session: Entity<Session>,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// Editable dB readout for the detailed volume control.
    vol_input: Entity<InputState>,
    /// True while the dB input has focus (don't overwrite the user's typing).
    vol_input_focused: bool,
    /// Seek-bar peaks for the playing track.
    waveform: crate::ui::waveform_slot::WaveformSlot,
    /// Fraction of the seek bar under the cursor, for the hover indicator.
    seek_hover: Option<f32>,
    /// Hover styles can't underline text in gpui (text is shaped at layout,
    /// before hover state exists), so track hover ourselves and re-render.
    title_hovered: bool,
    /// Index of the artist credit currently hovered (for the underline).
    artist_hovered: Option<usize>,
    /// The cover downscaled to the slot (gpui's bilinear sampling aliases a
    /// 512px file drawn at 76px).
    cover: crate::ui::SharpArt,
}

impl PlayerBar {
    pub fn new(
        player: Entity<PlayerState>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_volume = player.read(cx).volume;
        let seek = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001));
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.01)
                .default_value(crate::ui::volume_position(initial_volume))
        });
        let vol_input =
            cx.new(|cx| InputState::new(window, cx).default_value(db_string(initial_volume)));

        cx.subscribe(
            &vol_input,
            |this: &mut Self, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let raw = this.vol_input.read(cx).value().to_string();
                    if let Some(v) = parse_db(&raw) {
                        this.player.update(cx, |p, cx| p.set_volume(v, cx));
                        this.session.update(cx, |s, _| {
                            s.settings.volume = v;
                            s.persist_settings();
                        });
                    }
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.vol_input_focused = true;
                }
                InputEvent::Blur => {
                    this.vol_input_focused = false;
                    cx.notify();
                }
                InputEvent::Change => {}
            },
        )
        .detach();

        cx.observe(&player, |this: &mut Self, _, cx| {
            this.maybe_fetch_waveform(cx);
            cx.notify();
        })
        .detach();

        // Settings toggle for the waveform seek bar lives on the session.
        cx.observe(&session, |this: &mut Self, _, cx| {
            this.maybe_fetch_waveform(cx);
            cx.notify();
        })
        .detach();

        // User dragged the seek slider (set_value does not emit Change).
        cx.subscribe(&seek, |this: &mut Self, _, event, cx| {
            let SliderEvent::Change(value) = event;
            let fraction = value.start();
            this.player.update(cx, |player, _| {
                if let Some(total) = player.duration {
                    player.seek(crate::ui::seek_position(total, fraction));
                }
            });
        })
        .detach();

        cx.subscribe(&volume, |this: &mut Self, _, event, cx| {
            let SliderEvent::Change(value) = event;
            let v = crate::ui::volume_amplitude(value.start());
            this.player
                .update(cx, |player, cx| player.set_volume(v, cx));
            this.session.update(cx, |session, _| {
                session.settings.volume = v;
                session.persist_settings();
            });
        })
        .detach();

        Self {
            player,
            session,
            seek,
            volume,
            vol_input,
            vol_input_focused: false,
            waveform: Default::default(),
            seek_hover: None,
            title_hovered: false,
            artist_hovered: None,
            cover: Default::default(),
        }
    }

    /// Kick off a waveform decode when the current track changed (and the
    /// setting is on), or retry one that failed. See [`WaveformSlot`].
    ///
    /// [`WaveformSlot`]: crate::ui::waveform_slot::WaveformSlot
    fn maybe_fetch_waveform(&mut self, cx: &mut Context<Self>) {
        let Some((id, source)) = self
            .waveform
            .begin(self.player.read(cx), self.session.read(cx))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = runtime::spawn_io(waveform::fetch_peaks(source, id.clone())).await;
            let _ = this.update(cx, |bar, cx| {
                if bar.waveform.finish(&id, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Fine volume adjustment in the dB domain (factor multiplies amplitude).
    /// +1 dB ≈ ×1.122, −1 dB ≈ ×0.891. The slider and dB input resync in
    /// render from the new volume.
    fn nudge_volume(&mut self, factor: f32, _window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.player.read(cx).volume;
        let v = if factor > 1.0 {
            (cur.max(0.001) * factor).min(1.0)
        } else {
            (cur * factor).max(0.0)
        };
        self.player.update(cx, |p, cx| p.set_volume(v, cx));
        self.session.update(cx, |s, _| {
            s.settings.volume = v;
            s.persist_settings();
        });
        cx.notify();
    }
}

/// Amplitude [0,1] as a dB number string for the input (0 → "-inf").
fn db_string(v: f32) -> String {
    if v <= 0.0001 {
        "-inf".into()
    } else {
        format!("{:.1}", 20.0 * v.log10())
    }
}

/// Parse a dB number the user typed into an amplitude [0,1]. Returns None for
/// unparseable text (so the current value is kept).
fn parse_db(raw: &str) -> Option<f32> {
    let t = raw
        .trim()
        .trim_end_matches("dB")
        .trim()
        .trim_end_matches("dB")
        .trim();
    if t.eq_ignore_ascii_case("-inf") || t.is_empty() {
        return Some(0.0);
    }
    let db = t.parse::<f32>().ok()?;
    Some(10f32.powf(db / 20.0).clamp(0.0, 1.0))
}

impl PlayerBar {
    /// True while the volume box has the keyboard, so the root view's
    /// shortcuts leave the digits (and the space between them) alone.
    pub fn is_typing(&self) -> bool {
        self.vol_input_focused
    }
}

impl Render for PlayerBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            title,
            artist,
            position,
            duration,
            playing,
            buffering,
            has_track,
            is_radio,
            shuffle,
            repeat,
            art_path,
            track_id,
        ) = {
            let p = self.player.read(cx);
            let np = p.now_playing();
            (
                np.as_ref().map(|(t, _)| t.clone()),
                np.as_ref().map(|(_, a)| a.clone()),
                p.position,
                p.duration,
                p.playing,
                p.buffering,
                np.is_some(),
                p.is_radio(),
                p.queue.shuffle,
                p.queue.repeat,
                p.current_art_path.clone(),
                p.current_song().map(|s| s.id.clone()),
            )
        };

        // Navigation targets for the track-info text; live radio has none.
        // `artists` is the per-credit list (id + name), each individually
        // clickable — falling back to the single artist/artistId pair.
        let (album_id, artists) = {
            let p = self.player.read(cx);
            if p.is_radio() {
                (None, Vec::new())
            } else if let Some(s) = p.current_song() {
                let artists = crate::ui::artist_credits(
                    &s.artists,
                    s.artist.as_deref(),
                    s.artist_id.as_deref(),
                );
                (s.album_id.clone(), artists)
            } else {
                (None, Vec::new())
            }
        };
        let stream_info = if is_radio {
            crate::ui::radio_info_line(self.player.read(cx), &self.session.read(cx).settings)
        } else {
            crate::ui::stream_info_line(self.player.read(cx), &self.session.read(cx).settings)
        };
        let volume = self.player.read(cx).volume;
        let detailed_volume = self.session.read(cx).settings.detailed_volume;
        let show_queue_button = self.session.read(cx).settings.show_queue_button;
        // ReplayGain badge: only shown while normalization is actually applied.
        let replay_gain = self.player.read(cx).replay_gain_active();
        // Output device shown under the volume slider (same setting).
        let device_line = self
            .session
            .read(cx)
            .settings
            .stream_info_bar
            .then(|| {
                let p = self.player.read(cx);
                // A card opened directly carries the format it runs at, which
                // is the thing worth checking there.
                p.output_device.clone().map(|d| match &p.output_direct {
                    Some(format) => format!("{d} · {format}"),
                    None => d,
                })
            })
            .flatten()
            .filter(|d| !d.trim().is_empty());
        // Volume is fixed at unity on a card opened directly.
        let direct_output = self.player.read(cx).output_direct.is_some();
        let reduced_motion = self.session.read(cx).settings.reduced_motion;

        let seek_fraction = match duration {
            Some(total) if total > Duration::ZERO => {
                (position.as_secs_f32() / total.as_secs_f32()).clamp(0., 1.)
            }
            _ => 0.,
        };
        // Keep the seek slider in sync with playback position.
        if duration.is_some_and(|total| total > Duration::ZERO)
            && (self.seek.read(cx).value().start() - seek_fraction).abs() > 1e-4
        {
            self.seek
                .update(cx, |s, cx| s.set_value(seek_fraction, window, cx));
        }
        // Keep the volume slider in sync (also reflects media-key / dB-input
        // changes), and refresh the dB input unless the user is editing it.
        let vol_pos = crate::ui::volume_position(volume);
        if (self.volume.read(cx).value().start() - vol_pos).abs() > 1e-4 {
            self.volume
                .update(cx, |s, cx| s.set_value(vol_pos, window, cx));
        }
        if !self.vol_input_focused {
            let db = db_string(volume);
            if self.vol_input.read(cx).value().as_ref() != db {
                self.vol_input
                    .update(cx, |s, cx| s.set_value(db, window, cx));
            }
        }

        let waveform_enabled = self.session.read(cx).settings.waveform_seekbar;
        let waveform_drag = self.session.read(cx).settings.waveform_drag;

        let time_now = format_duration(position);
        let time_total = duration
            .map(format_duration)
            .unwrap_or_else(|| "-:--".into());

        // Width of the now-playing block (cover + text) and, so the transport
        // in between lands in the middle of the bar rather than 50px right of
        // it, of the volume block facing it. Long titles are handled by
        // scrolling them, not by widening the column.
        let floating = self.session.read(cx).settings.player_bar_style == PlayerBarStyle::Floating;
        let translucent = self.session.read(cx).settings.player_bar_translucent;
        // The columns are sized off the *bar's* width, not the window's: the
        // floating card is inset by a margin on each side, and sizing it off
        // the window overflows it by exactly that much in a narrow window.
        let window_w = f32::from(window.viewport_size().width);
        let bar_width = if floating {
            float_width(window_w)
        } else {
            window_w
        };
        let side_width = side_width(bar_width);
        // The volume block: never wider than the column it sits in, which
        // shrinks with the window.
        let meta_w = 240_f32.min(side_width);
        // The floating card is over the page, not beside it: it is shorter,
        // and everything sized off its height comes down with it.
        let bar_h = if floating { float_bar_h() } else { bar_h() };
        let cover_px = crate::ui::scaled(if floating { 56. } else { 76. });
        let wave_h = crate::ui::scaled(if floating { 20. } else { 26. });

        // Small, quiet transport icon buttons; primary circular play.
        let icon_btn = |id: &'static str, icon_path: &'static str, active: bool| {
            Button::new(id)
                .ghost()
                .small()
                .icon(app_icon(icon_path))
                .when(active, |b| b.primary())
        };

        // Adaptive theme: tint the bar with the cover-derived accent fading to
        // black; other themes keep the flat sidebar colour. The tint is shared
        // with the fullscreen overlay's gradient (see `ui::player_tint`).
        //
        // `player_bar_tint` opts out of the backdrop alone — the accent stays
        // on the buttons, the sliders and the seek bar, which is the rest of
        // what the Adaptive theme does. A gradient under the bar is the one
        // part of it that sits behind text all the time.
        let theme_pref = self.session.read(cx).settings.theme;
        let is_adaptive =
            theme_pref == ThemePref::Adaptive && self.session.read(cx).settings.player_bar_tint;
        let sidebar = cx.theme().sidebar;
        let accent_bg = crate::ui::player_tint(theme_pref, cx);

        h_flex()
            .w_full()
            .h(px(bar_h))
            .flex_none()
            .px(px(bar_inset()))
            .gap(px(bar_inset()))
            .items_center()
            .map(|this| {
                if floating {
                    // Same translucent card as the fullscreen overlay's
                    // panels (queue/lyrics/tuning card), so a bar hovering
                    // over the UI reads as part of the same design rather
                    // than a docked strip cut loose.
                    this.rounded_2xl()
                        .shadow_xl()
                        .border_1()
                        .border_color(cx.theme().border.opacity(0.6))
                        .occlude()
                } else {
                    this.border_t_1().border_color(hsla(0., 0., 0.5, 0.15))
                }
            })
            .map(|this| {
                let fill = |c: Hsla| {
                    if floating {
                        float_fill(c, translucent)
                    } else {
                        c
                    }
                };
                if is_adaptive {
                    this.bg(linear_gradient(
                        90.,
                        linear_color_stop(fill(accent_bg), 0.),
                        linear_color_stop(fill(hsla(0., 0., 0., 1.)), 1.),
                    ))
                } else if floating {
                    // The overlay panels' own fill, not the docked bar's
                    // `sidebar`: a card hovering over the page is one of them.
                    this.bg(fill(cx.theme().background))
                } else {
                    this.bg(sidebar)
                }
            })
            // Cover opens the fullscreen player; title/artist navigate to the
            // album/artist pages.
            .child(
                h_flex()
                    .w(px(side_width))
                    .flex_none()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .id("np-cover")
                            .group("np-cover")
                            .relative()
                            .size(px(cover_px))
                            .flex_none()
                            .rounded_md()
                            .bg(cx.theme().muted)
                            .overflow_hidden()
                            .shadow_sm()
                            // Art only with a track: the two branches are
                            // mutually exclusive, and drawing both stacks the
                            // placeholder on top of whatever art was last set.
                            .when_some(art_path.filter(|_| has_track && !is_radio), |this, path| {
                                // Keyed by the art, not by the track: the id is
                                // what makes gpui drop the animation state and
                                // replay the fade, and consecutive tracks in one
                                // album share a cover path (`PlayerState` keeps
                                // it when the album-scoped art key is unchanged).
                                // Keyed by track, an unchanged image re-faded on
                                // every track change and the cover visibly blinked.
                                let anim_id: SharedString =
                                    format!("np-cover-art-{}", path.display()).into();
                                // Keyed above by the source, so the sharp copy
                                // replacing it doesn't replay the fade.
                                let path = self.cover.path(&path, cover_px, window, cx);
                                this.child(
                                    img(path).size(px(cover_px)).rounded_md().with_animation(
                                        ElementId::Name(anim_id),
                                        Animation::new(crate::ui::transition(reduced_motion, 120))
                                            .with_easing(ease_out_quint()),
                                        |this, t| this.opacity(t),
                                    ),
                                )
                            })
                            // Placeholder icon while no artwork. A station has
                            // none by definition, so it gets its own mark
                            // rather than an empty slot.
                            .when(!has_track || is_radio, |this| {
                                this.flex().items_center().justify_center().map(|this| {
                                    if is_radio {
                                        this.text_color(cx.theme().primary)
                                            .child(app_icon(icons::RADIO).with_size(px(30.)))
                                    } else {
                                        this.text_color(cx.theme().muted_foreground)
                                            .child(app_icon(icons::MUSIC))
                                    }
                                })
                            })
                            // Clickable either way: the fullscreen view is
                            // worth opening with nothing playing (it is where
                            // the visualizer lives), and refusing to open it
                            // once the queue runs out is just a dead end.
                            .map(|this| {
                                this.cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(PlayerBarEvent::ToggleFullscreen);
                                    }))
                                    // Expand hint over the artwork on hover.
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded_md()
                                            .bg(gpui::hsla(0., 0., 0., 0.45))
                                            .text_color(gpui::white())
                                            .invisible()
                                            .group_hover("np-cover", |s| s.visible())
                                            .child(Icon::new(IconName::Maximize)),
                                    )
                            }),
                    )
                    .child(
                        v_flex()
                            .gap_0()
                            .min_w_0()
                            .flex_1()
                            .child({
                                // Titles longer than the column scroll rather
                                // than get cut off — radio track titles run
                                // long, and a clipped one is unreadable.
                                let title_width = px(side_width - 76. - 12.);
                                let base = div().child(crate::ui::scrolling_line(
                                    "np-title-text",
                                    title.unwrap_or_else(|| "Not playing".into()).into(),
                                    title_width,
                                    window.rem_size() * 0.875,
                                    gpui::FontWeight::MEDIUM,
                                    (!has_track).then(|| cx.theme().muted_foreground),
                                    reduced_motion,
                                    window,
                                ));
                                match album_id {
                                    Some(id) => base
                                        .id("np-title")
                                        .cursor_pointer()
                                        .when(self.title_hovered, |s| s.underline())
                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                            if this.title_hovered != *hovered {
                                                this.title_hovered = *hovered;
                                                cx.notify();
                                            }
                                        }))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(PlayerBarEvent::OpenAlbum(id.clone()));
                                        }))
                                        .into_any_element(),
                                    None => base.into_any_element(),
                                }
                            })
                            .child({
                                // Radio (or no credits): plain subtitle text.
                                if is_radio || artists.is_empty() {
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .truncate()
                                        .child(artist.unwrap_or_default())
                                        .into_any_element()
                                } else {
                                    // One clickable span per artist, comma-joined.
                                    let mut row = h_flex()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground);
                                    let last = artists.len() - 1;
                                    for (i, (name, id)) in artists.into_iter().enumerate() {
                                        let span = match id {
                                            Some(id) => div()
                                                .id(("np-artist", i))
                                                .flex_none()
                                                .cursor_pointer()
                                                .when(self.artist_hovered == Some(i), |s| {
                                                    s.underline()
                                                })
                                                .on_hover(cx.listener(
                                                    move |this, hovered: &bool, _, cx| {
                                                        let now = hovered.then_some(i);
                                                        if this.artist_hovered != now
                                                            && (this.artist_hovered == Some(i)
                                                                || *hovered)
                                                        {
                                                            this.artist_hovered = now;
                                                            cx.notify();
                                                        }
                                                    },
                                                ))
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.emit(PlayerBarEvent::OpenArtist(id.clone()));
                                                }))
                                                .child(name)
                                                .into_any_element(),
                                            None => div().child(name).into_any_element(),
                                        };
                                        row = row.child(span);
                                        if i != last {
                                            row = row.child(div().flex_none().child(", "));
                                        }
                                    }
                                    row.into_any_element()
                                }
                            })
                            .when_some(stream_info, |this, info| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground.opacity(0.8))
                                        .child(info),
                                )
                            })
                            .with_animation(
                                ElementId::Name(
                                    format!("np-info-{}", track_id.as_deref().unwrap_or("none"))
                                        .into(),
                                ),
                                Animation::new(crate::ui::transition(reduced_motion, 120))
                                    .with_easing(ease_out_quint()),
                                |this, t| this.opacity(t),
                            ),
                    ),
            )
            // Transport + seek. The waveform is a taller, busier shape than
            // the slider — give it more breathing room below the controls.
            .child(
                v_flex()
                    .flex_1()
                    .gap(
                        match (waveform_enabled && self.waveform.peaks.is_some(), floating) {
                            // The waveform is a taller, busier shape than the
                            // slider and wants room under the controls — room the
                            // floating card does not have to give.
                            (true, false) => px(10.),
                            (true, true) => px(4.),
                            (false, _) => px(2.),
                        },
                    )
                    .items_center()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            // Queue controls mean nothing on a live stream:
                            // there is no queue, and nothing to skip to.
                            .child(
                                icon_btn("shuffle", icons::SHUFFLE, shuffle && !is_radio)
                                    .disabled(is_radio)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.player.update(cx, |p, cx| p.toggle_shuffle(cx));
                                    })),
                            )
                            .child(
                                icon_btn("prev", icons::SKIP_BACK, false)
                                    .disabled(!has_track || is_radio)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.player.update(cx, |p, cx| p.previous(cx));
                                    })),
                            )
                            .child(
                                Button::new("play-pause")
                                    .primary()
                                    .icon(if buffering {
                                        Icon::new(IconName::LoaderCircle)
                                    } else if playing {
                                        app_icon(icons::PAUSE)
                                    } else {
                                        app_icon(icons::PLAY)
                                    })
                                    .disabled(!has_track)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.player.update(cx, |p, cx| p.toggle_play(cx));
                                    })),
                            )
                            .child(
                                icon_btn("next", icons::SKIP_FORWARD, false)
                                    .disabled(!has_track || is_radio)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.player.update(cx, |p, cx| p.next(cx));
                                    })),
                            )
                            .child(
                                icon_btn(
                                    "repeat",
                                    if repeat == RepeatMode::One {
                                        icons::REPEAT_1
                                    } else {
                                        icons::REPEAT
                                    },
                                    repeat != RepeatMode::Off && !is_radio,
                                )
                                .disabled(is_radio)
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.player.update(cx, |p, cx| p.cycle_repeat(cx));
                                    },
                                )),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .max_w(px(640.))
                            .gap_2()
                            .items_center()
                            // Live radio has no timeline: the on-air badge and
                            // how long the stream has been running take the
                            // seek bar's place, centred where it would be.
                            .when(is_radio, |this| {
                                this.justify_center().child(crate::ui::live_badge(
                                    "bar-live",
                                    cx.theme().primary,
                                    Some(position),
                                    cx,
                                ))
                            })
                            .when(!is_radio, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(time_now),
                                )
                                .map(|this| {
                                    // Waveform seek bar when enabled and
                                    // decoded; slider otherwise.
                                    let bar = match (waveform_enabled, self.waveform.peaks.clone())
                                    {
                                        (true, Some(peaks)) => crate::ui::waveform_seek_bar(
                                            "bar-waveform",
                                            &peaks,
                                            seek_fraction,
                                            wave_h,
                                            cx.theme().primary,
                                            cx.theme().muted_foreground.opacity(0.35),
                                            waveform_drag,
                                            self.player.clone(),
                                        ),
                                        _ => div()
                                            .flex_1()
                                            .child(Slider::new(&self.seek))
                                            .into_any_element(),
                                    };
                                    let view = cx.entity();
                                    this.child(crate::ui::seek_hover_wrap(
                                        "bar-seek-hover",
                                        self.seek_hover,
                                        duration,
                                        bar,
                                        move |fraction, cx| {
                                            view.update(cx, |bar, cx| {
                                                if bar.seek_hover != fraction {
                                                    bar.seek_hover = fraction;
                                                    cx.notify();
                                                }
                                            });
                                        },
                                        cx,
                                    ))
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(time_total),
                                )
                            }),
                    ),
            )
            // ReplayGain line, volume + queue toggle, output-device line.
            // The three rows share a common left edge; the slider stretches to
            // the right so the block stays anchored to the bar's right side.
            .child(
                h_flex().w(px(side_width)).flex_none().justify_end().child(
                    v_flex()
                        .w(px(meta_w))
                        .gap_1p5()
                        // ReplayGain status chip: highlighted while playing; click
                        // opens a menu to change or disable the mode.
                        .when_some(replay_gain, |this, (label, db)| {
                            // The icon and tooltip say what this is; the
                            // line itself only carries the gain and its mode.
                            // Auto's pick goes on the line, that it was Auto's
                            // in the tooltip: the column has no room for both.
                            let auto = label.ends_with(" (auto)");
                            let base = label.trim_end_matches(" (auto)");
                            let mut chars = base.chars();
                            let shown = chars
                                .next()
                                .map(|c| c.to_uppercase().chain(chars).collect::<String>())
                                .unwrap_or_default();
                            let text = match db {
                                Some(db) => format!("{} dB · {shown}", signed_db(db)),
                                None => format!("No tag · {shown}"),
                            };
                            let mode = if auto { " (Auto mode)" } else { "" };
                            let tip = match db {
                                Some(_) => format!("ReplayGain: {base} gain applied{mode}"),
                                None => {
                                    format!("ReplayGain: {base} gain{mode}, no tag on this track")
                                }
                            };
                            let current = self.session.read(cx).settings.replay_gain;
                            let player = self.player.clone();
                            let session = self.session.clone();
                            this.child(
                                h_flex().w_full().child(
                                    Popover::new("replaygain-menu")
                                        .trigger(
                                            MetaTrigger::new(
                                                "rg-trigger",
                                                icons::AUDIO_LINES,
                                                text,
                                                meta_w,
                                            )
                                            .tooltip(tip),
                                        )
                                        .content(move |_state, _window, cx| {
                                            let opts = [
                                                ("Off", ReplayGainMode::Off),
                                                ("Track", ReplayGainMode::Track),
                                                ("Album", ReplayGainMode::Album),
                                                ("Auto", ReplayGainMode::Auto),
                                            ];
                                            let mut menu = v_flex().gap_0p5().min_w(px(140.));
                                            for (i, (lbl, mode)) in opts.into_iter().enumerate() {
                                                let player = player.clone();
                                                let session = session.clone();
                                                menu = menu.child(
                                                    div()
                                                        .id(("rg-opt", i))
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .text_sm()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .hover(|s| s.bg(cx.theme().muted))
                                                        .when(current == mode, |s| {
                                                            s.text_color(cx.theme().primary)
                                                        })
                                                        .on_click(cx.listener(
                                                            move |state, _, window, cx| {
                                                                player.update(cx, |p, cx| {
                                                                    p.set_replay_gain(mode, cx)
                                                                });
                                                                session.update(cx, |s, _| {
                                                                    s.settings.replay_gain = mode;
                                                                    s.persist_settings();
                                                                });
                                                                state.dismiss(window, cx);
                                                            },
                                                        ))
                                                        .child(lbl),
                                                );
                                            }
                                            menu
                                        }),
                                ),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .gap_5()
                                .items_center()
                                // Volume group fills the row; slider stretches.
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .gap_2()
                                        .items_center()
                                        .map(|this| {
                                            if direct_output {
                                                // Unity on a card opened directly:
                                                // say so rather than grey a slider.
                                                this.child(crate::ui::direct_badge(
                                                    "np-direct",
                                                    false,
                                                    cx,
                                                ))
                                                .child(div().flex_1())
                                            } else {
                                                this.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(app_icon(if volume < 0.5 {
                                                            icons::VOLUME_LOW
                                                        } else {
                                                            icons::VOLUME_HIGH
                                                        })),
                                                )
                                            }
                                        })
                                        .when(!direct_output, |this| {
                                            if detailed_volume {
                                                // [−] [editable dB] [+] — no slider.
                                                this.child(
                                                    Button::new("vol-down")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("−")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.nudge_volume(
                                                                    0.891_25, window, cx,
                                                                )
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(56.))
                                                        .child(Input::new(&self.vol_input).small()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child("dB"),
                                                )
                                                .child(
                                                    Button::new("vol-up")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("+")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.nudge_volume(
                                                                    1.122_02, window, cx,
                                                                )
                                                            },
                                                        )),
                                                )
                                                // Spacer keeps the queue button at the edge.
                                                .child(div().flex_1())
                                            } else {
                                                this.child(
                                                    div().flex_1().child(Slider::new(&self.volume)),
                                                )
                                            }
                                        }),
                                )
                                .when(show_queue_button, |this| {
                                    this.child(
                                        Button::new("queue-toggle")
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::new(IconName::PanelRight))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(PlayerBarEvent::ToggleQueue);
                                            })),
                                    )
                                }),
                        )
                        .when_some(device_line, |this, device| {
                            // Nothing here is the choice while a card is open
                            // directly (that one is picked in Settings).
                            let selected = {
                                let s = &self.session.read(cx).settings;
                                s.output_direct.is_none().then(|| s.output_device.clone())
                            };
                            let player = self.player.clone();
                            let session = self.session.clone();
                            this.child(
                                // Click the device name to switch outputs.
                                h_flex().w_full().child(
                                    Popover::new("output-device")
                                        .trigger(MetaTrigger::new(
                                            "output-device-trigger",
                                            icons::HEADPHONES,
                                            device,
                                            meta_w,
                                        ))
                                        .content(move |_state, _window, cx| {
                                            let opts: Vec<(String, Option<String>)> =
                                                std::iter::once((
                                                    "System default".to_string(),
                                                    None,
                                                ))
                                                .chain(
                                                    playback::output_devices()
                                                        .into_iter()
                                                        .map(|d| (d.clone(), Some(d))),
                                                )
                                                .collect();
                                            let mut menu = v_flex()
                                                .id("output-device-menu")
                                                .gap_0p5()
                                                .min_w(px(220.))
                                                // Long sink names wrap instead of
                                                // running off the popover.
                                                .max_w(px(360.))
                                                .max_h(px(280.))
                                                .overflow_y_scroll();
                                            for (i, (label, value)) in opts.into_iter().enumerate()
                                            {
                                                let is_sel = selected.as_ref().is_some_and(|s| {
                                                    s.as_deref() == value.as_deref()
                                                });
                                                let player = player.clone();
                                                let session = session.clone();
                                                menu = menu.child(
                                                    div()
                                                        .id(("dev-opt", i))
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .text_sm()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .hover(|s| s.bg(cx.theme().muted))
                                                        .when(is_sel, |s| {
                                                            s.text_color(cx.theme().primary)
                                                        })
                                                        .on_click(cx.listener(
                                                            move |state, _, window, cx| {
                                                                let v = value.clone();
                                                                // Picking a shared device leaves
                                                                // direct output.
                                                                player.update(cx, |p, cx| {
                                                                    p.set_direct_output(None, cx);
                                                                    p.set_output_device(
                                                                        v.clone(),
                                                                        cx,
                                                                    )
                                                                });
                                                                session.update(cx, |s, _| {
                                                                    s.settings.output_direct = None;
                                                                    s.settings.output_device =
                                                                        v.clone();
                                                                    s.persist_settings();
                                                                });
                                                                state.dismiss(window, cx);
                                                            },
                                                        ))
                                                        .child(label),
                                                );
                                            }
                                            menu
                                        }),
                                ),
                            )
                        }),
                ),
            )
    }
}

/// "−10.4", "+2.0", "0.0": a true minus sign, matching the volume buttons.
fn signed_db(db: f32) -> String {
    if db <= -0.05 {
        format!("\u{2212}{:.1}", -db)
    } else if db >= 0.05 {
        format!("+{db:.1}")
    } else {
        "0.0".into()
    }
}

/// A status line under the volume row (ReplayGain, output device) that
/// opens a picker: icon, text, chevron. A plain element rather than a
/// `Button`: a button's label is `flex_none`, so a long sink name (Bluetooth
/// and USB ones often are) pushed the line past the bar. The negative left margin cancels the padding so the icon
/// lines up with the volume icon above.
#[derive(IntoElement)]
struct MetaTrigger {
    id: &'static str,
    icon: &'static str,
    label: String,
    /// Width of the block the line sits in.
    room: f32,
    tooltip: Option<String>,
    selected: bool,
}

impl MetaTrigger {
    fn new(id: &'static str, icon: &'static str, label: String, room: f32) -> Self {
        Self {
            id,
            icon,
            label,
            room,
            tooltip: None,
            selected: false,
        }
    }

    /// Defaults to the label, the full text of a truncated name.
    fn tooltip(mut self, tooltip: String) -> Self {
        self.tooltip = Some(tooltip);
        self
    }
}

impl gpui_component::Selectable for MetaTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for MetaTrigger {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let tip = self.tooltip.unwrap_or_else(|| self.label.clone());
        // The text gets an exact width: left to flex shrinking, gpui shapes it
        // at its natural width and the box then clips it mid-glyph, with no
        // ellipsis. Room = block + the 6px pulled left − padding, icons, gaps.
        let font_size = window.rem_size() * 0.75;
        let style = window.text_style();
        let run = gpui::TextRun {
            len: self.label.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let natural = f32::from(
            window
                .text_system()
                .shape_line(self.label.clone().into(), font_size, &[run], None)
                .width,
        );
        let text_w = natural.ceil().min((self.room - 42.).max(0.).floor());
        h_flex()
            .id(self.id)
            .flex_none()
            .ml(px(-6.))
            .gap_1p5()
            .px_1p5()
            .py_0p5()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .hover(|s| s.bg(cx.theme().muted))
            .when(self.selected, |s| s.bg(cx.theme().muted))
            .child(div().flex_none().child(app_icon(self.icon).xsmall()))
            .child(div().w(px(text_w)).truncate().child(self.label))
            .child(
                div()
                    .flex_none()
                    .opacity(0.7)
                    .child(Icon::new(IconName::ChevronDown).xsmall()),
            )
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FLOAT_FILL_ALPHA, float_bar_h, float_bottom, float_fill, float_margin, float_max_w,
        float_panel_bottom, float_reserve, float_width, side_min, side_width, side_width_max,
    };
    use gpui::hsla;

    #[test]
    fn only_a_shown_floating_card_reserves_room_under_the_page() {
        assert_eq!(float_reserve(false, true), 0.);
        assert_eq!(float_reserve(false, false), 0.);
        assert_eq!(float_reserve(true, false), 0.);
        // Its whole height plus the margin above and below it.
        assert_eq!(
            float_reserve(true, true),
            float_bar_h() + float_margin() * 2.
        );
        // A page clearing the reserve clears the card's top edge.
        assert!(float_reserve(true, true) >= float_bottom(1.) + float_bar_h());
    }

    #[test]
    fn the_floating_fill_darkens_without_moving_the_colour() {
        let accent = hsla(0.6, 0.5, 0.4, 1.);
        let fill = float_fill(accent, true);
        assert_eq!((fill.h, fill.s), (accent.h, accent.s));
        assert!(fill.l < accent.l);
        assert_eq!(fill.a, FLOAT_FILL_ALPHA);
    }

    #[test]
    fn only_the_alpha_moves_with_the_translucency() {
        // The two modes are the same card with and without show-through, so
        // nothing but the alpha may differ between them.
        let accent = hsla(0.6, 0.5, 0.4, 1.);
        let glass = float_fill(accent, true);
        let solid = float_fill(accent, false);
        assert_eq!(solid.a, 1.);
        assert_eq!((solid.h, solid.s, solid.l), (glass.h, glass.s, glass.l));
    }

    #[test]
    fn a_light_theme_keeps_a_light_card() {
        // Darkening is a shade off white, not a flip to a dark card.
        assert!(float_fill(hsla(0., 0., 1., 1.), true).l > 0.7);
        // And black has nothing to give up.
        assert_eq!(float_fill(hsla(0., 0., 0., 1.), true).l, 0.);
    }

    #[test]
    fn the_floating_card_rests_a_margin_off_the_bottom_edge() {
        assert_eq!(float_bottom(1.), float_margin());
    }

    #[test]
    fn a_closed_floating_card_is_off_the_window() {
        let bottom = float_bottom(0.);
        assert!(
            bottom + float_bar_h() <= 0.,
            "top edge still on screen: {bottom}"
        );
    }

    #[test]
    fn a_floating_panel_clears_the_card_and_falls_back_to_the_margin() {
        // Open bar: the panel clears the whole card and the gap either side.
        assert_eq!(
            float_panel_bottom(1.),
            float_margin() + float_bar_h() + float_margin()
        );
        // No bar on screen: the panel sits on the window's own margin rather
        // than on a gap held for something that is not there.
        assert_eq!(float_panel_bottom(0.), float_margin());
        // The gap between the two holds for the whole of the bar's travel.
        for open in [0.25, 0.5, 0.75] {
            let gap = float_panel_bottom(open) - (float_bottom(open) + float_bar_h());
            assert!((gap - float_margin()).abs() < 0.01, "{open}: {gap}");
        }
    }

    #[test]
    fn the_floating_card_insets_a_narrow_window_and_caps_a_wide_one() {
        assert_eq!(float_width(900.), 900. - float_margin() * 2.);
        assert_eq!(float_width(2560.), float_max_w());
        // Never wider than the window it is inset in.
        for w in [400., 700., 1040., 1064., 1600.] {
            assert!(float_width(w) <= w - float_margin() * 2. + 0.01, "{w}");
        }
    }

    #[test]
    fn wide_windows_keep_the_full_side_columns() {
        assert_eq!(side_width(1400.), side_width_max());
        assert_eq!(side_width(1060.), side_width_max());
    }

    #[test]
    fn narrow_windows_shrink_both_columns_together() {
        // Both sides shrink, so the transport keeps its room and stays centred.
        for w in [1000., 900., 800., 700., 600.] {
            let side = side_width(w);
            assert!((side_min()..=side_width_max()).contains(&side));
            assert!(
                2. * side + 300. + 64. <= w + 0.5 || side == side_min(),
                "{w}"
            );
        }
    }

    #[test]
    fn the_columns_never_shrink_past_the_cover_and_its_title() {
        assert_eq!(side_width(200.), side_min());
    }
}
