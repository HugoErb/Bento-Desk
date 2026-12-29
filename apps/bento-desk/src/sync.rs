//! Placement of the real desktop icons from the fence model, and
//! interpretation of the moves made by the user. Pure logic, unit tested.

use std::collections::{BTreeMap, HashSet};

use bento_core::geometry::{Point, Rect, Size};
use bento_core::grid::{Grid, fence_cell, icon_offset, is_parked, park_slot, place};
use bento_core::items::ItemInfo;
use bento_core::model::{FenceId, Layout};
use bento_core::rules::{Rule, first_match};

/// A desktop icon as last read from Explorer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskItem {
    pub info: ItemInfo,
    pub pos: Point,
}

/// Geometry of a fence on the current page, physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub id: FenceId,
    /// Rectangle as displayed (title only when rolled up).
    pub rect: Rect,
    /// Area for icons (empty when rolled up).
    pub body: Rect,
    pub rolled: bool,
    /// Hidden by quick-hide.
    pub hidden: bool,
    /// Active tab is a folder portal (no desktop icons shown).
    pub portal: bool,
    /// During a roll animation: icons reaching below this line are parked.
    pub clip_bottom: Option<i32>,
    /// During a roll animation, Bento Desk draws copies of the icons, cut
    /// by the moving edge: the real icons stay parked.
    pub copies: bool,
    /// Free icons touching this rectangle are hidden: the displayed one,
    /// or the open one while copies of them are drawn (see [`free_under`]).
    pub cover: Rect,
}

/// Inputs of a layout pass.
pub struct LayoutInput<'a> {
    pub layout: &'a Layout,
    pub placed: &'a [Placed],
    pub items: &'a BTreeMap<String, DeskItem>,
    pub desktop_spacing: Size,
    pub spacing_percent: u16,
    /// Size of the icon image, physical pixels.
    pub icon_size: i32,
    pub virtual_screen: Rect,
    /// Park free icons too (quick-hide without "keep free icons").
    pub park_free: bool,
    /// Home position of the free icons hidden under a fence (see
    /// [`covered_homes`]).
    pub covered: &'a BTreeMap<String, Point>,
    /// Icons being dragged, until the drop is handled. Explorer alone moves
    /// them: a fence that opens or rolls up meanwhile leaves them in place.
    pub dragged: &'a HashSet<String>,
}

/// Area drawn by a desktop icon whose image starts at `pos`: the image,
/// with its label centered below and as wide as the desktop spacing.
pub fn icon_area(pos: Point, desktop_spacing: Size, icon_size: i32) -> Rect {
    let icon = icon_size.clamp(1, desktop_spacing.width.max(1));
    let left = pos.x + icon / 2 - desktop_spacing.width / 2;
    Rect::from_xywh(
        left + 2,
        pos.y,
        (desktop_spacing.width - 4).max(1),
        (desktop_spacing.height * 4 / 5).max(1),
    )
}

/// True when a free icon at `pos` would be drawn over a shown fence. The
/// fences sit under the desktop icons: such an icon is hidden instead, as
/// if the fence were in front of it.
fn under_fence(inp: &LayoutInput<'_>, pos: Point) -> bool {
    let area = icon_area(pos, inp.desktop_spacing, inp.icon_size);
    inp.placed
        .iter()
        .any(|p| !p.hidden && p.cover.intersects(&area))
}

/// Free icons that a fence hides when open (`full`) and shows when rolled
/// up (`rolled`): key and home position of those lying wholly inside the
/// open fence, below its title, and not under another fence. While the
/// fence rolls, copies of them are cut by its moving edge.
pub fn free_under(
    inp: &LayoutInput<'_>,
    id: FenceId,
    full: Rect,
    rolled: Rect,
) -> Vec<(String, Point)> {
    let fenced: HashSet<&str> = inp.layout.fenced_items().map(String::as_str).collect();
    let others = |area: &Rect| {
        inp.placed
            .iter()
            .any(|p| p.id != id && !p.hidden && p.cover.intersects(area))
    };
    inp.items
        .iter()
        .filter(|(key, _)| !fenced.contains(key.as_str()) && !inp.dragged.contains(*key))
        .filter_map(|(key, it)| {
            let home = match inp.covered.get(key) {
                Some(h) => *h,
                None if is_parked(&inp.virtual_screen, it.pos) => return None,
                None => it.pos,
            };
            let area = icon_area(home, inp.desktop_spacing, inp.icon_size);
            (full.contains_rect(&area) && !rolled.intersects(&area) && !others(&area))
                .then(|| (key.clone(), home))
        })
        .collect()
}

/// Free icons hidden under a shown fence, with the position they go back
/// to once uncovered. Icons already covered keep their home position;
/// icons parked for another reason are left alone. During a quick-hide
/// that parks free icons, the covered set does not change.
pub fn covered_homes(inp: &LayoutInput<'_>) -> BTreeMap<String, Point> {
    if inp.park_free {
        return inp.covered.clone();
    }
    let fenced: HashSet<&str> = inp.layout.fenced_items().map(String::as_str).collect();
    let mut out = BTreeMap::new();
    for (key, home) in inp.covered {
        // Not listed right now (Explorer refresh): keep its home.
        if !inp.items.contains_key(key) && !fenced.contains(key.as_str()) {
            out.insert(key.clone(), *home);
        }
    }
    for (key, it) in inp.items {
        if fenced.contains(key.as_str()) || inp.dragged.contains(key) {
            continue;
        }
        let home = match inp.covered.get(key) {
            Some(h) => *h,
            None if is_parked(&inp.virtual_screen, it.pos) => continue,
            None => it.pos,
        };
        if under_fence(inp, home) {
            out.insert(key.clone(), home);
        }
    }
    out
}

