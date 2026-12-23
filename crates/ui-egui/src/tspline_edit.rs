//! Edit a T-spline Surface (#446) on the canvas. Its cage (the cage points, the cage's lines and
//! its squares) is drawn, picked and moved by the shared cage editor ([`crate::cage_edit`]), here
//! through the viewport's own selection. Hovering a part lights it up; a click picks it, Shift or
//! Ctrl+click adds or takes out, a box picks the points in it, and the triad on the picks moves
//! their points. What is the T-spline's own is here: its commands and its menu. A right-click opens the
//! cage's menu (Split in Four, Merge Squares, Finish, Cancel). There is no card: Enter finishes,
//! Escape cancels, as the view's corner buttons do. Each change is one command, undoable on its
//! own: `surface.tspline.move_points` when a drag ends, `surface.tspline.split` and `merge` from
//! the menu.
//! Finish keeps them; Cancel puts the feature back as it was when the editor opened (one more
//! undoable edit). The editor closes with its feature.

use cad_values::Vec3;
use egui::Pos2;
use serde_json::{Value, json};
use solidcraft_engine::doc::FeatureKind;

use crate::{
    SolveApp,
    cage_edit::{self, Cage, CageEditor, Grab, Kinds, Part, Picks},
    dialogs::{Dialog, Kind},
    viewport::{Hit, Proj},
};

/// Handles at or past this are cage lines (their index less it).
const LINES: usize = 1 << 24;
/// Handles at or past this are squares (their index less it).
const SQUARES: usize = 1 << 25;

/// The part of the cage a view handle stands for.
fn part(handle: usize) -> Part {
    if handle >= SQUARES {
        Part::Square(handle - SQUARES)
    } else if handle >= LINES {
        Part::Line(handle - LINES)
    } else {
        Part::Point(handle)
    }
}

/// The view handle of a part of the cage.
fn handle(part: Part) -> usize {
    match part {
        Part::Point(k) => k,
        Part::Line(k) => LINES + k,
        Part::Square(k) => SQUARES + k,
    }
}

/// A grid square as the editor uses it: its middle in parameters (what a split takes) and its
/// outline as cage point indices.
#[derive(Clone, Debug)]
struct Square {
    at: [f64; 2],
    outline: Vec<usize>,
}

/// The cage as the view draws it, in world coordinates, for one revision of the design.
#[derive(Clone, Debug, Default)]
pub struct Net {
    revision: Option<u64>,
    points: Vec<Vec3>,
    /// The frame points: hidden, never picked or drawn.
    hidden: Vec<bool>,
    lines: Vec<[usize; 2]>,
    squares: Vec<Square>,
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub feature: u64,
    /// The picked cage points, lines and squares, by index.
    pub(crate) picks: Picks,
    /// The saved definition when the editor opened: Cancel puts it back.
    pub original: Value,
    /// The move of the drag in progress, drawn on the picked points until it is let go.
    pub dragging: Option<Vec3>,
    /// Which opening of the editor this is: the triad's id carries it, so a gesture a closed
    /// editor left behind never resumes in a later one.
    pub opening: u64,
    pub net: Net,
}

/// The editor's openings so far.
static OPENINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn edit(d: &Dialog) -> Option<&Edit> {
    match &d.kind {
        Kind::TsplineEdit(e) => Some(e),
        _ => None,
    }
}

fn edit_mut(app: &mut SolveApp) -> Option<&mut Edit> {
    match app.dialog.as_mut().map(|d| &mut d.kind) {
        Some(Kind::TsplineEdit(e)) => Some(e),
        _ => None,
    }
}

/// Whether feature `id` is still a T-spline Surface of the design.
pub(crate) fn exists(app: &SolveApp, id: u64) -> bool {
    app.session.doc.feature(id).is_some_and(|f| matches!(f.kind, FeatureKind::SurfaceTspline { .. }))
}

