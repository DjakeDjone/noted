//! Draws ```` ```mermaid ```` blocks, offline. Flowcharts are drawn as elements whose boxes can be
//! dragged around, which jiggles the boxes connected to them; where they were put is kept in the
//! block as a `%% layout:` comment. Other kinds become a picture in the theme's colors.

use crate::{fonts, plugins::view::Drawing, theme};
use gpui::{
    App, AppContext, Asset, BoxShadow, Bounds, CursorStyle, Div, InteractiveElement, MouseButton,
    MouseDownEvent, ParentElement, PathBuilder, Pixels, Point, RenderImage, Rgba, SharedString, Size, Styled, Window,
    canvas, div, point, prelude::FluentBuilder, px, relative, rgb, size,
};
use image::{Frame, ImageBuffer};
use mermaid_rs_renderer::{DiagramKind, EdgeStyle, NodeShape, Theme};
use resvg::{tiny_skia, usvg};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

/// Pictures are rendered at twice their size so they stay sharp on high-density screens.
const SCALE: f32 = 2.;
/// Text size in diagram units.
const FONT: f32 = 14.;

/// The bundled text font, so diagrams match the notes, and system fonts for other scripts.
static OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    let mut options = usvg::Options::default();
    // An image in an SVG can only be data in it: plugins draw too, and mustn't have files opened.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let fonts = Arc::make_mut(&mut options.fontdb);
    fonts.load_font_data(include_bytes!("../assets/fonts/Inter-Regular.ttf").to_vec());
    fonts.load_system_fonts();
    options
});

/// Theme colors a picture is drawn in.
pub fn palette() -> [u32; 8] {
    let c = &theme::current().colors;
    [c.background, c.surface, c.raised, c.outline, c.text, c.muted, c.accent, c.soft]
}

#[derive(Clone)]
pub enum Drawn {
    Graph(Arc<Graph>),
    Picture(Arc<RenderImage>, Size<f32>),
    /// What the plugin with this id drew for a code block of its own.
    Plugin(SharedString, Arc<Drawing>),
}

/// A diagram, or `None` while its source doesn't parse.
pub struct Diagram;

impl Asset for Diagram {
    /// The diagram's source and its `palette`.
    type Source = (Arc<str>, [u32; 8]);
    type Output = Option<Drawn>;

    fn load((src, palette): Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        cx.background_spawn(async move { draw(&src, palette) })
    }
}

fn draw(src: &str, palette: [u32; 8]) -> Option<Drawn> {
    let parsed = mermaid_rs_renderer::parse_mermaid_strict(src).ok()?;
    let theme = mermaid_theme(palette);
    let config = mermaid_rs_renderer::LayoutConfig::default();
    let layout = mermaid_rs_renderer::compute_layout(&parsed.graph, &theme, &config);
    if layout.kind == DiagramKind::Flowchart {
        return Some(Drawn::Graph(Arc::new(Graph::new(&layout, &moved(src)))));
    }
    let svg = mermaid_rs_renderer::render_svg(&layout, &theme, &config);
    // The page shows through instead of the backdrop, since a translucent window isn't the theme's color.
    let svg = svg.replacen(&format!("fill=\"{}\"/>", theme.background), "fill=\"none\"/>", 1);
    let (image, shown) = rasterize(&svg, f32::INFINITY)?;
    Some(Drawn::Picture(image, shown))
}

/// Draws SVG as a picture, and returns it with its size. `None` if it's invalid, or a side is longer than `max`.
pub fn rasterize(svg: &str, max: f32) -> Option<(Arc<RenderImage>, Size<f32>)> {
    let tree = usvg::Tree::from_str(svg, &OPTIONS).ok()?;
    let shown = size(tree.size().width(), tree.size().height());
    if shown.width.max(shown.height) > max {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new((shown.width * SCALE).ceil() as u32, (shown.height * SCALE).ceil() as u32)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(SCALE, SCALE), &mut pixmap.as_mut());
    let mut buffer = ImageBuffer::from_raw(pixmap.width(), pixmap.height(), pixmap.take())?;
    // gpui wants BGRA with straight alpha; tiny-skia gives premultiplied RGBA.
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if let alpha @ 1.. = pixel[3] {
            for channel in &mut pixel[..3] {
                *channel = (*channel as u32 * 255 / alpha as u32) as u8;
            }
        }
    }
    Some((Arc::new(RenderImage::new([Frame::new(buffer)])), shown))
}

/// The diagram as SVG for an exported page, in mermaid's light colors, or `None` if it doesn't parse.
// shortcut: flowcharts lose boxes dragged in the editor (`%% layout:`), draw `Graph` as SVG if that matters.
pub fn svg(src: &str) -> Option<String> {
    let parsed = mermaid_rs_renderer::parse_mermaid_strict(src).ok()?;
    let (theme, config) = (Theme::modern(), mermaid_rs_renderer::LayoutConfig::default());
    let layout = mermaid_rs_renderer::compute_layout(&parsed.graph, &theme, &config);
    Some(mermaid_rs_renderer::render_svg(&layout, &theme, &config))
}

