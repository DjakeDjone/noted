//! The Ctrl+K menu: finds notes and commands by name, commands by their keys, with a leading
//! `%` lines in any note, with `#` tagged lines, and with `@` the open note's headings. A `%` or
//! `#` search can stay `in:` a folder, and `%` takes a `/regex/` and front matter `[key:value]`.
//! It also asks for a note's new name, and lists a note's earlier versions.

use crate::{
    TogglePalette,
    commands::{self, Command},
    editor::{Editor, EditorEvent},
    markdown::{self, Property},
    notes::{Entry, Note},
    theme::{self, px},
};
use gpui::{prelude::*, *};
use std::{ops::Range, path::PathBuf, time::Duration};

const WIDTH: f32 = 580.;
const ROW: f32 = 38.;
const VISIBLE_ROWS: usize = 10;
/// Text search stops here, so that a common word stays as quick as a rare one.
const MAX_LINES: usize = 200;

actions!(palette, [Next, Previous, Confirm, Dismiss]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Palette");
    cx.bind_keys([
        KeyBinding::new("secondary-k", TogglePalette, None),
        KeyBinding::new("secondary-p", TogglePalette, None),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("enter", Confirm, context),
        KeyBinding::new("escape", Dismiss, context),
    ]);
}

pub enum PaletteEvent {
    Dismiss,
    Open(PathBuf),
    /// Open a note with a range selected.
    Show(PathBuf, Range<usize>),
    Run(Box<dyn Action>),
    /// What was typed when the menu asked for something.
    Answer(String),
    /// An earlier version of the open note was picked.
    Restore(PathBuf),
}

/// A heading of the open note.
pub struct Heading {
    pub name: String,
    pub level: u8,
    pub range: Range<usize>,
}

/// What the menu knows about the open note.
pub struct Current {
    pub path: PathBuf,
    /// Notes opened lately, the latest first. They come first in the menu.
    pub recent: Vec<PathBuf>,
    pub headings: Vec<Heading>,
}

enum Item {
    Note(Entry),
    Command(Command),
    /// An earlier version of the open note: when it was kept, and its file.
    Version(String, PathBuf),
}

enum Target {
    Item(usize),
    /// A line of a note. `found` is the first match in the note's text, `line` what is shown.
    Line { note: usize, found: Range<usize>, line: String },
    Heading(usize),
}

struct Match {
    target: Target,
    score: i32,
    /// Byte offsets of the matched characters in the name or line.
    positions: Vec<usize>,
}

/// A note's text, and a lowercase copy with the same byte offsets for searching.
struct Body {
    note: usize,
    text: String,
    lower: String,
    /// Its sidebar folder's name and its subfolder, lowercase, as in `notes/work/2024`.
    folder: String,
    properties: Vec<Property>,
}

impl Body {
    fn new(note: usize, text: String, folder: String) -> Self {
        let properties = markdown::front_matter(&text).map(|(_, properties)| properties).unwrap_or_default();
        Self { note, lower: lowercase(&text), text, folder, properties }
    }
}

/// What a `%` or `#` search asks for besides its words.
#[derive(Default)]
struct Filter {
    /// From `in:folder`: the start of the note's folder, either within its sidebar folder or with that.
    folder: Option<String>,
    /// From `[key]` and `[key:value]`, lowercase.
    properties: Vec<(String, Option<String>)>,
    /// From a query written `/like this/`; `Err` if it isn't a valid pattern.
    regex: Option<Result<regex::Regex, regex::Error>>,
}