/// Open the editor on T-spline Surface `feature`.
pub fn open(app: &mut SolveApp, feature: u64) {
    let Some(f) = app.session.doc.feature(feature) else { return };
    let FeatureKind::SurfaceTspline { definition } = &f.kind else { return };
    let original = serde_json::to_value(definition.as_ref()).unwrap_or(Value::Null);
    let opening = OPENINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut e = Edit { feature, picks: Picks::default(), original, dragging: None, opening, net: Net::default() };
    refresh(app, &mut e);
    app.dialog = Some(Dialog::new(Kind::TsplineEdit(Box::new(e)), Vec::new()));
}

/// Read the cage again when the design changed; a cage of another size drops the picks it held.
fn refresh(app: &SolveApp, e: &mut Edit) {
    let revision = app.session.revision;
    if e.net.revision == Some(revision) {
        return;
    }
    let Ok(n) = solidcraft_engine::cmd::tspline_net(&app.session, e.feature) else {
        e.net = Net { revision: Some(revision), ..Net::default() };
        e.picks = Picks::default();
        return;
    };
    let v = |p: [f64; 3]| Vec3::new(p[0], p[1], p[2]);
    let mut hidden = vec![false; n.points.len()];
    for k in n.frame {
        if let Some(h) = hidden.get_mut(k) {
            *h = true;
        }
    }
    let net = Net {
        revision: Some(revision),
        points: n.points.into_iter().map(v).collect(),
        hidden,
        lines: n.lines,
        squares: n.squares.into_iter().map(|q| Square { at: q.at, outline: q.outline }).collect(),
    };
    if net.points.len() != e.net.points.len() || net.lines.len() != e.net.lines.len() || net.squares.len() != e.net.squares.len() {
        e.picks = Picks::default();
    }
    e.net = net;
}

/// The editor is open on a feature that is still there.
pub(crate) fn active(app: &SolveApp) -> bool {
    app.applying.is_none() && app.dialog.as_ref().and_then(edit).is_some_and(|e| exists(app, e.feature))
}

/// The T-spline Surface editor's cage.
struct Tspline;

impl CageEditor for Tspline {
    const HANDLES: &'static str = "tspline";

    fn cage<R>(app: &SolveApp, with: impl FnOnce(&Cage) -> R) -> Option<R> {
        let e = app.dialog.as_ref().and_then(edit)?;
        let net = &e.net;
        let squares: Vec<&[usize]> = net.squares.iter().map(|q| q.outline.as_slice()).collect();
        Some(with(&Cage {
            points: &net.points,
            shown: &|k| !net.hidden.get(k).copied().unwrap_or(true),
            locked: &|_| false,
            behind: &|_, _| false,
            pickable: Kinds::ALL,
            closed: false,
            lines: &net.lines,
            squares: &squares,
            preview: e.dragging.unwrap_or(Vec3::ZERO),
        }))
    }

    fn picks(app: &SolveApp) -> Picks {
        app.dialog.as_ref().and_then(edit).map(|e| e.picks.clone()).unwrap_or_default()
    }

    fn set_picks(app: &mut SolveApp, picks: Picks) {
        if let Some(e) = edit_mut(app) {
            e.picks = picks;
        }
    }

    fn hovered(app: &SolveApp) -> Option<Part> {
        match &app.viewport.hover {
            Some(Hit::TsplineMarker { handle }) => Some(part(*handle)),
            _ => None,
        }
    }

    /// Arrows only.
    fn triad(app: &SolveApp, middle: Vec3) -> Option<crate::gizmo::Triad> {
        app.applying.is_none().then(|| crate::gizmo::Triad::world(middle, true, false))
    }

    /// Its opening's own ([`Edit::opening`]).
    fn triad_id(app: &SolveApp, _ui: &egui::Ui) -> egui::Id {
        egui::Id::unique("sc_tspline_triad").with(app.dialog.as_ref().and_then(edit).map_or(0, |e| e.opening))
    }