/// Icons among `keys`, in no fence, whose home is under one of `zones`: a
/// fence hides them there even at rest, so nobody could ever see them.
pub fn hidden_under<'a>(
    inp: &LayoutInput<'_>,
    zones: &[Rect],
    keys: impl IntoIterator<Item = &'a String>,
) -> Vec<String> {
    let fenced: HashSet<&str> = inp.layout.fenced_items().map(String::as_str).collect();
    keys.into_iter()
        .filter(|k| !fenced.contains(k.as_str()))
        .filter(|k| {
            let home = match inp.covered.get(*k) {
                Some(h) => *h,
                None => match inp.items.get(*k) {
                    Some(it) if !is_parked(&inp.virtual_screen, it.pos) => it.pos,
                    _ => return false,
                },
            };
            let area = icon_area(home, inp.desktop_spacing, inp.icon_size);
            zones.iter().any(|z| z.intersects(&area))
        })
        .cloned()
        .collect()
}

/// Positions given to Explorer for `count` icons of a tab laid out in
/// `body`: (index in the tab, position) of the visible ones, then the
/// indexes of the hidden ones. `shift` comes from [`icon_offset`].
pub fn tab_positions(
    body: Rect,
    count: usize,
    scroll: u32,
    rolled: bool,
    cell: Size,
    shift: Point,
) -> (Vec<(usize, Point)>, Vec<usize>) {
    let pl = place(&Grid::new(body, cell), count, scroll, rolled);
    let visible = pl
        .visible
        .into_iter()
        .map(|(i, slot)| (i, slot.offset(shift.x, shift.y)))
        .collect();
    (visible, pl.hidden)
}

/// Where every fenced (or parked) icon must be. Free icons are absent
/// unless `park_free` is set, dragged ones always are.
pub fn targets(inp: &LayoutInput<'_>) -> BTreeMap<String, Point> {
    let cell = fence_cell(inp.desktop_spacing, inp.spacing_percent);
    let shift = icon_offset(cell, inp.desktop_spacing, inp.icon_size);
    let mut out = BTreeMap::new();
    let mut parked = 0usize;
    let mut park = |key: &str, out: &mut BTreeMap<String, Point>| {
        out.insert(
            key.to_owned(),
            park_slot(&inp.virtual_screen, inp.desktop_spacing, parked),
        );
        parked += 1;
    };
    let mut seen: HashSet<&str> = HashSet::new();
    for page in &inp.layout.pages {
        for fence in &page.fences {
            let placed = inp.placed.iter().find(|p| p.id == fence.id);
            for (ti, tab) in fence.tabs.iter().enumerate() {
                let present: Vec<&String> = tab
                    .content
                    .desktop_items()
                    .iter()
                    .filter(|k| inp.items.contains_key(k.as_str()) && !seen.contains(k.as_str()))
                    .collect();
                for k in &present {
                    seen.insert(k.as_str());
                }
                let active = ti == fence.active_tab.min(fence.tabs.len().saturating_sub(1));
                match placed {
                    Some(p) if active && !p.hidden && !p.portal => {
                        let (visible, hidden) = tab_positions(
                            p.body,
                            present.len(),
                            tab.scroll_row,
                            p.rolled,
                            cell,
                            shift,
                        );
                        for (i, pos) in visible {
                            // Shown once its image is inside: waiting for the
                            // label too would reveal the last row of a fitted
                            // fence only at the very end of the animation.
                            let cut = p
                                .clip_bottom
                                .is_some_and(|c| p.copies || pos.y + inp.icon_size.max(1) > c);
                            if cut {
                                park(present[i], &mut out);
                            } else {
                                out.insert(present[i].clone(), pos);
                            }
                        }
                        for i in hidden {
                            park(present[i], &mut out);
                        }
                    }
                    _ => {
                        for k in present {
                            park(k, &mut out);
                        }
                    }
                }
            }
        }
    }
    for (key, it) in inp.items {
        if seen.contains(key.as_str()) {
            continue;
        }
        if inp.park_free {
            park(key, &mut out);
        } else if let Some(home) = inp.covered.get(key) {
            // Back home once no fence covers it any more.
            if under_fence(inp, *home) {
                park(key, &mut out);
            } else {
                out.insert(key.clone(), *home);
            }
        } else if !is_parked(&inp.virtual_screen, it.pos) && under_fence(inp, it.pos) {
            park(key, &mut out);
        }
    }
    out.retain(|k, _| !inp.dragged.contains(k));
    out
}

/// Moves needed to reach `targets` from the current positions.
pub fn moves(
    targets: &BTreeMap<String, Point>,
    items: &BTreeMap<String, DeskItem>,
) -> Vec<(String, Point)> {
    targets
        .iter()
        .filter(|(k, p)| items.get(k.as_str()).is_some_and(|it| it.pos != **p))
        .map(|(k, p)| (k.clone(), *p))
        .collect()
}

/// Items whose position differs from what Bento Desk expected, moved by the
/// user (drag and drop): one of the `dragged` icons when they are known.
/// Explorer may move others at the same time. A parked icon is hidden:
/// nobody can drag it.
pub fn moved_by_user(
    expected: &BTreeMap<String, Point>,
    items: &BTreeMap<String, DeskItem>,
    vs: &Rect,
    dragged: &HashSet<String>,
) -> Vec<(String, Point)> {
    items
        .iter()
        .filter(|(k, _)| dragged.is_empty() || dragged.contains(*k))
        .filter(|(k, it)| {
            expected
                .get(k.as_str())
                .filter(|e| !is_parked(vs, **e))
                .is_some_and(|e| (e.x - it.pos.x).abs() > 2 || (e.y - it.pos.y).abs() > 2)
        })
        .map(|(k, it)| (k.clone(), it.pos))
        .collect()
}