fn mermaid_theme([background, surface, raised, outline, text, muted, accent, soft]: [u32; 8]) -> Theme {
    let hex = |color: u32| format!("#{:06x}", color >> 8);
    let dark = [24, 16, 8].iter().map(|shift| (background >> shift) & 0xff).sum::<u32>() < 3 * 0x80;
    let mut theme = if dark { Theme::dark() } else { Theme::modern() };
    theme.font_family = fonts::TEXT.into();
    theme.font_size = FONT;
    theme.background = hex(background);
    for fill in [&mut theme.primary_color, &mut theme.sequence_actor_fill, &mut theme.sequence_activation_fill] {
        *fill = hex(surface);
    }
    for fill in [&mut theme.secondary_color, &mut theme.cluster_background, &mut theme.sequence_note_fill] {
        *fill = hex(raised);
    }
    for border in [
        &mut theme.primary_border_color,
        &mut theme.cluster_border,
        &mut theme.sequence_actor_border,
        &mut theme.sequence_note_border,
        &mut theme.sequence_activation_border,
    ] {
        *border = hex(outline);
    }
    for color in [&mut theme.primary_text_color, &mut theme.text_color, &mut theme.pie_title_text_color] {
        *color = hex(text);
    }
    theme.pie_legend_text_color = hex(soft);
    theme.line_color = hex(muted);
    theme.sequence_actor_line = hex(muted);
    theme.edge_label_background = hex(background);
    theme.tertiary_color = hex(accent);
    theme
}

/// Comment line that keeps where boxes were moved: `%% layout: A 12 -40, B 0 30`.
const LAYOUT: &str = "%% layout:";

/// How far each box was moved from where mermaid put it, by node id.
fn moved(src: &str) -> HashMap<String, Point<f32>> {
    let Some(list) = src.lines().find_map(|line| line.trim().strip_prefix(LAYOUT)) else { return HashMap::new() };
    list.split(',')
        .filter_map(|entry| match entry.split_whitespace().collect::<Vec<_>>()[..] {
            [id, x, y] => Some((id.to_string(), point(x.parse().ok()?, y.parse().ok()?))),
            _ => None,
        })
        .collect()
}

/// Whether a source line is the `%% layout:` comment.
pub fn is_layout(line: &str) -> bool {
    line.trim().starts_with(LAYOUT)
}

pub struct Graph {
    pub size: Size<f32>,
    nodes: Vec<Node>,
    /// Where each box was moved, from the `%% layout:` comment.
    homes: Vec<Point<f32>>,
    edges: Vec<Edge>,
    groups: Vec<Group>,
    /// Pairs of connected nodes, which pull on each other.
    springs: Vec<(usize, usize)>,
}

struct Node {
    id: String,
    origin: Point<f32>,
    size: Size<f32>,
    lines: Vec<String>,
    shape: NodeShape,
    fill: Option<Rgba>,
    stroke: Option<Rgba>,
    color: Option<Rgba>,
}

struct Edge {
    from: Option<usize>,
    to: Option<usize>,
    points: Vec<Point<f32>>,
    /// How far along the line each point is, from 0 to 1, to bend it between moved ends.
    along: Vec<f32>,
    /// Its lines, where it's centered, and its size.
    label: Option<(Vec<String>, Point<f32>, Size<f32>)>,
    arrows: (bool, bool),
    style: EdgeStyle,
}

struct Group {
    origin: Point<f32>,
    size: Size<f32>,
    label: String,
    nodes: Vec<usize>,
}

impl Graph {
    fn new(layout: &mermaid_rs_renderer::Layout, moved: &HashMap<String, Point<f32>>) -> Self {
        let shown: Vec<_> = layout.nodes.values().filter(|node| !node.hidden).collect();
        let index: HashMap<&str, usize> = shown.iter().enumerate().map(|(ix, node)| (node.id.as_str(), ix)).collect();
        let nodes = shown
            .iter()
            .map(|node| Node {
                id: node.id.clone(),
                origin: point(node.x, node.y),
                size: size(node.width, node.height),
                lines: node.label.lines.clone(),
                shape: node.shape,
                fill: color(&node.style.fill),
                stroke: color(&node.style.stroke),
                color: color(&node.style.text_color),
            })
            .collect();
        let edges: Vec<_> = layout
            .edges
            .iter()
            .filter(|edge| edge.points.len() >= 2)
            .map(|edge| {
                let points: Vec<_> = edge.points.iter().map(|&(x, y)| point(x, y)).collect();
                let mut along = vec![0.];
                for pair in points.windows(2) {
                    along.push(along.last().unwrap() + distance(pair[1] - pair[0]));
                }
                let total = along.last().unwrap().max(f32::EPSILON);
                Edge {
                    from: index.get(edge.from.as_str()).copied(),
                    to: index.get(edge.to.as_str()).copied(),
                    along: along.iter().map(|length| length / total).collect(),
                    label: edge.label.as_ref().zip(edge.label_anchor).map(|(label, (x, y))| {
                        (label.lines.clone(), point(x, y), size(label.width, label.height))
                    }),
                    arrows: (edge.arrow_start, edge.arrow_end),
                    style: edge.style,
                    points,
                }
            })
            .collect();
        let springs = edges
            .iter()
            .filter_map(|edge| edge.from.zip(edge.to))
            .filter(|(from, to)| from != to)
            .collect();
        let groups = layout
            .subgraphs
            .iter()
            .map(|group| Group {
                origin: point(group.x, group.y),
                size: size(group.width, group.height),
                label: group.label.clone(),
                nodes: group.nodes.iter().filter_map(|id| index.get(id.as_str()).copied()).collect(),
            })
            .collect();
        let homes = shown.iter().map(|node| moved.get(&node.id).copied().unwrap_or(point(0., 0.))).collect();
        Graph { size: size(layout.width, layout.height), nodes, homes, edges, groups, springs }
    }
}