impl Filter {
    /// Splits off what isn't words to find, and returns the words.
    fn parse(query: &str) -> (Self, String) {
        let mut filter = Self::default();
        let mut words = Vec::new();
        for word in query.split_whitespace() {
            if let Some(folder) = word.strip_prefix("in:").filter(|folder| !folder.is_empty()) {
                filter.folder = Some(lowercase(folder.trim_matches('/')));
            } else if let Some(property) = word.strip_prefix('[').and_then(|word| word.strip_suffix(']')).filter(|word| !word.is_empty()) {
                let (key, value) = property.split_once(':').map_or((property, None), |(key, value)| (key, Some(lowercase(value))));
                filter.properties.push((lowercase(key), value.filter(|value| !value.is_empty())));
            } else {
                words.push(word);
            }
        }
        let words = words.join(" ");
        if let Some(pattern) = words.strip_prefix('/').and_then(|words| words.strip_suffix('/')).filter(|pattern| !pattern.is_empty()) {
            filter.regex = Some(regex::RegexBuilder::new(pattern).case_insensitive(true).multi_line(true).build());
            return (filter, String::new());
        }
        (filter, words)
    }

    fn allows(&self, body: &Body) -> bool {
        let in_folder = |folder: &str| {
            let inner = body.folder.split_once('/').map_or("", |(_, inner)| inner);
            [body.folder.as_str(), inner].iter().any(|path| *path == folder || path.starts_with(&format!("{folder}/")))
        };
        self.folder.as_deref().is_none_or(in_folder) && self.properties.iter().all(|wanted| property(body, wanted).is_some())
    }
}

/// The note's property `key`, with a value that contains `value` if one is given, ignoring case.
fn property<'a>(body: &'a Body, (key, value): &(String, Option<String>)) -> Option<&'a Property> {
    body.properties.iter().find(|property| {
        lowercase(&property.key) == *key
            && value.as_ref().is_none_or(|value| property.values.iter().any(|have| lowercase(have).contains(value.as_str())))
    })
}

pub struct Palette {
    input: Entity<Editor>,
    items: Vec<Item>,
    matches: Vec<Match>,
    /// Only a % search needs note contents.
    reading: Option<Task<()>>,
    bodies: Option<Vec<Body>>,
    selected: usize,
    scroll: UniformListScrollHandle,
    current: Current,
    /// Set when the menu asks for text instead of searching.
    asking: Option<&'static str>,
    /// Set when it lists earlier versions instead of notes and commands.
    versions: bool,
}

impl Palette {
    pub fn new(notes: &[Entry], current: Current, query: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = "Search notes and commands, or %text, #tag, @heading";
        let mut this = Self::with_input(placeholder, current, window, cx);
        this.set_notes(notes, cx);
        this.input.update(cx, |input, cx| input.replace_selection(query, cx));
        this
    }

    /// Lists the open note's earlier versions, by when they were kept, the newest first.
    pub fn versions(versions: Vec<(String, PathBuf)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = Current { path: PathBuf::new(), recent: Vec::new(), headings: Vec::new() };
        let mut this = Self::with_input("Earlier versions of this note", current, window, cx);
        this.versions = true;
        this.items = versions.into_iter().map(|(when, path)| Item::Version(when, path)).collect();
        this.search(cx);
        this
    }

    /// Asks for a line of text, starting from `answer`. Enter gives it, Escape cancels.
    pub fn ask(question: &'static str, answer: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = Current { path: PathBuf::new(), recent: Vec::new(), headings: Vec::new() };
        let mut this = Self::with_input(question, current, window, cx);
        this.asking = Some(question);
        this.input.update(cx, |input, cx| input.replace_selection(answer, cx));
        this
    }

    fn with_input(placeholder: &'static str, current: Current, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| Editor::field(WIDTH - 40., placeholder, cx));
        cx.subscribe(&input, |this, _, _: &EditorEvent, cx| this.search(cx)).detach();
        window.focus(&input.focus_handle(cx));
        Self {
            input,
            items: Vec::new(),
            reading: None,
            matches: Vec::new(),
            bodies: None,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            current,
            asking: None,
            versions: false,
        }
    }

