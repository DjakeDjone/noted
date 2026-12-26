//! What plugins draw: a tree of simple parts, made on the plugin's thread and shown with Noted's own elements.

use crate::{
    diagram, fonts,
    theme::{self, px},
};
use gpui::{prelude::*, *};
use serde_json::Value;
use std::{collections::HashSet, rc::Rc, sync::Arc};

/// The editor lays these out on its own thread, so one drawing can't be without end.
const MAX_PARTS: usize = 1500;
const MAX_TEXT: usize = 2000;
/// The longest side of a picture, which then takes 64 MB of graphics memory.
const MAX_SIDE: f32 = 2048.;
/// How large all of a drawing's pictures may be together: as one that's MAX_SIDE on each side.
const MAX_AREA: f32 = MAX_SIDE * MAX_SIDE;
/// Reading SVG that is nested deeper could overflow the thread's stack, which would end Noted.
const MAX_DEPTH: usize = 200;

/// Something drawn, and the JSON it came from, which tells whether it changed.
pub struct Drawing {
    json: Value,
    root: View,
    /// The characters in it that may need a font from the system.
    foreign: String,
}

enum View {
    Text { text: SharedString, bold: bool, muted: bool, heading: bool, error: bool },
    Button { label: SharedString, click: Option<u64>, active: bool, muted: bool },
    Link { label: SharedString, click: Option<u64> },
    Checkbox { checked: bool, label: SharedString, click: Option<u64> },
    Progress(f32),
    Row(Vec<View>),
    Column(Vec<View>),
    Grid(u16, Vec<View>),
    /// The first row is the header.
    Table(Vec<Vec<View>>),
    Picture(Arc<RenderImage>, Size<f32>),
}

pub type Click = Rc<dyn Fn(u64, &mut Window, &mut App)>;

pub fn parse(json: &Value) -> Drawing {
    let mut left = Left { parts: MAX_PARTS, area: MAX_AREA };
    let foreign: HashSet<char> = json.to_string().chars().filter(|c| !c.is_ascii()).collect();
    Drawing { json: json.clone(), root: part(json, &mut left), foreign: foreign.into_iter().collect() }
}

fn plain(text: &str, error: bool) -> View {
    View::Text { text: text.to_string().into(), bold: false, muted: !error, heading: false, error }
}

/// Text in place of a drawing: that it takes a while, or went wrong.
pub fn message(text: &str, error: bool) -> Drawing {
    Drawing { json: Value::Null, root: plain(text, error), foreign: String::new() }
}

/// How much more fits in a drawing.
struct Left {
    parts: usize,
    area: f32,
}

fn part(json: &Value, left: &mut Left) -> View {
    if left.parts == 0 {
        return plain("…", false);
    }
    left.parts -= 1;
    let text = |key: &str| -> SharedString {
        let text = json[key].as_str().unwrap_or_default();
        match text.char_indices().nth(MAX_TEXT) {
            Some((end, _)) => format!("{}…", &text[..end]).into(),
            None => text.to_string().into(),
        }
    };
    let is = |key: &str| json[key].as_bool().unwrap_or(false);
    let click = json["click"].as_u64();
    let mut parts = |list: &Value| -> Vec<View> {
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        // The one after the last allowed shows that there was more.
        let shown = list.len().min(left.parts + 1);
        list[..shown].iter().map(|json| part(json, left)).collect()
    };
    match json["kind"].as_str() {
        Some("text") => View::Text { text: text("text"), bold: is("bold"), muted: is("muted"), heading: is("heading"), error: is("error") },
        Some("button") => View::Button { label: text("label"), click, active: is("active"), muted: is("muted") },
        Some("link") => View::Link { label: text("label"), click },
        Some("checkbox") => View::Checkbox { checked: is("checked"), label: text("label"), click },
        Some("progress") => View::Progress(json["value"].as_f64().unwrap_or(0.).clamp(0., 1.) as f32),
        Some("row") => View::Row(parts(&json["children"])),
        Some("column") => View::Column(parts(&json["children"])),
        Some("grid") => View::Grid(json["columns"].as_u64().unwrap_or(1).clamp(1, 50) as u16, parts(&json["children"])),
        Some("table") => {
            let rows = json["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut table = vec![parts(&json["header"])];
            table.extend(rows.iter().take(MAX_PARTS).map(parts).take_while(|row| !row.is_empty()));
            View::Table(table)
        }
        Some("svg") => {
            let source = json["source"].as_str().unwrap_or_default();
            match Some(source).filter(|source| left.area > 0. && is_safe(source)).and_then(|source| diagram::rasterize(source, MAX_SIDE)) {
                Some((image, size)) => {
                    left.area -= size.width * size.height;
                    View::Picture(image, size)
                }
                None => plain("This SVG can't be drawn", true),
            }
        }
        _ => plain("", false),
    }
}

/// Whether SVG isn't nested too deeply and has no filters, which can take minutes. It needn't be valid.
fn is_safe(svg: &str) -> bool {
    let (mut depth, mut rest) = (0, svg);
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let skipped = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")].iter().find(|(start, _)| rest.starts_with(start));
        if let Some((start, end)) = skipped {
            let Some(at) = rest[start.len()..].find(end) else { return true };
            rest = &rest[start.len() + at + end.len()..];
            continue;
        }
        // A DOCTYPE can define shorthands for more of the same.
        if rest.starts_with("<!") {
            return false;
        }
        let mut quote = None;
        let end = rest.find(|c| {
            match quote {
                Some(open) if c == open => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                _ => {}
            }
            quote.is_none() && c == '>'
        });
        let Some(end) = end else { return true };
        let tag = &rest[1..end];
        if tag.starts_with('/') {
            depth -= 1;
        } else if !tag.ends_with('/') {
            depth += 1;
        }
        let name = tag.split([' ', '\t', '\r', '\n', '/']).next().unwrap_or_default();
        if depth > MAX_DEPTH as isize || name.rsplit(':').next() == Some("filter") {
            return false;
        }
        rest = &rest[end + 1..];
    }
    true
}