/// Pushes boxes resting at `homes` apart until none overlap, leaving room for the label between
/// connected ones; the `fixed` one stays put.
fn separate(graph: &Graph, homes: &mut [Point<f32>], fixed: Option<usize>) {
    const GAP: f32 = 16.;
    let nodes = &graph.nodes;
    let mut room = HashMap::new();
    for edge in &graph.edges {
        if let (Some(a), Some(b), Some((_, _, label))) = (edge.from, edge.to, &edge.label) {
            room.insert((a.min(b), a.max(b)), point(label.width + GAP, label.height + GAP));
        }
    }
    let center = |ix: usize, homes: &[Point<f32>]| nodes[ix].origin + homes[ix] + point(nodes[ix].size.width, nodes[ix].size.height) * 0.5;
    // shortcut: pairwise and iterative, fine for hand-written diagrams; needs a spatial index past a few hundred boxes.
    for _ in 0..100 {
        let mut overlapped = false;
        for a in 0..nodes.len() {
            for b in a + 1..nodes.len() {
                let apart = center(b, homes) - center(a, homes);
                let gap = room.get(&(a, b)).copied().unwrap_or(point(GAP, GAP));
                let over_x = (nodes[a].size.width + nodes[b].size.width) / 2. + gap.x - apart.x.abs();
                let over_y = (nodes[a].size.height + nodes[b].size.height) / 2. + gap.y - apart.y.abs();
                if over_x <= 0. || over_y <= 0. {
                    continue;
                }
                overlapped = true;
                // Along the axis they overlap less on, which moves them least.
                let push = match over_x < over_y {
                    true => point(over_x.copysign(apart.x), 0.),
                    false => point(0., over_y.copysign(apart.y)),
                };
                match fixed {
                    Some(f) if f == a => homes[b] += push,
                    Some(f) if f == b => homes[a] -= push,
                    _ => (homes[a], homes[b]) = (homes[a] - push * 0.5, homes[b] + push * 0.5),
                }
            }
        }
        if !overlapped {
            break;
        }
    }
}

/// `#rgb` or `#rrggbb` from a `style` line.
fn color(value: &Option<String>) -> Option<Rgba> {
    let hex = value.as_deref()?.trim().strip_prefix('#')?;
    let hex = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&hex, 16).ok().map(rgb)
}

fn distance(v: Point<f32>) -> f32 {
    (v.x * v.x + v.y * v.y).sqrt()
}

/// Pull towards a box's own place, pull between connected boxes, and friction.
const HOME: f32 = 80.;
const PULL: f32 = 40.;
// Near critical damping: one soft overshoot instead of a wobble.
const FRICTION: f32 = 14.;
const STEP: f32 = 1. / 240.;

/// Springs that pull the boxes connected to a dragged box along, and then back where they belong.
pub struct Shake {
    pub graph: Arc<Graph>,
    /// Where each box rests and where it is, relative to where mermaid put it.
    homes: Vec<Point<f32>>,
    offsets: Vec<Point<f32>>,
    velocities: Vec<Point<f32>>,
    held: Option<(usize, Instant)>,
    /// Where the boxes rested when the held one was picked up; they step aside from it and back.
    before: Vec<Point<f32>>,
    last: Option<Instant>,
    /// The frame as drawn: it glides to where the boxes now rest, so dropping one doesn't jerk the diagram.
    shown: Option<Bounds<f32>>,
    geometry: Option<Rc<Geometry>>,
}

/// All coordinates stay relative to the diagram, so scrolling needs no recalculation.
struct Geometry {
    paths: Vec<Vec<Point<f32>>>,
    labels: Vec<Option<Point<f32>>>,
}

/// Starts dragging a box when the mouse goes down on it.
pub type Grab = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

impl Shake {
    pub fn new(graph: Arc<Graph>) -> Self {
        let n = graph.nodes.len();
        let mut homes = graph.homes.clone();
        separate(&graph, &mut homes, None);
        let (offsets, before) = (homes.clone(), homes.clone());
        Shake { offsets, homes, before, graph, velocities: vec![point(0., 0.); n], held: None, last: None, shown: None, geometry: None }
    }

    /// A shake of a changed graph that keeps this one's motion if it has the same boxes.
    pub fn redrawn(self, graph: Arc<Graph>) -> Self {
        let mut new = Shake::new(graph);
        if new.graph.nodes.iter().map(|node| &node.id).eq(self.graph.nodes.iter().map(|node| &node.id)) {
            for ix in 0..self.offsets.len() {
                new.offsets[ix] = new.homes[ix] + (self.offsets[ix] - self.homes[ix]);
            }
            (new.velocities, new.last, new.shown) = (self.velocities, self.last, self.shown);
            if new.shown.is_some() {
                new.last.get_or_insert_with(Instant::now);
            }
        }
        new
    }

    /// The area the diagram is drawn in.
    pub fn frame(&self) -> Bounds<f32> {
        self.shown.unwrap_or_else(|| self.target())
    }

