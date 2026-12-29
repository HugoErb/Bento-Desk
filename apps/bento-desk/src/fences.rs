//! Fence windows: creation inside the desktop layer, drawing, and mouse
//! interaction (move, resize, roll-up, tabs, scrolling, renaming).

use bento_core::color::{Rgba, Tint};
use bento_core::display::{ScreenFit, geometry_to_px_fit, px_to_geometry_fit, screen_fits};
use bento_core::geometry::{Point, Rect, dip_to_px};
use bento_core::grid::{FrameMetrics, Grid, fence_cell, icon_offset};
use bento_core::i18n::Msg;
use bento_core::model::{
    Fence, FenceGeometry, FenceId, FenceStyle, Tab, TabContent, TabId, TitleMode,
};
use bento_core::settings::OpenTrigger;
use bento_core::snap::{self, Edges, SnapConfig};
use bento_render::copies::{CopyMetrics, IconCopy, draw_copies};
use bento_render::fence::{
    BackdropView, FrameHit, FrameLayout, FrameView, LockHint, PortalHeader, ScrollView, TabView,
    border_width, draw_backdrop, draw_frame, glow_follows_hover,
};
use bento_win::Hwnd;
use bento_win::desktop::DesktopLayer;
use bento_win::dragdrop::{DragEvent, DropRegistration, take_dragged, take_dropped};
use bento_win::gfx::{Canvas, Gfx, RectF, Surface};
use bento_win::hooks::unpack_point;
use bento_win::window::{self, Cursor, Font, Kind, Message, OwnedWindow, msg};

use crate::app::{App, CLASS_FENCE, Timer, WM_DRAG, WM_EDIT};
use crate::sync::Placed;

/// Mouse operation in progress on a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    Pending(FrameHit),
    Move,
    Resize(Edges),
    /// The fence is locked: nothing moves until the button is released.
    Refused,
}

#[derive(Clone, Copy, Debug)]
pub struct FrameDrag {
    pub kind: DragKind,
    pub start_mouse: Point,
    pub start_rect: Rect,
}

/// Bounds of the roll-up animation duration (milliseconds).
const ROLL_ANIM_MIN_MS: u32 = 50;
const ROLL_ANIM_MAX_MS: u32 = 2000;
/// While a fence is temporarily open, how often the pointer is checked.
const COLLAPSE_POLL_MS: u32 = 40;
/// Icons still marked as dragged this long after the button was released
/// are not any more: the end of the drag was missed.
const DRAG_LOST_MS: u64 = 2000;
/// While icons are dragged over a locked fence, how often its padlock
/// trembles again.
const LOCK_AGAIN_MS: u128 = 900;
/// After an animation with icon copies, how long the copies stay at most
/// over the real icons, the time Explorer takes to put them in place and
/// to read their images again when it had forgotten them (it then shows a
/// generic icon for a moment).
const HANDOFF_MS: u64 = 400;
/// When the real icons cannot be watched: how long the copies still stay
/// once Explorer has moved them, the time it takes to paint them (about
/// one screen refresh).
const HANDOFF_PAINT_MS: u64 = 20;
/// Before a fence with icon copies rolls up, how long it waits at most for
/// Explorer to move the real icons away (it takes 50 to 150 ms): until
/// then it keeps its height, under a picture of the screen taken before
/// (see [`FenceUi::cover`]). The real icons would otherwise stay visible
/// under the rising bottom edge.
const CLEAR_MAX_MS: u64 = 250;
/// Identifies a watch of the real icons (see [`App::watch_icons_painted`]).
static PAINT_TOKEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Height animation between the rolled-up and the open rectangle. The top
/// edge stays in place, the bottom edge moves. It may start later than
/// created (see [`CLEAR_MAX_MS`]).
#[derive(Clone, Copy, Debug)]
pub struct RollAnim {
    from_bottom: i32,
    start: std::time::Instant,
    duration_ms: f32,
}

impl RollAnim {
    fn progress(&self, now: std::time::Instant) -> f32 {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        (ms / self.duration_ms).clamp(0.0, 1.0)
    }

    fn done(&self, now: std::time::Instant) -> bool {
        self.progress(now) >= 1.0
    }

    /// Bottom edge at `now`, ease-out cubic towards `to`.
    fn bottom(&self, to: i32, now: std::time::Instant) -> i32 {
        let t = self.progress(now);
        let e = 1.0 - (1.0 - t).powi(3);
        self.from_bottom + ((to - self.from_bottom) as f32 * e).round() as i32
    }
}

/// Style, tabs, active tab, title visibility and portal header of a frame.
type FrameData = (FenceStyle, Vec<TabView>, usize, bool, Option<PortalHeader>);

/// In-place rename box.
pub struct InlineEdit {
    pub fence: FenceId,
    pub window: OwnedWindow,
    _font: Font,
}

/// Windows and display state of one fence of the current page.
pub struct FenceUi {
    pub id: FenceId,
    pub backdrop: OwnedWindow,
    pub frame: OwnedWindow,
    back_surface: Option<Surface>,
    frame_surface: Option<Surface>,
    drop: Option<DropRegistration>,
    layer: DesktopLayer,
    /// Displayed rectangle (title only when rolled up), screen pixels.
    pub rect: Rect,
    /// Rectangle when unrolled.
    pub full_rect: Rect,
    pub dpi: u32,
    pub monitor: String,
    pub rolled: bool,
    pub temp_open: bool,
    /// Open state last shown, `None` before the first placement (no
    /// animation when a fence appears).
    shown_open: Option<bool>,
    anim: Option<RollAnim>,
    /// The running animation draws copies of the icons (see
    /// [`bento_render::copies`]): every image was ready when it started.
    copies: bool,
    /// Copies still drawn until then, after the animation.
    handoff: Option<std::time::Instant>,
    /// Watch of the real icons running for this handoff, 0 when none.
    paint_token: usize,
    /// The animation waits for Explorer to move real icons away before it
    /// starts (see [`CLEAR_MAX_MS`]); no copy is drawn yet.
    held: bool,
    /// While held or during the handoff: picture of the screen with the
    /// icons, and the position of its top-left corner. Drawn over the real
    /// ones, it hides the moment Explorer removes them or paints them
    /// again, which nobody can time: the icons would blink. The copies
    /// cannot do it: over the real icons, their shadows and soft edges look
    /// darker.
    cover: Option<(Point, bento_core::image::Image)>,
    /// Free icons drawn as copies during this animation (key and home,
    /// see [`crate::sync::free_under`]), in `free_window`.
    free: Vec<(String, Point)>,
    free_window: Option<OwnedWindow>,
    free_surface: Option<Surface>,
    /// When the pointer was first seen outside the temporarily opened
    /// fence (delay before rolling up again).
    left_at: Option<std::time::Instant>,
    pub hovered_frame: bool,
    pub hovered_body: bool,
    pub mouse: Option<Point>,
    pub drag: Option<FrameDrag>,
    pub drop_tab: Option<usize>,
    /// Padlock shown after a refused action: when it started, last state
    /// drawn.
    lock: Option<(std::time::Instant, LockHint)>,
    pub hidden: bool,
    pub visible: bool,
    pub portal: bool,
    pub max_scroll: u32,
    pub visible_rows: u32,
    pub tint: Option<Rgba>,
    pub portal_state: Option<crate::portals::PortalState>,
}

impl FenceUi {
    pub fn animating(&self) -> bool {
        self.anim.is_some() || self.handoff.is_some()
    }

    /// Icon copies are drawn now: during the animation, and while the
    /// real icons come back after unrolling.
    fn shows_copies(&self) -> bool {
        let unrolled = self.handoff.is_some() && self.shown_open == Some(true);
        self.copies
            && (self.anim.is_some() || unrolled)
            && !self.held
            && !self.hidden
            && !self.portal
    }

    /// Copies of the free icons are drawn now.
    fn shows_free(&self) -> bool {
        !self.free.is_empty() && self.animating() && !self.held && !self.hidden
    }

    /// Picture drawn now over the real icons of the fence (`in_frame`) or
    /// over the free icons under it.
    fn shown_cover(&self, in_frame: bool) -> Option<&(Point, bento_core::image::Image)> {
        let shown = (self.held && self.anim.is_some()) || self.handoff.is_some();
        let open = self.shown_open == Some(true);
        self.cover
            .as_ref()
            .filter(|_| shown && !self.hidden && cover_in_frame(self.held, open) == in_frame)
    }

    /// The padlock is shown (see [`App::show_lock`]).
    pub fn shows_lock(&self) -> bool {
        self.lock.is_some()
    }

    /// The mouse is over the fence.
    fn hovered(&self) -> bool {
        self.hovered_frame || self.hovered_body
    }

    pub fn owns(&self, h: Hwnd) -> bool {
        self.backdrop.hwnd() == h || self.frame.hwnd() == h
    }

    pub fn placed(&self) -> Placed {
        let m = FrameMetrics::for_dpi(self.dpi);
        if self.anim.is_some() {
            // While the height animates, icons keep their final grid (full
            // body) and only those inside the visible part are shown, so
            // they appear and disappear with the moving bottom edge.
            return Placed {
                id: self.id,
                rect: self.rect,
                body: m.body(&self.full_rect),
                rolled: false,
                hidden: self.hidden,
                portal: self.portal,
                clip_bottom: Some(m.body(&self.rect).bottom),
                copies: self.copies,
                // Free icons drawn as copies stay hidden all along.
                cover: if self.free.is_empty() {
                    self.rect
                } else {
                    self.full_rect
                },
            };
        }
        let open = !self.rolled || self.temp_open;
        Placed {
            id: self.id,
            rect: self.rect,
            body: if open {
                m.body(&self.rect)
            } else {
                Rect::default()
            },
            rolled: !open,
            hidden: self.hidden,
            portal: self.portal,
            clip_bottom: None,
            copies: false,
            cover: self.rect,
        }
    }