    pub fn set_notes(&mut self, notes: &[Entry], cx: &mut Context<Self>) {
        if self.versions {
            return;
        }
        self.reading = None;
        self.bodies = None;
        self.items = notes.iter().cloned().map(Item::Note).chain(commands::all().into_iter().map(Item::Command)).collect();
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return;
        }
        let query = self.input.read(cx).text().to_string();
        if let Some(name) = query.strip_prefix('@') {
            self.matches = self
                .current
                .headings
                .iter()
                .enumerate()
                .filter_map(|(ix, heading)| {
                    let (score, positions) = fuzzy(name, &heading.name)?;
                    Some(Match { target: Target::Heading(ix), score, positions })
                })
                .collect();
            self.matches.sort_by_key(|found| -found.score);
            return self.select(0, cx);
        }
        if query.starts_with(['%', '#']) {
            let bodies = self.bodies.as_deref().unwrap_or_default();
            self.matches = match query.strip_prefix('%') {
                Some(words) => find_lines(bodies, words),
                None => find_tags(bodies, query[1..].trim()),
            };
            if self.bodies.is_none() && self.reading.is_none() {
                let paths = self.items.iter().filter_map(|item| match item {
                    Item::Note(entry) => {
                        let root = entry.root.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
                        Some((entry.path.clone(), lowercase(&format!("{root}/{}", entry.folder))))
                    }
                    Item::Command(_) | Item::Version(..) => None,
                }).collect();
                self.reading = Some(cx.spawn(async move |this, cx| {
                    let bodies = cx.background_spawn(async move { read(paths) }).await;
                    this.update(cx, |this, cx| {
                        this.bodies = Some(bodies);
                        if this.input.read(cx).text().starts_with(['%', '#']) {
                            this.search(cx);
                        }
                    }).ok();
                }));
            }
            return self.select(0, cx);
        }
        self.matches = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(item, entry)| {
                let found = match entry {
                    Item::Note(note) => fuzzy(&query, &note.name),
                    Item::Command(command) => fuzzy(&query, command.name).or_else(|| {
                        matches_keys(&query, command.keys).then_some((0, Vec::new()))
                    }),
                    Item::Version(when, _) => fuzzy(&query, when),
                };
                found.map(|(score, positions)| Match { target: Target::Item(item), score, positions })
            })
            .collect();
        // Among equals, notes opened lately come first, then the others, the open one, and commands.
        let recent = &self.current.recent;
        let rank = |found: &Match| match &found.target {
            Target::Item(item) => match &self.items[*item] {
                Item::Note(note) if note.path == self.current.path => recent.len() + 1,
                Item::Note(note) => recent.iter().position(|path| *path == note.path).unwrap_or(recent.len()),
                Item::Command(_) => recent.len() + 2,
                Item::Version(..) => *item,
            },
            _ => 0,
        };
        let mut matches = std::mem::take(&mut self.matches);
        matches.sort_by_cached_key(|found| (-found.score, rank(found)));
        self.matches = matches;
        self.select(0, cx);
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        cx.notify();
    }

    fn next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        self.select((self.selected + 1) % self.matches.len().max(1), cx);
    }

    fn previous(&mut self, _: &Previous, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.matches.len().max(1);
        self.select((self.selected + count - 1) % count, cx);
    }

    fn confirm(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return cx.emit(PaletteEvent::Answer(self.input.read(cx).text().to_string()));
        }
        let Some(found) = self.matches.get(ix) else { return };
        cx.emit(match &found.target {
            Target::Heading(heading) => PaletteEvent::Show(self.current.path.clone(), self.current.headings[*heading].range.clone()),
            Target::Line { note, found, .. } => PaletteEvent::Show(self.note(*note).path.clone(), found.clone()),
            Target::Item(item) => match &self.items[*item] {
                Item::Note(note) => PaletteEvent::Open(note.path.clone()),
                Item::Command(command) => PaletteEvent::Run(command.action.boxed_clone()),
                Item::Version(_, path) => PaletteEvent::Restore(path.clone()),
            },
        });
    }

    fn note(&self, item: usize) -> &Entry {
        match &self.items[item] {
            Item::Note(note) => note,
            Item::Command(_) | Item::Version(..) => unreachable!("bodies only come from notes"),
        }
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let found = &self.matches[ix];
        let muted = || div().text_size(px(12.)).text_color(theme::muted());
        let mut indent = px(0.);
        // The name of the line, note or command, and what goes on the right of its row.
        let (name, hint) = match &found.target {
            Target::Heading(heading) => {
                let Heading { name, level, .. } = &self.current.headings[*heading];
                indent = px(14.) * f32::from(level - 1);
                (name.clone(), muted().child(format!("H{level}")))
            }
            Target::Line { note, line, .. } => {
                let name = div().max_w(px(180.)).truncate().text_size(px(12.)).text_color(theme::muted());
                (line.clone(), name.child(self.note(*note).name.clone()))
            }
            Target::Item(item) => match &self.items[*item] {
                Item::Note(note) => {
                    let kind = if note.draft { "Draft" } else if note.folder.is_empty() { "Note" } else { &note.folder };
                    (note.name.clone(), muted().max_w(px(200.)).truncate().child(kind.to_string()))
                }
                Item::Version(when, _) => (when.clone(), muted().child("Enter to restore")),
                Item::Command(command) => (
                    command.name.to_string(),
                    div().flex().gap(px(4.)).children(commands::labels(command.keys).into_iter().map(|key| {
                        div()
                            .h(px(20.))
                            .min_w(px(20.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .bg(theme::key())
                            .text_size(px(11.5))
                            .text_color(theme::soft())
                            .child(key)
                    })),
                ),
            },
        };
        let matched = HighlightStyle {
            color: Some(theme::accent().into()),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let highlights: Vec<(Range<usize>, HighlightStyle)> = found
            .positions
            .iter()
            .map(|start| {
                let width = name[*start..].chars().next().map_or(0, char::len_utf8);
                (*start..start + width, matched)
            })
            .collect();
        let selected = ix == self.selected;
        div().h(px(ROW)).w_full().child(
            div()
                .id(ix)
                .h(px(ROW - 2.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(if selected { theme::heading() } else { theme::text() })
                .when(selected, |this| this.bg(theme::selected()))
                .when(!selected, |this| this.hover(|style| style.bg(theme::raised())))
                .child(div().ml(indent).truncate().child(StyledText::new(name).with_highlights(highlights)))
                .child(hint.flex_none())
                .on_click(cx.listener(move |this, _, _, cx| this.confirm(ix, cx))),
        )
    }
}

impl EventEmitter<PaletteEvent> for Palette {}

/// Opening fades and settles quickly; closing is instant so Escape feels immediate.
pub fn opening() -> Animation {
    Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint())
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = cx.processor(|this, range: Range<usize>, _, cx| {
            range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
        });
        let height = px(ROW) * self.matches.len().min(VISIBLE_ROWS) as f32;
        div()
            .absolute()
            .size_full()
            .occlude()
            .bg(theme::shade())
            .flex()
            .flex_col()
            .items_center()
            .pt(px(72.))
            .px(px(16.))
            .key_context("Palette")
            .on_action(cx.listener(Self::next))
            .on_action(cx.listener(Self::previous))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(this.selected, cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(PaletteEvent::Dismiss)))
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)))
            .child(
                div()
                    .w(px(WIDTH))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::outline())
                    .bg(theme::surface())
                    .shadow_xl()
                    .relative()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(20.))
                            .py(px(13.))
                            .border_b_1()
                            .border_color(theme::outline())
                            .child(div().h(px(27.)).child(self.input.clone())),
                    )
                    .child(
                        div().p(px(8.)).text_size(px(14.)).child(if self.matches.is_empty() {
                            let query = self.input.read(cx).text();
                            let reading = query.starts_with(['%', '#']) && self.bodies.is_none();
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .text_color(theme::muted())
                                .child(match query.chars().next() {
                                    _ if self.asking.is_some() => "Enter to confirm, Escape to cancel",
                                    _ if self.versions && self.items.is_empty() => "No earlier versions yet: one is kept every ten minutes as you write",
                                    _ if reading => "Reading notes…",
                                    Some('%') if query[1..].trim().is_empty() => "Type words, a /regex/, in:folder or [property:value]",
                                    Some('%') if matches!(Filter::parse(&query[1..]).0.regex, Some(Err(_))) => "That /regex/ isn't valid",
                                    Some('#') => "No notes have that tag",
                                    Some('@') if self.current.headings.is_empty() => "This note has no headings",
                                    _ => "Nothing found",
                                })
                                .into_any_element()
                        } else {
                            uniform_list("matches", self.matches.len(), rows)
                                .track_scroll(self.scroll.clone())
                                .h(height)
                                .into_any_element()
                        }),
                    )
                    .with_animation("panel", opening(), |panel, t| panel.top(px(-6. * (1. - t)))),
            )
            .with_animation("palette", opening(), |palette, t| palette.opacity(t))
    }
}