    /// The area the diagram takes: around its boxes and groups, wherever they were moved.
    fn target(&self) -> Bounds<f32> {
        let graph = &self.graph;
        // Held still while dragging, so the diagram doesn't re-center or rescale under the cursor.
        let homes = if self.held.is_some() { &self.before } else { &self.homes };
        let (mut lo, mut hi) = (point(f32::MAX, f32::MAX), point(f32::MIN, f32::MIN));
        let boxes = graph.nodes.iter().zip(homes).map(|(node, home)| Bounds::new(node.origin + *home, node.size));
        for b in boxes.chain(graph.groups.iter().map(|group| group_bounds(group, graph, homes))) {
            let (start, end) = (b.origin - point(8., 8.), b.origin + point(b.size.width + 8., b.size.height + 8.));
            (lo.x, lo.y, hi.x, hi.y) = (lo.x.min(start.x), lo.y.min(start.y), hi.x.max(end.x), hi.y.max(end.y));
        }
        if graph.nodes.is_empty() {
            return Bounds::new(point(0., 0.), graph.size);
        }
        Bounds::new(lo, size(hi.x - lo.x, hi.y - lo.y))
    }

    /// The `%% layout:` comment for where the boxes rest, or "" if none was moved.
    pub fn layout(&self) -> String {
        let moved: Vec<_> = (self.graph.nodes.iter().zip(&self.homes))
            .map(|(node, home)| (&node.id, home.x.round(), home.y.round()))
            .filter(|(_, x, y)| *x != 0. || *y != 0.)
            .map(|(id, x, y)| format!("{id} {x} {y}"))
            .collect();
        if moved.is_empty() { String::new() } else { format!("{LAYOUT} {}", moved.join(", ")) }
    }

    pub fn offset(&self, node: usize) -> Point<f32> {
        self.offsets[node]
    }

    pub fn hold(&mut self, node: usize) {
        self.held = Some((node, Instant::now()));
        self.before.clone_from(&self.homes);
        self.velocities[node] = point(0., 0.);
        self.last.get_or_insert_with(Instant::now);
    }

    /// Moves the held box, remembering how fast it went so letting go flings it.
    pub fn drag_to(&mut self, offset: Point<f32>) {
        let Some((node, at)) = &mut self.held else { return };
        let dt = at.elapsed().as_secs_f32().max(0.004);
        let speed = (offset - self.offsets[*node]) * (1. / dt);
        self.velocities[*node] = self.velocities[*node] * 0.4 + speed * 0.6;
        self.offsets[*node] = offset;
        *at = Instant::now();
        let node = *node;
        self.homes.clone_from(&self.before);
        self.homes[node] = offset;
        separate(&self.graph, &mut self.homes, Some(node));
        // Until let go, it rests where it was picked up, so the boxes connected to it are pulled along.
        self.homes[node] = self.before[node];
    }

    /// Lets go of the held box, which stays where it is.
    pub fn release(&mut self) {
        let Some((node, _)) = self.held.take() else { return };
        self.homes[node] = self.offsets[node];
        separate(&self.graph, &mut self.homes, Some(node));
        self.velocities[node] = point(0., 0.);
    }

    /// Advances the springs to now. Returns whether anything still moves.
    pub fn step(&mut self) -> bool {
        let Some(last) = self.last else { return false };
        self.geometry = None;
        let steps = ((last.elapsed().as_secs_f32().min(0.05)) / STEP) as usize;
        let held = self.held.map(|(node, _)| node);
        let mut force = vec![point(0f32, 0f32); self.offsets.len()];
        for _ in 0..steps {
            for (ix, f) in force.iter_mut().enumerate() {
                *f = (self.offsets[ix] - self.homes[ix]) * -HOME - self.velocities[ix] * FRICTION;
            }
            for &(a, b) in &self.graph.springs {
                let pull = ((self.offsets[b] - self.homes[b]) - (self.offsets[a] - self.homes[a])) * PULL;
                force[a] += pull;
                force[b] -= pull;
            }
            for (ix, f) in force.iter().enumerate().filter(|(ix, _)| Some(*ix) != held) {
                self.velocities[ix] += *f * STEP;
                self.offsets[ix] += self.velocities[ix] * STEP;
            }
        }
        let target = self.target();
        let shown = self.shown.get_or_insert(target);
        let k = 1. - (-(steps as f32 * STEP) * 12.).exp();
        let glide = |from: f32, to: f32| if (to - from).abs() < 0.5 { to } else { from + (to - from) * k };
        shown.origin = point(glide(shown.origin.x, target.origin.x), glide(shown.origin.y, target.origin.y));
        shown.size = size(glide(shown.size.width, target.size.width), glide(shown.size.height, target.size.height));
        let resting = held.is_none()
            && *shown == target
            && (0..self.offsets.len()).all(|ix| distance(self.offsets[ix] - self.homes[ix]) < 0.1 && distance(self.velocities[ix]) < 1.);
        if resting {
            self.offsets.clone_from(&self.homes);
            self.velocities.fill(point(0., 0.));
            self.last = None;
        } else if steps > 0 {
            // Behind by more than a few frames (a hidden window): catch up instead of replaying it.
            self.last = Some((last + Duration::from_secs_f32(steps as f32 * STEP)).max(Instant::now() - Duration::from_millis(50)));
        }
        !resting
    }