/// Fence whose icon area contains the center of the image of an icon at
/// `pos` (its top-left corner).
pub fn fence_at(placed: &[Placed], pos: Point, icon_size: i32) -> Option<FenceId> {
    let c = pos.offset(icon_size / 2, icon_size / 2);
    placed
        .iter()
        .find(|p| !p.rolled && !p.hidden && !p.portal && p.body.contains(c))
        .map(|p| p.id)
}

/// Place in an open fence where the user released dragged icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropSpot {
    pub fence: FenceId,
    /// Icon area of the fence at that moment: it may roll up before the new
    /// icon positions are read.
    pub body: Rect,
    /// Pointer position.
    pub at: Point,
}

/// Open fence of desktop icons under the pointer `p`.
pub fn drop_spot(placed: &[Placed], p: Point) -> Option<DropSpot> {
    placed
        .iter()
        .find(|f| !f.rolled && !f.hidden && !f.portal && f.rect.contains(p))
        .map(|f| DropSpot {
            fence: f.id,
            body: f.body,
            at: p,
        })
}

/// Icons dragged together and released over a fence all join its active
/// tab, in reading order from the cell under the pointer, wherever Explorer
/// put each of them. Returns true when the model changed.
pub fn apply_drop(
    layout: &mut Layout,
    spot: &DropSpot,
    icons: &[(String, Point)],
    desktop_spacing: Size,
    spacing_percent: u16,
) -> bool {
    let joins = layout
        .fence(spot.fence)
        .and_then(|f| f.active())
        .is_some_and(|t| !t.content.is_portal());
    if icons.is_empty() || !joins {
        return false;
    }
    let mut icons: Vec<&(String, Point)> = icons.iter().collect();
    icons.sort_by_key(|(_, p)| (p.y, p.x));
    for page in &mut layout.pages {
        for f in &mut page.fences {
            for (key, _) in &icons {
                f.remove_item(key);
            }
        }
    }
    let Some(tab) = layout.fence_mut(spot.fence).and_then(|f| f.active_mut()) else {
        return true;
    };
    let scroll = tab.scroll_row;
    if let Some(items) = tab.content.desktop_items_mut() {
        let cell = fence_cell(desktop_spacing, spacing_percent);
        // `index_at` takes the corner of a cell centered on the pointer.
        let corner = spot.at.offset(-cell.width / 2, -cell.height / 2);
        let first = Grid::new(spot.body, cell).index_at(corner, scroll, items.len());
        items.splice(first..first, icons.into_iter().map(|(k, _)| k.clone()));
    }
    true
}

/// Applies a user move: the icon joins, leaves or moves inside a fence.
/// Returns true when the model changed.
pub fn apply_user_move(
    layout: &mut Layout,
    placed: &[Placed],
    key: &str,
    pos: Point,
    desktop_spacing: Size,
    spacing_percent: u16,
    icon_size: i32,
) -> bool {
    let cell = fence_cell(desktop_spacing, spacing_percent);
    let shift = icon_offset(cell, desktop_spacing, icon_size);
    let target = fence_at(placed, pos, icon_size);
    let source = layout
        .pages
        .iter()
        .flat_map(|p| p.fences.iter())
        .find(|f| f.contains_item(key))
        .map(|f| f.id);
    match (source, target) {
        (None, None) => false,
        (Some(s), None) => {
            // Dragged out of a visible fence onto the free desktop. Ignore
            // moves of hidden icons (parked by us): a rolled-up, quick-hidden
            // or portal fence shows no icon the user could have dragged, so
            // the move comes from Explorer (stale position, grid snap).
            if placed
                .iter()
                .any(|p| p.id == s && !p.rolled && !p.hidden && !p.portal)
            {
                if let Some(f) = layout.fence_mut(s) {
                    f.remove_item(key);
                }
                true
            } else {
                false
            }
        }
        (src, Some(t)) => {
            let Some(p) = placed.iter().find(|p| p.id == t) else {
                return false;
            };
            if let Some(s) = src
                && let Some(f) = layout.fence_mut(s)
            {
                f.remove_item(key);
            }
            let Some(f) = layout.fence_mut(t) else {
                return false;
            };
            let Some(tab) = f.active_mut() else {
                return false;
            };
            let grid = Grid::new(p.body, cell);
            let scroll = tab.scroll_row;
            if let Some(items) = tab.content.desktop_items_mut() {
                let cell_pos = pos.offset(-shift.x, -shift.y);
                let idx = grid.index_at(cell_pos, scroll, items.len());
                items.insert(idx, key.to_owned());
            }
            true
        }
    }
}

/// Locked fence that a user move would add an icon to, remove it from or
/// reorder it inside, if any. The icon must then go back where it was.
/// `target`: the fence the icon would join.
pub fn refused_by(layout: &Layout, key: &str, target: Option<FenceId>) -> Option<FenceId> {
    let source = layout
        .pages
        .iter()
        .flat_map(|p| p.fences.iter())
        .find(|f| f.contains_item(key));
    source
        .into_iter()
        .chain(target.and_then(|id| layout.fence(id)))
        .find(|f| f.locked)
        .map(|f| f.id)
}