    fn moved(app: &mut SolveApp, grab: Grab) {
        let Some(e) = edit_mut(app) else { return };
        if let crate::gizmo::Change::Translate(by) = grab.drag.change {
            e.dragging = Some(by);
        }
        if !grab.drag.done {
            return;
        }
        let by = e.dragging.take().unwrap_or(Vec3::ZERO);
        if by == Vec3::ZERO {
            return;
        }
        let points: Vec<[f64; 3]> = grab.points.iter().filter_map(|k| e.net.points.get(*k)).map(|p| [p.x, p.y, p.z]).collect();
        let params = json!({"feature": e.feature, "points": points, "by": [by.x, by.y, by.z]});
        // The command runs as from no dialog, and the editor stays open whatever it does.
        let editor = app.dialog.take();
        if let Err(error) = app.run("surface.tspline.move_points", params) {
            app.set_status(crate::friendly_error("surface.tspline.move_points", &error), true);
        }
        app.dialog = editor;
    }

    fn menu() -> Option<crate::context_menu::Target> {
        Some(crate::context_menu::Target::TsplineCage)
    }
}

/// The view handle of the cage point, line or square under `pos`.
pub(crate) fn hit(app: &SolveApp, proj: &Proj, pos: Pos2) -> Option<usize> {
    cage_edit::hit::<Tspline>(app, proj, pos).map(handle)
}

/// The view handles of the cage points a box takes.
pub(crate) fn boxed(app: &SolveApp, proj: &Proj, region: &crate::selection::BoxSel) -> Vec<usize> {
    cage_edit::boxed::<Tspline>(app, proj, region).into_iter().map(handle).collect()
}

/// Pick the cage handles `handles`: replace the picks, add them, or toggle each one.
pub(crate) fn apply_picks(app: &mut SolveApp, handles: impl Iterator<Item = usize>, add: bool, toggle: bool) {
    cage_edit::pick::<Tspline>(app, handles.map(part), add, toggle);
}

/// The triad on the picks.
pub(crate) fn triad(app: &SolveApp) -> Option<crate::gizmo::Triad> {
    cage_edit::triad::<Tspline>(app)
}

/// Draw the cage and the triad, and move the points when a drag ends. The editor is `app.dialog`.
pub(crate) fn canvas(app: &mut SolveApp, ui: &mut egui::Ui, painter: &egui::Painter, proj: &Proj) {
    let Some(mut d) = app.dialog.take() else { return };
    if let Kind::TsplineEdit(e) = &mut d.kind {
        refresh(app, e);
    }
    app.dialog = Some(d);
    cage_edit::draw::<Tspline>(app, painter, proj);
    cage_edit::drag::<Tspline>(app, ui, painter, proj);
}

/// A right-click over the cage opens its menu, on the hovered part. False when the editor is not open.
pub(crate) fn open_menu(app: &mut SolveApp, at: Pos2) -> bool {
    let open = active(app);
    if open {
        cage_edit::open_menu::<Tspline>(app, at);
    }
    open
}

/// The cage's menu.
pub(crate) fn menu_items(app: &SolveApp) -> Vec<crate::ui_kit::Item> {
    let Some(e) = app.dialog.as_ref().and_then(edit) else { return Vec::new() };
    use crate::context_menu::{act, cmd};
    vec![
        act("ui.tsplineSplit", tr!(app, "ui.tspline.split_four"), "surface_tspline_split").on(!e.picks.squares.is_empty()),
        act("ui.tsplineMerge", tr!(app, "ui.tspline.merge"), "surface_tspline_merge").on(e.picks.squares.len() >= 2),
        crate::ui_kit::Item::sep(),
        act("ui.tsplineFinish", tr!(app, "ui.tspline.finish"), "finish").key("Enter"),
        act("ui.tsplineCancel", tr!(app, "ui.tspline.cancel"), "close").key("Esc"),
        crate::ui_kit::Item::sep(),
        cmd(app, "edit.undo", "Undo").on(!app.session.undo.is_empty()),
        cmd(app, "edit.redo", "Redo").on(!app.session.redo.is_empty()),
    ]
}