fn read(paths: Vec<(PathBuf, String)>) -> Vec<Body> {
    paths
        .into_iter()
        .enumerate()
        .filter_map(|(note, (path, folder))| {
            // Same text as the editor gets, so offsets line up.
            let text = Note::new(path).read().ok()??;
            Some(Body::new(note, text, folder))
        })
        .collect()
}

/// Lowercases only characters whose lowercase has the same length, so offsets stay valid.
pub fn lowercase(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
                _ => c,
            }
        })
        .collect()
}

/// Lines that contain every word of the query, or match its `/regex/`, ignoring case, in note
/// order. With only `[key:value]`, the line of that property in each note that has it.
fn find_lines(bodies: &[Body], query: &str) -> Vec<Match> {
    let (filter, query) = Filter::parse(query);
    let bodies = bodies.iter().filter(|body| filter.allows(body));
    if let Some(regex) = &filter.regex {
        let Ok(regex) = regex else { return Vec::new() };
        return find_pattern(bodies, regex);
    }
    let lower = lowercase(&query);
    let words: Vec<&str> = lower.split_whitespace().collect();
    let Some(first) = words.first() else {
        let Some(wanted) = filter.properties.first() else { return Vec::new() };
        return bodies
            .take(MAX_LINES)
            .filter_map(|body| {
                let property = property(body, wanted)?;
                let line = property.range.start..body.text[property.range.clone()].find('\n').map_or(property.range.end, |n| property.range.start + n);
                Some(show_line(body, line, &[&body.lower[property.range.start..property.range.start + property.key.len()]]))
            })
            .collect();
    };
    let mut matches = Vec::new();
    for body in bodies {
        let mut next_line = 0;
        // The first word finds candidate lines quickly; the others are checked on that line.
        for (ix, _) in body.lower.match_indices(first) {
            if ix < next_line {
                continue;
            }
            let start = body.lower[..ix].rfind('\n').map_or(0, |n| n + 1);
            let end = body.lower[ix..].find('\n').map_or(body.lower.len(), |n| ix + n);
            next_line = end + 1;
            let line = &body.lower[start..end];
            if !words.iter().all(|word| line.contains(word)) {
                continue;
            }
            matches.push(show_line(body, start..end, &words));
            if matches.len() == MAX_LINES {
                return matches;
            }
        }
    }
    matches
}