impl View {
    fn pictures(&self, found: &mut Vec<Arc<RenderImage>>) {
        match self {
            Self::Picture(image, _) => found.push(image.clone()),
            Self::Row(children) | Self::Column(children) | Self::Grid(_, children) => children.iter().for_each(|child| child.pictures(found)),
            Self::Table(rows) => rows.iter().flatten().for_each(|cell| cell.pictures(found)),
            _ => {}
        }
    }

    /// `tight` buttons fill their cell of a grid.
    fn render(&self, room: Pixels, tight: bool, click: &Click) -> AnyElement {
        let clicks = |id: u64| {
            let click = click.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| click(id, window, cx)
        };
        // In a note, a press would otherwise move the caret there.
        let still = |_: &MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        match self {
            Self::Text { text, bold, muted, heading, error } => div()
                .min_w_0()
                .text_color(if *error { theme::error() } else if *muted { theme::muted() } else if *heading { theme::heading() } else { theme::text() })
                .when(*bold || *heading, |this| this.font_weight(FontWeight::SEMIBOLD))
                .when(*heading, |this| this.text_size(px(15.)))
                .when(tight, |this| this.w_full().text_center())
                .child(text.clone())
                .into_any_element(),
            Self::Button { label, click, active, muted } => div()
                .id(("plugin", click.unwrap_or(0)))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .map(|this| if tight { this.w_full() } else { this.px(px(10.)).bg(theme::key()) })
                .text_color(if *muted { theme::muted() } else { theme::soft() })
                .when(*active, |this| this.bg(theme::selected()).text_color(theme::heading()).font_weight(FontWeight::SEMIBOLD))
                .child(label.clone())
                .when_some(*click, |this, id| {
                    this.cursor_pointer()
                        .hover(|style| style.bg(theme::raised()).text_color(theme::heading()))
                        .on_mouse_down(MouseButton::Left, still)
                        .on_click(clicks(id))
                })
                .into_any_element(),
            Self::Link { label, click } => div()
                .id(("plugin", click.unwrap_or(0)))
                .min_w_0()
                .text_color(theme::accent())
                .child(label.clone())
                .when_some(*click, |this, id| {
                    this.cursor_pointer().hover(|style| style.text_color(theme::heading())).on_mouse_down(MouseButton::Left, still).on_click(clicks(id))
                })
                .into_any_element(),
            Self::Checkbox { checked, label, click } => div()
                .id(("plugin", click.unwrap_or(0)))
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(if *checked { theme::accent() } else { theme::muted() })
                        .when(*checked, |this| {
                            this.bg(theme::accent()).child(div().text_size(px(11.)).text_color(theme::background()).child("✓"))
                        }),
                )
                .child(div().min_w_0().when(*checked, |this| this.text_color(theme::muted())).child(label.clone()))
                .when_some(*click, |this, id| this.cursor_pointer().on_mouse_down(MouseButton::Left, still).on_click(clicks(id)))
                .into_any_element(),
            Self::Progress(value) => div()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(theme::key())
                .child(div().h_full().w(relative(*value)).rounded_full().bg(theme::accent()))
                .into_any_element(),
            Self::Row(children) => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .children(children.iter().map(|child| child.render(room, false, click)))
                .into_any_element(),
            Self::Column(children) => div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                // Without a width of its own, text would be measured a letter wide.
                .children(children.iter().map(|child| div().w_full().flex_none().child(child.render(room, false, click))))
                .into_any_element(),
            Self::Grid(columns, children) => div()
                .w_full()
                .grid()
                .grid_cols(*columns)
                .gap(px(2.))
                .children(children.iter().map(|child| child.render(room, true, click)))
                .into_any_element(),
            Self::Table(rows) => {
                let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
                let rows = rows.iter().enumerate().filter(|(_, row)| !row.is_empty()).map(|(ix, row)| {
                    div()
                        .flex()
                        .border_b_1()
                        .border_color(theme::border())
                        .when(ix == 0, |this| this.bg(theme::raised()).font_weight(FontWeight::SEMIBOLD))
                        .children((0..columns).map(|column| {
                            let cell = row.get(column).map(|cell| cell.render(room / columns as f32, false, click));
                            div().flex_1().min_w_0().px(px(10.)).py(px(5.)).children(cell)
                        }))
                });
                div().w_full().flex().flex_col().children(rows).into_any_element()
            }
            Self::Picture(image, natural) => {
                let scale = theme::zoom().min(f32::from(room) / natural.width);
                img(image.clone()).w(gpui::px(natural.width * scale)).h(gpui::px(natural.height * scale)).into_any_element()
            }
        }
    }
}

