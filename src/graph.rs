//! The graph view: every note a dot, every link between two notes a line. Dots push each other
//! apart, links pull them together, and the layout settles by itself. Drag a dot and its neighbors
//! follow; drag the empty space to pan, scroll to zoom, click a dot to open its note.

use crate::{
    fonts,
    notes::{self, Entry},
    settings,
    theme::{self, px},
};
use gpui::{prelude::*, *};
use std::{cell::Cell, path::Path, path::PathBuf, rc::Rc};

actions!(graph, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Graph"))]);
}

pub enum GraphEvent {
    Open(PathBuf),
    Close,
}

/// How hard dots push each other apart, at one graph unit (a pixel at zoom 1).
const REPEL: f32 = 4000.;
/// How hard a link pulls when it's longer than `LENGTH`, and how long it likes to be.
const SPRING: f32 = 0.05;
const LENGTH: f32 = 50.;
/// Keeps notes without links from drifting off.
const GRAVITY: f32 = 0.02;
/// How much speed each dot keeps per frame, and how fast the whole layout calms down.
const FRICTION: f32 = 0.6;
const COOLING: f32 = 0.985;
/// While a dot is dragged the layout keeps at least this much heat, so its neighbors follow it.
const DRAG_HEAT: f32 = 0.3;

/// What the left mouse button holds.
#[derive(Clone, Copy)]
enum Held {
    /// A dot, picked up at `from`. Let go without moving, it opens its note.
    Dot { ix: usize, from: Point<Pixels>, moved: bool },
    /// The graph itself, by empty space; the mouse was last at this point.
    Pan(Point<Pixels>),
}

pub struct Graph {
    focus: FocusHandle,
    paths: Vec<PathBuf>,
    names: Rc<[SharedString]>,
    links: Rc<[(usize, usize)]>,
    /// Links per note, which sets the size of its dot.
    degree: Rc<[usize]>,
    current: Option<usize>,
    /// Where each dot is and how fast it moves, in graph units.
    at: Vec<Point<f32>>,
    speed: Vec<Point<f32>>,
    /// How much the layout still moves; it stops at 0.
    heat: f32,
    pan: Point<Pixels>,
    zoom: f32,
    hovered: Option<usize>,
    held: Option<Held>,
    /// Where the graph was painted last, for finding the dot under the mouse.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _loading: Task<()>,
}

impl EventEmitter<GraphEvent> for Graph {}

impl Graph {
    pub fn new(entries: Vec<Entry>, current: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        // A sunflower spiral: evenly spread, and the same every time.
        let at = (0..entries.len())
            .map(|ix| {
                let (radius, angle) = (10. * (ix as f32 + 0.5).sqrt(), ix as f32 * 2.399_963);
                point(radius * angle.cos(), radius * angle.sin())
            })
            .collect();
        let loading = cx.spawn({
            let entries = entries.clone();
            async move |this, cx| {
                let links = cx.background_spawn(async move { notes::links(&entries) }).await;
                this.update(cx, |this, cx| this.set_links(links, cx)).ok();
            }
        });
        Self {
            focus,
            current: entries.iter().position(|entry| entry.path == current),
            names: entries.iter().map(|entry| SharedString::from(entry.name.clone())).collect(),
            degree: vec![0; entries.len()].into(),
            speed: vec![Point::default(); entries.len()],
            paths: entries.into_iter().map(|entry| entry.path).collect(),
            links: Rc::new([]),
            at,
            heat: 0.,
            pan: Point::default(),
            zoom: 1.,
            hovered: None,
            held: None,
            bounds: Rc::default(),
            _loading: loading,
        }
    }

    fn set_links(&mut self, links: Vec<(usize, usize)>, cx: &mut Context<Self>) {
        let mut degree = vec![0; self.paths.len()];
        for &(a, b) in &links {
            degree[a] += 1;
            degree[b] += 1;
        }
        (self.links, self.degree, self.heat) = (links.into(), degree.into(), 1.);
        cx.notify();
    }