/// Fence that should receive a new desktop item: first matching rule,
/// otherwise the fence under the place where Explorer put it. Locked
/// fences receive nothing.
pub fn fence_for_new_item(
    layout: &Layout,
    rules: &[Rule],
    auto_rules: bool,
    item: &DeskItem,
    placed: &[Placed],
    icon_size: i32,
    now: u64,
) -> Option<FenceId> {
    let open = |id: FenceId| layout.fence(id).is_some_and(|f| !f.locked);
    if auto_rules
        && let Some(r) = first_match(rules, &item.info, now)
        && open(r.target)
    {
        return Some(r.target);
    }
    fence_at(placed, item.pos, icon_size).filter(|id| open(*id))
}

/// Free grid slots on a work area, column by column from the top-left
/// corner like Explorer, avoiding occupied rectangles.
pub fn free_slots(work: Rect, cell: Size, occupied: &[Rect], n: usize) -> Vec<Point> {
    let mut out = Vec::new();
    if n == 0 || cell.width <= 0 || cell.height <= 0 {
        return out;
    }
    let mut taken: Vec<Rect> = occupied.to_vec();
    let mut x = work.left;
    while x + cell.width <= work.right {
        let mut y = work.top;
        while y + cell.height <= work.bottom {
            let r = Rect::from_xywh(x, y, cell.width, cell.height);
            if !taken.iter().any(|o| o.intersects(&r)) {
                out.push(Point::new(x, y));
                taken.push(r);
                if out.len() == n {
                    return out;
                }
            }
            y += cell.height;
        }
        x += cell.width;
    }
    out
}