    /// Rectangle when nobody uses the fence: its title only if it rolls up.
    pub fn resting_rect(&self) -> Rect {
        if self.rolled {
            FrameMetrics::for_dpi(self.dpi).rolled(&self.full_rect)
        } else {
            self.full_rect
        }
    }

    /// Shows or hides both windows.
    pub fn apply_visibility(&mut self) {
        let show = self.visible && !self.hidden;
        self.backdrop.hwnd().show(show && !self.portal);
        self.frame.hwnd().show(show);
    }

    fn local(&self, parent: Hwnd) -> Rect {
        let o = DesktopLayer::origin_of(parent);
        self.rect.offset(-o.x, -o.y)
    }

    fn present_backdrop(&self) {
        if let Some(Err(e)) = self
            .back_surface
            .as_ref()
            .map(|s| s.present(self.backdrop.hwnd()))
        {
            tracing::debug!("present backdrop: {e}");
        }
    }

    fn present_frame(&self) {
        if let Some(Err(e)) = self
            .frame_surface
            .as_ref()
            .map(|s| s.present(self.frame.hwnd()))
        {
            tracing::debug!("present frame: {e}");
        }
    }

    /// Moves both windows to `self.rect`.
    pub fn apply_rect(&self) {
        self.backdrop
            .hwnd()
            .set_rect(self.local(self.layer.backdrop_parent));
        self.frame
            .hwnd()
            .set_rect(self.local(self.layer.frame_parent));
    }

    fn local_mouse(&self, screen: Point) -> Point {
        Point::new(screen.x - self.rect.left, screen.y - self.rect.top)
    }
}

/// Makes `slot` a surface of `w` x `h`. While a fence animates its height,
/// the bitmap is allocated for the open height once and reused at every
/// frame instead of being recreated.
fn ensure_surface(slot: &mut Option<Surface>, gfx: &Gfx, w: i32, h: i32, animating: Option<i32>) {
    let fits = match (slot.as_mut(), animating) {
        (Some(s), Some(_)) => s.reuse(w, h),
        (Some(s), None) => s.size() == (w.max(1), h.max(1)),
        (None, _) => false,
    };
    if !fits {
        *slot = Surface::with_capacity(gfx, w, h, animating.unwrap_or(h)).ok();
    }
}

/// Which real icons a cover hides: true for those of the fence, drawn in its
/// frame, false for the free icons under it. `held`: before the animation,
/// else after it. The icons of the fence are on screen before it rolls up
/// and come back once it is `open`; the free icons, the other way round.
fn cover_in_frame(held: bool, open: bool) -> bool {
    held != open
}

/// Draws the screen picture `img` taken at `at`, in a window at `origin`.
fn draw_cover(c: &mut Canvas<'_>, img: &bento_core::image::Image, at: Point, origin: Point) {
    let r = RectF::xywh(
        (at.x - origin.x) as f32,
        (at.y - origin.y) as f32,
        img.width as f32,
        img.height as f32,
    );
    c.image(img, r, 1.0);
}

fn effective_style(app: &App, tab: Option<&Tab>) -> FenceStyle {
    tab.and_then(|t| t.style.clone())
        .unwrap_or_else(|| app.config.appearance.default_style.clone())
}

impl App {
    pub(crate) fn snap_config(&self, i: usize, dpi: u32) -> SnapConfig {
        SnapConfig {
            to_edges: self.config.layout.snap_to_edges,
            to_fences: self.config.layout.snap_to_fences,
            threshold: dip_to_px(i32::from(self.config.layout.snap_distance), dpi),
            gap: dip_to_px(i32::from(self.config.layout.snap_gap), dpi),
            border: self.fence_border(i),
        }
    }

    /// Border width of a fence, from the style of its active tab.
    fn fence_border(&self, i: usize) -> i32 {
        let Some(ui) = self.fences.get(i) else {
            return 0;
        };
        let tab = self
            .layout()
            .and_then(|l| l.fence(ui.id))
            .and_then(Fence::active);
        border_width(&effective_style(self, tab), ui.dpi)
    }

    /// Squeezes that keep the fences of the current page inside the work
    /// areas (see [`screen_fits`]).
    pub fn screen_fits(&self) -> Vec<ScreenFit> {
        let geoms: Vec<FenceGeometry> = self
            .layout()
            .and_then(|l| l.page())
            .map(|p| p.fences.iter().map(|f| f.geometry.clone()).collect())
            .unwrap_or_default();
        screen_fits(&geoms, &self.monitors)
    }

    /// Displayed rectangle of a stored fence geometry.
    pub fn fence_px(&self, g: &FenceGeometry) -> Option<Rect> {
        geometry_to_px_fit(g, &self.monitors, &self.screen_fits())
    }

    /// Stored geometry of a displayed fence rectangle.
    pub fn px_geometry(&self, r: &Rect) -> Option<FenceGeometry> {
        px_to_geometry_fit(r, &self.monitors, &self.screen_fits())
    }

    /// Recreates the windows of every fence of the current page.
    pub fn rebuild_fences(&mut self) {
        let mut prev: Vec<(FenceId, bool, Option<crate::portals::PortalState>)> = self
            .fences
            .drain(..)
            .map(|mut f| (f.id, f.temp_open, f.portal_state.take()))
            .collect();
        let Some(layer) = self.layer else { return };
        if !layer.is_alive() || self.paused {
            return;
        }
        let fences: Vec<Fence> = self
            .layout()
            .and_then(|l| l.page())
            .map(|p| p.fences.clone())
            .unwrap_or_default();
        for f in fences {
            match self.create_fence_ui(&layer, &f) {
                Ok(mut ui) => {
                    if let Some((_, temp, portal)) = prev.iter_mut().find(|(id, _, _)| *id == f.id)
                    {
                        ui.temp_open = *temp && ui.rolled;
                        if let Some(p) = portal.take() {
                            ui.portal_state = Some(p);
                        }
                    }
                    self.fences.push(ui);
                }
                Err(e) => tracing::error!("fence window: {e}"),
            }
        }
        self.apply_chameleon();
        for i in 0..self.fences.len() {
            self.update_drop_target(i);
            self.update_fence_geometry(i);
            self.render_fence(i);
            self.ensure_portal(i);
            let f = &mut self.fences[i];
            f.apply_visibility();
            tracing::debug!(
                "fence {:?}: rect {:?}, backdrop {:?} in {:?} visible={}, frame {:?} in {:?} visible={}",
                f.id,
                f.rect,
                f.backdrop.hwnd(),
                f.backdrop.hwnd().parent(),
                f.backdrop.hwnd().is_visible(),
                f.frame.hwnd(),
                f.frame.hwnd().parent(),
                f.frame.hwnd().is_visible()
            );
        }
        self.update_hit_data();
    }