/// Split the picked squares in four (the menu's Split in Four).
pub(crate) fn split(app: &mut SolveApp) {
    on_squares(app, "surface.tspline.split", 1);
}

/// Make the picked squares one (the menu's Merge Squares).
pub(crate) fn merge(app: &mut SolveApp) {
    on_squares(app, "surface.tspline.merge", 2);
}

/// Run `id` on the picked squares, when at least `fewest` are picked; a refusal goes to the status line.
fn on_squares(app: &mut SolveApp, id: &str, fewest: usize) {
    let Some(e) = app.dialog.as_ref().and_then(edit) else { return };
    let squares: Vec<[f64; 2]> = e.picks.squares.iter().filter_map(|k| e.net.squares.get(*k).map(|q| q.at)).collect();
    if squares.len() < fewest {
        return;
    }
    let params = json!({"feature": e.feature, "squares": squares});
    if let Err(error) = app.run(id, params) {
        app.set_status(crate::friendly_error(id, &error), true);
    }
}

/// Finish: the changes stay, the editor closes.
pub(crate) fn finish(app: &mut SolveApp) {
    if app.dialog.as_ref().and_then(edit).is_some() {
        app.dialog = None;
    }
}

/// Cancel: the feature goes back to what it was when the editor opened, and the editor closes. If
/// putting it back is refused (a file operation in progress, say), the editor stays open with its
/// opening state, so Cancel can be tried again.
pub(crate) fn cancel(app: &mut SolveApp) {
    let Some(d) = app.dialog.take() else { return };
    let restored = match &d.kind {
        Kind::TsplineEdit(e) => cancelled(app, e),
        _ => false,
    };
    if !restored {
        app.dialog = Some(d);
    }
}

/// Put the feature back as it was when the editor opened, if it changed since. False when that was
/// refused (the reason goes to the status line).
pub(crate) fn cancelled(app: &mut SolveApp, e: &Edit) -> bool {
    let now = app.session.doc.feature(e.feature).and_then(|f| match &f.kind {
        FeatureKind::SurfaceTspline { definition } => serde_json::to_value(definition.as_ref()).ok(),
        _ => None,
    });
    if now.is_none_or(|now| now == e.original) {
        return true;
    }
    match app.run("timeline.edit", json!({"feature": e.feature, "set": {"definition": e.original}})) {
        Ok(_) => true,
        Err(error) => {
            app.set_status(crate::friendly_error("timeline.edit", &error), true);
            false
        }
    }
}

/// Each frame, before any card: the editor shows none. Enter or the view's check finishes, Escape
/// or the view's cross cancels; it closes at once when its feature is gone. True when it handled
/// the dialog (it is back in `app.dialog` if still open): `None`; another dialog comes back.
pub(crate) fn frame(app: &mut SolveApp, ctx: &egui::Context, mut d: Dialog, escape: bool, corner: Option<crate::ui_kit::Action>) -> Option<Dialog> {
    if edit(&d).is_none() {
        return Some(d);
    }
    // OK however it came: a rebound OK key sets the dialog's confirm flag.
    let confirm = std::mem::take(&mut d.confirm);
    let Some(e) = edit(&d) else { return Some(d) };
    if !exists(app, e.feature) {
        return None;
    }
    let typing = ctx.memory(|m| m.focused().is_some());
    let enter = !typing && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    if escape || corner == Some(crate::ui_kit::Action::Cancel) {
        app.esc_handled |= escape;
        if !cancelled(app, e) {
            app.dialog = Some(d);
        }
        return None;
    }
    if confirm || enter || corner == Some(crate::ui_kit::Action::Ok) {
        return None;
    }
    app.viewport.corner_ok = true;
    app.dialog = Some(d);
    None
}