    /// Moves every dot by the forces on it, for one frame.
    // shortcut: every pair of dots pushes each other, n² a frame; fine to ~2000 notes, use a Barnes–Hut grid beyond.
    fn step(&mut self) {
        let pinned = self.dragged();
        let mut force = vec![Point::<f32>::default(); self.at.len()];
        for a in 0..self.at.len() {
            for b in a + 1..self.at.len() {
                let d = self.at[a] - self.at[b];
                let squared = (d.x * d.x + d.y * d.y).max(1.);
                let push = d * (REPEL / (squared * squared.sqrt()));
                force[a] += push;
                force[b] -= push;
            }
        }
        for &(a, b) in self.links.iter() {
            let d = self.at[b] - self.at[a];
            let length = (d.x * d.x + d.y * d.y).sqrt().max(1.);
            let pull = d * (SPRING * (length - LENGTH) / length);
            force[a] += pull;
            force[b] -= pull;
        }
        for (ix, force) in force.into_iter().enumerate() {
            // The dragged dot stays under the mouse; the others still feel it.
            if Some(ix) == pinned {
                self.speed[ix] = Point::default();
                continue;
            }
            let speed = (self.speed[ix] + (force - self.at[ix] * GRAVITY) * self.heat) * FRICTION;
            // Dots that start on top of each other would otherwise fly off.
            let fast = (speed.x * speed.x + speed.y * speed.y).sqrt();
            self.speed[ix] = if fast > 30. { speed * (30. / fast) } else { speed };
            self.at[ix] += self.speed[ix];
        }
        self.heat = (self.heat * COOLING).max(if pinned.is_some() { DRAG_HEAT } else { 0. });
        if self.heat < 0.01 {
            self.heat = 0.;
        }
    }

    fn dragged(&self) -> Option<usize> {
        match self.held {
            Some(Held::Dot { ix, moved: true, .. }) => Some(ix),
            _ => None,
        }
    }

    /// The graph point under `position` on screen.
    fn to_graph(&self, position: Point<Pixels>) -> Point<f32> {
        let d = position - self.bounds.get().center() - self.pan;
        point(f32::from(d.x) / self.zoom, f32::from(d.y) / self.zoom)
    }

    fn radius(&self, ix: usize) -> f32 {
        (4. + 1.5 * (self.degree[ix] as f32).sqrt()) * self.zoom.clamp(0.5, 2.)
    }

    /// The note whose dot is under `position`.
    fn hit(&self, position: Point<Pixels>) -> Option<usize> {
        let center = self.bounds.get().center() + self.pan;
        let reach = |ix: usize| self.radius(ix) + 4.;
        (0..self.at.len())
            .map(|ix| {
                let d = center + point(gpui::px(self.at[ix].x * self.zoom), gpui::px(self.at[ix].y * self.zoom)) - position;
                (ix, (f32::from(d.x).powi(2) + f32::from(d.y).powi(2)).sqrt())
            })
            .filter(|&(ix, distance)| distance <= reach(ix))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(ix, _)| ix)
    }

    /// Hovers, drags a dot or pans. Gets every move in the window, so a drag goes on past the graph's edge.
    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        // Let go outside the window, where the release never arrives.
        if self.held.is_some() && event.pressed_button != Some(MouseButton::Left) {
            self.held = None;
        }
        match self.held {
            Some(Held::Pan(last)) => {
                self.pan += event.position - last;
                self.held = Some(Held::Pan(event.position));
            }
            Some(Held::Dot { ix, from, moved }) => {
                let d = event.position - from;
                // A shaky click still opens the note.
                let moved = moved || f32::from(d.x).abs() + f32::from(d.y).abs() > 3.;
                self.held = Some(Held::Dot { ix, from, moved });
                if !moved {
                    return;
                }
                self.at[ix] = self.to_graph(event.position);
                self.heat = self.heat.max(DRAG_HEAT);
            }
            None => {
                let hovered = self.bounds.get().contains(&event.position).then(|| self.hit(event.position)).flatten();
                if hovered == self.hovered {
                    return;
                }
                self.hovered = hovered;
            }
        }
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.hovered = self.hit(event.position);
        self.held = Some(match self.hovered {
            Some(ix) => Held::Dot { ix, from: event.position, moved: false },
            None => Held::Pan(event.position),
        });
        cx.notify();
    }

    /// A dot let go where it was picked up opens its note; a dragged one goes back to the layout.
    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if let Some(Held::Dot { ix, moved: false, .. }) = self.held.take() {
            cx.emit(GraphEvent::Open(self.paths[ix].clone()));
        }
        cx.notify();
    }

    /// Zooms around the mouse, so the dot under it stays put.
    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = f32::from(event.delta.pixel_delta(gpui::px(20.)).y);
        let zoom = (self.zoom * (1. + lines / 300.).clamp(0.5, 2.)).clamp(0.1, 6.);
        let mouse = event.position - self.bounds.get().center();
        self.pan = mouse - (mouse - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
        cx.notify();
    }
}