/// Lines with a pattern match, one each, in note order.
fn find_pattern<'a>(bodies: impl Iterator<Item = &'a Body>, regex: &regex::Regex) -> Vec<Match> {
    let mut matches = Vec::new();
    for body in bodies {
        let mut next_line = 0;
        for found in regex.find_iter(&body.text).filter(|found| !found.is_empty()) {
            if found.start() < next_line {
                continue;
            }
            let start = body.text[..found.start()].rfind('\n').map_or(0, |n| n + 1);
            let end = body.text[found.start()..].find('\n').map_or(body.text.len(), |n| found.start() + n);
            next_line = end + 1;
            // Only the part on its first line is highlighted.
            let shown = found.start()..found.end().min(end);
            let mut line = show_line(body, start..end, &[&body.lower[shown.clone()]]);
            if let Target::Line { found: range, .. } = &mut line.target {
                *range = found.range();
            }
            matches.push(line);
            if matches.len() == MAX_LINES {
                return matches;
            }
        }
    }
    matches
}

/// Lines with a `#tag` that starts with `prefix`, ignoring case, in note order, and the tags in
/// front matter. `prefix` may be followed by `in:folder`.
fn find_tags(bodies: &[Body], prefix: &str) -> Vec<Match> {
    let (filter, prefix) = Filter::parse(prefix);
    let prefix = lowercase(prefix.trim_start_matches('#'));
    let mut matches = Vec::new();
    for body in bodies.iter().filter(|body| filter.allows(body)) {
        let tags = body.properties.iter().filter(|property| ["tags", "tag"].contains(&lowercase(&property.key).as_str()));
        for property in tags {
            let mut from = property.range.start + property.key.len();
            for value in &property.values {
                let value = lowercase(value.trim_start_matches('#'));
                let Some(at) = body.lower[from..property.range.end].find(&value).map(|at| from + at) else { continue };
                from = at + value.len();
                if !value.starts_with(&prefix) {
                    continue;
                }
                let start = body.lower[..at].rfind('\n').map_or(0, |n| n + 1);
                let end = body.lower[at..].find('\n').map_or(body.lower.len(), |n| at + n);
                matches.push(show_line(body, start..end, &[&body.lower[at..at + value.len()]]));
            }
        }
        let mut next_line = 0;
        for (ix, _) in body.text.match_indices('#') {
            let Some(end) = crate::markdown::tag_end(&body.text, ix) else { continue };
            if ix < next_line || !body.lower[ix + 1..end].starts_with(&prefix) {
                continue;
            }
            let start = body.lower[..ix].rfind('\n').map_or(0, |n| n + 1);
            let line_end = body.lower[ix..].find('\n').map_or(body.lower.len(), |n| ix + n);
            next_line = line_end + 1;
            let mut found = show_line(body, start..line_end, &[&body.lower[ix..end]]);
            if let Target::Line { found: range, .. } = &mut found.target {
                *range = ix..end;
            }
            matches.push(found);
            if matches.len() == MAX_LINES {
                return matches;
            }
        }
    }
    matches
}