    fn create_fence_ui(&self, layer: &DesktopLayer, f: &Fence) -> anyhow::Result<FenceUi> {
        let rect = self
            .fence_px(&f.geometry)
            .unwrap_or(Rect::from_xywh(100, 100, 300, 200));
        let mon = bento_core::display::monitor_for_rect(&self.monitors, &rect)
            .cloned()
            .unwrap_or_default();
        let backdrop = window::create(
            CLASS_FENCE,
            "",
            Kind::LayeredChild {
                parent: layer.backdrop_parent,
            },
            Rect::from_xywh(0, 0, 10, 10),
        )?;
        let frame = window::create(
            CLASS_FENCE,
            f.title(),
            Kind::LayeredChild {
                parent: layer.frame_parent,
            },
            Rect::from_xywh(0, 0, 10, 10),
        )?;
        layer.place_backdrop(backdrop.hwnd());
        layer.place_frame(frame.hwnd());
        let drop = match DropRegistration::register(frame.hwnd(), self.hwnd(), WM_DRAG) {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::debug!("drop target: {e}");
                None
            }
        };
        let portal = f.active().is_some_and(|t| t.content.is_portal());
        Ok(FenceUi {
            id: f.id,
            backdrop,
            frame,
            back_surface: None,
            frame_surface: None,
            drop,
            layer: *layer,
            rect,
            full_rect: rect,
            dpi: mon.dpi.max(96),
            monitor: mon.id,
            rolled: f.rolled_up,
            temp_open: false,
            shown_open: None,
            anim: None,
            copies: false,
            handoff: None,
            paint_token: 0,
            held: false,
            cover: None,
            free: Vec::new(),
            free_window: None,
            free_surface: None,
            left_at: None,
            hovered_frame: false,
            hovered_body: false,
            mouse: None,
            drag: None,
            drop_tab: None,
            lock: None,
            hidden: self.quick_hidden && !f.quick_hide_exempt,
            visible: true,
            portal,
            max_scroll: 0,
            visible_rows: 0,
            tint: None,
            portal_state: None,
        })
    }

    /// Recomputes displayed rectangle (roll-up, docking) and scroll data.
    pub fn update_fence_geometry(&mut self, i: usize) {
        let Some(id) = self.fences.get(i).map(|f| f.id) else {
            return;
        };
        let Some(fence) = self.layout().and_then(|l| l.fence(id)).cloned() else {
            return;
        };
        let Some(full) = self.fence_px(&fence.geometry) else {
            return;
        };
        let mon = bento_core::display::monitor_for_rect(&self.monitors, &full).cloned();
        let cell = fence_cell(self.spacing, self.config.layout.icon_spacing);
        let present = fence
            .active()
            .map(|t| {
                t.content
                    .desktop_items()
                    .iter()
                    .filter(|k| self.items.contains_key(k.as_str()))
                    .count()
            })
            .unwrap_or(0);
        // Copies need the image of every icon of the tab.
        let copies_ready = fence.active().is_some_and(|t| {
            !t.content.is_portal()
                && t.content
                    .desktop_items()
                    .iter()
                    .filter(|k| self.items.contains_key(k.as_str()))
                    .all(|k| self.desk_icon(k).is_some())
        });
        let docked = mon
            .as_ref()
            .and_then(|m| snap::docked_edge(&full, &m.work, 2))
            .is_some();
        let rolled = fence.rolled_up || (fence.auto_rollup && docked);
        let open = !rolled || self.fences[i].temp_open;
        let animate = self.config.rollup.animate;
        let turning = animate && self.fences[i].shown_open.is_some_and(|o| o != open);
        let dpi = mon.as_ref().map_or(self.fences[i].dpi, |m| m.dpi.max(96));
        let free = if turning {
            self.free_copies(i, full, FrameMetrics::for_dpi(dpi).rolled(&full))
        } else {
            Vec::new()
        };
        let anim_ms = self
            .config
            .rollup
            .anim_ms
            .clamp(ROLL_ANIM_MIN_MS, ROLL_ANIM_MAX_MS) as f32;
        let ui = &mut self.fences[i];
        if let Some(m) = &mon {
            ui.dpi = m.dpi.max(96);
            ui.monitor = m.id.clone();
        }
        ui.rolled = rolled;
        ui.portal = fence.active().is_some_and(|t| t.content.is_portal());
        ui.full_rect = full;
        let m = FrameMetrics::for_dpi(ui.dpi);
        let target = if open { full } else { m.rolled(&full) };
        let now = std::time::Instant::now();
        let (mut start_anim, mut hold) = (false, false);
        if !animate {
            ui.anim = None;
            ui.cover = None;
        } else if turning {
            // Real icons the copies replace are on screen (the fence icons
            // when it rolls up, the free icons it is about to cover when
            // it unrolls): the fence waits until Explorer has moved them
            // away.
            hold = ui.anim.is_none() && if open { !free.is_empty() } else { copies_ready };
            ui.held = hold;
            ui.cover = None;
            ui.free = free;
            // Starts from the height shown now, so a reversal mid-way is
            // smooth too.
            ui.anim = Some(RollAnim {
                from_bottom: ui.rect.bottom,
                start: if hold {
                    now + std::time::Duration::from_millis(CLEAR_MAX_MS)
                } else {
                    now
                },
                duration_ms: anim_ms,
            });
            ui.copies = copies_ready;
            ui.handoff = None;
            ui.paint_token = 0;
            start_anim = true;
        }
        ui.shown_open = Some(open);
        ui.rect = match ui.anim {
            Some(a) => {
                let bottom = a
                    .bottom(target.bottom, now)
                    .max(m.rolled(&full).bottom)
                    .min(full.bottom);
                Rect::new(target.left, target.top, target.right, bottom)
            }
            None => target,
        };
        let grid = Grid::new(m.body(&full), cell);
        ui.max_scroll = grid.max_scroll(present);
        ui.visible_rows = grid.visible_rows;
        ui.apply_rect();
        if start_anim {
            self.start_frames();
            // Explorer tells nobody when its icon size changes: check it
            // whenever icons are about to show.
            if open {
                self.worker.send(crate::worker::Cmd::Metrics);
            }
        }
        if hold {
            self.watch_icons_cleared(i);
        }
    }

    /// Advances the roll-up animations by one frame (called at each
    /// refresh of the screen while one runs).
    pub fn step_roll_anims(&mut self) {
        let now = std::time::Instant::now();
        let locks = self.step_locks(now);
        let (mut running, mut finished, mut handing_off) = (false, false, false);
        for i in 0..self.fences.len() {
            if let Some(until) = self.fences[i].handoff {
                if now >= until {
                    // The real icons are in place: remove the copies.
                    self.end_handoff(i);
                } else {
                    handing_off = true;
                }
            }
            let Some(a) = self.fences[i].anim else {
                continue;
            };
            if self.fences[i].held && now >= a.start {
                // Explorer did not tell in time: go on anyway.
                self.fences[i].held = false;
                self.fences[i].cover = None;
                self.fences[i].paint_token = 0;
            }
            let mut watch = false;
            if a.done(now) {
                let f = &mut self.fences[i];
                f.anim = None;
                // The copies stay until the real icons are seen: those of
                // the fence once unrolled, the free icons once rolled up.
                let unrolled = f.shown_open == Some(true);
                if unrolled {
                    f.free.clear();
                }
                if (unrolled && f.copies) || !f.free.is_empty() {
                    f.handoff = Some(now + std::time::Duration::from_millis(HANDOFF_MS));
                    watch = true;
                    handing_off = true;
                }
                finished = true;
            } else {
                running = true;
            }
            self.update_fence_geometry(i);
            self.render_fence(i);
            self.render_free(i);
            if watch {
                self.watch_icons_painted(i);
            }
        }
        if running {
            // Icons follow the moving bottom edge.
            self.move_icons();
        } else if !handing_off && !locks {
            self.stop_frames();
        }
        if finished {
            self.update_hit_data();
            self.relayout();
        }
    }

    /// Shows a trembling padlock next to the title of a locked fence which
    /// just refused an action.
    pub fn show_lock(&mut self, id: FenceId) {
        let Some(i) = self.fences.iter().position(|f| f.id == id) else {
            return;
        };
        let Some(hint) = LockHint::at(0.0) else {
            return;
        };
        tracing::debug!("fence {id:?}: locked, action refused");
        self.fences[i].lock = Some((std::time::Instant::now(), hint));
        self.render_frame(i);
        self.start_frames();
    }

    /// Advances the padlocks by one frame. Returns true while one is shown.
    fn step_locks(&mut self, now: std::time::Instant) -> bool {
        let mut shown = false;
        for i in 0..self.fences.len() {
            let Some((start, last)) = self.fences[i].lock else {
                continue;
            };
            let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
            let hint = LockHint::at(ms);
            self.fences[i].lock = hint.map(|h| (start, h));
            shown |= hint.is_some();
            if hint != Some(last) {
                self.render_frame(i);
            }
        }
        shown
    }

    /// Explorer moved icons: copies waiting for the real icons go away once
    /// it had time to paint them, so the two are not seen together. Only
    /// for the fences whose real icons cannot be watched.
    pub fn shorten_handoffs(&mut self) {
        let soon = std::time::Instant::now() + std::time::Duration::from_millis(HANDOFF_PAINT_MS);
        for f in self.fences.iter_mut().filter(|f| f.paint_token == 0) {
            if let Some(until) = f.handoff.as_mut() {
                *until = (*until).min(soon);
            }
        }
    }

    /// Watches the list view until Explorer has moved away the real icons
    /// replaced by copies when fence `i` starts rolling (see
    /// [`CLEAR_MAX_MS`]), then starts its animation. Covers them meanwhile
    /// (see [`FenceUi::cover`]): to call before they are asked to move.
    fn watch_icons_cleared(&mut self, i: usize) {
        let opening = self.fences[i].shown_open == Some(true);
        let places: Vec<Point> = if opening {
            self.fences[i].free.iter().map(|(_, p)| *p).collect()
        } else {
            self.copy_targets(i).into_iter().map(|(_, p)| p).collect()
        };
        let Some(listview) = self
            .layer
            .map(|l| l.listview)
            .filter(|_| !places.is_empty())
        else {
            self.start_held_roll(i);
            return;
        };
        self.cover_icons(i);
        let token = PAINT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.fences[i].paint_token = token;
        crate::worker::watch_icons_async(
            listview,
            self.fences[i].full_rect,
            crate::worker::Watch::Cleared(places),
            self.copy_metrics(),
            std::time::Duration::from_millis(CLEAR_MAX_MS),
            self.paint_shots_tx.clone(),
            (self.main.hwnd(), crate::app::WM_ICONS_PAINTED, token),
        );
    }

    /// Covers the real icons that leave or come back with a picture of the
    /// screen as it is now (see [`FenceUi::cover`]).
    fn cover_icons(&mut self, i: usize) {
        let f = &self.fences[i];
        let area = if cover_in_frame(f.held, f.shown_open == Some(true)) {
            Some(f.rect)
        } else {
            self.free_bounds(i)
        };
        self.fences[i].cover =
            area.and_then(|a| Some((a.origin(), bento_win::window::screen_image(a)?)));
        self.render_frame(i);
        self.render_free(i);
    }

    /// Starts now the animation of fence `i` waiting for real icons to
    /// leave. The screen no longer shows them under the cover (the watch
    /// made sure of it): the copies replace it in one go.
    fn start_held_roll(&mut self, i: usize) {
        let now = std::time::Instant::now();
        let f = &mut self.fences[i];
        f.held = false;
        f.cover = None;
        if let Some(a) = f.anim.as_mut() {
            a.start = a.start.min(now);
        }
        self.render_frame(i);
        self.render_free(i);
    }

    /// Copies left after the animation of fence `i` go: the real icons are
    /// in place.
    fn end_handoff(&mut self, i: usize) {
        let f = &mut self.fences[i];
        f.handoff = None;
        f.cover = None;
        f.free.clear();
        self.render_frame(i);
        self.render_free(i);
    }

    /// Free icons that fence `i` covers when open (`full`) and shows when
    /// rolled up (`rolled`), with their images ready: copies of them are
    /// drawn while it rolls. None when an image is missing.
    fn free_copies(&self, i: usize, full: Rect, rolled: Rect) -> Vec<(String, Point)> {
        let ui = &self.fences[i];
        if ui.hidden {
            return Vec::new();
        }
        let placed = self.placed();
        let Some(inp) = self.layout_input(&placed) else {
            return Vec::new();
        };
        let free = crate::sync::free_under(&inp, ui.id, full, rolled);
        if free.iter().all(|(k, _)| self.desk_icon(k).is_some()) {
            free
        } else {
            Vec::new()
        }
    }

    /// Keys of the free icons under the fences of the page (see
    /// [`crate::sync::free_under`]).
    pub(crate) fn free_under_fences(&self) -> Vec<String> {
        let placed = self.placed();
        let Some(inp) = self.layout_input(&placed) else {
            return Vec::new();
        };
        self.fences
            .iter()
            .flat_map(|f| {
                let rolled = FrameMetrics::for_dpi(f.dpi).rolled(&f.full_rect);
                crate::sync::free_under(&inp, f.id, f.full_rect, rolled)
            })
            .map(|(k, _)| k)
            .collect()
    }

    /// Screen area of the free icons drawn as copies with fence `i`.
    fn free_bounds(&self, i: usize) -> Option<Rect> {
        let (cell, icon) = (self.spacing, self.icon_size);
        let area = |at: Point| {
            Rect::from_xywh(
                at.x + icon / 2 - cell.width / 2 - 2,
                at.y,
                cell.width + 4,
                cell.height + 4,
            )
        };
        self.fences[i]
            .free
            .iter()
            .map(|(_, p)| area(*p))
            .reduce(|a, b| a.union(&b))
    }

    /// Draws the copies of the free icons of fence `i` below its moving
    /// bottom edge, as if it slid over them, in a window of their own over
    /// the desktop icons. While the fence waits for the real icons to
    /// leave, the window is already shown, with the cover of the free
    /// icons if any: shown later, it would appear a screen refresh after
    /// them. Hidden when not needed.
    fn render_free(&mut self, i: usize) {
        let Some(layer) = self.layer else {
            return;
        };
        let ui = &self.fences[i];
        let edge = ui.rect.bottom;
        let draw = ui.shows_free();
        let ready = ui.held && !ui.hidden;
        let bounds = self
            .free_bounds(i)
            .filter(|b| (draw || ready) && b.bottom > edge);
        let Some(bounds) = bounds else {
            if let Some(w) = &ui.free_window {
                w.hwnd().show(false);
            }
            return;
        };
        let copies: Vec<IconCopy<'_>> = ui
            .free
            .iter()
            .filter_map(|(key, p)| {
                Some(IconCopy {
                    icon: self.desk_icons.get(key.as_str())?.image.as_ref()?,
                    label: &self.items.get(key.as_str())?.info.name,
                    at: Point::new(p.x - bounds.left, p.y - bounds.top),
                })
            })
            .collect();
        let metrics = self.copy_metrics();
        let font = &self.label_font;
        let gfx = &self.gfx;
        let ui = &mut self.fences[i];
        let cover = ui.shown_cover(false).cloned();
        if ui.free_window.is_none() {
            match window::create(
                CLASS_FENCE,
                "",
                Kind::LayeredChild {
                    parent: layer.frame_parent,
                },
                Rect::from_xywh(0, 0, 10, 10),
            ) {
                Ok(w) => {
                    layer.place_frame(w.hwnd());
                    ui.free_window = Some(w);
                }
                Err(e) => {
                    tracing::debug!("free icons window: {e}");
                    return;
                }
            }
        }
        let (w, h) = (bounds.width(), bounds.height());
        ensure_surface(&mut ui.free_surface, gfx, w, h, None);
        let (Some(win), Some(s)) = (ui.free_window.as_ref(), ui.free_surface.as_mut()) else {
            return;
        };
        // Only below the edge: above it, the fence covers them.
        let clip = RectF::new(0.0, (edge - bounds.top).max(0) as f32, w as f32, h as f32);
        let res = s.draw(gfx, |c| {
            c.push_clip(clip);
            if let Some((at, img)) = &cover {
                draw_cover(c, img, *at, bounds.origin());
            } else if draw {
                draw_copies(c, &copies, &metrics, font);
            }
            c.pop_clip();
        });
        let o = DesktopLayer::origin_of(layer.frame_parent);
        win.hwnd().set_rect(bounds.offset(-o.x, -o.y));
        if res.is_ok()
            && let Err(e) = s.present(win.hwnd())
        {
            tracing::debug!("present free icons: {e}");
        }
        win.hwnd().show(true);
    }

    /// Icons whose copies stay after the animation of fence `i` until the
    /// real ones are seen (key and position given to Explorer).
    fn handoff_targets(&self, i: usize) -> Vec<(String, Point)> {
        if self.fences[i].shown_open == Some(true) {
            self.copy_targets(i)
        } else {
            self.fences[i].free.clone()
        }
    }

    /// Watches the list view until Explorer has painted the real icons of
    /// fence `i` where its copies are. The copies stay until then: moved
    /// back on screen, an icon whose image Explorer has forgotten (after a
    /// change of the icon cache, an installation...) is first shown as a
    /// generic icon. A picture of the copies hides the change (see
    /// [`FenceUi::cover`]): to call once the last frame is drawn, before
    /// the real icons are asked to move.
    fn watch_icons_painted(&mut self, i: usize) {
        let Some(listview) = self.layer.map(|l| l.listview) else {
            return;
        };
        let icons: Vec<(Point, bento_render::copies::IconImage)> = self
            .handoff_targets(i)
            .into_iter()
            .filter_map(|(key, pos)| Some((pos, self.desk_icon(&key)?.clone())))
            .collect();
        if icons.is_empty() {
            return;
        }
        // The last frame of the animation must be in the picture.
        bento_win::vsync::wait_composition();
        self.cover_icons(i);
        let metrics = self.copy_metrics();
        let token = PAINT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.fences[i].paint_token = token;
        crate::worker::watch_icons_async(
            listview,
            self.fences[i].full_rect,
            crate::worker::Watch::Painted(icons),
            metrics,
            std::time::Duration::from_millis(HANDOFF_MS),
            self.paint_shots_tx.clone(),
            (self.main.hwnd(), crate::app::WM_ICONS_PAINTED, token),
        );
    }

    /// The watch `token` ended: the real icons are painted (or the watch
    /// gave up), the copies go at once: the watch made Explorer paint them
    /// on screen before telling. For a fence about to roll up, the real
    /// icons are gone: it rolls up now.
    pub fn on_icons_painted(&mut self, token: usize, painted: bool) {
        let Some(i) = self
            .fences
            .iter()
            .position(|f| token != 0 && f.paint_token == token)
        else {
            return;
        };
        let f = &mut self.fences[i];
        f.paint_token = 0;
        if f.held {
            self.start_held_roll(i);
            return;
        }
        let targets = self.handoff_targets(i);
        if !painted {
            // An icon or the icon size may have changed since its image was
            // read: check, and read the images of the fence again.
            tracing::debug!("real icons of fence {:?} not seen", self.fences[i].id);
            self.worker.send(crate::worker::Cmd::Metrics);
            for (key, _) in &targets {
                self.desk_icons.remove(key);
            }
            self.ensure_desk_icons();
        }
        if self.fences[i].handoff.is_some() {
            self.end_handoff(i);
        }
        let shots: Vec<crate::worker::PaintedShot> = self.paint_shots_rx.try_iter().collect();
        if let Some((_, origin, shot)) = shots.into_iter().find(|s| s.0 == token) {
            self.adopt_painted_icons(&targets, origin, &shot);
        }
    }

    /// Takes the images of the copies of `icons` (key and position) from
    /// the real icons Explorer just painted (`shot`, top-left corner at
    /// `origin` on screen): the next copies are then exact for every icon,
    /// whatever image or overlay Explorer chose. Labels keep their own
    /// drawing (the list view paints text without transparency).
    fn adopt_painted_icons(
        &mut self,
        icons: &[(String, Point)],
        origin: Point,
        shot: &bento_core::image::Image,
    ) {
        let metrics = self.copy_metrics();
        let mut taken = 0;
        for (key, pos) in icons {
            let at = Point::new(pos.x - origin.x, pos.y - origin.y);
            let Some(image) = bento_render::copies::captured_icon(shot, at, &metrics) else {
                continue;
            };
            if let Some(icon) = self.desk_icons.get_mut(key).and_then(|d| d.image.as_mut()) {
                icon.image = image;
                icon.overlay = None;
                icon.shield = None;
                taken += 1;
            }
        }
        tracing::debug!("{taken} icon images taken from the list view");
    }

    fn blur_for(&self, i: usize) -> Option<(&bento_core::image::Image, RectF)> {
        let ui = self.fences.get(i)?;
        let img = self.blur.get(&ui.monitor)?;
        let m = self.monitors.iter().find(|m| m.id == ui.monitor)?;
        let at = RectF::xywh(
            (m.rect.left - ui.rect.left) as f32,
            (m.rect.top - ui.rect.top) as f32,
            m.rect.width() as f32,
            m.rect.height() as f32,
        );
        Some((img, at))
    }

    /// Chameleon: tint from the wallpaper under each fence.
    pub fn apply_chameleon(&mut self) {
        for i in 0..self.fences.len() {
            let id = self.fences[i].id;
            let style = effective_style(
                self,
                self.layout()
                    .and_then(|l| l.fence(id))
                    .and_then(Fence::active),
            );
            let tint = if style.chameleon {
                self.blur_for(i).and_then(|(img, at)| {
                    let ui = &self.fences[i];
                    let sx = img.width as f32 / at.width().max(1.0);
                    let sy = img.height as f32 / at.height().max(1.0);
                    let x = ((-at.left) * sx).max(0.0) as u32;
                    let y = ((-at.top) * sy).max(0.0) as u32;
                    let w = (ui.rect.width() as f32 * sx).max(1.0) as u32;
                    let h = (ui.rect.height() as f32 * sy).max(1.0) as u32;
                    let crop = img.crop(x, y, w, h);
                    bento_core::color::average_bgra(&crop.pixels).map(|avg| {
                        let mut t = Tint::from_rgba(avg, style.tint.transparency);
                        t.intensity = (f32::from(t.intensity) * 0.55) as u8;
                        t.saturation = t.saturation.min(60);
                        t.to_rgba()
                    })
                })
            } else {
                None
            };
            self.fences[i].tint = tint;
        }
    }

    pub fn render_all(&mut self) {
        for i in 0..self.fences.len() {
            self.update_fence_geometry(i);
            self.render_fence(i);
        }
    }

    /// Draws fence `i` again: background and frame. Both are painted before
    /// either is shown, so that the border, in the frame, never lags behind
    /// the background while the fence changes size.
    pub fn render_fence(&mut self, i: usize) {
        let backdrop = self.paint_backdrop(i);
        let frame = self.paint_frame(i);
        if let Some(ui) = self.fences.get(i) {
            if backdrop {
                ui.present_backdrop();
            }
            if frame {
                ui.present_frame();
            }
        }
    }

    pub fn render_frame(&mut self, i: usize) {
        if self.paint_frame(i) {
            self.fences[i].present_frame();
        }
    }

    /// Paints the background of fence `i` in its surface. False when there
    /// is nothing to show.
    fn paint_backdrop(&mut self, i: usize) -> bool {
        let Some(ui) = self.fences.get(i) else {
            return false;
        };
        if ui.portal {
            return false;
        }
        let id = ui.id;
        let (w, h, dpi, tint) = (ui.rect.width(), ui.rect.height(), ui.dpi, ui.tint);
        let style = effective_style(
            self,
            self.layout()
                .and_then(|l| l.fence(id))
                .and_then(Fence::active),
        );
        let blur = self.blur_for(i).map(|(img, at)| (img.clone(), at));
        let accent = self.theme.accent;
        let highlight = self.fences[i].drop_tab.map(|_| accent);
        let hovered = self.fences[i].hovered();
        let gfx = &self.gfx;
        let ui = &mut self.fences[i];
        let animating = ui.anim.map(|_| ui.full_rect.height());
        ensure_surface(&mut ui.back_surface, gfx, w, h, animating);
        let Some(s) = ui.back_surface.as_mut() else {
            return false;
        };
        let view = BackdropView {
            width: w,
            height: h,
            dpi,
            style: &style,
            tint,
            blur: blur.as_ref().map(|(img, at)| (img, *at)),
            highlight,
            hovered,
            accent,
        };
        s.draw(gfx, |c| draw_backdrop(c, &view)).is_ok()
    }

    /// Draws fence `i` again after the mouse entered or left it.
    fn render_hover(&mut self, i: usize) {
        let Some(ui) = self.fences.get(i) else { return };
        let tab = self
            .layout()
            .and_then(|l| l.fence(ui.id))
            .and_then(Fence::active);
        if glow_follows_hover(&effective_style(self, tab)) {
            self.render_fence(i);
        } else {
            self.render_frame(i);
        }
    }

    fn frame_view_data(&self, i: usize) -> Option<FrameData> {
        let ui = self.fences.get(i)?;
        let fence = self.layout()?.fence(ui.id)?;
        let style = effective_style(self, fence.active());
        let tabs: Vec<TabView> = fence
            .tabs
            .iter()
            .map(|t| TabView {
                title: t.title.clone(),
                color: ui
                    .tint
                    .unwrap_or_else(|| effective_style(self, Some(t)).tint.to_rgba()),
            })
            .collect();
        let hovered = ui.hovered();
        let title_visible = ui.shows_lock()
            || match style.title_mode {
                TitleMode::Always => true,
                TitleMode::Hover => hovered || ui.rolled,
                TitleMode::Never => ui.rolled,
            };
        let portal = match fence.active().map(|t| &t.content) {
            Some(TabContent::Portal { root, current, .. }) => Some(PortalHeader {
                can_go_up: !current.is_empty() && current != root,
                show_folder_icon: !self.config.portals.hide_title_icon,
            }),
            _ => None,
        };
        Some((style, tabs, fence.active_tab, title_visible, portal))
    }

    /// Paints the frame of fence `i` in its surface. False when there is
    /// nothing to show.
    fn paint_frame(&mut self, i: usize) -> bool {
        let Some((style, tabs, active, title_visible, portal)) = self.frame_view_data(i) else {
            return false;
        };
        let scroll_row = self
            .layout()
            .and_then(|l| l.fence(self.fences[i].id))
            .and_then(Fence::active)
            .map(|t| t.scroll_row)
            .unwrap_or(0);
        let blur = if portal.is_some() {
            self.blur_for(i).map(|(img, at)| (img.clone(), at))
        } else {
            None
        };
        let accent = self.theme.accent;
        let ui = &self.fences[i];
        let rolled = ui.rolled && !ui.temp_open;
        let view = FrameView {
            width: ui.rect.width(),
            height: ui.rect.height(),
            dpi: ui.dpi,
            style: &style,
            tabs,
            active_tab: active,
            title_visible,
            hovered: ui.hovered(),
            rolled_up: rolled,
            scroll: (!ui.portal).then_some(ScrollView {
                first_row: scroll_row.min(ui.max_scroll),
                max_first_row: ui.max_scroll,
                visible_rows: ui.visible_rows,
            }),
            portal,
            drop_tab: ui.drop_tab,
            lock: ui.lock.map(|(_, hint)| hint),
            accent,
        };
        let layout = FrameLayout::new(&view);
        let mouse = ui.mouse;
        let tint = ui.tint;
        let portal_draw = self.portal_draw_data(i, &layout);
        let copy_at = self.copy_positions(i);
        let copies: Vec<IconCopy<'_>> = copy_at
            .iter()
            .filter_map(|(key, at)| {
                Some(IconCopy {
                    icon: self.desk_icons.get(key.as_str())?.image.as_ref()?,
                    label: &self.items.get(key.as_str())?.info.name,
                    at: *at,
                })
            })
            .collect();
        let copy_metrics = self.copy_metrics();
        let label_font = &self.label_font;
        let gfx = &self.gfx;
        let ui = &mut self.fences[i];
        let cover = ui.shown_cover(true).cloned();
        let origin = ui.rect.origin();
        let (w, h) = (view.width, view.height);
        let animating = ui.anim.map(|_| ui.full_rect.height());
        ensure_surface(&mut ui.frame_surface, gfx, w, h, animating);
        let Some(s) = ui.frame_surface.as_mut() else {
            return false;
        };
        s.draw(gfx, |c| {
            if let Some((at, img)) = &cover {
                // The frame is in the picture too.
                draw_cover(c, img, *at, origin);
                return;
            }
            if view.portal.is_some() {
                let bv = BackdropView {
                    width: w,
                    height: h,
                    dpi: view.dpi,
                    style: view.style,
                    tint,
                    blur: blur.as_ref().map(|(img, at)| (img, *at)),
                    highlight: None,
                    hovered: view.hovered,
                    accent,
                };
                draw_backdrop(c, &bv);
                if !rolled && let Some(pd) = &portal_draw {
                    pd.draw(c);
                }
            }
            draw_copies(c, &copies, &copy_metrics, label_font);
            draw_frame(c, &view, &layout, mouse);
        })
        .is_ok()
    }

    /// Icons drawn as copies in the frame of fence `i` (key and position
    /// given to Explorer for the real icon, in frame pixels): the visible
    /// rows of the open fence, the frame cutting them at its bottom edge.
    fn copy_positions(&self, i: usize) -> Vec<(String, Point)> {
        let Some(ui) = self.fences.get(i).filter(|u| u.shows_copies()) else {
            return Vec::new();
        };
        self.copy_targets(i)
            .into_iter()
            .map(|(key, p)| (key, Point::new(p.x - ui.rect.left, p.y - ui.rect.top)))
            .collect()
    }

    /// Desktop icon metrics of the copies. The desktop follows one DPI on
    /// every screen, not the DPI of the screen of the fence.
    pub(crate) fn copy_metrics(&self) -> CopyMetrics {
        CopyMetrics {
            icon_size: self.icon_size,
            label_width: self.spacing.width,
            dpi: self.desk_dpi,
        }
    }

    /// Icons of the visible rows of the open fence `i`: key and position
    /// given to Explorer (screen pixels).
    fn copy_targets(&self, i: usize) -> Vec<(String, Point)> {
        let Some(ui) = self.fences.get(i) else {
            return Vec::new();
        };
        let Some(tab) = self
            .layout()
            .and_then(|l| l.fence(ui.id))
            .and_then(Fence::active)
        else {
            return Vec::new();
        };
        let present: Vec<&String> = tab
            .content
            .desktop_items()
            .iter()
            .filter(|k| self.items.contains_key(k.as_str()))
            .collect();
        let m = FrameMetrics::for_dpi(ui.dpi);
        let cell = fence_cell(self.spacing, self.config.layout.icon_spacing);
        let shift = icon_offset(cell, self.spacing, self.icon_size);
        let (visible, _) = crate::sync::tab_positions(
            m.body(&ui.full_rect),
            present.len(),
            tab.scroll_row,
            false,
            cell,
            shift,
        );
        visible
            .into_iter()
            .map(|(idx, p)| (present[idx].clone(), p))
            .collect()
    }

    fn frame_layout(&self, i: usize) -> Option<FrameLayout> {
        let (style, tabs, active, title_visible, portal) = self.frame_view_data(i)?;
        let ui = &self.fences[i];
        let view = FrameView {
            width: ui.rect.width(),
            height: ui.rect.height(),
            dpi: ui.dpi,
            style: &style,
            tabs,
            active_tab: active,
            title_visible,
            hovered: true,
            rolled_up: ui.rolled && !ui.temp_open,
            scroll: (!ui.portal).then_some(ScrollView {
                first_row: 0,
                max_first_row: ui.max_scroll,
                visible_rows: ui.visible_rows,
            }),
            portal,
            drop_tab: None,
            lock: None,
            accent: self.theme.accent,
        };
        Some(FrameLayout::new(&view))
    }

    // ----- interaction ----------------------------------------------------

    pub fn on_fence_message(&mut self, i: usize, m: &Message) -> Option<isize> {
        if self.fences[i].backdrop.hwnd() == m.hwnd {
            return None;
        }
        let local = m.point();
        let screen = Point::new(
            local.x + self.fences[i].rect.left,
            local.y + self.fences[i].rect.top,
        );
        match m.msg {
            msg::WM_MOUSEACTIVATE => return Some(msg::MA_NOACTIVATE),
            msg::WM_SETCURSOR => {
                let p = self.fences[i].local_mouse(bento_win::input::cursor_pos());
                let locked = self.fence_locked(i);
                let cur = match self
                    .frame_layout(i)
                    .map(|l| l.hit(p, self.fences[i].portal))
                {
                    Some(FrameHit::Resize(e)) if !locked => {
                        match (e.left || e.right, e.top || e.bottom) {
                            (true, true) => {
                                if (e.left && e.top) || (e.right && e.bottom) {
                                    Cursor::SizeNwse
                                } else {
                                    Cursor::SizeNesw
                                }
                            }
                            (true, false) => Cursor::SizeWe,
                            _ => Cursor::SizeNs,
                        }
                    }
                    _ => Cursor::Arrow,
                };
                window::set_cursor(cur);
                return Some(1);
            }
            msg::WM_MOUSEMOVE => self.on_frame_move(i, local, screen),
            msg::WM_MOUSELEAVE => {
                let f = &mut self.fences[i];
                f.hovered_frame = false;
                f.mouse = None;
                if self.fences[i].temp_open {
                    self.check_collapse();
                }
                if i < self.fences.len() {
                    self.render_hover(i);
                }
            }
            msg::WM_LBUTTONDOWN => {
                let Some(layout) = self.frame_layout(i) else {
                    return Some(0);
                };
                let hit = layout.hit(local, self.fences[i].portal);
                if hit == FrameHit::Body && self.fences[i].portal {
                    self.portal_press(i, local, screen);
                    return Some(0);
                }
                let locked = self.fence_locked(i);
                let f = &mut self.fences[i];
                f.drag = Some(FrameDrag {
                    kind: match hit {
                        FrameHit::Resize(e) if !locked => DragKind::Resize(e),
                        other => DragKind::Pending(other),
                    },
                    start_mouse: screen,
                    start_rect: f.rect,
                });
                f.frame.hwnd().set_capture();
            }
            msg::WM_LBUTTONUP => {
                if self.fences[i].portal {
                    self.portal_release(i);
                }
                self.on_frame_up(i, local, screen);
            }
            msg::WM_LBUTTONDBLCLK => {
                let Some(layout) = self.frame_layout(i) else {
                    return Some(0);
                };
                match layout.hit(local, self.fences[i].portal) {
                    FrameHit::Title | FrameHit::Tab(_) if self.config.rollup.double_click_title => {
                        self.toggle_rollup(self.fences[i].id);
                    }
                    FrameHit::Body if self.fences[i].portal => self.portal_click(i, local, true),
                    _ => {}
                }
            }
            msg::WM_RBUTTONUP => {
                let Some(layout) = self.frame_layout(i) else {
                    return Some(0);
                };
                match layout.hit(local, self.fences[i].portal) {
                    FrameHit::Body if self.fences[i].portal => {
                        self.portal_context(i, local, screen)
                    }
                    _ => self.show_fence_menu(self.fences[i].id, screen),
                }
            }
            msg::WM_MOUSEWHEEL => {
                let p = bento_win::window::lparam_point(m.lparam);
                self.on_body_wheel(p, m.wheel_delta());
            }
            msg::WM_CAPTURECHANGED => {
                self.fences[i].drag = None;
            }
            _ => return None,
        }
        Some(0)
    }

    /// True when the item belongs to a locked fence of the current layout.
    pub fn in_locked_fence(&self, key: &str) -> bool {
        self.layout().is_some_and(|l| {
            l.pages
                .iter()
                .flat_map(|p| p.fences.iter())
                .any(|f| f.locked && f.contains_item(key))
        })
    }

    /// Locked fences cannot be moved or resized.
    fn fence_locked(&self, i: usize) -> bool {
        let id = self.fences[i].id;
        self.layout()
            .and_then(|l| l.fence(id))
            .is_some_and(|f| f.locked)
    }

    /// The mouse pointer tells whether icons can be dropped on fence `i`.
    pub fn update_drop_target(&self, i: usize) {
        if let Some(d) = &self.fences[i].drop {
            d.set_accepts(!self.fence_locked(i));
        }
    }

    fn on_frame_move(&mut self, i: usize, local: Point, screen: Point) {
        // The body of a frame lets the mouse through; its cover does not.
        if self.fences[i].shown_cover(true).is_some()
            && self
                .frame_layout(i)
                .is_some_and(|l| l.hit(local, false) == FrameHit::Body)
        {
            return;
        }
        let f = &mut self.fences[i];
        if !f.hovered_frame {
            f.hovered_frame = true;
            f.frame.hwnd().track_mouse_leave();
            if f.rolled && !f.temp_open && self.config.rollup.open_on == OpenTrigger::Hover {
                self.set_temp_open(i, true);
                return;
            }
            self.render_hover(i);
        }
        self.fences[i].mouse = Some(local);
        let Some(drag) = self.fences[i].drag else {
            if self.fences[i].portal {
                if self.portal_drag(i, screen) {
                    return;
                }
                self.portal_hover(i, local);
            }
            self.render_frame(i);
            return;
        };
        let dx = screen.x - drag.start_mouse.x;
        let dy = screen.y - drag.start_mouse.y;
        let dpi = self.fences[i].dpi;
        let locked = self.fence_locked(i);
        let far = dx.abs() + dy.abs() > 4;
        let kind = match drag.kind {
            DragKind::Pending(FrameHit::Title | FrameHit::Tab(_) | FrameHit::Resize(_))
                if locked && far =>
            {
                self.show_lock(self.fences[i].id);
                DragKind::Refused
            }
            DragKind::Pending(FrameHit::Title | FrameHit::Tab(_)) if far => DragKind::Move,
            k => k,
        };
        let others: Vec<snap::Target> = self
            .fences
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(j, f)| snap::Target {
                rect: f.rect,
                border: self.fence_border(j),
            })
            .collect();
        let works: Vec<Rect> = self.monitors.iter().map(|m| m.work).collect();
        let cfg = self.snap_config(i, dpi);
        let m = FrameMetrics::for_dpi(dpi);
        let new_rect = match kind {
            DragKind::Move => Some(snap::snap_move(
                drag.start_rect.offset(dx, dy),
                &others,
                &works,
                &cfg,
            )),
            DragKind::Resize(e) => {
                let mut e = e;
                if self.fences[i].rolled && !self.fences[i].temp_open {
                    e.top = false;
                    e.bottom = false;
                }
                let r = snap::resize_rect(
                    drag.start_rect,
                    e,
                    dx,
                    dy,
                    m.min_width,
                    m.min_height.min(drag.start_rect.height()),
                );
                Some(snap::snap_resize(r, e, &others, &works, &cfg))
            }
            DragKind::Pending(_) | DragKind::Refused => None,
        };
        let f = &mut self.fences[i];
        if let Some(d) = f.drag.as_mut() {
            d.kind = kind;
        }
        if let Some(r) = new_rect {
            let resized = r.size() != f.rect.size();
            let moved = r != f.rect;
            f.rect = r;
            f.apply_rect();
            if resized {
                self.render_fence(i);
            }
            if moved {
                // Icons follow the fence during the drag.
                self.move_icons();
            }
        }
    }

    fn on_frame_up(&mut self, i: usize, local: Point, _screen: Point) {
        window::release_capture();
        let Some(drag) = self.fences[i].drag.take() else {
            return;
        };
        let id = self.fences[i].id;
        match drag.kind {
            DragKind::Move | DragKind::Resize(_) => {
                let f = &self.fences[i];
                let mut r = f.rect;
                if f.rolled && !f.temp_open {
                    // Keep the unrolled height when moving a rolled fence.
                    r = Rect::from_xywh(r.left, r.top, r.width(), f.full_rect.height());
                }
                if let Some(g) = self.px_geometry(&r)
                    && let Some(fence) = self.layout_mut().and_then(|l| l.fence_mut(id))
                {
                    fence.geometry = g;
                }
                self.mark_dirty();
                self.update_fence_geometry(i);
                self.apply_chameleon();
                self.render_fence(i);
                self.relayout();
            }
            DragKind::Refused => {}
            DragKind::Pending(hit) => match hit {
                FrameHit::Menu => {
                    let p = Point::new(
                        self.fences[i].rect.left + local.x,
                        self.fences[i].rect.top + local.y,
                    );
                    self.show_fence_menu(id, p);
                }
                FrameHit::Tab(t) => self.set_active_tab(id, t),
                FrameHit::Title => {
                    let f = &self.fences[i];
                    if f.rolled && self.config.rollup.open_on == OpenTrigger::Click {
                        let open = !f.temp_open;
                        self.set_temp_open(i, open);
                    }
                }
                FrameHit::ScrollUp => self.scroll_fence(id, -1),
                FrameHit::ScrollDown => self.scroll_fence(id, 1),
                FrameHit::PortalUp => self.portal_up(id),
                FrameHit::PortalOpen => self.portal_open(id),
                FrameHit::Body | FrameHit::Resize(_) => {}
            },
        }
    }

    pub fn set_temp_open(&mut self, i: usize, open: bool) {
        self.fences[i].temp_open = open;
        self.fences[i].left_at = None;
        self.update_fence_geometry(i);
        self.render_fence(i);
        self.relayout();
        if open {
            self.set_timer(Timer::Collapse, COLLAPSE_POLL_MS);
        }
    }

    /// True when the pointer is over the fence and not over a window
    /// covering the desktop at that place.
    fn pointer_over(&self, i: usize, p: Point) -> bool {
        let f = &self.fences[i];
        if !f.rect.contains(p) {
            return false;
        }
        let under = window::window_from_point(p);
        // Icon tooltips of Explorer float over the desktop.
        if under.class_name() == "tooltips_class32" {
            return true;
        }
        let root = under.root();
        [
            f.frame.hwnd().root(),
            f.backdrop.hwnd().root(),
            f.layer.listview.root(),
        ]
        .contains(&root)
    }

    /// Rolls temporarily opened fences up again once the pointer left them
    /// for the configured delay. They stay open during a drag or while a
    /// menu is shown. Polls while any fence is temporarily open, so a
    /// missed mouse-leave notification cannot keep one open. Also ends the
    /// feedback of a drag, which nobody reports over the body of a fence.
    pub fn check_collapse(&mut self) {
        let p = bento_win::input::cursor_pos();
        let pressed = bento_win::input::left_button_down();
        let busy = self.popup.is_some() || self.edit.is_some() || pressed;
        let delay =
            std::time::Duration::from_millis(u64::from(self.config.rollup.collapse_delay_ms));
        let now = std::time::Instant::now();
        let mut pending = self.check_drag(pressed, p, now);
        for i in 0..self.fences.len() {
            if !self.fences[i].temp_open {
                continue;
            }
            if busy || self.fences[i].drag.is_some() || self.pointer_over(i, p) {
                self.fences[i].left_at = None;
                pending = true;
                continue;
            }
            let since = *self.fences[i].left_at.get_or_insert(now);
            if now.saturating_duration_since(since) < delay {
                pending = true;
                continue;
            }
            tracing::debug!("fence {:?}: rolls up again", self.fences[i].id);
            self.set_temp_open(i, false);
        }
        if pending {
            self.set_timer(Timer::Collapse, COLLAPSE_POLL_MS);
        }
    }

    /// Removes the drop highlight once the button is released or the pointer
    /// left the fence, and forgets icons whose drag ended unnoticed. Returns
    /// true while there is something left to check.
    fn check_drag(&mut self, pressed: bool, p: Point, now: std::time::Instant) -> bool {
        let mut pending = false;
        for i in 0..self.fences.len() {
            if self.fences[i].drop_tab.is_none() {
                continue;
            }
            if pressed && self.pointer_over(i, p) {
                pending = true;
            } else {
                self.fences[i].drop_tab = None;
                self.render_fence(i);
            }
        }
        if pressed || self.dragged.is_empty() {
            self.drag_ended = None;
            return pending || !self.dragged.is_empty();
        }
        if self.drag_ended.is_none() && self.dropped.is_none() {
            // The mouse hook reports the release first, unless it was not
            // installed: the desktop was not in front yet.
            self.record_drop(p);
        }
        let since = *self.drag_ended.get_or_insert(now);
        if now.saturating_duration_since(since).as_millis() < u128::from(DRAG_LOST_MS) {
            return true;
        }
        self.drag_ended = None;
        self.dragged.clear();
        self.relayout();
        pending
    }

    pub fn on_body_hover(&mut self, zone: Option<usize>) {
        let visible: Vec<usize> = (0..self.fences.len())
            .filter(|&i| self.fences[i].visible)
            .collect();
        let target = zone.and_then(|z| visible.get(z).copied());
        for i in 0..self.fences.len() {
            let h = Some(i) == target;
            if self.fences[i].hovered_body != h {
                self.fences[i].hovered_body = h;
                if !h && self.fences[i].temp_open {
                    self.set_timer(Timer::Collapse, 0);
                }
                self.render_hover(i);
            }
        }
    }

    pub fn on_body_wheel(&mut self, p: Point, delta: i16) {
        let Some(i) = self
            .fences
            .iter()
            .position(|f| f.visible && f.rect.contains(p))
        else {
            return;
        };
        let steps = -i32::from(delta) / 120;
        let steps = if steps == 0 {
            -i32::from(delta.signum())
        } else {
            steps
        };
        if self.fences[i].portal {
            self.portal_scroll(i, steps);
        } else {
            let id = self.fences[i].id;
            self.scroll_fence(id, steps);
        }
    }

    pub fn scroll_fence(&mut self, id: FenceId, delta: i32) {
        let Some(i) = self.fences.iter().position(|f| f.id == id) else {
            return;
        };
        let max = self.fences[i].max_scroll;
        if let Some(t) = self
            .layout_mut()
            .and_then(|l| l.fence_mut(id))
            .and_then(Fence::active_mut)
        {
            let next = (i64::from(t.scroll_row) + i64::from(delta)).clamp(0, i64::from(max)) as u32;
            if next == t.scroll_row {
                return;
            }
            t.scroll_row = next;
        }
        self.mark_dirty();
        self.relayout();
    }

    pub fn set_active_tab(&mut self, id: FenceId, tab: usize) {
        if let Some(f) = self.layout_mut().and_then(|l| l.fence_mut(id)) {
            if tab >= f.tabs.len() || f.active_tab == tab {
                return;
            }
            f.active_tab = tab;
        }
        self.mark_dirty();
        self.rebuild_fences();
        self.relayout();
    }

    pub fn toggle_rollup(&mut self, id: FenceId) {
        if let Some(f) = self.layout_mut().and_then(|l| l.fence_mut(id)) {
            f.rolled_up = !f.rolled_up;
        }
        if let Some(i) = self.fences.iter().position(|f| f.id == id) {
            self.fences[i].temp_open = false;
            // The menu just closed must not be in the picture taken of the
            // screen (see `FenceUi::cover`).
            bento_win::vsync::wait_composition();
            self.update_fence_geometry(i);
            self.render_fence(i);
        }
        self.mark_dirty();
        self.relayout();
    }

    // ----- creation and deletion -------------------------------------------

    /// Creates a fence on `rect` (screen pixels), capturing icons inside.
    pub fn create_fence(&mut self, rect: Option<Rect>, portal: Option<String>) -> Option<FenceId> {
        let rect = rect.unwrap_or_else(|| {
            let p = bento_win::input::cursor_pos();
            let m = bento_core::display::monitor_at(&self.monitors, p)
                .or_else(|| self.monitors.iter().find(|m| m.primary))
                .cloned()
                .unwrap_or_default();
            let w = dip_to_px(340, m.dpi);
            let h = dip_to_px(240, m.dpi);
            Rect::from_xywh(
                m.work.left + (m.work.width() - w) / 2,
                m.work.top + (m.work.height() - h) / 3,
                w,
                h,
            )
        });
        let g = self.px_geometry(&rect)?;
        let members = if portal.is_none() {
            crate::sync::items_in_rect(&self.items, &rect, self.spacing)
                .into_iter()
                .filter(|k| !self.is_fenced(k))
                .collect()
        } else {
            Vec::new()
        };
        // Exact icon positions need "auto arrange" and "align to grid" off;
        // this is only done once the user has a fence.
        self.worker.send(crate::worker::Cmd::FreePositioning);
        let fid = FenceId(self.state.new_id());
        let tid = TabId(self.state.new_id());
        let title = match &portal {
            Some(p) => std::path::Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.clone()),
            None => self.t(Msg::NewFenceTitle).to_owned(),
        };
        let content = match portal {
            Some(root) => TabContent::Portal {
                current: root.clone(),
                root,
                view: self.config.portals.default_view,
            },
            None => TabContent::Desktop { items: members },
        };
        let fence = Fence {
            id: fid,
            geometry: g,
            tabs: vec![Tab {
                id: tid,
                title,
                content,
                ..Tab::default()
            }],
            auto_rollup: self.config.rollup.auto_rollup_docked,
            ..Fence::default()
        };
        self.layout_mut()?.page_mut()?.fences.push(fence);
        self.mark_dirty();
        self.rebuild_fences();
        self.relayout();
        Some(fid)
    }

    /// Deletes a fence; `restore` moves its icons to free desktop slots.
    pub fn delete_fence(&mut self, id: FenceId, restore: bool) {
        let Some(l) = self.layout_mut() else { return };
        let Some(page) = l.page_of(id) else { return };
        let Some(pos) = l.pages[page].fences.iter().position(|f| f.id == id) else {
            return;
        };
        let fence = l.pages[page].fences.remove(pos);
        if restore {
            let keys: Vec<String> = fence.all_items().cloned().collect();
            let rect = self.fence_px(&fence.geometry).unwrap_or_default();
            let work = bento_core::display::monitor_for_rect(&self.monitors, &rect)
                .map(|m| m.work)
                .unwrap_or_default();
            let vs = self.virtual_screen();
            let occupied: Vec<Rect> = self
                .items
                .iter()
                .filter(|(k, it)| !keys.contains(k) && vs.contains(it.pos))
                .map(|(_, it)| {
                    Rect::from_xywh(it.pos.x, it.pos.y, self.spacing.width, self.spacing.height)
                })
                .chain(self.fences.iter().filter(|f| f.id != id).map(|f| f.rect))
                .collect();
            let slots = crate::sync::free_slots(work, self.spacing, &occupied, keys.len());
            let moves: Vec<(String, Point)> = keys.into_iter().zip(slots).collect();
            for (k, p) in &moves {
                if let Some(it) = self.items.get_mut(k) {
                    it.pos = *p;
                }
            }
            if !moves.is_empty() {
                self.worker.send(crate::worker::Cmd::Move(moves));
            }
        } else {
            // Icons stay where they are; parked ones come back in view.
            let vs = self.virtual_screen();
            let parked: Vec<String> = fence
                .all_items()
                .filter(|k| {
                    self.items
                        .get(k.as_str())
                        .is_some_and(|it| !vs.contains(it.pos))
                })
                .cloned()
                .collect();
            if !parked.is_empty() {
                let work = self
                    .monitors
                    .iter()
                    .find(|m| m.primary)
                    .map(|m| m.work)
                    .unwrap_or_default();
                let occupied: Vec<Rect> = self
                    .items
                    .values()
                    .filter(|it| vs.contains(it.pos))
                    .map(|it| {
                        Rect::from_xywh(it.pos.x, it.pos.y, self.spacing.width, self.spacing.height)
                    })
                    .collect();
                let slots = crate::sync::free_slots(work, self.spacing, &occupied, parked.len());
                self.worker.send(crate::worker::Cmd::Move(
                    parked.into_iter().zip(slots).collect(),
                ));
            }
        }
        self.mark_dirty();
        self.rebuild_fences();
        self.relayout();
        self.worker.send(crate::worker::Cmd::Snapshot);
    }

    // ----- rubber band (right-drag on the desktop) --------------------------

    pub fn begin_rubber(&mut self, p: Point) {
        self.close_popup();
        self.rubber = crate::popup::RubberBand::new(self, p).ok();
    }

    pub fn update_rubber(&mut self, p: Point) {
        if let Some(mut r) = self.rubber.take() {
            r.update(self, p);
            self.rubber = Some(r);
        }
    }

    pub fn end_rubber(&mut self, p: Point) {
        let Some(r) = self.rubber.take() else { return };
        let rect = Rect::from_points(r.start, p);
        drop(r);
        let min = dip_to_px(60, 96);
        if rect.width() < min || rect.height() < min {
            // Plain right click: give it back to the desktop so that the
            // native context menu opens.
            if let Some(layer) = self.layer {
                let o = layer.listview.client_origin();
                let lp = (((p.y - o.y) as u16 as isize) << 16) | ((p.x - o.x) as u16 as isize);
                layer.listview.post(msg::WM_RBUTTONDOWN, 0x0002, lp);
                layer.listview.post(msg::WM_RBUTTONUP, 0, lp);
            }
            return;
        }
        self.show_create_menu(rect, p);
    }

    // ----- rename -----------------------------------------------------------

    pub fn begin_rename(&mut self, id: FenceId) {
        let Some(i) = self.fences.iter().position(|f| f.id == id) else {
            return;
        };
        let title = self
            .layout()
            .and_then(|l| l.fence(id))
            .map(|f| f.title().to_owned())
            .unwrap_or_default();
        let ui = &self.fences[i];
        let m = FrameMetrics::for_dpi(ui.dpi);
        let r = m.title(&ui.rect).inflate(-dip_to_px(3, ui.dpi));
        let Ok(font) = Font::new("Segoe UI", dip_to_px(14, ui.dpi)) else {
            return;
        };
        match window::create_inline_edit(self.hwnd(), r, &title, &font, self.hwnd(), WM_EDIT) {
            Ok(w) => {
                w.hwnd().show_active();
                w.hwnd().set_foreground();
                w.hwnd().set_focus();
                self.edit = Some(InlineEdit {
                    fence: id,
                    window: w,
                    _font: font,
                });
            }
            Err(e) => tracing::warn!("rename box: {e}"),
        }
    }

    /// Enter (1), Escape (2) or focus lost (3) in the rename box.
    pub fn on_edit_key(&mut self, code: usize) {
        let Some(edit) = self.edit.take() else { return };
        if code == 1 || code == 3 {
            let text = edit.window.hwnd().text().trim().to_owned();
            if !text.is_empty() {
                if let Some(t) = self
                    .layout_mut()
                    .and_then(|l| l.fence_mut(edit.fence))
                    .and_then(Fence::active_mut)
                {
                    t.title = text;
                }
                self.mark_dirty();
            }
        }
        drop(edit);
        for i in 0..self.fences.len() {
            self.render_frame(i);
        }
    }

    // ----- drag and drop of desktop icons onto titles and tabs ----------------

    pub fn on_drag_event(&mut self, wparam: usize, lparam: isize) {
        let Some(ev) = DragEvent::decode(wparam) else {
            return;
        };
        let p = unpack_point(lparam);
        let over = self
            .fences
            .iter()
            .position(|f| f.visible && f.rect.contains(p));
        // A locked fence accepts no drop.
        let locked = over.filter(|&i| self.fence_locked(i));
        let target = over.filter(|_| locked.is_none());
        if let Some(i) = locked
            && matches!(ev, DragEvent::Enter | DragEvent::Over)
            && self.fences[i]
                .lock
                .is_none_or(|(start, _)| start.elapsed().as_millis() >= LOCK_AGAIN_MS)
        {
            self.show_lock(self.fences[i].id);
        }
        let tab_at = |app: &App, i: usize| -> Option<usize> {
            let l = app.frame_layout(i)?;
            let local = app.fences[i].local_mouse(p);
            match l.hit(local, false) {
                FrameHit::Tab(t) => Some(t),
                _ => app
                    .layout()
                    .and_then(|lay| lay.fence(app.fences[i].id))
                    .map(|f| f.active_tab),
            }
        };
        if ev == DragEvent::Enter {
            self.dragged = take_dragged()
                .into_iter()
                .filter(|k| self.items.contains_key(k))
                .collect();
            tracing::debug!("{} icons dragged over a fence", self.dragged.len());
            self.set_timer(Timer::Collapse, COLLAPSE_POLL_MS);
        }
        match ev {
            DragEvent::Enter | DragEvent::Over => {
                for i in 0..self.fences.len() {
                    let want = if Some(i) == target {
                        tab_at(self, i)
                    } else {
                        None
                    };
                    if self.fences[i].drop_tab != want {
                        self.fences[i].drop_tab = want;
                        self.render_fence(i);
                    }
                }
                // Hovering a rolled fence during a drag opens it.
                if let Some(i) = target
                    && self.fences[i].rolled
                    && !self.fences[i].temp_open
                {
                    self.set_temp_open(i, true);
                }
            }
            DragEvent::Leave => {
                // Into the body, which lets the mouse through: the icons can
                // still be dropped, in the active tab (see `check_drag`).
                let at = bento_win::input::cursor_pos();
                let pressed = bento_win::input::left_button_down();
                for i in 0..self.fences.len() {
                    if self.fences[i].drop_tab.is_none() {
                        continue;
                    }
                    let inside = pressed && self.pointer_over(i, at);
                    let id = self.fences[i].id;
                    self.fences[i].drop_tab = self
                        .layout()
                        .and_then(|l| l.fence(id))
                        .filter(|_| inside)
                        .map(|f| f.active_tab);
                    self.render_fence(i);
                }
            }
            DragEvent::Drop => {
                let keys = take_dropped();
                self.dragged.clear();
                let Some(i) = target else { return };
                let tab = tab_at(self, i).unwrap_or(0);
                self.fences[i].drop_tab = None;
                let on_portal_body = self.fences[i].portal
                    && self.frame_layout(i).is_some_and(|l| {
                        l.hit(self.fences[i].local_mouse(p), true) == FrameHit::Body
                    });
                if on_portal_body {
                    let (ctrl, shift) = bento_win::dragdrop::dropped_keys();
                    self.portal_drop(i, keys, ctrl, shift);
                    self.render_fence(i);
                    return;
                }
                let id = self.fences[i].id;
                // Icons of a locked fence stay in it.
                let known: Vec<String> = keys
                    .into_iter()
                    .filter(|k| self.items.contains_key(k) && !self.in_locked_fence(k))
                    .collect();
                if known.is_empty() {
                    self.render_fence(i);
                    return;
                }
                for l in &mut self.state.layouts {
                    for pg in &mut l.pages {
                        for f in &mut pg.fences {
                            for k in &known {
                                f.remove_item(k);
                            }
                        }
                    }
                }
                if let Some(f) = self.layout_mut().and_then(|l| l.fence_mut(id))
                    && let Some(t) = f.tabs.get_mut(tab)
                    && let Some(list) = t.content.desktop_items_mut()
                {
                    list.extend(known);
                }
                self.sort_all_tabs();
                self.mark_dirty();
                self.render_fence(i);
                self.relayout();
            }
        }
    }
}

#[cfg(test)]
mod roll_anim_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn cover_hides_the_icons_that_leave_or_come_back() {
        // About to roll up, then unrolled: the icons of the fence.
        assert!(cover_in_frame(true, false));
        assert!(cover_in_frame(false, true));
        // About to unroll, then rolled up: the free icons under it.
        assert!(!cover_in_frame(true, true));
        assert!(!cover_in_frame(false, false));
    }

    #[test]
    fn eases_from_start_to_target() {
        let start = Instant::now();
        let a = RollAnim {
            from_bottom: 130,
            start,
            duration_ms: 180.0,
        };
        assert_eq!(a.bottom(330, start), 130);
        let mid = a.bottom(330, start + Duration::from_millis(90));
        // Ease-out: past the halfway point at half time.
        assert!(mid > 230 && mid < 330, "{mid}");
        assert!(!a.done(start + Duration::from_millis(90)));
        let end = start + Duration::from_millis(180);
        assert_eq!(a.bottom(330, end), 330);
        assert!(a.done(end));
        // Rolling up goes the other way.
        assert_eq!(a.bottom(30, end), 30);
    }
}