    /// The diagram at `scale` pixels per unit. `grab` starts dragging a box.
    pub fn render(
        &mut self,
        scale: f32,
        grab: impl Fn(usize) -> Grab,
    ) -> Div {
        let graph = self.graph.clone();
        let offsets = self.offsets.clone();
        let held = self.held.map(|(node, _)| node);
        let frame = self.frame();
        let at = move |p: Point<f32>| point(px((p.x - frame.origin.x) * scale), px((p.y - frame.origin.y) * scale));
        let font = px(FONT * scale);
        let lines = |lines: &[String]| lines.iter().map(|line| div().child(line.clone())).collect::<Vec<_>>();

        let nodes: Vec<_> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(ix, node)| {
                let origin = at(node.origin + offsets[ix]);
                let boxed = polygon(node.shape, node.size).is_none() && node.shape != NodeShape::Text;
                let radius = radius(node.shape, node.size);
                let lifted = held == Some(ix);
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(px(node.size.width * scale))
                    .h(px(node.size.height * scale))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_size(font)
                    .line_height(relative(1.35))
                    .text_color(node.color.unwrap_or(theme::text()))
                    .cursor(if lifted { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                    .when(boxed, |this| {
                        this.rounded(px(radius * scale))
                            .border_1()
                            .border_color(if lifted { theme::accent() } else { node.stroke.unwrap_or(theme::outline()) })
                            .bg(match node.shape {
                                NodeShape::ForkJoin => theme::text(),
                                _ => node.fill.unwrap_or(theme::surface()),
                            })
                            .shadow(shadow(lifted))
                    })
                    .when(node.shape == NodeShape::DoubleCircle, |this| {
                        let ring = div().absolute().inset(px(4. * scale)).rounded_full().border_1();
                        this.child(ring.border_color(node.stroke.unwrap_or(theme::outline())))
                    })
                    .children(lines(&node.lines))
                    .on_mouse_down(MouseButton::Left, grab(ix))
            })
            .collect();
        let geometry = self.geometry.get_or_insert_with(|| {
            let paths = edge_lines(&graph, &offsets);
            let labels = label_spots(&graph, &offsets, &paths);
            Rc::new(Geometry { paths, labels })
        }).clone();
        let labels: Vec<_> = graph
            .edges
            .iter()
            .zip(&geometry.labels)
            .filter_map(|(edge, spot)| {
                let ((text, _, _), anchor) = (edge.label.as_ref()?, at((*spot)?));
                let pill = div()
                    .px(px(5. * scale))
                    .rounded(px(5. * scale))
                    .bg(theme::background())
                    .text_size(font * 0.9)
                    .line_height(relative(1.35))
                    .text_color(theme::soft())
                    .text_center()
                    .children(lines(text));
                // Centered on its anchor whatever its size.
                Some(
                    div()
                        .absolute()
                        .left(anchor.x - px(200.))
                        .top(anchor.y - px(100.))
                        .w(px(400.))
                        .h(px(200.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(pill),
                )
            })
            .collect();
        let groups: Vec<_> = graph
            .groups
            .iter()
            .map(|group| {
                let bounds = group_bounds(group, &graph, &offsets);
                div()
                    .absolute()
                    .left(at(bounds.origin).x)
                    .top(at(bounds.origin).y)
                    .pl(px(10. * scale))
                    .pt(px(4. * scale))
                    .text_size(font * 0.9)
                    .text_color(theme::muted())
                    .child(group.label.clone())
            })
            .collect();

        let (width, height) = (px(frame.size.width * scale), px(frame.size.height * scale));
        let painted = canvas(|_, _, _| {}, move |bounds, _, window, _| {
            // Where the diagram's own (0, 0) is on screen.
            let origin = bounds.origin + at(point(0., 0.));
            paint(&graph, &offsets, &geometry.paths, scale, held, origin, window)
        });
        div()
            .relative()
            .w(width)
            .h(height)
            .child(painted.size_full())
            .children(groups)
            .children(nodes)
            .children(labels)
    }
}

fn shadow(lifted: bool) -> Vec<BoxShadow> {
    let (y, blur) = if lifted { (6., 18.) } else { (1., 3.) };
    vec![BoxShadow { color: theme::shade().into(), offset: point(px(0.), px(y)), blur_radius: px(blur), spread_radius: px(0.) }]
}

/// How far a point `along` an edge moved, between how far its two ends moved.
fn bend(edge: &Edge, offsets: &[Point<f32>], along: f32) -> Point<f32> {
    let end = |node: Option<usize>| node.map_or(point(0., 0.), |node| offsets[node]);
    end(edge.from) * (1. - along) + end(edge.to) * along
}

/// A group's box, grown to keep its moved members inside.
fn group_bounds(group: &Group, graph: &Graph, offsets: &[Point<f32>]) -> Bounds<f32> {
    let (mut min, mut max) = (group.origin, group.origin + point(group.size.width, group.size.height));
    for &ix in &group.nodes {
        let node = &graph.nodes[ix];
        let start = node.origin + offsets[ix] - point(12., 28.);
        let end = node.origin + offsets[ix] + point(node.size.width + 12., node.size.height + 12.);
        (min.x, min.y, max.x, max.y) = (min.x.min(start.x), min.y.min(start.y), max.x.max(end.x), max.y.max(end.y));
    }
    Bounds::new(min, size(max.x - min.x, max.y - min.y))
}

fn radius(shape: NodeShape, s: Size<f32>) -> f32 {
    match shape {
        NodeShape::Circle | NodeShape::DoubleCircle | NodeShape::Stadium => s.height / 2.,
        NodeShape::RoundRect => 14.,
        NodeShape::ForkJoin => 3.,
        _ => 8.,
    }
}

/// Where a line may meet a node, within its own box: each corner and the middle of each side.
fn anchors(node: &Node) -> Vec<Point<f32>> {
    let corners = polygon(node.shape, node.size).unwrap_or_else(|| {
        let (w, h) = (node.size.width, node.size.height);
        // A rounded corner is met on its curve, not at the empty box corner.
        let i = radius(node.shape, node.size).min(w / 2.).min(h / 2.) * (1. - std::f32::consts::FRAC_1_SQRT_2);
        vec![point(i, i), point(w - i, i), point(w - i, h - i), point(i, h - i)]
    });
    let sides = |c: &[Point<f32>]| (0..c.len()).map(|k| (c[k] + c[(k + 1) % c.len()]) * 0.5).collect::<Vec<_>>();
    let mut out = match polygon(node.shape, node.size) {
        Some(_) => sides(&corners),
        // Box sides are straight, so their middles are the outer box's.
        None => sides(&[point(0., 0.), point(node.size.width, 0.), point(node.size.width, node.size.height), point(0., node.size.height)]),
    };
    out.extend(corners);
    out
}

/// Corners of shapes that aren't boxes, within the node's own box.
fn polygon(shape: NodeShape, s: Size<f32>) -> Option<Vec<Point<f32>>> {
    let (w, h, i) = (s.width, s.height, s.height / 4.);
    let corners = match shape {
        NodeShape::Diamond => vec![(w / 2., 0.), (w, h / 2.), (w / 2., h), (0., h / 2.)],
        NodeShape::Hexagon => vec![(i, 0.), (w - i, 0.), (w, h / 2.), (w - i, h), (i, h), (0., h / 2.)],
        NodeShape::Parallelogram => vec![(i, 0.), (w, 0.), (w - i, h), (0., h)],
        NodeShape::ParallelogramAlt => vec![(0., 0.), (w - i, 0.), (w, h), (i, h)],
        NodeShape::Trapezoid => vec![(i, 0.), (w - i, 0.), (w, h), (0., h)],
        NodeShape::TrapezoidAlt => vec![(0., 0.), (w, 0.), (w - i, h), (i, h)],
        NodeShape::Asymmetric => vec![(0., 0.), (w, 0.), (w, h), (0., h), (i, h / 2.)],
        _ => return None,
    };
    Some(corners.into_iter().map(|(x, y)| point(x, y)).collect())
}

#[allow(clippy::too_many_arguments)]
fn paint(
    graph: &Graph,
    offsets: &[Point<f32>],
    lines: &[Vec<Point<f32>>],
    scale: f32,
    held: Option<usize>,
    origin: Point<Pixels>,
    window: &mut Window,
) {
    let at = |p: Point<f32>| origin + point(px(p.x * scale), px(p.y * scale));
    for group in &graph.groups {
        let b = group_bounds(group, graph, offsets);
        let rect = Bounds::new(at(b.origin), size(px(b.size.width * scale), px(b.size.height * scale)));
        let mut fill = theme::raised();
        fill.a *= 0.6;
        let quad = gpui::fill(rect, fill).corner_radii(px(12. * scale));
        window.paint_quad(quad.border_widths(px(1.)).border_color(theme::border()));
    }
    let color = theme::muted();
    let head = 8.;
    let clip = window.content_mask().bounds;
    let top = f32::from(clip.top() - origin.y) / scale - head;
    let bottom = f32::from(clip.bottom() - origin.y) / scale + head;
    for (edge, line) in graph.edges.iter().zip(lines) {
        if line.iter().all(|p| p.y < top) || line.iter().all(|p| p.y > bottom) {
            continue;
        }
        let mut points = line.clone();
        let mut arrow = |points: &mut Vec<Point<f32>>, tip: usize, from: usize| {
            let dir = points[tip] - points[from];
            let dir = dir * (1. / distance(dir).max(f32::EPSILON));
            let (back, side) = (points[tip] - dir * head, point(-dir.y, dir.x) * (head * 0.45));
            let mut path = PathBuilder::fill();
            path.add_polygon(&[at(points[tip]), at(back + side), at(back - side)], true);
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
            // The line stops inside the arrowhead so its end doesn't poke out of the tip.
            points[tip] -= dir * (head * 0.7);
        };
        let n = points.len();
        if edge.arrows.1 {
            arrow(&mut points, n - 1, n - 2);
        }
        if edge.arrows.0 {
            arrow(&mut points, 0, 1);
        }
        let width = if edge.style == EdgeStyle::Thick { 2.5 } else { 1.5 };
        let mut path = PathBuilder::stroke(px(width * scale));
        if edge.style == EdgeStyle::Dotted {
            path = path.dash_array(&[px(3. * scale), px(4. * scale)]);
        }
        path.move_to(at(points[0]));
        for p in &points[1..] {
            path.line_to(at(*p));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
    for (ix, node) in graph.nodes.iter().enumerate() {
        let Some(corners) = polygon(node.shape, node.size) else { continue };
        let corners: Vec<_> = corners.iter().map(|c| at(node.origin + offsets[ix] + *c)).collect();
        let mut fill = PathBuilder::fill();
        fill.add_polygon(&corners, true);
        if let Ok(path) = fill.build() {
            window.paint_path(path, node.fill.unwrap_or(theme::surface()));
        }
        let mut stroke = PathBuilder::stroke(px(1.));
        stroke.add_polygon(&corners, true);
        let border = if held == Some(ix) { theme::accent() } else { node.stroke.unwrap_or(theme::outline()) };
        if let Ok(path) = stroke.build() {
            window.paint_path(path, border);
        }
    }
}

/// Each edge as drawn: a smooth line through its points, bent between its moved ends.
fn edge_lines(graph: &Graph, offsets: &[Point<f32>]) -> Vec<Vec<Point<f32>>> {
    let bent = |edge: &Edge| edge.points.iter().zip(&edge.along).map(|(p, t)| *p + bend(edge, offsets, *t)).collect::<Vec<_>>();
    let at = |ix: usize| anchors(&graph.nodes[ix]).into_iter().map(move |p| p + graph.nodes[ix].origin + offsets[ix]);
    graph
        .edges
        .iter()
        .map(|edge| match (edge.from, edge.to) {
            // Straight between the nearest anchors of both ends; sides come first, so they win ties.
            (Some(a), Some(b)) if a != b => {
                let pairs = at(a).flat_map(|p| at(b).map(move |q| (p, q)));
                let (p, q) = pairs.min_by(|x, y| distance(x.1 - x.0).total_cmp(&distance(y.1 - y.0))).unwrap();
                vec![p, q]
            }
            _ => smooth(&bent(edge)),
        })
        .collect()
}

/// Points along d3's `curveBasis` through `p`, which mermaid draws edges with, close enough to draw it with straight lines.
fn smooth(p: &[Point<f32>]) -> Vec<Point<f32>> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let mix = |a: Point<f32>, wa: f32, b: Point<f32>, wb: f32, c: Point<f32>, wc: f32| (a * wa + b * wb + c * wc) * (1. / (wa + wb + wc));
    let mut out = vec![p[0], mix(p[0], 5., p[1], 1., p[1], 0.)];
    let mut cubic = |c1: Point<f32>, c2: Point<f32>, to: Point<f32>| {
        let from = *out.last().unwrap();
        for i in 1..=12 {
            let t = i as f32 / 12.;
            let u = 1. - t;
            out.push(from * (u * u * u) + c1 * (3. * u * u * t) + c2 * (3. * u * t * t) + to * (t * t * t));
        }
    };
    let (mut a, mut b) = (p[0], p[1]);
    for &c in &p[2..] {
        cubic(mix(a, 2., b, 1., c, 0.), mix(a, 1., b, 2., c, 0.), mix(a, 1., b, 4., c, 1.));
        (a, b) = (b, c);
    }
    cubic(mix(a, 2., b, 1., b, 0.), mix(a, 1., b, 2., b, 0.), mix(a, 1., b, 5., b, 0.));
    out.push(b);
    out
}

/// The point `t` of the way along a line, by length.
fn along(line: &[Point<f32>], t: f32) -> Point<f32> {
    let total: f32 = line.windows(2).map(|pair| distance(pair[1] - pair[0])).sum();
    let mut left = total * t;
    for pair in line.windows(2) {
        let length = distance(pair[1] - pair[0]);
        if left <= length && length > 0. {
            return pair[0] + (pair[1] - pair[0]) * (left / length);
        }
        left -= length;
    }
    *line.last().unwrap()
}

/// Where each edge's label is centered: on its line, as near the middle as it can be without
/// covering a box or a label placed before it.
fn label_spots(graph: &Graph, offsets: &[Point<f32>], lines: &[Vec<Point<f32>>]) -> Vec<Option<Point<f32>>> {
    let covered = |a: &Bounds<f32>, b: &Bounds<f32>| {
        let w = (a.origin.x + a.size.width).min(b.origin.x + b.size.width) - a.origin.x.max(b.origin.x);
        let h = (a.origin.y + a.size.height).min(b.origin.y + b.size.height) - a.origin.y.max(b.origin.y);
        w.max(0.) * h.max(0.)
    };
    let mut taken: Vec<_> = graph.nodes.iter().zip(offsets).map(|(node, offset)| Bounds::new(node.origin + *offset, node.size)).collect();
    let mut spots = Vec::new();
    for (edge, line) in graph.edges.iter().zip(lines) {
        let Some((_, _, label)) = &edge.label else {
            spots.push(None);
            continue;
        };
        // The pill's padding, and a little air around it.
        let size = size(label.width + 14., label.height + 4.);
        let rect = |center: Point<f32>| Bounds::new(center - point(size.width, size.height) * 0.5, size);
        let mut best = (f32::MAX, along(line, 0.5));
        for t in [0.5, 0.42, 0.58, 0.34, 0.66, 0.26, 0.74, 0.18, 0.82] {
            let spot = along(line, t);
            let overlap: f32 = taken.iter().map(|other| covered(&rect(spot), other)).sum();
            if overlap < best.0 {
                best = (overlap, spot);
            }
            if overlap == 0. {
                break;
            }
        }
        taken.push(rect(best.1));
        spots.push(Some(best.1));
    }
    spots
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: [u32; 8] = [0x1b1b1fff, 0x232329ff, 0x2a2a31ff, 0x36363fff, 0xd9d8dfff, 0x777583ff, 0xb3a1ffff, 0xa9a7b4ff];

    #[test]
    fn flowcharts_become_graphs_and_the_rest_pictures() {
        let Some(Drawn::Graph(graph)) = draw("graph TD\n  A[Start] --> B{Ok?}\n  B --> C", DARK) else { panic!() };
        assert_eq!((graph.nodes.len(), graph.edges.len(), graph.springs.len()), (3, 2, 2));
        assert!(matches!(draw("sequenceDiagram\n  A->>B: hi", DARK), Some(Drawn::Picture(..))));
        assert!(draw("graph TD\n  A -->", DARK).is_none());
    }

    #[test]
    fn a_dropped_box_stays_and_its_neighbours_settle() {
        let Some(Drawn::Graph(graph)) = draw("graph LR\n  A --> B --> C", DARK) else { panic!() };
        let mut shake = Shake::new(graph);
        shake.hold(0);
        shake.drag_to(point(30., 120.));
        shake.last = Some(Instant::now() - Duration::from_millis(50));
        shake.step();
        assert!(shake.offset(1).y > 0., "a neighbour follows");
        let frame = shake.frame();
        shake.release();
        assert_eq!(shake.frame(), frame, "letting go doesn't jump the diagram");
        for _ in 0..1000 {
            shake.last = Some(Instant::now() - Duration::from_millis(16));
            if !shake.step() {
                break;
            }
        }
        assert!(!shake.step() && shake.offset(0) == point(30., 120.) && shake.offset(1) == point(0., 0.));
        assert_eq!((shake.layout().as_str(), shake.frame()), ("%% layout: A 30 120", shake.target()));
        // Saved in the source, the box is drawn there again, and the line still parses.
        let src = "graph LR\n  A --> B --> C\n  %% layout: A 30 120, Zed 1 2";
        let Some(Drawn::Graph(graph)) = draw(src, DARK) else { panic!() };
        let shake = shake.redrawn(graph);
        assert_eq!((shake.offset(0), shake.offset(1)), (point(30., 120.), point(0., 0.)));
        assert!(is_layout("  %% layout: A 1 2") && !is_layout("%% other"));
    }

    #[test]
    fn boxes_dont_rest_on_each_other() {
        let src = "flowchart TD\n  A[Christmas] -->|Get money| B(Go shopping)\n  B --> C{Let me think}\n  C -->|One| D[Laptop]\n\
                   C -->|Two| E[iPhone]\n  C -->|Three| F[Car]\n%% layout: A -84 76, B 66 20, C 50 -98, D 10 -132, E -64 -30, F 26 -119";
        let Some(Drawn::Graph(graph)) = draw(src, DARK) else { panic!() };
        let overlaps = |shake: &Shake| {
            let rect = |ix: usize| Bounds::new(graph.nodes[ix].origin + shake.homes[ix], graph.nodes[ix].size);
            (0..graph.nodes.len()).flat_map(|a| (a + 1..graph.nodes.len()).map(move |b| (a, b))).filter(|&(a, b)| rect(a).intersects(&rect(b))).count()
        };
        let mut shake = Shake::new(graph.clone());
        assert_eq!(overlaps(&shake), 0, "a saved layout that overlaps is untangled");
        // Dropping a box onto another pushes that one aside, and the dropped one stays.
        let target = shake.homes[1] + graph.nodes[1].origin - graph.nodes[0].origin;
        shake.hold(0);
        shake.drag_to(target);
        shake.release();
        assert_eq!((shake.homes[0], overlaps(&shake)), (target, 0));
    }

    #[test]
    fn labels_slide_along_their_line_off_boxes() {
        let node = |x: f32| Node {
            id: String::new(),
            origin: point(x, -10.),
            size: size(20., 20.),
            lines: Vec::new(),
            shape: NodeShape::Rectangle,
            fill: None,
            stroke: None,
            color: None,
        };
        let edge = Edge {
            from: None,
            to: None,
            points: vec![point(0., 0.), point(200., 0.)],
            along: vec![0., 1.],
            label: Some((vec!["x".into()], point(0., 0.), size(10., 10.))),
            arrows: (false, true),
            style: EdgeStyle::Solid,
        };
        let mut graph = Graph { size: size(200., 20.), nodes: vec![], homes: vec![], edges: vec![edge], groups: vec![], springs: vec![] };
        let offsets = [point(0., 0.)];
        assert_eq!(label_spots(&graph, &[], &edge_lines(&graph, &[]))[0], Some(point(100., 0.)), "the middle when free");
        graph.nodes.push(node(90.));
        let spot = label_spots(&graph, &offsets, &edge_lines(&graph, &offsets))[0].unwrap();
        assert!(spot.y == 0. && (spot.x - 100.).abs() >= 22., "{spot:?}");
        // A smoothed line keeps its ends.
        let line = smooth(&[point(0., 0.), point(10., 0.), point(10., 10.), point(20., 10.)]);
        assert_eq!((line[0], *line.last().unwrap()), (point(0., 0.), point(20., 10.)));
    }

    #[test]
    fn lines_meet_the_nearest_side_or_corner() {
        let Some(Drawn::Graph(graph)) = draw("graph LR\n  A[a] --> B{b}", DARK) else { panic!() };
        let (a, b) = (&graph.nodes[0], &graph.nodes[1]);
        // B dropped straight below A: A's bottom middle to B's top corner.
        let offsets = [point(0., 0.), a.origin - b.origin + point((a.size.width - b.size.width) / 2., 200.)];
        let line = &edge_lines(&graph, &offsets)[0];
        let bottom = a.origin + point(a.size.width / 2., a.size.height);
        let top = b.origin + offsets[1] + point(b.size.width / 2., 0.);
        assert_eq!((line[0], line[1]), (bottom, top));
    }

    #[test]
    fn reads_style_colors() {
        assert_eq!(color(&Some("#f9f".into())), Some(rgb(0xff99ff)));
        assert_eq!(color(&Some("#123456".into())), Some(rgb(0x123456)));
        assert_eq!(color(&Some("red".into())), None);
    }
}