/// The line from shortly before its first match, with every match highlighted.
fn show_line(body: &Body, line: Range<usize>, words: &[&str]) -> Match {
    let lower = &body.lower[line.clone()];
    // The caller checked that every word is on the line.
    let (first, len) = words.iter().filter_map(|word| Some((lower.find(word)?, word.len()))).min().unwrap();
    let found = line.start + first..line.start + first + len;
    let indent = lower.len() - lower.trim_start().len();
    let from = lower.floor_char_boundary(first.saturating_sub(40).max(indent));
    let prefix = if from > indent { "…" } else { "" };
    let shown = &lower[from..];
    let mut positions: Vec<usize> = words
        .iter()
        .flat_map(|word| shown.match_indices(word))
        .flat_map(|(ix, word)| word.char_indices().map(move |(c, _)| prefix.len() + ix + c))
        .collect();
    positions.sort_unstable();
    positions.dedup();
    let line = format!("{prefix}{}", &body.text[line.start + from..line.end]);
    Match { target: Target::Line { note: body.note, found, line }, score: 0, positions }
}

/// Finds the query's characters in order, ignoring case and spaces. Runs of characters and
/// starts of words score highest, so "rl" prefers "Reading list" to "World".
pub fn fuzzy(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(lower).collect();
    let text: Vec<(usize, char)> = text.char_indices().map(|(ix, c)| (ix, lower(c))).collect();
    let Some(first) = query.first() else { return Some((0, Vec::new())) };
    let word_start = |ix: usize| ix == 0 || !text[ix - 1].1.is_alphanumeric();
    let attempt = |start: usize| {
        let mut score = -(start.min(10) as i32 / 4);
        let mut positions = Vec::new();
        let mut next = start;
        for wanted in &query {
            let ix = (next..text.len()).find(|ix| text[*ix].1 == *wanted)?;
            score += 1;
            if word_start(ix) {
                score += 8;
            }
            if ix == next && !positions.is_empty() {
                score += 10;
            }
            positions.push(text[ix].0);
            next = ix + 1;
        }
        Some((score, positions))
    };
    (0..text.len())
        .filter(|ix| text[*ix].1 == *first)
        .filter_map(attempt)
        .max_by_key(|(score, _)| *score)
}