/// Items inside a rectangle, in reading order (rows then columns).
pub fn items_in_rect(items: &BTreeMap<String, DeskItem>, r: &Rect, cell: Size) -> Vec<String> {
    let mut inside: Vec<(&String, Point)> = items
        .iter()
        .filter(|(_, it)| r.contains(it.pos.offset(cell.width / 2, cell.height / 2)))
        .map(|(k, it)| (k, it.pos))
        .collect();
    let row_h = cell.height.max(1);
    inside.sort_by_key(|(_, p)| ((p.y - r.top) / row_h, p.x));
    inside.into_iter().map(|(k, _)| k.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_core::model::{Fence, Page, Tab, TabContent, TabId};

    const CELL: Size = Size::new(80, 100);
    static NO_DRAG: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();

    fn item(key: &str, x: i32, y: i32) -> (String, DeskItem) {
        (
            key.to_owned(),
            DeskItem {
                info: ItemInfo::from_key(key, false),
                pos: Point::new(x, y),
            },
        )
    }

    fn fence(id: u64, items: &[&str]) -> Fence {
        Fence {
            id: FenceId(id),
            tabs: vec![Tab {
                id: TabId(id * 10),
                content: TabContent::Desktop {
                    items: items.iter().map(|s| (*s).to_owned()).collect(),
                },
                ..Tab::default()
            }],
            ..Fence::default()
        }
    }

    fn placed(id: u64, body: Rect) -> Placed {
        Placed {
            id: FenceId(id),
            rect: body,
            body,
            rolled: false,
            hidden: false,
            portal: false,
            clip_bottom: None,
            copies: false,
            cover: body,
        }
    }

    fn layout(fences: Vec<Fence>) -> Layout {
        Layout {
            pages: vec![Page {
                fences,
                ..Page::default()
            }],
            ..Layout::default()
        }
    }

    fn vs() -> Rect {
        Rect::new(0, 0, 1920, 1080)
    }

    #[test]
    fn targets_fill_grid_and_park_overflow() {
        let l = layout(vec![fence(1, &["a", "b", "c"])]);
        let items: BTreeMap<_, _> = [
            item("a", 0, 0),
            item("b", 0, 0),
            item("c", 0, 0),
            item("free", 5, 5),
        ]
        .into_iter()
        .collect();
        let pl = [placed(1, Rect::from_xywh(100, 100, 160, 100))];
        let inp = LayoutInput {
            layout: &l,
            placed: &pl,
            items: &items,
            desktop_spacing: CELL,
            spacing_percent: 100,
            icon_size: CELL.width,
            virtual_screen: vs(),
            park_free: false,
            covered: &BTreeMap::new(),
            dragged: &HashSet::new(),
        };
        let t = targets(&inp);
        assert_eq!(t["a"], Point::new(100, 100));
        assert_eq!(t["b"], Point::new(180, 100));
        assert!(t["c"].x >= 1920, "overflow parked");
        assert!(!t.contains_key("free"));
        let m = moves(&t, &items);
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn roll_animation_parks_icons_drawn_as_copies() {
        let l = layout(vec![fence(1, &["a", "b", "c", "d"])]);
        let items: BTreeMap<_, _> = ["a", "b", "c", "d"]
            .into_iter()
            .map(|k| item(k, 0, 0))
            .collect();
        // Two rows of two icons; the moving edge is inside the second row.
        let mut p = placed(1, Rect::from_xywh(100, 100, 160, 200));
        p.clip_bottom = Some(230);
        let run = |p: Placed| {
            let pl = [p];
            let inp = LayoutInput {
                layout: &l,
                placed: &pl,
                items: &items,
                desktop_spacing: CELL,
                spacing_percent: 100,
                icon_size: 48,
                virtual_screen: vs(),
                park_free: false,
                covered: &BTreeMap::new(),
                dragged: &HashSet::new(),
            };
            targets(&inp)
        };
        // Real icons: those whose image is inside are shown.
        let t = run(p);
        assert_eq!(t["a"], Point::new(116, 100));
        assert!(t["c"].x >= 1920, "image cut by the edge");
        // Copies drawn: every real icon waits off screen.
        p.copies = true;
        let t = run(p);
        assert!(t.values().all(|p| p.x >= 1920));
        // Animation over: the real icons take their place.
        p.clip_bottom = None;
        let t = run(p);
        assert_eq!(t["c"], Point::new(116, 200));
    }

    #[test]
    fn icons_are_centered_in_wide_cells() {
        let l = layout(vec![fence(1, &["a", "b"])]);
        let items: BTreeMap<_, _> = [item("a", 0, 0), item("b", 0, 0)].into_iter().collect();
        let pl = [placed(1, Rect::from_xywh(100, 100, 400, 200))];
        let spacing = Size::new(96, 101);
        let inp = LayoutInput {
            layout: &l,
            placed: &pl,
            items: &items,
            desktop_spacing: spacing,
            spacing_percent: 120,
            icon_size: 48,
            virtual_screen: vs(),
            park_free: false,
            covered: &BTreeMap::new(),
            dragged: &HashSet::new(),
        };
        let t = targets(&inp);
        // 3 cells of 115 px in 400 px: 27 px of slack each side, then the
        // 48 px image centered in its cell (+33) and the extra height split.
        assert_eq!(t["a"], Point::new(100 + 27 + 33, 110));
        assert_eq!(t["b"], Point::new(100 + 27 + 115 + 33, 110));
        // A drop where Explorer reports the icon maps back to its cell.
        let mut l2 = l.clone();
        assert!(apply_user_move(&mut l2, &pl, "a", t["b"], spacing, 120, 48));
        assert_eq!(
            l2.fence(FenceId(1)).unwrap().tabs[0]
                .content
                .desktop_items(),
            ["b", "a"]
        );
    }

    #[test]
    fn hidden_and_other_pages_are_parked() {
        let mut l = layout(vec![fence(1, &["a"])]);
        l.pages.push(Page {
            fences: vec![fence(2, &["b"])],
            ..Page::default()
        });
        let items: BTreeMap<_, _> = [item("a", 0, 0), item("b", 0, 0), item("free", 1, 1)]
            .into_iter()
            .collect();
        let mut p = placed(1, Rect::from_xywh(0, 0, 400, 400));
        p.hidden = true;
        let pl = [p];
        let inp = LayoutInput {
            layout: &l,
            placed: &pl,
            items: &items,
            desktop_spacing: CELL,
            spacing_percent: 100,
            icon_size: CELL.width,
            virtual_screen: vs(),
            park_free: true,
            covered: &BTreeMap::new(),
            dragged: &HashSet::new(),
        };
        let t = targets(&inp);
        assert!(t.values().all(|p| p.x >= 1920));
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn free_icons_under_a_shown_fence_are_hidden_then_restored() {
        let l = layout(vec![fence(1, &["a"])]);
        let items: BTreeMap<_, _> = [
            item("a", 0, 0),
            item("under", 150, 200),
            item("edge", 395, 200),
            item("away", 900, 600),
            item("other_park", 2500, 0),
        ]
        .into_iter()
        .collect();
        let open = placed(1, Rect::from_xywh(100, 100, 300, 300));
        let none = BTreeMap::new();
        fn inp<'a>(
            l: &'a Layout,
            items: &'a BTreeMap<String, DeskItem>,
            pl: &'a [Placed],
            covered: &'a BTreeMap<String, Point>,
        ) -> LayoutInput<'a> {
            LayoutInput {
                layout: l,
                placed: pl,
                items,
                desktop_spacing: CELL,
                spacing_percent: 100,
                icon_size: 48,
                virtual_screen: vs(),
                park_free: false,
                covered,
                dragged: NO_DRAG.get_or_init(HashSet::new),
            }
        }
        let inp = |pl, covered| inp(&l, &items, pl, covered);
        // Open: icons drawn over the fence are parked, their home kept.
        let pl = [open];
        let t = targets(&inp(&pl, &none));
        assert!(t["under"].x >= 1920);
        assert!(t["edge"].x >= 1920, "label overlapping the edge");
        assert!(!t.contains_key("away"));
        assert!(!t.contains_key("other_park"));
        let covered = covered_homes(&inp(&pl, &none));
        assert_eq!(covered.len(), 2);
        assert_eq!(covered["under"], Point::new(150, 200));
        // Still open, icons now parked: they stay hidden, same home.
        let mut parked = items.clone();
        for (k, p) in &t {
            parked.get_mut(k).unwrap().pos = *p;
        }
        let again = LayoutInput {
            items: &parked,
            ..inp(&pl, &covered)
        };
        assert!(targets(&again)["under"].x >= 1920);
        assert_eq!(covered_homes(&again), covered);
        // Rolled up to its title: they go back home.
        let mut rolled = open;
        rolled.rect = Rect::from_xywh(100, 100, 300, 30);
        rolled.cover = rolled.rect;
        rolled.body = Rect::default();
        rolled.rolled = true;
        let pl = [rolled];
        let back = LayoutInput {
            items: &parked,
            ..inp(&pl, &covered)
        };
        let t = targets(&back);
        assert_eq!(t["under"], Point::new(150, 200));
        assert_eq!(t["edge"], Point::new(395, 200));
        assert!(covered_homes(&back).is_empty());
        // Quick-hide parking free icons: the covered set does not change.
        let hide = LayoutInput {
            park_free: true,
            ..inp(&pl, &covered)
        };
        assert_eq!(covered_homes(&hide), covered);
        // An icon that joined a fence is no longer covered.
        let l2 = layout(vec![fence(1, &["a", "under"])]);
        let pl = [open];
        let joined = LayoutInput {
            layout: &l2,
            ..inp(&pl, &covered)
        };
        assert!(!covered_homes(&joined).contains_key("under"));
    }

    #[test]
    fn icons_under_a_title_are_found() {
        let l = layout(vec![fence(1, &["a"])]);
        let items: BTreeMap<_, _> = [
            item("a", 120, 105),
            item("new", 150, 105),
            item("below", 150, 200),
            item("covered", 2500, 0),
            item("parked", 2580, 0),
        ]
        .into_iter()
        .collect();
        let covered = [("covered".to_owned(), Point::new(200, 102))]
            .into_iter()
            .collect();
        let inp = LayoutInput {
            layout: &l,
            placed: &[],
            items: &items,
            desktop_spacing: CELL,
            spacing_percent: 100,
            icon_size: 48,
            virtual_screen: vs(),
            park_free: false,
            covered: &covered,
            dragged: &HashSet::new(),
        };
        let title = Rect::from_xywh(100, 100, 300, 30);
        assert_eq!(
            hidden_under(&inp, &[title], items.keys()),
            ["covered", "new"]
        );
        assert!(hidden_under(&inp, &[], items.keys()).is_empty());
    }

    #[test]
    fn free_icons_under_an_open_fence_are_found() {
        let l = layout(vec![fence(1, &["a"]), fence(2, &[])]);
        let items: BTreeMap<_, _> = [
            item("a", 150, 150),
            item("inside", 150, 200),
            item("title", 150, 110),
            item("edge", 375, 200),
            item("away", 900, 600),
            item("parked", 2500, 0),
            item("other", 250, 310),
        ]
        .into_iter()
        .collect();
        let full = Rect::from_xywh(100, 100, 300, 300);
        let rolled = Rect::from_xywh(100, 100, 300, 30);
        let mut second = placed(2, Rect::from_xywh(300, 300, 300, 300));
        second.cover = second.rect;
        let pl = [placed(1, rolled), second];
        let covered: BTreeMap<String, Point> = [("hidden".to_owned(), Point::new(250, 180))]
            .into_iter()
            .collect();
        let mut with_hidden = items.clone();
        with_hidden.extend([item("hidden", 3000, 0)]);
        let inp = LayoutInput {
            layout: &l,
            placed: &pl,
            items: &with_hidden,
            desktop_spacing: CELL,
            spacing_percent: 100,
            icon_size: 48,
            virtual_screen: vs(),
            park_free: false,
            covered: &covered,
            dragged: &HashSet::new(),
        };
        let mut found = free_under(&inp, FenceId(1), full, rolled);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        // Fenced, under the title, across the edge, away, parked for
        // another reason or under another fence: left out. A covered icon
        // counts at its home.
        assert_eq!(
            found,
            vec![
                ("hidden".to_owned(), Point::new(250, 180)),
                ("inside".to_owned(), Point::new(150, 200)),
            ]
        );
    }

    /// A free icon dragged into the fence that opens over its place.
    #[test]
    fn dragged_icon_is_not_hidden_by_the_fence_opening_over_it() {
        let l = layout(vec![fence(1, &["a"])]);
        let items: BTreeMap<_, _> = [item("a", 0, 0), item("new", 150, 200)]
            .into_iter()
            .collect();
        let pl = [placed(1, Rect::from_xywh(100, 100, 300, 300))];
        let dragged: HashSet<String> = ["new".to_owned()].into_iter().collect();
        let covered = BTreeMap::new();
        let inp = LayoutInput {
            layout: &l,
            placed: &pl,
            items: &items,
            desktop_spacing: CELL,
            spacing_percent: 100,
            icon_size: 48,
            virtual_screen: vs(),
            park_free: false,
            covered: &covered,
            dragged: &dragged,
        };
        assert!(!targets(&inp).contains_key("new"));
        assert!(covered_homes(&inp).is_empty());
        let rolled = Rect::from_xywh(100, 100, 300, 30);
        assert!(free_under(&inp, FenceId(1), pl[0].rect, rolled).is_empty());
        // The drag is over without a drop in the fence: hidden as usual.
        let over = LayoutInput {
            dragged: &HashSet::new(),
            ..inp
        };
        assert!(targets(&over)["new"].x >= 1920);
    }

    /// An icon dragged from a fence that rolls up as soon as the button is
    /// released, before the new positions are read.
    #[test]
    fn dragged_icon_is_not_parked_with_the_fence_it_leaves() {
        let l = layout(vec![fence(1, &["a", "b", "c"]), fence(2, &[])]);
        let items: BTreeMap<_, _> = [item("a", 0, 0), item("b", 80, 0), item("c", 160, 0)]
            .into_iter()
            .collect();
        let dragged: HashSet<String> = ["b".to_owned()].into_iter().collect();
        let covered = BTreeMap::new();
        let run = |p: Placed| {
            let pl = [p];
            targets(&LayoutInput {
                layout: &l,
                placed: &pl,
                items: &items,
                desktop_spacing: CELL,
                spacing_percent: 100,
                icon_size: CELL.width,
                virtual_screen: vs(),
                park_free: false,
                covered: &covered,
                dragged: &dragged,
            })
        };
        let open = placed(1, Rect::from_xywh(0, 0, 400, 200));
        // Its cell stays empty: the other icons do not move.
        let t = run(open);
        assert!(!t.contains_key("b"));
        assert_eq!(t["c"], Point::new(160, 0));
        let mut rolled = open;
        rolled.rolled = true;
        rolled.body = Rect::default();
        let t = run(rolled);
        assert!(!t.contains_key("b"));
        assert!(t["a"].x >= 1920 && t["c"].x >= 1920);
    }

    #[test]
    fn locked_fence_keeps_its_icons() {
        let mut locked = fence(1, &["a"]);
        locked.locked = true;
        let l = layout(vec![locked, fence(2, &["b"])]);
        let pl = [
            placed(1, Rect::from_xywh(0, 0, 400, 200)),
            placed(2, Rect::from_xywh(500, 0, 400, 200)),
        ];
        // Out of the locked fence: refused.
        let at = |x, y| fence_at(&pl, Point::new(x, y), 48);
        assert_eq!(refused_by(&l, "a", at(900, 900)), Some(FenceId(1)));
        assert_eq!(refused_by(&l, "a", at(510, 10)), Some(FenceId(1)));
        // Into the locked fence: refused, from a fence or from the desktop.
        assert_eq!(refused_by(&l, "b", at(10, 10)), Some(FenceId(1)));
        assert_eq!(refused_by(&l, "free", at(10, 10)), Some(FenceId(1)));
        // Elsewhere: allowed.
        assert_eq!(refused_by(&l, "b", at(900, 900)), None);
        assert_eq!(refused_by(&l, "free", at(510, 10)), None);
        // New items never land in the locked fence.
        let (_, it) = item("new", 10, 10);
        assert_eq!(fence_for_new_item(&l, &[], false, &it, &pl, 48, 0), None);
    }

    /// A fence one row high at 125 %: 120 x 123 spacing, 60-pixel icons.
    fn one_row_fence() -> Placed {
        let mut p = placed(1, Rect::from_xywh(108, 138, 484, 127));
        p.rect = Rect::from_xywh(100, 100, 500, 172);
        p.cover = p.rect;
        p
    }

    #[test]
    fn drop_anywhere_in_an_open_fence_joins_it() {
        let pl = [one_row_fence()];
        let spacing = Size::new(120, 123);
        // Pointer near each corner, the icon held by its center.
        for (x, y) in [(110, 140), (590, 140), (110, 265), (590, 265)] {
            let at = Point::new(x, y);
            let mut l = layout(vec![fence(1, &["a", "b"]), fence(2, &[])]);
            let spot = drop_spot(&pl, at).unwrap();
            let icon = ("new".to_owned(), at.offset(-30, -30));
            assert!(apply_drop(&mut l, &spot, &[icon], spacing, 100));
            assert!(l.fence(FenceId(1)).unwrap().contains_item("new"), "{at:?}");
        }
        assert_eq!(drop_spot(&pl, Point::new(99, 200)), None);
        assert_eq!(drop_spot(&pl, Point::new(300, 280)), None);
    }

    #[test]
    fn icons_dragged_together_all_join_the_fence() {
        let mut l = layout(vec![fence(1, &["a", "b"]), fence(2, &["c", "d"])]);
        let pl = [one_row_fence()];
        // Second cell. "y" and "c" land outside the fence.
        let spot = drop_spot(&pl, Point::new(290, 200)).unwrap();
        let icons = [
            ("y".to_owned(), Point::new(260, 293)),
            ("c".to_owned(), Point::new(700, 170)),
            ("x".to_owned(), Point::new(260, 170)),
        ];
        assert!(apply_drop(&mut l, &spot, &icons, Size::new(120, 123), 100));
        let items = |id| {
            l.fence(FenceId(id)).unwrap().tabs[0]
                .content
                .desktop_items()
                .to_vec()
        };
        assert_eq!(items(1), ["a", "x", "c", "y", "b"]);
        assert_eq!(items(2), ["d"]);
        assert!(!apply_drop(&mut l, &spot, &[], Size::new(120, 123), 100));
    }

    #[test]
    fn drop_counts_even_if_the_fence_rolls_up_at_once() {
        let mut l = layout(vec![fence(1, &["a"])]);
        let open = one_row_fence();
        let at = Point::new(300, 250);
        let spot = drop_spot(&[open], at).unwrap();
        // Rolled up when the new positions are read: the position alone no
        // longer tells the fence, the recorded spot does.
        let mut rolled = open;
        rolled.rolled = true;
        rolled.body = Rect::default();
        let pos = at.offset(-30, -30);
        assert_eq!(drop_spot(&[rolled], at), None);
        assert_eq!(fence_at(&[rolled], pos, 60), None);
        let icons = [("new".to_owned(), pos)];
        assert!(apply_drop(&mut l, &spot, &icons, Size::new(120, 123), 100));
        assert!(l.fence(FenceId(1)).unwrap().contains_item("new"));
    }

    #[test]
    fn user_moves_between_fences_and_desktop() {
        let mut l = layout(vec![fence(1, &["a", "b"]), fence(2, &[])]);
        let pl = [
            placed(1, Rect::from_xywh(0, 0, 400, 200)),
            placed(2, Rect::from_xywh(500, 0, 400, 200)),
        ];
        // a dropped into fence 2.
        assert!(apply_user_move(
            &mut l,
            &pl,
            "a",
            Point::new(510, 10),
            CELL,
            100,
            CELL.width
        ));
        assert!(l.fence(FenceId(2)).unwrap().contains_item("a"));
        assert!(!l.fence(FenceId(1)).unwrap().contains_item("a"));
        // b reordered inside fence 1? stays.
        assert!(apply_user_move(
            &mut l,
            &pl,
            "b",
            Point::new(90, 10),
            CELL,
            100,
            CELL.width
        ));
        assert!(l.fence(FenceId(1)).unwrap().contains_item("b"));
        // a dragged out to the desktop.
        assert!(apply_user_move(
            &mut l,
            &pl,
            "a",
            Point::new(1500, 600),
            CELL,
            100,
            CELL.width
        ));
        assert!(!l.fence(FenceId(2)).unwrap().contains_item("a"));
        // free icon moved on the desktop: nothing.
        assert!(!apply_user_move(
            &mut l,
            &pl,
            "z",
            Point::new(1500, 600),
            CELL,
            100,
            CELL.width
        ));
        // free icon dropped into fence 1 at the start.
        assert!(apply_user_move(
            &mut l,
            &pl,
            "z",
            Point::new(0, 0),
            CELL,
            100,
            CELL.width
        ));
        assert_eq!(
            l.fence(FenceId(1)).unwrap().tabs[0].content.desktop_items()[0],
            "z"
        );
    }

    #[test]
    fn rolled_or_hidden_fence_keeps_its_parked_icons() {
        let mut l = layout(vec![fence(1, &["a"]), fence(2, &["b"])]);
        let mut rolled = placed(1, Rect::from_xywh(0, 0, 400, 30));
        rolled.rolled = true;
        let mut hidden = placed(2, Rect::from_xywh(500, 0, 400, 200));
        hidden.hidden = true;
        let pl = [rolled, hidden];
        // Explorer reports the icons elsewhere (stale position or snap):
        // they stay in their fence.
        for (key, x) in [("a", 50), ("b", 3000)] {
            assert!(!apply_user_move(
                &mut l,
                &pl,
                key,
                Point::new(x, 600),
                CELL,
                100,
                CELL.width
            ));
        }
        assert!(l.fence(FenceId(1)).unwrap().contains_item("a"));
        assert!(l.fence(FenceId(2)).unwrap().contains_item("b"));
    }

    #[test]
    fn detect_user_moves() {
        let items: BTreeMap<_, _> = [item("a", 10, 10), item("b", 200, 200)]
            .into_iter()
            .collect();
        let mut expected = BTreeMap::new();
        expected.insert("a".to_owned(), Point::new(11, 10));
        expected.insert("b".to_owned(), Point::new(0, 0));
        assert_eq!(
            moved_by_user(&expected, &items, &vs(), &HashSet::new()),
            vec![("b".to_owned(), Point::new(200, 200))]
        );
    }

    /// Explorer sometimes brings back parked icons, or shifts others, when
    /// icons are dropped: they were not dropped with them.
    #[test]
    fn icons_moved_by_explorer_do_not_follow_a_drop() {
        let items: BTreeMap<_, _> = [
            item("dropped", 300, 300),
            item("parked", 400, 300),
            item("shown", 500, 300),
        ]
        .into_iter()
        .collect();
        let expected: BTreeMap<_, _> = [
            ("dropped".to_owned(), Point::new(900, 600)),
            ("parked".to_owned(), Point::new(2500, 0)),
            ("shown".to_owned(), Point::new(100, 300)),
        ]
        .into_iter()
        .collect();
        let keys = |dragged: &HashSet<String>| -> Vec<String> {
            moved_by_user(&expected, &items, &vs(), dragged)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        assert_eq!(keys(&["dropped".to_owned()].into()), ["dropped"]);
        // Dragged icons unknown: a hidden icon still cannot be one of them.
        assert_eq!(keys(&HashSet::new()), ["dropped", "shown"]);
    }

    #[test]
    fn free_slots_avoid_occupied() {
        let work = Rect::new(0, 0, 240, 300);
        let occ = [Rect::from_xywh(0, 0, 80, 100)];
        let s = free_slots(work, CELL, &occ, 3);
        assert_eq!(
            s,
            vec![Point::new(0, 100), Point::new(0, 200), Point::new(80, 0)]
        );
    }

    #[test]
    fn items_in_rect_reading_order() {
        let items: BTreeMap<_, _> = [
            item("c", 0, 100),
            item("b", 80, 0),
            item("a", 0, 0),
            item("out", 900, 900),
        ]
        .into_iter()
        .collect();
        let r = Rect::new(0, 0, 200, 220);
        assert_eq!(items_in_rect(&items, &r, CELL), vec!["a", "b", "c"]);
    }

    #[test]
    fn new_item_rules_then_position() {
        use bento_core::rules::{Condition, TextOp};
        let l = layout(vec![fence(1, &[]), fence(2, &[])]);
        let rules = vec![Rule {
            id: 1,
            name: "r".into(),
            enabled: true,
            match_all: true,
            conditions: vec![Condition::Name {
                op: TextOp::Contains,
                value: "game".into(),
            }],
            target: FenceId(2),
        }];
        let pl = [placed(1, Rect::from_xywh(0, 0, 400, 400))];
        let (_, game) = item("Game.lnk", 1500, 900);
        assert_eq!(
            fence_for_new_item(&l, &rules, true, &game, &pl, 48, 0),
            Some(FenceId(2))
        );
        let (_, other) = item("doc.txt", 10, 10);
        assert_eq!(
            fence_for_new_item(&l, &rules, true, &other, &pl, 48, 0),
            Some(FenceId(1))
        );
        assert_eq!(
            fence_for_new_item(&l, &rules, false, &game, &pl, 48, 0),
            None
        );
    }
}