impl Render for Graph {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.heat > 0. {
            self.step();
            window.request_animation_frame();
        }
        let (names, links, current, hovered, pan, zoom) =
            (self.names.clone(), self.links.clone(), self.current, self.hovered, self.pan, self.zoom);
        let (at, radius): (Vec<_>, Vec<_>) = (0..self.at.len()).map(|ix| (self.at[ix], self.radius(ix))).unzip();
        let (bounds, graph) = (self.bounds.clone(), cx.entity());
        // While a dot is hovered, it and its neighbors stand out and the rest fade.
        let mut lit = vec![hovered.is_none(); at.len()];
        if let Some(hovered) = hovered {
            lit[hovered] = true;
            for &(a, b) in links.iter().filter(|&&(a, b)| a == hovered || b == hovered) {
                (lit[a], lit[b]) = (true, true);
            }
        }
        let painting = canvas(
            move |area, _, _| bounds.set(area),
            move |area, _, window, cx| {
                window.on_mouse_event({
                    let graph = graph.clone();
                    move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            graph.update(cx, |graph, cx| graph.mouse_move(event, cx));
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        graph.update(cx, |graph, cx| graph.mouse_up(cx));
                    }
                });
                let center = area.center() + pan;
                let screen = |ix: usize| center + point(gpui::px(at[ix].x * zoom), gpui::px(at[ix].y * zoom));
                let faded = |color: Rgba, ix: usize| Hsla::from(color).opacity(if lit[ix] { 1. } else { 0.25 });
                let (mut quiet, mut loud) = (PathBuilder::stroke(gpui::px(1.)), PathBuilder::stroke(gpui::px(1.5)));
                for &(a, b) in links.iter() {
                    let line = if hovered.is_some_and(|hovered| hovered == a || hovered == b) { &mut loud } else { &mut quiet };
                    line.move_to(screen(a));
                    line.line_to(screen(b));
                }
                let quiet_color = Hsla::from(theme::outline()).opacity(if hovered.is_some() { 0.4 } else { 1. });
                if let Ok(path) = quiet.build() {
                    window.paint_path(path, quiet_color);
                }
                if let Ok(path) = loud.build() {
                    window.paint_path(path, theme::accent());
                }
                let size = px(11.);
                // Names fade in as you zoom in; the open note's and the hovered ones always show.
                let fade = ((zoom - 0.5) / 0.3).clamp(0., 1.);
                for ix in 0..at.len() {
                    let (p, r) = (screen(ix), radius[ix]);
                    if !area.dilate(gpui::px(100.)).contains(&p) {
                        continue;
                    }
                    let color = if Some(ix) == current || Some(ix) == hovered { theme::accent() } else { theme::muted() };
                    let dot = Bounds::centered_at(p, gpui::size(gpui::px(2. * r), gpui::px(2. * r)));
                    window.paint_quad(fill(dot, faded(color, ix)).corner_radii(gpui::px(r)));
                    let shown = if Some(ix) == current || hovered.is_some() && lit[ix] { 1. } else { fade };
                    if shown == 0. {
                        continue;
                    }
                    let color = if Some(ix) == hovered { theme::heading() } else { theme::soft() };
                    let run = TextRun {
                        len: names[ix].len(),
                        font: font(fonts::TEXT),
                        color: faded(color, ix).opacity(shown),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(names[ix].clone(), size, &[run], None);
                    let origin = point(p.x - line.width / 2., p.y + gpui::px(r) + px(3.));
                    line.paint(origin, size * 1.3, window, cx).ok();
                }
            },
        );
        let count = format!("{} notes · {} links", self.paths.len(), self.links.len());
        // A page in place of the note.
        div()
            .size_full()
            .key_context("Graph")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(GraphEvent::Close)))
            .child(
                div()
                    .id("graph")
                    .size_full()
                    .relative()
                    .overflow_hidden()
                    .when(self.hovered.is_some(), |this| this.cursor_pointer())
                    .when(matches!(self.held, Some(Held::Pan(_)) | Some(Held::Dot { moved: true, .. })), |this| this.cursor_grabbing())
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_scroll_wheel(cx.listener(Self::scroll))
                    .child(painting.size_full())
                    .child(
                        div()
                            .absolute()
                            .top(px(14.))
                            .left(px(18.))
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .child(count),
                    )
                    .child(
                        div().absolute().top(px(12.)).right(px(14.)).child(
                            settings::close_button()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(GraphEvent::Close))),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAG_HEAT, Entry, Graph, GraphEvent};
    use gpui::{Bounds, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, TestAppContext, point};
    use std::{cell::Cell, path::{Path, PathBuf}, rc::Rc};

    #[gpui::test]
    fn dots_open_on_click_and_follow_a_drag(cx: &mut TestAppContext) {
        let entry = |name: &str| Entry { path: format!("/nowhere/{name}.md").into(), name: name.into(), draft: false, folder: String::new(), root: PathBuf::new() };
        let (graph, cx) = cx.add_window_view(|window, cx| Graph::new(vec![entry("a"), entry("b")], Path::new(""), window, cx));
        let opened = Rc::new(Cell::new(0));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&graph, move |_, event, _| if matches!(event, GraphEvent::Open(_)) { opened.set(opened.get() + 1) }).detach();
        });
        let down = |at: Point<Pixels>| MouseDownEvent { button: MouseButton::Left, position: at, ..Default::default() };
        let held = |at: Point<Pixels>| MouseMoveEvent { position: at, pressed_button: Some(MouseButton::Left), ..Default::default() };
        // Where the first dot is on screen right now; drawing moves the dots and sets the bounds.
        let dot = |graph: &Graph| graph.bounds.get().center() + graph.pan + point(gpui::px(graph.at[0].x), gpui::px(graph.at[0].y));
        graph.update(cx, |graph, _| graph.bounds.set(Bounds::new(point(gpui::px(0.), gpui::px(0.)), gpui::size(gpui::px(400.), gpui::px(400.)))));

        // A click, even a shaky one, opens the note.
        graph.update_in(cx, |graph, window, cx| {
            let dot = dot(graph);
            graph.mouse_down(&down(dot), window, cx);
            graph.mouse_move(&held(dot + point(gpui::px(1.), gpui::px(1.))), cx);
            graph.mouse_up(cx);
        });
        cx.run_until_parked();
        assert_eq!(opened.get(), 1);

        // A drag moves the dot, keeps it under the mouse while the layout runs, and opens nothing.
        graph.update_in(cx, |graph, window, cx| {
            let (dot, pan) = (dot(graph), graph.pan);
            let to = dot + point(gpui::px(60.), gpui::px(-40.));
            graph.mouse_down(&down(dot), window, cx);
            graph.mouse_move(&held(to), cx);
            graph.step();
            assert_eq!(graph.at[0], graph.to_graph(to));
            assert!(graph.heat >= DRAG_HEAT);
            graph.mouse_up(cx);
            assert_eq!(graph.pan, pan);
        });
        cx.run_until_parked();
        assert_eq!(opened.get(), 1);

        // Dragging empty space pans.
        graph.update_in(cx, |graph, window, cx| {
            let (empty, pan) = (graph.bounds.get().origin + point(gpui::px(2.), gpui::px(2.)), graph.pan);
            graph.mouse_down(&down(empty), window, cx);
            graph.mouse_move(&held(empty + point(gpui::px(30.), gpui::px(0.))), cx);
            graph.mouse_up(cx);
            assert_eq!(graph.pan, pan + point(gpui::px(30.), gpui::px(0.)));
        });
    }
}