/// Whether the query names keys of a shortcut, as in "ctrl b", "Ctrl+B" or "strg+b".
fn matches_keys(query: &str, keys: &str) -> bool {
    let labels: Vec<String> = commands::labels(keys).iter().map(|key| key.to_lowercase()).collect();
    let query = query.to_lowercase().replace("strg", "ctrl");
    let mut wanted = query.split([' ', '+', '-']).filter(|key| !key.is_empty()).peekable();
    wanted.peek().is_some() && wanted.all(|key| labels.iter().any(|label| label == key))
}

#[cfg(test)]
mod tests {
    use super::{Body, Match, Target, find_lines, find_tags, fuzzy, lowercase, matches_keys};
    use std::time::Instant;

    fn body(note: usize, text: &str) -> Body {
        Body::new(note, text.into(), "notes".into())
    }

    fn lines(bodies: &[Body], query: &str) -> Vec<(usize, String, String)> {
        find_lines(bodies, query)
            .into_iter()
            .map(|found| {
                let Target::Line { note, found: range, line } = found.target else { panic!() };
                (note, bodies.iter().find(|b| b.note == note).unwrap().text[range].to_string(), line)
            })
            .collect()
    }

    #[test]
    fn finds_lines_with_every_word() {
        let bodies = [body(0, "# Groceries\n  - Äpfel and pears\npears only"), body(3, "Pears, then ÄPFEL")];
        assert_eq!(
            lines(&bodies, " äpfel  PEARS "),
            [(0, "Äpfel".into(), "- Äpfel and pears".into()), (3, "Pears".into(), "Pears, then ÄPFEL".into())]
        );
        assert_eq!(lines(&bodies, "pears pears").len(), 3);
        assert!(lines(&bodies, "  ").is_empty());
        assert!(lines(&bodies, "plums").is_empty());
        let long = format!("{}needle", "x".repeat(100));
        assert_eq!(lines(&[body(0, &long)], "NEEDLE")[0].2, format!("…{}needle", "x".repeat(40)));
        assert_eq!(lowercase("İSTANBUL Ärger").len(), "İSTANBUL Ärger".len());
    }