impl Drawing {
    /// Shows it at most `room` wide. `id` sets its clickable parts apart from those of other drawings.
    pub fn render(&self, id: impl Into<ElementId>, room: Pixels, click: &Click) -> AnyElement {
        div().id(id).w_full().child(self.root.render(room, false, click)).into_any_element()
    }

    pub fn same(&self, other: &Self) -> bool {
        self.json == other.json && !self.json.is_null()
    }

    /// Takes over from `old`, whose pictures leave the graphics memory. Returns the one to show.
    pub fn replacing(self: Arc<Self>, old: Option<&Arc<Self>>, cx: &mut App) -> Arc<Self> {
        fonts::ensure(&self.foreign, cx);
        match old {
            Some(old) if old.same(&self) => old.clone(),
            Some(old) => {
                old.forget(cx);
                self
            }
            None => self,
        }
    }

    /// gpui keeps pictures until told otherwise.
    pub fn forget(&self, cx: &mut App) {
        let mut pictures = Vec::new();
        self.root.pictures(&mut pictures);
        // Later, as gpui passes over a window that's being updated.
        cx.defer(move |cx| pictures.into_iter().for_each(|picture| cx.drop_image(picture, None)));
    }
}

#[cfg(test)]
impl Drawing {
    pub fn json(&self) -> &Value {
        &self.json
    }
}

#[cfg(test)]
mod tests {
    // Not everything: gpui has a `test` of its own.
    use super::{MAX_PARTS, MAX_TEXT, View, is_safe, parse};
    use serde_json::json;

    #[test]
    fn drawings_have_an_end() {
        let row = json!({ "kind": "row", "children": vec![json!({ "kind": "text", "text": "x" }); 9000] });
        let View::Row(parts) = parse(&row).root else { panic!() };
        assert_eq!(parts.len(), MAX_PARTS);
        let View::Text { text, .. } = parse(&json!({ "kind": "text", "text": "ä".repeat(5000) })).root else { panic!() };
        assert_eq!(text.chars().count(), MAX_TEXT + 1);
        assert!(matches!(parse(&json!({ "kind": "nonsense" })).root, View::Text { .. }));
    }

    #[test]
    fn svg_becomes_a_picture_unless_it_is_huge() {
        let svg = |size: u32| json!({ "kind": "svg", "source": format!("<svg xmlns='http://www.w3.org/2000/svg' width='{size}' height='{size}'><rect width='5' height='5'/></svg>") });
        assert!(matches!(parse(&svg(50)).root, View::Picture(..)));
        assert!(matches!(parse(&svg(100_000)).root, View::Text { error: true, .. }));
        // The first two fill the drawing.
        let View::Row(parts) = parse(&json!({ "kind": "row", "children": vec![svg(1500); 4] })).root else { panic!() };
        assert_eq!(parts.iter().filter(|part| matches!(part, View::Picture(..))).count(), 2);
    }

    #[test]
    fn svg_that_could_end_noted_is_refused() {
        let nested = |open: &str, count: usize| format!("<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>{}", open.repeat(count));
        assert!(is_safe(&nested("<g></g>", 9000)) && is_safe(&nested("<path d='M0 0'/>", 9000)) && is_safe(&nested("<g>", 100)));
        assert!(!is_safe(&nested("<g>", 20_000)));
        // These only look closed.
        assert!(!is_safe(&nested("<g id=\"/>\">", 9000)) && !is_safe(&nested("<g><!-- </g> -->", 9000)));
        assert!(!is_safe(&nested("<filter id='a'>", 1)) && !is_safe("<!DOCTYPE svg><svg/>"));
        assert!(matches!(parse(&json!({ "kind": "svg", "source": nested("<g>", 20_000) })).root, View::Text { error: true, .. }));
    }
}