    #[test]
    fn finds_tagged_lines() {
        let bodies = [body(0, "Plan #Work/urgent\n#home and #work\n#workshop"), body(1, "no tags # here, #1")];
        let found: Vec<_> = find_tags(&bodies, "#work")
            .into_iter()
            .map(|found| {
                let Target::Line { note, found: range, line } = found.target else { panic!() };
                (note, bodies[note].text[range].to_string(), line)
            })
            .collect();
        assert_eq!(
            found,
            [
                (0, "#Work/urgent".into(), "Plan #Work/urgent".into()),
                (0, "#work".into(), "#home and #work".into()),
                (0, "#workshop".into(), "#workshop".into()),
            ]
        );
        assert_eq!(find_tags(&bodies, "").len(), 3);
        assert!(find_tags(&bodies, "1").is_empty());
        let mut work = body(2, "---\ntags: [home, '#work']\n---\nx");
        work.folder = "notes/projects/2024".into();
        let bodies = [body(0, "#work at home"), work];
        let notes = |found: Vec<Match>| found.into_iter().map(|found| match found.target {
            Target::Line { note, line, .. } => (note, line),
            _ => panic!(),
        }).collect::<Vec<_>>();
        assert_eq!(notes(find_tags(&bodies, "work")), [(0, "#work at home".into()), (2, "tags: [home, '#work']".into())]);
        assert_eq!(notes(find_tags(&bodies, "wo in:Projects")), [(2, "tags: [home, '#work']".into())]);
    }

    #[test]
    fn filters_by_folder_pattern_and_property() {
        let mut a = body(0, "---\nstatus: Done\ndue: 2024-05-01\n---\nPlan the trip\nplan b");
        a.folder = "notes/work".into();
        let mut b = body(1, "---\nstatus: open\n---\nPlan dinner");
        b.folder = "home/work".into();
        let bodies = [a, b];
        let notes = |query: &str| lines(&bodies, query).into_iter().map(|(note, found, _)| (note, found)).collect::<Vec<_>>();
        assert_eq!(notes("plan in:notes/work"), [(0, "Plan".into()), (0, "plan".into())]);
        assert_eq!(notes("plan in:work"), [(0, "Plan".into()), (0, "plan".into()), (1, "Plan".into())]);
        assert_eq!(notes("plan in:wor"), []);
        assert_eq!(notes("plan [status:done]"), [(0, "Plan".into()), (0, "plan".into())]);
        assert_eq!(notes("[status]"), [(0, "status".into()), (1, "status".into())]);
        assert_eq!(notes("[due:2024]"), [(0, "due".into())]);
        assert_eq!(notes("/^plan \\w+$/"), [(0, "plan b".into()), (1, "Plan dinner".into())]);
        assert_eq!(notes("/plan (/"), []);
    }

    #[test]
    fn text_search_is_fast() {
        // About 25 MB: far more notes than anyone types into.
        let line = "Some ordinary sentence about meetings, plans and other things to remember later.\n";
        let bodies: Vec<Body> = (0..3000)
            .map(|note| body(note, &format!("{}unique{note} word\n", line.repeat(100))))
            .collect();
        for query in ["unique2999", "unique2999 word", "zzz", "meetings plans"] {
            let start = Instant::now();
            let found = find_lines(&bodies, query).len();
            let took = start.elapsed();
            eprintln!("{query:?}: {found} lines in {took:?}");
            // Generous so a slow debug build passes; release is far quicker.
            assert!(took.as_millis() < 500, "{query:?} took {took:?}");
        }
    }

    #[test]
    fn ranks_word_starts_and_runs() {
        let score = |query, text| fuzzy(query, text).map(|found| found.0);
        assert!(score("rl", "Reading list") > score("rl", "World"));
        assert!(score("list", "Reading list") > score("list", "Last invoice sent today"));
        assert_eq!(score("xyz", "Reading list"), None);
        assert_eq!(fuzzy("ÜB l", "Über Linz"), Some((1 + 8 + 1 + 10 + 1 + 8, vec![0, 2, 6])));
        assert_eq!(fuzzy(" ", "a"), Some((0, vec![])));
    }

    #[test]
    fn finds_shortcuts_by_keys() {
        assert!(matches_keys("Strg+B", "ctrl-b"));
        assert!(matches_keys("shift ctrl k", "ctrl-shift-k"));
        assert!(!matches_keys("ctrl+b", "ctrl-k"));
        assert!(!matches_keys("+", "ctrl-k"));
    }
}
