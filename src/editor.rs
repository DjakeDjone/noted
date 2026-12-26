mod viewport;

use crate::{
    caption, complete,
    diagram::{self, Diagram, Drawn, Shake},
    fonts, grammar,
    icons::icon,
    markdown::{self, Block, Callout, Display, Doc, Line, Marker},
    notes::{self, Entry},
    palette::{self, Heading, opening},
    plugins::{
        Plugins,
        engine::Highlight,
        view::{self, Click, Drawing},
    },
    script::Language,
    syntax::Token,
    table::{self, Table},
    theme::{self, px},
};
use futures::FutureExt as _;
use gpui::{prelude::*, *};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use unicode_segmentation::UnicodeSegmentation;

pub const COLUMN: f32 = 720.;
pub const GUTTER: f32 = 48.;
const INDENT: f32 = 28.;
const QUOTE: f32 = 22.;
const QUOTE_PADDING: f32 = 9.;
const CODE_INSET: f32 = 16.;
const CODE_PADDING: f32 = 10.;
const RUN_WIDTH: f32 = 48.;
const TOP: f32 = 42.;
const BOTTOM: f32 = 220.;
// Leave a little context when following the caret.
const SCROLL_MARGIN: f32 = 36.;
const BLINK: Duration = Duration::from_millis(530);
/// How long a new suggestion takes to fade in, so it reads as a hint rather than typed text.
const SUGGESTION_FADE: Duration = Duration::from_millis(100);
const FLASH: Duration = Duration::from_millis(900);
const GLIDE: Duration = Duration::from_millis(150);
/// One mouse wheel line, and how long a wheel step takes.
const WHEEL_LINE: f32 = 20.;
const WHEEL_GLIDE: Duration = Duration::from_millis(120);
/// How far back touchpad movement counts towards a fling's speed.
const SWIPE_SAMPLE: Duration = Duration::from_millis(60);
/// When the compositor doesn't report fingers lifting off the touchpad, a pause this long stands in for it.
const SWIPE_PAUSE: Duration = Duration::from_millis(40);
/// Time for a fling to lose about two thirds of its speed.
const FRICTION: f32 = 0.325;

/// Key contexts: a note being edited, and any text field.
pub const NOTE: &str = "Note";
pub const TEXT: &str = "Note || Field";

actions!(
    editor,
    [Backspace, Delete, DeleteWord, DeleteNextWord, Newline, Indent, Outdent, SelectAll, Cut, Copy, Paste, Undo, Redo, InsertLink, InsertImage, ToggleTask, DuplicateLines, DeleteLines, Dismiss, IgnoreWord, InsertTable]
);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TableChange {
    AddRow,
    AddColumn,
    DeleteRow,
    DeleteColumn,
}

/// Changes the table at the caret.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct EditTable(pub TableChange);

#[derive(Clone, Copy, PartialEq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    ParagraphUp,
    ParagraphDown,
    Start,
    Finish,
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct Move {
    motion: Motion,
    select: bool,
}

/// Wraps the selection in a delimiter, or unwraps it.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct Format(pub &'static str);

/// Puts the `n`th fix in place of the mistake at the caret.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct Fix(pub usize);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Paragraph,
    Heading(u8),
    Bullets,
    Numbers,
    Tasks,
    Quote,
}

/// Turns the selected lines into a kind of block, or back if they already are.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct TurnInto(pub Kind);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = editor, no_json)]
pub struct MoveLines {
    pub down: bool,
}

/// Binds the keys every text field has. Named commands are in `commands.rs`.
pub fn bind_keys(cx: &mut App) {
    let word = if cfg!(target_os = "macos") { "alt" } else { "ctrl" };
    let motions = [
        ("left".to_string(), Motion::Left, TEXT),
        ("right".into(), Motion::Right, TEXT),
        ("home".into(), Motion::Home, TEXT),
        ("end".into(), Motion::End, TEXT),
        (format!("{word}-left"), Motion::WordLeft, TEXT),
        (format!("{word}-right"), Motion::WordRight, TEXT),
        ("up".into(), Motion::Up, NOTE),
        ("down".into(), Motion::Down, NOTE),
        ("pageup".into(), Motion::PageUp, NOTE),
        ("pagedown".into(), Motion::PageDown, NOTE),
        ("ctrl-up".into(), Motion::ParagraphUp, NOTE),
        ("ctrl-down".into(), Motion::ParagraphDown, NOTE),
        ("secondary-home".into(), Motion::Start, NOTE),
        ("secondary-end".into(), Motion::Finish, NOTE),
    ];
    for (key, motion, context) in motions {
        cx.bind_keys([
            KeyBinding::new(&key, Move { motion, select: false }, Some(context)),
            KeyBinding::new(&format!("shift-{key}"), Move { motion, select: true }, Some(context)),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some(TEXT)),
        KeyBinding::new("shift-backspace", Backspace, Some(TEXT)),
        KeyBinding::new("delete", Delete, Some(TEXT)),
        KeyBinding::new(&format!("{word}-backspace"), DeleteWord, Some(TEXT)),
        KeyBinding::new(&format!("{word}-delete"), DeleteNextWord, Some(TEXT)),
        KeyBinding::new("secondary-x", Cut, Some(TEXT)),
        KeyBinding::new("secondary-c", Copy, Some(TEXT)),
        KeyBinding::new("secondary-v", Paste, Some(TEXT)),
        KeyBinding::new("secondary-y", Redo, Some(TEXT)),
        KeyBinding::new("enter", Newline, Some(NOTE)),
        KeyBinding::new("shift-enter", Newline, Some(NOTE)),
        KeyBinding::new("tab", Indent, Some(NOTE)),
        KeyBinding::new("shift-tab", Outdent, Some(NOTE)),
        KeyBinding::new("escape", Dismiss, Some(NOTE)),
        KeyBinding::new("alt-1", Fix(0), Some(NOTE)),
        KeyBinding::new("alt-2", Fix(1), Some(NOTE)),
        KeyBinding::new("alt-3", Fix(2), Some(NOTE)),
        KeyBinding::new("alt-i", IgnoreWord, Some(NOTE)),
    ]);
}

pub enum EditorEvent {
    Changed,
    OpenLink { target: String, wiki: bool },
    Failed(String),
    /// A click in the drawing of a plugin's code block.
    PluginClick { plugin: SharedString, view: String, click: u64 },
}

/// How long to wait for a pause in typing before a plugin draws a changed code block again.
const BLOCK_DELAY: Duration = Duration::from_millis(150);
/// A plugin that takes longer to draw leaves a note in place of its block, so that what's below shows.
const BLOCK_PATIENCE: Duration = Duration::from_millis(400);

/// A code block that a plugin draws: what its drawing is of, and the pending one.
struct PluginBlock {
    /// Stays the same while the block is edited and moves.
    id: usize,
    language: Arc<str>,
    source: Arc<str>,
    colors: [u32; 8],
    round: usize,
    _drawing: Task<()>,
}

/// The list under a `:name`, a `[[link` or a `[link](path` being typed.
struct Picker {
    /// Where the `:name`, `[[` or path starts.
    start: usize,
    choices: Vec<Choice>,
    selected: usize,
}

struct Choice {
    shown: SharedString,
    hint: SharedString,
    /// What takes the place of the `:name` or `[[link`.
    insert: String,
}

struct Edit {
    at: usize,
    removed: String,
    inserted: String,
    /// Anchor and head before the edit.
    before: (usize, usize),
}

/// A note's undo steps while another note is open, and the text they lead up to.
struct History {
    text: String,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

struct Drag {
    /// Selection to return to if the press turns out to be a click on a link.
    before: (usize, usize),
    link: Option<usize>,
    /// Offset under the mouse, so that jitter doesn't undo a double click.
    over: usize,
    /// Whether the press began on the selection, which then follows the mouse.
    moving: bool,
    /// The markdown of an image being moved, which lands on a line of its own.
    image: Option<Range<usize>>,
}

/// Scrolling that carries on by itself, in pixels from the top.
enum Coast {
    /// Eases from one offset to another: a jump to the caret, or a mouse wheel step.
    Glide { from: Pixels, to: Pixels, start: Instant, duration: Duration, follow_caret: bool },
    /// Keeps a touchpad swipe going after the fingers lift, slowing down. Speed in pixels per second.
    Fling { velocity: f32, last: Instant },
}

/// A flowchart's box being dragged.
struct Shaking {
    line: usize,
    /// Where the mouse went down, and where the box was then, in diagram units.
    from: Point<Pixels>,
    start: Point<f32>,
    scale: f32,
    moved: bool,
}

/// An image being resized by its handle.
struct Resize {
    line: usize,
    image: usize,
    /// Where the mouse would be with the image zero pixels wide.
    from: Pixels,
    width: Pixels,
}

struct ScriptRun {
    block: Range<usize>,
    state: ScriptState,
    scroll: ScrollHandle,
}

enum ScriptState {
    Running { _task: Task<()> },
    Finished { status: String, output: SharedString, failed: bool },
}

pub struct Editor {
    text: String,
    doc: Doc,
    anchor: usize,
    head: usize,
    /// Selection that reveals syntax. Frozen while dragging so text doesn't shift under the
    /// mouse, and `None` in a freshly opened note so that it shows fully rendered.
    reveal: Option<Range<usize>>,
    marked: Option<Range<usize>>,
    /// Horizontal position that repeated up/down movement aims for.
    goal_x: Option<Pixels>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    /// Whether the next edit may join the previous undo step.
    merge: bool,
    drag: Option<Drag>,
    resize: Option<Resize>,
    /// The last diagram drawn under each line, shown while a changed one renders or doesn't parse.
    diagrams: HashMap<usize, Drawn>,
    /// The code blocks plugins draw, by the same line.
    blocks: HashMap<usize, PluginBlock>,
    last_block: usize,
    /// Goes up when plugins' blocks may look different for the same source.
    round: usize,
    /// What each plugin highlights, by its id, sorted.
    highlights: HashMap<SharedString, Vec<(Range<usize>, Highlight)>>,
    /// The springs of each flowchart, by the line it's drawn under.
    shakes: HashMap<usize, Shake>,
    shaking: Option<Shaking>,
    script_run: Option<ScriptRun>,
    over_link: bool,
    autoscroll: bool,
    coast: Option<Coast>,
    /// Where coasting last left the view, to notice anything else scrolling it meanwhile.
    coast_at: Pixels,
    /// Recent touchpad movements, to fling at their speed once they stop.
    swipe: Vec<(Instant, Pixels)>,
    swipe_end: Option<Task<()>>,
    swipe_deadline: Instant,
    /// A scrollbar drag: the mouse's y and the scroll offset when it began.
    thumb_drag: Option<(Pixels, Pixels)>,
    /// The width and zoom the lines were last measured at.
    width: (Pixels, f32),
    caret_bounds: Option<Bounds<Pixels>>,
    caret_on: bool,
    blink: Task<()>,
    /// Whether the editor has focus in the active window, as of the last render.
    active: bool,
    /// Text that briefly lights up after a jump or a drop, and when that started.
    flash: Option<(Range<usize>, Instant)>,
    list: viewport::Viewport,
    focus: FocusHandle,
    /// Horizontal space taken by whatever sits beside the editor.
    inset: f32,
    /// Width of a single-line field of plain text. `None` for a note.
    field: Option<f32>,
    placeholder: SharedString,
    /// Directory that image paths are relative to.
    directory: PathBuf,
    /// The open note, and the undo steps of the others opened before.
    path: PathBuf,
    histories: HashMap<PathBuf, History>,
    /// Grey text the model suggests after the caret, and where it goes. Tab accepts it.
    suggestion: Option<(usize, String)>,
    /// When the model last came up with a suggestion, for its fade-in.
    suggested: Instant,
    /// Targets of images whose alt text the model is writing.
    describing: Vec<String>,
    /// The emoji list under a `:name` being typed, or the notes under a `[[link`.
    picker: Option<Picker>,
    /// Notes a `[[link` can name.
    notes: Vec<Entry>,
    /// The titles of all notes, drafts first and newest first, for suggesting the next one.
    titles: Vec<String>,
    /// The pending suggestion; replacing it drops the old one.
    suggesting: Task<()>,
    /// Grammar and spelling mistakes, sorted, drawn with a wavy underline.
    mistakes: Vec<grammar::Mistake>,
    /// The pending grammar check; replacing it drops the old one.
    checking: Task<()>,
    /// Hides the mistake at the caret and its fixes, after typing or Escape, until the caret moves.
    quiet: bool,
    /// The pending lookup of fixes for the misspelled word at the caret.
    looking_up: Task<()>,
}

/// One line of the document, laid out. Positions are relative to the top left of the line.
struct Shaped {
    text: WrappedLine,
    display: Display,
    code: Vec<Range<usize>>,
    origin: Point<Pixels>,
    line_height: Pixels,
    /// Display offset at which each visual row starts.
    rows: Vec<usize>,
    height: Pixels,
}

impl Shaped {
    fn x(&self, index: usize) -> Pixels {
        self.text.unwrapped_layout.x_for_index(index)
    }

    fn row_of(&self, index: usize) -> usize {
        self.rows.partition_point(|start| *start <= index) - 1
    }

    fn row_end(&self, row: usize) -> usize {
        let end = match self.rows.get(row + 1) {
            // The boundary itself belongs to the next row.
            Some(next) => self.text.text[..*next].char_indices().next_back().map_or(0, |(ix, _)| ix),
            None => self.text.text.len(),
        };
        // A suggestion laid out after the line isn't part of it.
        end.min(self.display.text.len())
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let row = self.row_of(index);
        self.origin + point(self.x(index) - self.x(self.rows[row]), self.line_height * row as f32)
    }

    fn index_in_row(&self, row: usize, x: Pixels) -> usize {
        let start = self.rows[row];
        let x = (x - self.origin.x).max(px(0.)) + self.x(start);
        self.text.unwrapped_layout.closest_index_for_x(x).clamp(start.min(self.row_end(row)), self.row_end(row))
    }

    fn row_at(&self, y: Pixels) -> usize {
        let row = ((y - self.origin.y) / self.line_height).max(0.) as usize;
        row.min(self.rows.len() - 1)
    }

    fn rects(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        (self.row_of(range.start)..=self.row_of(range.end))
            .map(|row| {
                let start = range.start.max(self.rows[row]);
                let end = range.end.min(self.rows.get(row + 1).copied().unwrap_or(usize::MAX));
                Bounds::new(
                    point(self.position(start).x, self.origin.y + self.line_height * row as f32),
                    size(self.x(end) - self.x(start), self.line_height),
                )
            })
            .collect()
    }
}

impl Editor {
    pub fn new(inset: f32, cx: &mut Context<Self>) -> Self {
        Self {
            text: String::new(),
            doc: markdown::parse(""),
            anchor: 0,
            head: 0,
            reveal: None,
            marked: None,
            goal_x: None,
            undo: Vec::new(),
            redo: Vec::new(),
            merge: false,
            drag: None,
            resize: None,
            diagrams: HashMap::new(),
            blocks: HashMap::new(),
            last_block: 0,
            round: 0,
            highlights: HashMap::new(),
            shakes: HashMap::new(),
            shaking: None,
            script_run: None,
            over_link: false,
            autoscroll: false,
            coast: None,
            coast_at: px(0.),
            swipe: Vec::new(),
            swipe_end: None,
            swipe_deadline: Instant::now(),
            thumb_drag: None,
            width: (px(0.), 1.),
            caret_bounds: None,
            caret_on: true,
            blink: Task::ready(()),
            active: false,
            flash: None,
            list: viewport::Viewport::new(),
            focus: cx.focus_handle(),
            inset,
            field: None,
            placeholder: "Start writing…".into(),
            directory: PathBuf::new(),
            path: PathBuf::new(),
            histories: HashMap::new(),
            suggestion: None,
            suggested: Instant::now(),
            describing: Vec::new(),
            picker: None,
            notes: Vec::new(),
            titles: Vec::new(),
            suggesting: Task::ready(()),
            mistakes: Vec::new(),
            checking: Task::ready(()),
            quiet: false,
            looking_up: Task::ready(()),
        }
    }

    /// A single-line field of plain text.
    pub fn field(width: f32, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self { field: Some(width), placeholder: placeholder.into(), ..Self::new(0., cx) }
    }

    pub fn set_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        if self.inset != inset {
            self.inset = inset;
            cx.notify();
        }
    }

    pub fn set_directory(&mut self, directory: PathBuf) {
        self.directory = directory;
    }

    fn parse(&self, text: &str) -> Doc {
        if self.field.is_some() { markdown::plain(text) } else { markdown::parse_with(text, self.doc.languages.clone()) }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn words(&self) -> usize {
        self.doc.words
    }

    /// The notes that typing `[[` offers.
    pub fn set_notes(&mut self, notes: &[Entry]) {
        self.notes = notes.iter().filter(|note| !note.draft).cloned().collect();
        self.titles = notes.iter().map(|note| note.name.clone()).filter(|name| name != "Untitled").collect();
    }

    /// The note's headings, for jumping to them.
    pub fn headings(&self) -> Vec<Heading> {
        self.doc
            .lines
            .iter()
            .filter_map(|line| {
                let Block::Heading(level) = line.block else { return None };
                let name = line.display(&self.text, None).text.trim().to_string();
                let source = &self.text[line.content..line.end];
                let start = line.end - source.trim_start_matches('#').trim_start().len();
                (!name.is_empty()).then_some(Heading { name, level, range: start..line.end })
            })
            .collect()
    }

    /// Opens the note at `path`. Its undo steps from earlier are kept, and changes made elsewhere
    /// since then become one more step.
    pub fn open(&mut self, text: String, path: PathBuf, directory: PathBuf, cx: &mut Context<Self>) {
        let left = std::mem::replace(&mut self.path, path);
        if !left.as_os_str().is_empty() {
            let (undo, redo) = (std::mem::take(&mut self.undo), std::mem::take(&mut self.redo));
            self.histories.insert(left, History { text: std::mem::take(&mut self.text), undo, redo });
        }
        let (base, changed) = match self.histories.remove(&self.path) {
            Some(history) => {
                (self.undo, self.redo) = (history.undo, history.redo);
                let changed = (history.text != text).then_some(text);
                (history.text, changed)
            }
            None => {
                self.undo.clear();
                self.redo.clear();
                (text, None)
            }
        };
        fonts::ensure(&base, cx);
        self.doc = self.parse(&base);
        self.text = base;
        self.directory = directory;
        self.list = viewport::Viewport::new();
        (self.anchor, self.head) = (self.doc.lines[0].content, self.doc.lines[0].content);
        self.reveal = None;
        self.estimate_heights();
        self.marked = None;
        self.goal_x = None;
        self.drag = None;
        self.resize = None;
        self.forget_drawings(cx);
        (self.shaking, self.shakes) = (None, HashMap::new());
        self.highlights.clear();
        self.script_run = None;
        self.stop_swipe();
        self.thumb_drag = None;
        self.suggestion = None;
        self.suggesting = Task::ready(());
        self.autoscroll = false;
        self.coast = None;
        self.flash = None;
        self.restart_blink(cx);
        self.merge = false;
        self.mistakes.clear();
        self.check_grammar(cx);
        if let Some(text) = changed {
            self.reload(text, cx);
        }
        cx.notify();
    }

    /// Plugins now draw the code blocks in these languages.
    pub fn set_languages(&mut self, languages: Arc<[String]>, cx: &mut Context<Self>) {
        if self.doc.languages == languages {
            return;
        }
        self.doc = markdown::parse_with(&self.text, languages);
        self.forget_drawings(cx);
        self.list.shaped.clear();
        cx.notify();
    }

    fn forget_drawings(&mut self, cx: &mut Context<Self>) {
        self.blocks.clear();
        for (_, drawn) in self.diagrams.drain() {
            if let Drawn::Plugin(_, drawing) = drawn {
                drawing.forget(cx);
            }
        }
    }

    /// Has plugins draw their code blocks again, as notes they're about may have changed.
    pub fn redraw_blocks(&mut self, cx: &mut Context<Self>) {
        self.round += 1;
        if !self.blocks.is_empty() {
            cx.notify();
        }
    }

    /// Shows what a plugin highlights, unless the text changed since. No ranges take its highlights away.
    pub fn set_highlights(&mut self, plugin: SharedString, base: &str, found: Vec<(Range<usize>, Highlight)>, cx: &mut Context<Self>) {
        if self.highlights.get(&plugin).map_or(&[][..], Vec::as_slice) == found {
            return;
        }
        if found.is_empty() {
            self.highlights.remove(&plugin);
        } else if self.text == base {
            self.highlights.insert(plugin, found);
        }
        cx.notify();
    }

    /// Drops the highlights of plugins that aren't among `running`.
    pub fn keep_highlights(&mut self, running: impl Fn(&str) -> bool) {
        self.highlights.retain(|plugin, _| running(plugin));
    }

    /// Changes the text as one undo step, unless it isn't `base` anymore: then a plugin was too slow.
    pub fn apply(&mut self, base: &str, text: String, selection: Option<Range<usize>>, cx: &mut Context<Self>) -> bool {
        if self.text != base {
            return false;
        }
        if text != base {
            self.reload(text, cx);
        }
        if let Some(selection) = selection {
            self.select(self.clamp(selection.start.min(self.text.len())), self.clamp(selection.end.min(self.text.len())), cx);
        }
        true
    }

    /// The open note was saved somewhere else and is now at `path`.
    pub fn set_path(&mut self, path: PathBuf) {
        self.path = path;
    }

    /// The JSON of what plugins drew in this note, from top to bottom.
    #[cfg(test)]
    pub fn plugin_drawings(&self) -> Vec<String> {
        let mut drawn: Vec<_> = self.diagrams.iter().filter_map(|(ix, drawn)| match drawn {
            Drawn::Plugin(_, drawing) => Some((ix, drawing.json().to_string())),
            _ => None,
        }).collect();
        drawn.sort();
        drawn.into_iter().map(|(_, json)| json).collect()
    }

    /// As when the part with this id in the only plugin's block is clicked.
    #[cfg(test)]
    pub fn click_block(&mut self, click: u64, cx: &mut Context<Self>) {
        let (last, block) = self.blocks.iter().next().unwrap();
        let Some(Drawn::Plugin(plugin, _)) = self.diagrams.get(last) else { panic!() };
        cx.emit(EditorEvent::PluginClick { plugin: plugin.clone(), view: block.id.to_string(), click });
    }

    /// Selects a range and scrolls to it.
    pub fn show(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let clamp = |offset: usize| self.clamp(offset.min(self.text.len()));
        let (start, end) = (clamp(range.start), clamp(range.end));
        self.select(start, end, cx);
        let lines = self.doc.lines[self.doc.line_at(start)].content..self.doc.lines[self.doc.line_at(end)].end;
        self.flash = Some((lines, Instant::now()));
    }

    /// Replaces the text with a newer version from disk as one undo step, keeping the view in place.
    pub fn reload(&mut self, text: String, cx: &mut Context<Self>) {
        // These hold places in the old text.
        (self.drag, self.resize, self.shaking, self.marked) = (None, None, None, None);
        let old = &self.text;
        let prefix = old.floor_char_boundary(old.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count());
        let same_end = old.bytes().rev().zip(text.bytes().rev()).take_while(|(a, b)| a == b).count();
        let suffix = old.len() - old.ceil_char_boundary(old.len() - same_end.min(old.len().min(text.len()) - prefix));
        let changed = prefix..old.len() - suffix;
        let new = &text[prefix..text.len() - suffix];
        let moved = |offset: usize| match offset {
            _ if offset <= changed.start => offset,
            _ if offset >= changed.end => offset - changed.len() + new.len(),
            _ => changed.start + new.len(),
        };
        let (selection, hidden) = ((moved(self.anchor), moved(self.head)), self.reveal.is_none());
        self.step(changed, new, selection, cx);
        if hidden {
            self.reveal = None;
        }
        self.autoscroll = false;
    }

    // Selection

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    /// Keeps an offset out of list and quote syntax.
    fn clamp(&self, offset: usize) -> usize {
        offset.max(self.doc.lines[self.doc.line_at(offset)].content)
    }

    fn select(&mut self, anchor: usize, head: usize, cx: &mut Context<Self>) {
        (self.anchor, self.head) = (anchor, head);
        // A moved caret or changed text outdates any suggestion.
        if self.suggestion.take().is_some() {
            complete::outcome(false);
        }
        self.suggesting = Task::ready(());
        complete::cancel();
        self.picker = None;
        self.quiet = false;
        self.look_up_fixes(cx);
        if self.drag.is_none() {
            self.reveal = Some(self.selection());
        }
        self.autoscroll = true;
        self.merge = false;
        self.restart_blink(cx);
        cx.notify();
    }

    /// Asks the model how the line goes on, after a 75 ms pause in typing, when the caret is at the end of a line.
    fn suggest(&mut self, cx: &mut Context<Self>) {
        let at = self.head;
        let at_end = self.text[at..].starts_with('\n') || at == self.text.len();
        if !theme::autocomplete() || self.field.is_some() || self.anchor != at || !at_end || self.marked.is_some() {
            return;
        }
        let start = self.line_start(at);
        if self.text[..start].trim().is_empty()
            && let Some(title) = complete::title(&self.text[start..at], &self.titles, &notes::today())
        {
            self.suggestion = Some((at, title));
            self.suggested = Instant::now();
            return cx.notify();
        }
        if !complete::downloaded() {
            return;
        }
        // `select` drops this task, so when it gets to the end, the text and caret are still the same.
        self.suggesting = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(75)).await;
            let Ok(answer) = this.update(cx, |this, _| complete::suggest(&this.text[..at], &this.text[at..])) else { return };
            if let Ok(Some(text)) = answer.await {
                this.update(cx, |this, cx| {
                    this.suggestion = Some((at, text));
                    this.suggested = Instant::now();
                    cx.notify();
                })
                .ok();
            }
        });
    }

    /// Underlines mistakes after a 300 ms pause in typing. Only paragraphs that changed are linted again.
    fn check_grammar(&mut self, cx: &mut Context<Self>) {
        if self.field.is_some() {
            return;
        }
        // Each edit drops this task, so its answer is for the text as it is.
        self.checking = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let Ok(paragraphs) = this.update(cx, |this, _| this.paragraphs()) else { return };
            let found = cx.background_executor().spawn(async move { grammar::check(&paragraphs) }).await;
            this.update(cx, |this, cx| {
                this.mistakes = found;
                this.look_up_fixes(cx);
                cx.notify();
            })
            .ok();
        });
    }

    /// The mistake the caret is in, unless typing or Escape hid it.
    fn caret_mistake(&self) -> Option<&grammar::Mistake> {
        let at = self.head;
        let mistake = self.mistakes.iter().find(|mistake| mistake.range.start <= at && at <= mistake.range.end);
        mistake.filter(|_| !self.quiet && self.anchor == at && self.picker.is_none())
    }

    /// Finds fixes in the background for a misspelled word at the caret that has none yet.
    fn look_up_fixes(&mut self, cx: &mut Context<Self>) {
        let Some(mistake) = self.caret_mistake().filter(|mistake| mistake.fixes.is_none()) else { return };
        let (range, word) = (mistake.range.clone(), self.text[mistake.range.clone()].to_string());
        self.looking_up = cx.spawn(async move |this, cx| {
            let fixes = cx.background_executor().spawn(async move { grammar::spell(&word) }).await;
            this.update(cx, |this, cx| {
                // Checks and edits move mistakes, so it goes to the one still there.
                if let Some(mistake) = this.mistakes.iter_mut().find(|mistake| mistake.range == range && mistake.fixes.is_none()) {
                    mistake.fixes = Some(fixes);
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn fix(&mut self, action: &Fix, _: &mut Window, cx: &mut Context<Self>) {
        let Some(mistake) = self.caret_mistake() else { return cx.propagate() };
        let Some(fix) = mistake.fixes.as_ref().and_then(|fixes| fixes.get(action.0)) else { return cx.propagate() };
        let (range, fix) = (mistake.range.clone(), fix.clone());
        let end = range.start + fix.len();
        self.step(range, &fix, (end, end), cx);
    }

    /// Stops marking the misspelled word at the caret, here and everywhere after.
    fn ignore_word(&mut self, _: &IgnoreWord, _: &mut Window, cx: &mut Context<Self>) {
        let Some(mistake) = self.caret_mistake().filter(|mistake| mistake.spelling()) else { return cx.propagate() };
        let word = self.text[mistake.range.clone()].to_string();
        if let Err(error) = grammar::ignore(&word) {
            cx.emit(EditorEvent::Failed(format!("Can't save the ignored word: {error}")));
        }
        let text = &self.text;
        self.mistakes.retain(|mistake| !(mistake.spelling() && grammar::ignored(&text[mistake.range.clone()])));
        cx.notify();
    }

    /// What's wrong at the caret and up to three fixes, below the caret like the emoji picker.
    fn render_fixes(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (mistake, caret) = (self.caret_mistake().filter(|_| self.active)?, self.caret_bounds?);
        let fixes = mistake.fixes.as_deref().unwrap_or_default().iter().take(3).enumerate().map(|(ix, fix)| {
            div()
                .id(ix)
                .flex()
                .justify_between()
                .gap(px(16.))
                .px(px(8.))
                .rounded(px(5.))
                .text_color(theme::heading())
                .hover(|style| style.bg(theme::raised()))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.fix(&Fix(ix), window, cx);
                }))
                .child(if fix.is_empty() { "(remove)".to_string() } else { fix.clone() })
                .child(div().text_color(theme::muted()).child(format!("Alt+{}", ix + 1)))
        });
        let about = div()
            .px(px(8.))
            .pb(px(4.))
            .child(div().text_color(theme::text()).child(mistake.message.clone()))
            .child(div().text_size(px(12.)).text_color(theme::muted()).child(mistake.rule.clone()))
            .when(mistake.fixes.is_none(), |this| this.child(div().text_color(theme::muted()).child("Looking for fixes…")));
        let ignore = mistake.spelling().then(|| {
            div()
                .id("ignore")
                .flex()
                .justify_between()
                .gap(px(16.))
                .px(px(8.))
                .rounded(px(5.))
                .text_color(theme::muted())
                .hover(|style| style.bg(theme::raised()))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.ignore_word(&IgnoreWord, window, cx);
                }))
                .child("Ignore word")
                .child("Alt+I")
        });
        let popup = div()
            .occlude()
            .min_w(px(180.))
            .max_w(px(360.))
            .p(px(4.))
            .text_size(px(14.))
            .line_height(px(22.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::outline())
            .bg(theme::surface())
            .shadow_lg()
            .child(about)
            .children(fixes)
            .children(ignore);
        Some(deferred(anchored().position(caret.bottom_left() + point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(popup)))
    }

    /// Runs of text lines between blank lines and code blocks, with the offset where each starts.
    fn paragraphs(&self) -> Vec<(usize, String)> {
        let prose = |line: &Line| {
            !matches!(line.block, Block::Code { .. }) && !self.text[line.start..line.end].trim().is_empty()
        };
        self.doc
            .lines
            .chunk_by(|a, b| prose(a) == prose(b))
            .filter(|lines| prose(&lines[0]))
            .map(|lines| (lines[0].start, self.text[lines[0].start..lines[lines.len() - 1].end].to_string()))
            .collect()
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            cx.notify();
        } else if self.suggestion.take().is_some() {
            complete::outcome(false);
            cx.notify();
        } else if self.caret_mistake().is_some() {
            self.quiet = true;
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    /// Shows the caret, then blinks it while the editor has focus in the active window.
    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        self.blink = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(BLINK).await;
            let alive = this.update(cx, |this, cx| {
                if this.active || !this.caret_on {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        });
    }

    fn on_move(&mut self, action: &Move, window: &mut Window, cx: &mut Context<Self>) {
        let vertical = matches!(action.motion, Motion::Up | Motion::Down);
        if let Some(picker) = self.picker.as_mut().filter(|_| vertical && !action.select) {
            let count = picker.choices.len();
            let step = if action.motion == Motion::Up { count - 1 } else { 1 };
            picker.selected = (picker.selected + step) % count;
            return cx.notify();
        }
        // The next word of a suggestion is accepted like Tab accepts all of it.
        if action.motion == Motion::WordRight
            && !action.select
            && let Some((at, text)) = self.suggestion.take()
        {
            complete::outcome(true);
            let mut words = text.char_indices().skip_while(|(_, char)| char.is_whitespace());
            let end = words.find(|(_, char)| char.is_whitespace()).map_or(text.len(), |(ix, _)| ix);
            self.edit(at..at, &text[..end], (at + end, at + end), cx);
            if end < text.len() {
                self.suggestion = Some((at + end, text[end..].into()));
            }
            return;
        }
        let selection = self.selection();
        let head = match action.motion {
            Motion::Left if !action.select && !selection.is_empty() => selection.start,
            Motion::Right if !action.select && !selection.is_empty() => selection.end,
            Motion::Left => self.previous(self.head),
            Motion::Right => self.next(self.head),
            Motion::WordLeft => self.previous_word(self.head),
            Motion::WordRight => self.next_word(self.head),
            Motion::Up => self.vertical(false, px(0.), window),
            Motion::Down => self.vertical(true, px(0.), window),
            Motion::PageUp => self.vertical(false, self.page(), window),
            Motion::PageDown => self.vertical(true, self.page(), window),
            Motion::ParagraphUp => self.paragraph(false),
            Motion::ParagraphDown => self.paragraph(true),
            Motion::Home | Motion::End => {
                let ix = self.doc.line_at(self.head);
                let shaped = self.shape(ix, window);
                let row = shaped.row_of(shaped.display.to_display(self.head));
                let line = &self.doc.lines[ix];
                if action.motion == Motion::Home {
                    if row == 0 { line.content } else { shaped.display.to_source(shaped.rows[row]) }
                } else if row + 1 == shaped.rows.len() {
                    line.end
                } else {
                    shaped.display.to_source(shaped.row_end(row))
                }
            }
            Motion::Start => 0,
            Motion::Finish => self.text.len(),
        };
        let vertical =
            matches!(action.motion, Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown);
        if !vertical {
            self.goal_x = None;
        }
        let head = self.clamp(head);
        let anchor = if action.select { self.anchor } else { head };
        self.select(anchor, head, cx);
    }

    /// How far a page moves: the view's height, less a line to keep in sight.
    fn page(&self) -> Pixels {
        self.list.bounds.size.height - px(27.)
    }

    /// The start of the next paragraph, or of this one or the one before.
    fn paragraph(&self, down: bool) -> usize {
        let lines = &self.doc.lines;
        let blank = |ix: usize| self.text[lines[ix].start..lines[ix].end].trim().is_empty();
        let starts = |ix: usize| !blank(ix) && (ix == 0 || blank(ix - 1));
        let ix = self.doc.line_at(self.head);
        let found = if down {
            (ix + 1..lines.len()).find(|&ix| starts(ix))
        } else {
            (0..=ix).rev().find(|&ix| starts(ix) && lines[ix].content < self.head)
        };
        found.map_or(if down { self.text.len() } else { 0 }, |ix| lines[ix].content)
    }

    fn previous(&self, offset: usize) -> usize {
        let ix = self.doc.line_at(offset);
        let line = &self.doc.lines[ix];
        if offset <= line.content {
            return if ix == 0 { line.content } else { self.doc.lines[ix - 1].end };
        }
        let before = &self.text[line.content..offset];
        line.content + before.grapheme_indices(true).next_back().map_or(0, |(ix, _)| ix)
    }

    fn next(&self, offset: usize) -> usize {
        let grapheme = self.text[offset..].graphemes(true).next();
        self.clamp(offset + grapheme.map_or(0, str::len))
    }

    fn previous_word(&self, offset: usize) -> usize {
        let line = &self.doc.lines[self.doc.line_at(offset)];
        if offset <= line.content {
            return self.previous(offset);
        }
        self.text[line.content..offset]
            .split_word_bound_indices()
            .rev()
            .find(|(_, word)| !word.trim().is_empty())
            .map_or(line.content, |(ix, _)| line.content + ix)
    }

    fn next_word(&self, offset: usize) -> usize {
        let line = &self.doc.lines[self.doc.line_at(offset)];
        if offset >= line.end {
            return self.next(offset);
        }
        self.text[offset..line.end]
            .split_word_bound_indices()
            .find(|(_, word)| !word.trim().is_empty())
            .map_or(line.end, |(ix, word)| offset + ix + word.len())
    }

    /// Moves by visual rows, so wrapped lines behave like separate ones: one row, or as many as
    /// it takes to cover `height`.
    // shortcut: images aren't counted, so a page of them moves further; needs the list's item heights.
    fn vertical(&mut self, down: bool, height: Pixels, window: &mut Window) -> usize {
        let mut ix = self.doc.line_at(self.head);
        let mut shaped = self.shape(ix, window);
        let index = shaped.display.to_display(self.head);
        let mut row = shaped.row_of(index);
        let goal_x = *self.goal_x.get_or_insert(shaped.position(index).x);
        let mut moved = px(0.);
        loop {
            let line = ix;
            if down {
                if row + 1 < shaped.rows.len() {
                    row += 1;
                } else if ix + 1 < self.doc.lines.len() {
                    ix += 1;
                    shaped = self.shape(ix, window);
                    row = 0;
                } else {
                    return self.text.len();
                }
            } else if row > 0 {
                row -= 1;
            } else if ix > 0 {
                ix -= 1;
                shaped = self.shape(ix, window);
                row = shaped.rows.len() - 1;
            } else {
                return 0;
            }
            moved += shaped.line_height;
            if ix != line {
                // The space around the line: headings and code blocks have more.
                moved += shaped.height - shaped.line_height * shaped.rows.len() as f32;
            }
            if moved >= height {
                break;
            }
        }
        shaped.display.to_source(shaped.index_in_row(row, goal_x))
    }

    // Editing

    /// Replaces a range as one undo step.
    fn edit(
        &mut self,
        range: Range<usize>,
        new: &str,
        selection: (usize, usize),
        cx: &mut Context<Self>,
    ) {
        if range.is_empty() && new.is_empty() {
            return;
        }
        let edit = Edit {
            at: range.start,
            removed: self.text[range.clone()].to_string(),
            inserted: new.to_string(),
            before: (self.anchor, self.head),
        };
        self.redo.clear();
        let merge = std::mem::replace(&mut self.merge, true);
        match self.undo.last_mut().filter(|_| merge) {
            // Keep typing: one step per word.
            Some(last)
                if edit.removed.is_empty()
                    && last.at + last.inserted.len() == edit.at
                    && !edit.inserted.contains('\n')
                    && (!last.inserted.ends_with(char::is_whitespace)
                        || edit.inserted.starts_with(char::is_whitespace)) =>
            {
                last.inserted.push_str(&edit.inserted);
            }
            // Keep backspacing.
            Some(last)
                if edit.inserted.is_empty()
                    && last.inserted.is_empty()
                    && edit.at + edit.removed.len() == last.at =>
            {
                last.at = edit.at;
                last.removed.insert_str(0, &edit.removed);
            }
            _ => self.undo.push(edit),
        }
        self.replace(range, new, selection, cx);
    }

    /// An edit that never joins the undo steps before or after it.
    fn step(&mut self, range: Range<usize>, new: &str, selection: (usize, usize), cx: &mut Context<Self>) {
        self.merge = false;
        self.edit(range, new, selection, cx);
        self.merge = false;
    }

    fn replace(
        &mut self,
        range: Range<usize>,
        new: &str,
        selection: (usize, usize),
        cx: &mut Context<Self>,
    ) {
        self.list.shaped.clear();
        fonts::ensure(new, cx);
        let first = self.doc.line_at(range.start);
        let last = self.doc.line_at(range.end);
        let removed = self.text[range.clone()].to_string();
        self.text.replace_range(range.clone(), new);
        match self.field {
            Some(_) => self.doc = markdown::plain(&self.text),
            None => markdown::update(&mut self.doc, &self.text, range.start..range.start + new.len(), &removed),
        }
        if let Some(mut run) = self.script_run.take() {
            let overlaps = range.start < run.block.end && range.end > run.block.start;
            if range.end <= run.block.start {
                let delta = new.len() as isize - range.len() as isize;
                run.block = run.block.start.wrapping_add_signed(delta)..run.block.end.wrapping_add_signed(delta);
            }
            // An edit elsewhere can also change which lines Markdown sees as the block.
            if !overlaps && self.script_block(self.doc.line_at(run.block.start)).as_ref() == Some(&run.block) {
                self.script_run = Some(run);
            }
        }
        // Until the recheck, underlines after the edit move with the text, and the ones it touched go.
        let moved = new.len() as isize - range.len() as isize;
        self.mistakes.retain(|mistake| mistake.range.end < range.start || mistake.range.start > range.end);
        for mistake in self.mistakes.iter_mut().filter(|mistake| mistake.range.start > range.end) {
            let at = &mut mistake.range;
            *at = at.start.wrapping_add_signed(moved)..at.end.wrapping_add_signed(moved);
        }
        for found in self.highlights.values_mut() {
            found.retain(|(at, _)| at.end < range.start || at.start > range.end);
            for (at, _) in found.iter_mut().filter(|(at, _)| at.start > range.end) {
                *at = at.start.wrapping_add_signed(moved)..at.end.wrapping_add_signed(moved);
            }
        }
        self.check_grammar(cx);
        let added = new.matches('\n').count();
        if last > first || added > 0 {
            self.list.splice(first + 1, last + 1, added);
            // Keep each cached diagram and its springs with its closing fence.
            let moved = |ix: usize| {
                let to = if ix < first { ix } else if ix >= last { ix - (last - first) + added } else { return None };
                self.doc.lines.get(to)?.diagram.as_ref().map(|_| to)
            };
            for (ix, drawn) in std::mem::take(&mut self.diagrams) {
                match (moved(ix), drawn) {
                    (Some(to), drawn) => _ = self.diagrams.insert(to, drawn),
                    (None, Drawn::Plugin(_, drawing)) => drawing.forget(cx),
                    (None, _) => {}
                }
            }
            self.blocks = self.blocks.drain().filter_map(|(ix, block)| Some((moved(ix)?, block))).collect();
            self.shakes = self.shakes.drain().filter_map(|(ix, shake)| Some((moved(ix)?, shake))).collect();
        }
        self.goal_x = None;
        self.flash = None;
        let merge = self.merge;
        self.select(self.clamp(selection.0), self.clamp(selection.1), cx);
        self.merge = merge;
        self.quiet = true;
        cx.emit(EditorEvent::Changed);
    }

    /// Whether text at `offset` is prose, where `:name:` turns into an emoji: not a field or a code block.
    fn prose(&self, offset: usize) -> bool {
        // shortcut: inline `code` still converts, check the line's tokens if that bites.
        self.field.is_none() && !matches!(self.doc.lines[self.doc.line_at(offset)].block, Block::Code { .. })
    }

    /// Turns a `:name:` that ends at the caret into its emoji, as an undo step of its own.
    fn emojify(&mut self, cx: &mut Context<Self>) {
        let at = self.head;
        let Some(before) = self.text[..at].strip_suffix(':').filter(|_| self.anchor == at && self.prose(at)) else { return };
        let Some((start, emoji)) = shortcode(before).and_then(|(start, name)| Some((start, emojis::get_by_shortcode(name)?.as_str()))) else {
            return;
        };
        let end = start + emoji.len();
        self.step(start..at, emoji, (end, end), cx);
    }

    /// Lists the emoji whose name starts like the `:name` (two letters or more) before the caret, or a word in it does.
    fn pick_emoji(&mut self, cx: &mut Context<Self>) {
        let at = self.head;
        self.picker = None;
        if self.anchor != at || self.marked.is_some() || !self.prose(at) {
            return;
        }
        let Some((start, name)) = shortcode(&self.text[..at]).filter(|(_, name)| name.len() >= 2) else { return };
        let name = name.to_lowercase();
        let rank = |code: &str| match code.find(name.as_str()) {
            Some(0) => Some((0, code.len())),
            Some(ix) if code[..ix].ends_with('_') => Some((1, code.len())),
            _ => None,
        };
        let mut found: Vec<_> = emojis::iter()
            .filter_map(|emoji| emoji.shortcodes().filter_map(|code| Some((rank(code)?, code, emoji.as_str()))).min())
            .collect();
        found.sort_by_key(|(rank, ..)| *rank);
        let choices: Vec<_> = found
            .into_iter()
            .take(8)
            .map(|(_, code, emoji)| Choice { shown: emoji.into(), hint: format!(":{code}:").into(), insert: emoji.into() })
            .collect();
        if !choices.is_empty() {
            fonts::ensure(&choices.iter().map(|choice| choice.insert.as_str()).collect::<String>(), cx);
            self.picker = Some(Picker { start, choices, selected: 0 });
        }
        cx.notify();
    }

    /// Lists the notes whose name fits the `[[link` or `[link](path` being typed before the caret.
    fn pick_note(&mut self, cx: &mut Context<Self>) {
        let at = self.head;
        if self.picker.is_some() || self.anchor != at || self.marked.is_some() || !self.prose(at) {
            return;
        }
        let line = &self.doc.lines[self.doc.line_at(at)];
        let before = &self.text[line.start..at];
        // Whichever link is opened last; `![alt](` is an image and `](http:` a web address, which aren't notes.
        let (open, wiki) = match (before.rfind("[[").map(|ix| ix + 2), before.rfind("](").map(|ix| ix + 2)) {
            (Some(wiki), path) if path.is_none_or(|path| path < wiki) => (wiki, true),
            (_, Some(path)) => (path, false),
            _ => return,
        };
        let typed = &before[open..];
        let image = || before[..open].rfind('[').is_some_and(|ix| before[..ix].ends_with('!'));
        if typed.contains([']', '|', '#']) || !wiki && (typed.contains(['(', ')', ':']) || image()) {
            return;
        }
        let mut found: Vec<_> = self
            .notes
            .iter()
            .filter(|note| wiki || !note.draft)
            .filter_map(|note| Some((palette::fuzzy(typed, &note.name)?.0, note)))
            .collect();
        found.sort_by_key(|(score, _)| -score);
        let choices: Vec<_> = found
            .into_iter()
            .take(8)
            .map(|(_, note)| {
                if !wiki {
                    let insert = format!("{})", notes::relative_link(&self.directory, &note.path));
                    return Choice { shown: note.name.clone().into(), hint: note.folder.clone().into(), insert };
                }
                // A name in more than one folder needs its folder.
                let twins = self.notes.iter().filter(|other| other.name.eq_ignore_ascii_case(&note.name)).count();
                let name = if twins > 1 && !note.folder.is_empty() { format!("{}/{}", note.folder, note.name) } else { note.name.clone() };
                Choice { shown: note.name.clone().into(), hint: note.folder.clone().into(), insert: format!("[[{name}]]") }
            })
            .collect();
        if !choices.is_empty() {
            // A wiki choice brings its own `[[`.
            self.picker = Some(Picker { start: line.start + open - if wiki { 2 } else { 0 }, choices, selected: 0 });
        }
        cx.notify();
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        self.pick_emoji(cx);
        self.pick_note(cx);
    }

    /// Puts the picker's `ix`th choice in place of the `:name` or `[[link`.
    fn take(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.take() else { return };
        let insert = &picker.choices[ix].insert;
        let mut end = self.head;
        if insert.starts_with("[[") && self.text[end..].starts_with("]]") {
            end += 2;
        } else if insert.ends_with(')') && self.text[end..].starts_with(')') {
            end += 1;
        }
        let caret = picker.start + insert.len();
        self.step(picker.start..end, insert, (caret, caret), cx);
    }

    /// The emoji picker, below the caret, or above it near the window's bottom.
    fn render_picker(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (picker, caret) = (self.picker.as_ref()?, self.caret_bounds?);
        let rows = picker.choices.iter().enumerate().map(|(ix, choice)| {
            let selected = ix == picker.selected;
            div()
                .id(ix)
                .flex()
                .gap(px(8.))
                .px(px(8.))
                .rounded(px(5.))
                .text_color(if selected { theme::heading() } else { theme::text() })
                .when(selected, |this| this.bg(theme::selected()))
                .when(!selected, |this| this.hover(|style| style.bg(theme::raised())))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.take(ix, cx);
                }))
                .child(choice.shown.clone())
                .child(div().text_color(theme::muted()).child(choice.hint.clone()))
        });
        let list = div()
            .occlude()
            .min_w(px(180.))
            .p(px(4.))
            .text_size(px(14.))
            .line_height(px(26.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::outline())
            .bg(theme::surface())
            .shadow_lg()
            .children(rows);
        Some(deferred(anchored().position(caret.bottom_left() + point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(list)))
    }

    /// Replaces the selection and puts the caret after the new text.
    fn insert(&mut self, new: &str, cx: &mut Context<Self>) {
        let range = self.selection();
        let caret = range.start + new.len();
        self.edit(range, new, (caret, caret), cx);
    }

    /// Replaces the selection as an undo step of its own.
    pub fn replace_selection(&mut self, new: &str, cx: &mut Context<Self>) {
        self.merge = false;
        self.insert(new, cx);
        self.merge = false;
    }

    fn remove(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let caret = range.start;
        self.edit(range, "", (caret, caret), cx);
    }

    /// Moves or copies the selection to `to` as one undo step and selects it there.
    fn drop_selection(&mut self, to: usize, copy: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        let text = self.text[selection.clone()].to_string();
        if copy {
            self.step(to..to, &text, (to, to + text.len()), cx);
        } else if to < selection.start {
            let new = format!("{text}{}", &self.text[to..selection.start]);
            self.step(to..selection.end, &new, (to, to + text.len()), cx);
        } else {
            let new = format!("{}{text}", &self.text[selection.end..to]);
            self.step(selection.start..to, &new, (to - text.len(), to), cx);
        }
        self.flash = Some((self.selection(), Instant::now()));
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.undo.pop() else { return };
        self.merge = false;
        let range = edit.at..edit.at + edit.inserted.len();
        self.replace(range, &edit.removed, edit.before, cx);
        self.redo.push(edit);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.redo.pop() else { return };
        self.merge = false;
        let caret = edit.at + edit.inserted.len();
        let range = edit.at..edit.at + edit.removed.len();
        self.replace(range, &edit.inserted, (caret, caret), cx);
        self.undo.push(edit);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.selection();
        if !selection.is_empty() {
            return self.remove(selection, cx);
        }
        let line = &self.doc.lines[self.doc.line_at(self.head)];
        if self.head > line.content || line.content == line.start {
            self.remove(self.previous(self.head)..self.head, cx);
            return self.pick(cx);
        }
        // At the start of a list item or quote: step out of it one level at a time.
        match line.marker {
            Some((_, at)) if line.indent > 1 && self.outdent_width(line, at) > 0 => {
                self.shift_lines(false, cx)
            }
            Some((_, at)) => self.remove(at..line.content, cx),
            None => self.remove(line.start..line.content, cx),
        }
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.selection();
        if selection.is_empty() {
            self.remove(self.head..self.next(self.head), cx)
        } else {
            self.remove(selection, cx)
        }
    }

    fn delete_word(&mut self, _: &DeleteWord, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.previous_word(self.head);
        if !self.selection().is_empty() || start >= self.head || self.text[start..self.head].contains('\n') {
            return self.backspace(&Backspace, window, cx);
        }
        self.remove(start..self.head, cx)
    }

    fn delete_next_word(&mut self, _: &DeleteNextWord, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.next_word(self.head);
        if !self.selection().is_empty() || end <= self.head || self.text[self.head..end].contains('\n') {
            return self.delete(&Delete, window, cx);
        }
        self.remove(self.head..end, cx)
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.picker {
            return self.take(picker.selected, cx);
        }
        if let Some(lines) = self.table_at_caret() {
            let last = &self.doc.lines[lines.end - 1];
            let on_last = self.doc.line_at(self.head) == lines.end - 1 && lines.len() > 2;
            if on_last && table::cells(&self.text[last.start..last.end]).iter().all(String::is_empty) {
                // Enter on an empty last row leaves the table, as it leaves a list.
                let (start, end) = (self.doc.lines[lines.end - 2].end, last.end);
                return self.step(start..end, "\n\n", (start + 2, start + 2), cx);
            }
            return self.edit_table(lines, cx, |table, (row, column)| {
                table.rows.insert(*row + 1, table.empty_row());
                (*row, *column) = (*row + 1, 0);
            });
        }
        let selection = self.selection();
        let ix = self.doc.line_at(selection.start);
        let line = &self.doc.lines[ix];
        let prefix = &self.text[line.start..line.content];
        let mut new = String::from("\n");
        match line.block {
            Block::Code { first, .. } => {
                let body = &self.text[line.content..selection.start.max(line.content)];
                match line.marker {
                    Some(_) => new.push_str(&" ".repeat(prefix.len())),
                    None => new.push_str(prefix),
                }
                let mut indent = body[..body.len() - body.trim_start().len()].to_string();
                let opener = &self.doc.lines[self.code_opener(ix)];
                if !first && opener.script.as_ref().is_some_and(|script| script.language == Language::Python) {
                    // shortcut: a `:` inside a trailing comment or string also indents, upgrade with a tokenizer if it bites.
                    let code = body.trim();
                    let keyword = code.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
                    if code.ends_with(':') {
                        indent.push_str("    ");
                    } else if ["return", "pass", "break", "continue", "raise"].contains(&keyword) {
                        let spaces = indent.len() - indent.trim_end_matches(' ').len();
                        indent.truncate(indent.len() - spaces.min(4));
                    }
                }
                new.push_str(&indent);
                // Close a fence as soon as it is opened, or the rest of the note turns into code.
                let fence: String = body.trim_start().chars().take_while(|c| "`~".contains(*c)).collect();
                let last = self.doc.lines[ix..]
                    .iter()
                    .find(|line| matches!(line.block, Block::Code { last: true, .. }))
                    .unwrap_or(line);
                let closed = last.start > line.start
                    && self.text[last.start..last.end].trim_end().ends_with(&fence);
                if first && fence.len() >= 3 && !closed && selection.end == line.end {
                    let caret = selection.start + new.len();
                    let close = format!("{new}{new}{fence}");
                    return self.edit(selection, &close, (caret, caret), cx);
                }
            }
            _ if !prefix.is_empty() && line.content == line.end && selection.is_empty() => {
                // Without a blank line, what follows would still belong to the list or quote.
                let range = line.start..line.end;
                let blank = ix == 0 || self.doc.lines[ix - 1].content == self.doc.lines[ix - 1].end;
                let (new, caret) = if blank { ("", range.start) } else { ("\n", range.start + 1) };
                return self.edit(range, new, (caret, caret), cx);
            }
            _ => match line.marker {
                Some((marker, at)) => {
                    new.push_str(&self.text[line.start..at]);
                    let marker_text = &self.text[at..line.content];
                    let digits = marker_text.bytes().take_while(u8::is_ascii_digit).count();
                    if let Ok(number) = marker_text[..digits].parse::<u64>() {
                        new.push_str(&(number + 1).to_string());
                    }
                    let rest = &marker_text[digits..];
                    if let Marker::Task(_) = marker {
                        new.push_str(&rest.replace("[x]", "[ ]").replace("[X]", "[ ]"));
                    } else {
                        new.push_str(rest);
                    }
                }
                None => new.push_str(prefix),
            },
        }
        self.insert(&new, cx);
        self.suggest(cx);
    }

    fn outdent_width(&self, line: &Line, at: usize) -> usize {
        let before = &self.text[line.start..at];
        if before.ends_with('\t') {
            return 1;
        }
        (before.len() - before.trim_end_matches(' ').len()).min(4)
    }

    /// Indents or outdents the selected lines: list items by level, others by leading space.
    fn shift_lines(&mut self, deeper: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        let first = self.doc.line_at(selection.start);
        let last = self.doc.line_at(selection.end);
        // A list item can only go one level below the item above it.
        let allowed = first > 0 && self.doc.lines[first - 1].indent >= self.doc.lines[first].indent;
        if deeper && self.doc.lines[first].marker.is_some() && !allowed {
            return;
        }
        let changes = self.doc.lines[first..=last]
            .iter()
            .filter(|line| line.start < line.end)
            .map(|line| {
                let at = line.marker.map_or(line.start, |(_, at)| at);
                if deeper {
                    return (at..at, "    ".to_string());
                }
                if line.marker.is_some() {
                    return (at - self.outdent_width(line, at)..at, String::new());
                }
                let text = &self.text[line.start..line.end];
                let spaces = text.len() - text.trim_start_matches(' ').len();
                let width = if text.starts_with('\t') { 1 } else { spaces.min(4) };
                (at..at + width, String::new())
            })
            .collect();
        self.rewrite(changes, cx);
    }

    /// Applies replacements, given in order, as one undo step. The selection stays on its text.
    pub fn rewrite(&mut self, changes: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        let (Some(first), Some(last)) = (changes.first(), changes.last()) else { return };
        let range = first.0.start..last.0.end;
        let mut new = String::new();
        let mut pos = range.start;
        for (old, text) in &changes {
            new.push_str(&self.text[pos..old.start]);
            new.push_str(text);
            pos = old.end;
        }
        if new == self.text[range.clone()] {
            return;
        }
        let moved = |offset: usize| {
            let (mut removed, mut added) = (0, 0);
            for (old, text) in changes.iter().filter(|(old, _)| old.start <= offset) {
                removed += old.end.min(offset) - old.start;
                added += text.len();
            }
            offset - removed + added
        };
        self.step(range, &new, (moved(self.anchor), moved(self.head)), cx);
    }

    /// Indices of the lines the selection touches, and the text they span.
    fn selected_lines(&self) -> (Range<usize>, Range<usize>) {
        let selection = self.selection();
        let (first, last) = (self.doc.line_at(selection.start), self.doc.line_at(selection.end));
        (first..last + 1, self.doc.lines[first].start..self.doc.lines[last].end)
    }

    fn turn_into(&mut self, action: &TurnInto, _: &mut Window, cx: &mut Context<Self>) {
        let (selected, _) = self.selected_lines();
        let single = selected.len() == 1;
        let lines: Vec<&Line> = self.doc.lines[selected]
            .iter()
            .filter(|line| match line.block {
                Block::Text | Block::Heading(_) => {
                    single || action.0 == Kind::Quote || line.content < line.end
                }
                _ => action.0 == Kind::Quote,
            })
            .collect();
        // The `## ` at the start of a line's content.
        let hashes = |line: &Line| {
            let text = &self.text[line.content..line.end];
            let level = text.len() - text.trim_start_matches('#').len();
            let heading = (1..=6).contains(&level) && text[level..].starts_with(' ');
            if heading { level + 1 } else { 0 }
        };
        let is = |line: &Line| match (action.0, line.marker) {
            (Kind::Paragraph, _) => false,
            (Kind::Heading(level), _) => hashes(line) == level as usize + 1,
            (Kind::Bullets, Some((Marker::Bullet, _)))
            | (Kind::Numbers, Some((Marker::Number(_), _)))
            | (Kind::Tasks, Some((Marker::Task(_), _))) => true,
            (Kind::Quote, _) => line.quotes > 0,
            _ => false,
        };
        let undo = lines.iter().all(|line| is(line));
        let mut counts = Vec::new();
        let changes = lines
            .iter()
            .map(|line| {
                let syntax = line.marker.map_or(line.content, |(_, at)| at)..line.content;
                match action.0 {
                    Kind::Paragraph => (line.start..line.content + hashes(line), String::new()),
                    Kind::Heading(level) => {
                        let new = if undo { String::new() } else { "#".repeat(level.into()) + " " };
                        (line.content..line.content + hashes(line), new)
                    }
                    Kind::Quote if undo => {
                        let text = &self.text[line.start..line.end];
                        // Continuation lines of a quote don't need a `>`.
                        let at = text.find('>').filter(|at| line.start + at < line.content);
                        let start = line.start + at.unwrap_or(0);
                        let width = at.map_or(0, |at| 1 + text[at + 1..].starts_with(' ') as usize);
                        (start..start + width, String::new())
                    }
                    Kind::Quote => (line.start..line.start, "> ".into()),
                    _ if undo => (syntax, String::new()),
                    Kind::Bullets => (syntax, "- ".into()),
                    Kind::Tasks => (syntax, "- [ ] ".into()),
                    Kind::Numbers => {
                        let depth = line.indent.max(1);
                        counts.resize(depth, 0);
                        counts[depth - 1] += 1;
                        (syntax, format!("{}. ", counts[depth - 1]))
                    }
                }
            })
            .collect();
        self.rewrite(changes, cx);
    }

    fn toggle_tasks(&mut self, _: &ToggleTask, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.doc.line_at(self.head);
        if matches!(self.doc.lines[ix].block, Block::Code { .. }) {
            let opener = self.code_opener(ix);
            if self.doc.lines[opener].script.is_some() {
                return self.run_script(opener, cx);
            }
        }
        if let Some((Marker::Task(_), _)) = self.doc.lines[ix].marker {
            self.toggle_task(ix, cx);
        } else {
            self.turn_into(&TurnInto(Kind::Tasks), window, cx);
        }
    }

    fn move_lines(&mut self, action: &MoveLines, _: &mut Window, cx: &mut Context<Self>) {
        let (lines, block) = self.selected_lines();
        if if action.down { lines.end == self.doc.lines.len() } else { lines.start == 0 } {
            return;
        }
        let other = &self.doc.lines[if action.down { lines.end } else { lines.start - 1 }];
        let other = other.start..other.end;
        let (moved, passed) = (&self.text[block.clone()], &self.text[other.clone()]);
        let distance = passed.len() + 1;
        let (new, selection) = if action.down {
            (format!("{passed}\n{moved}"), (self.anchor + distance, self.head + distance))
        } else {
            (format!("{moved}\n{passed}"), (self.anchor - distance, self.head - distance))
        };
        self.step(block.start.min(other.start)..block.end.max(other.end), &new, selection, cx);
    }

    fn duplicate_lines(&mut self, _: &DuplicateLines, _: &mut Window, cx: &mut Context<Self>) {
        let (_, block) = self.selected_lines();
        let new = format!("\n{}", &self.text[block.clone()]);
        let selection = (self.anchor + new.len(), self.head + new.len());
        self.step(block.end..block.end, &new, selection, cx);
    }

    fn delete_lines(&mut self, _: &DeleteLines, _: &mut Window, cx: &mut Context<Self>) {
        let (_, mut range) = self.selected_lines();
        if range.end < self.text.len() {
            range.end += 1;
        } else if range.start > 0 {
            range.start -= 1;
        }
        self.step(range.clone(), "", (range.start, range.start), cx);
    }

    fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.picker {
            return self.take(picker.selected, cx);
        }
        if let Some((at, text)) = self.suggestion.take() {
            complete::outcome(true);
            let end = at + text.len();
            return self.step(at..at, &text, (end, end), cx);
        }
        if let Some(lines) = self.table_at_caret() {
            return self.edit_table(lines, cx, |table, (row, column)| {
                if *column + 1 < table.columns() {
                    *column += 1;
                } else {
                    if *row + 1 == table.rows.len() {
                        table.rows.push(table.empty_row());
                    }
                    (*row, *column) = (*row + 1, 0);
                }
            });
        }
        let selection = self.selection();
        let line = &self.doc.lines[self.doc.line_at(selection.start)];
        if line.marker.is_some() || selection.end > line.end {
            self.shift_lines(true, cx);
        } else if matches!(line.block, Block::Code { .. }) {
            self.insert("    ", cx);
        } else {
            self.insert("\t", cx);
        }
    }

    fn outdent(&mut self, _: &Outdent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(lines) = self.table_at_caret() {
            return self.edit_table(lines, cx, |table, (row, column)| {
                if *column > 0 {
                    *column -= 1;
                } else if *row > 0 {
                    (*row, *column) = (*row - 1, table.columns() - 1);
                }
            });
        }
        self.shift_lines(false, cx);
    }

    /// The lines of the table the caret is in, when the selection stays on one of its lines. Tables
    /// in lists and quotes are left to the usual keys.
    fn table_at_caret(&self) -> Option<Range<usize>> {
        let selection = self.selection();
        let ix = self.doc.line_at(selection.start);
        let is_table = |line: &Line| matches!(line.block, Block::Table { .. }) && line.quotes == 0 && line.indent == 0;
        if !is_table(&self.doc.lines[ix]) || self.doc.line_at(selection.end) != ix {
            return None;
        }
        let lines = &self.doc.lines;
        let first = (0..=ix).rev().find(|&i| matches!(lines[i].block, Block::Table { header: true, .. }))?;
        let end = (ix + 1..lines.len()).find(|&i| !matches!(lines[i].block, Block::Table { header: false, .. })).unwrap_or(lines.len());
        lines[first..end].iter().all(is_table).then_some(first..end)
    }

    /// Changes the table on `lines` as one undo step and lines it up. `change` gets the table and the
    /// caret's row and column, which it may move; the caret ends after that cell's text.
    fn edit_table(&mut self, lines: Range<usize>, cx: &mut Context<Self>, change: impl FnOnce(&mut Table, &mut (usize, usize))) {
        let range = self.doc.lines[lines.start].start..self.doc.lines[lines.end - 1].end;
        let source: Vec<&str> = self.text[range.clone()].split('\n').collect();
        let mut table = table::parse(&source);
        let line = &self.doc.lines[self.doc.line_at(self.head)];
        let row = match self.doc.line_at(self.head) - lines.start {
            0 | 1 => 0,
            row => row - 1,
        };
        let column = table::cell_at(&self.text[line.start..line.end], self.head - line.start).min(table.columns() - 1);
        let mut at = (row, column);
        change(&mut table, &mut at);
        let (row, column) = (at.0.min(table.rows.len() - 1), at.1.min(table.columns() - 1));
        let (text, starts) = table.write();
        let caret = range.start + starts[row][column] + table.rows[row][column].len();
        // Moving between cells isn't a change to undo.
        if self.text[range.clone()] == text {
            return self.select(caret, caret, cx);
        }
        self.step(range, &text, (caret, caret), cx);
    }

    fn change_table(&mut self, action: &EditTable, _: &mut Window, cx: &mut Context<Self>) {
        let Some(lines) = self.table_at_caret() else {
            return cx.emit(EditorEvent::Failed("Put the caret in a table first".into()));
        };
        self.edit_table(lines, cx, |table, (row, column)| match action.0 {
            TableChange::AddRow => {
                table.rows.insert(*row + 1, table.empty_row());
                (*row, *column) = (*row + 1, 0);
            }
            TableChange::AddColumn => {
                table.insert_column(*column + 1);
                *column += 1;
            }
            // The header stays: a table needs one.
            TableChange::DeleteRow if *row > 0 => {
                table.rows.remove(*row);
            }
            TableChange::DeleteColumn if table.columns() > 1 => table.remove_column(*column),
            TableChange::DeleteRow | TableChange::DeleteColumn => {}
        });
    }

    /// Starts a table of two columns below the caret's line, with the first heading selected.
    fn insert_table(&mut self, _: &InsertTable, _: &mut Window, cx: &mut Context<Self>) {
        // Below the table if the caret is in one: inside, its rows would become the new one's.
        let last = self.table_at_caret().map_or(self.doc.line_at(self.head), |lines| lines.end - 1);
        let line = &self.doc.lines[last];
        let empty = self.text[line.start..line.end].trim().is_empty();
        let after = self.doc.lines.get(last + 1).is_some_and(|next| !self.text[next.start..next.end].trim().is_empty());
        let after = if after { "\n" } else { "" };
        let at = if empty { line.start..line.end } else { line.end..line.end };
        let before = if empty { "" } else { "\n\n" };
        let (text, starts) = table::parse(&["| Column 1 | Column 2 |", "|-|-|", "| | |"]).write();
        let start = at.start + before.len() + starts[0][0];
        self.step(at, &format!("{before}{text}{after}"), (start, start + "Column 1".len()), cx);
    }

    fn format(&mut self, format: &Format, _: &mut Window, cx: &mut Context<Self>) {
        let mark = format.0;
        let range = self.selection();
        let inner = self.text[range.clone()].to_string();
        let before = &self.text[..range.start];
        let after = &self.text[range.end..];
        let delimiter = &mark[..1];
        let around = (before.len() - before.trim_end_matches(delimiter).len())
            .min(after.len() - after.trim_start_matches(delimiter).len());
        let wrapped = match mark {
            "*" => around == 1 || around == 3, // two would be bold
            _ => around >= mark.len(),
        };
        let (range, start, new) = if wrapped {
            (range.start - mark.len()..range.end + mark.len(), range.start - mark.len(), inner.clone())
        } else {
            (range.clone(), range.start + mark.len(), format!("{mark}{inner}{mark}"))
        };
        let end = start + inner.len();
        let selection = if self.anchor > self.head { (end, start) } else { (start, end) };
        self.merge = false;
        self.edit(range, &new, selection, cx);
    }

    fn insert_link(&mut self, _: &InsertLink, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.selection();
        let inner = &self.text[range.clone()];
        let caret = if inner.is_empty() { range.start + 1 } else { range.end + 3 };
        let new = format!("[{inner}]()");
        self.edit(range, &new, (caret, caret), cx);
        // The caret is in the `()` when text was selected: offer notes to link to.
        self.pick(cx);
    }

    fn toggle_task(&mut self, ix: usize, cx: &mut Context<Self>) {
        let line = &self.doc.lines[ix];
        let Some((Marker::Task(done), _)) = line.marker else { return };
        let mark = line.content - 3..line.content - 2;
        let (selection, reveal) = ((self.anchor, self.head), self.reveal.clone());
        self.step(mark, if done { " " } else { "x" }, selection, cx);
        self.reveal = reveal;
        self.autoscroll = false;
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select(0, self.text.len(), cx);
        self.autoscroll = false;
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.selection();
        if !selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[selection].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(&Copy, window, cx);
        self.merge = false;
        self.remove(self.selection(), cx);
    }

    /// Saves an image next to the note and links it at the caret. An identical file of that name is reused.
    fn add_image(&mut self, name: &str, bytes: &[u8], cx: &mut Context<Self>) {
        let path = self.directory.join(name);
        let saved = if fs::read(&path).is_ok_and(|existing| existing == bytes) {
            Ok(())
        } else {
            // `create_new`: never overwrite a different file that has the same name.
            fs::File::create_new(&path).and_then(|mut file| file.write_all(bytes))
        };
        match saved {
            Ok(()) => {
                let link = name.replace(' ', "%20");
                let at = self.selection().start;
                self.replace_selection(&format!("![]({link})"), cx);
                if theme::captions() {
                    self.describe(link, at, bytes.to_vec(), cx);
                }
            }
            Err(error) => cx.emit(EditorEvent::Failed(format!("Can't save the image “{name}”: {error}"))),
        }
    }

    /// Fills in the alt text of the `![](link)` nearest to `near` once the image is described,
    /// unless that link is gone by then.
    fn describe(&mut self, link: String, near: usize, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        self.describing.push(link.clone());
        // Waits for the model if it is still downloading.
        let download = caption::download(cx);
        let caption = cx.background_spawn(async move {
            download.await.map_err(std::io::Error::other)?;
            caption::describe(&bytes)
        });
        cx.spawn(async move |this, cx| {
            let caption = caption.await;
            this.update(cx, |this, cx| {
                // One entry per request, so the same image described twice keeps its label until both finish.
                if let Some(ix) = this.describing.iter().position(|target| *target == link) {
                    this.describing.swap_remove(ix);
                }
                cx.notify();
                match caption {
                    Ok(caption) => {
                        let link = format!("![]({link})");
                        let found = this.text.match_indices(&link).map(|(at, _)| at).min_by_key(|at| at.abs_diff(near));
                        let Some(at) = found.filter(|_| this.directory == directory) else { return };
                        let at = at + 2;
                        let alt: String = caption.trim_end_matches('.').chars().filter(|c| !"[]\\".contains(*c)).collect();
                        let shift = |offset: usize| if offset >= at { offset + alt.len() } else { offset };
                        this.step(at..at, &alt, (shift(this.anchor), shift(this.head)), cx);
                        this.autoscroll = false;
                    }
                    Err(error) => cx.emit(EditorEvent::Failed(format!("Can't describe the image: {error}"))),
                }
            })
            .ok();
        })
        .detach();
    }

    fn insert_image(&mut self, _: &InsertImage, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Insert image".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update(cx, |this, cx| {
                let path = match answer {
                    Ok(paths) => paths.into_iter().flatten().next(),
                    Err(error) => {
                        cx.emit(EditorEvent::Failed(format!("Can't show the file dialog: {error}")));
                        None
                    }
                };
                let Some(path) = path else { return };
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match fs::read(&path) {
                    Ok(bytes) => this.add_image(&name, &bytes, cx),
                    Err(error) => cx.emit(EditorEvent::Failed(format!("Can't read “{name}”: {error}"))),
                }
            })
            .ok();
        })
        .detach();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        let image = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        });
        if let Some(image) = image.filter(|_| self.field.is_none()) {
            let millis = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
            let extension = image.format.mime_type().trim_start_matches("image/").trim_end_matches("+xml");
            self.add_image(&format!("pasted-{millis}.{extension}"), &image.bytes, cx);
        } else if let Some(text) = item.text() {
            let line_break = if self.field.is_some() { " " } else { "\n" };
            self.replace_selection(&text.replace("\r\n", "\n").replace('\n', line_break), cx);
        }
    }

    /// Copies dropped image files beside the note and links them where they were dropped.
    fn drop_files(&mut self, paths: &[PathBuf], position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.field.is_some() {
            return;
        }
        let (offset, _) = self.offset_at(position, window);
        self.select(offset, offset, cx);
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let svg = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
            if !svg && image::ImageFormat::from_path(path).is_err() {
                cx.emit(EditorEvent::Failed(format!("“{name}” isn't an image")));
                continue;
            }
            match fs::read(path) {
                Ok(bytes) => self.add_image(&name, &bytes, cx),
                Err(error) => cx.emit(EditorEvent::Failed(format!("Can't read “{name}”: {error}"))),
            }
        }
    }

    fn line_start(&self, offset: usize) -> usize {
        self.doc.lines[self.doc.line_at(offset)].start
    }

    /// Moves an image's markdown onto its own line before the line starting at `to`, or at the end, as one undo step.
    /// An image alone on its line takes the line with it. Dropped on its own line, it's a click, which
    /// selects the image's markdown: shown for editing, and removed by Delete.
    fn move_image(&mut self, image: Range<usize>, to: usize, cx: &mut Context<Self>) {
        let line = &self.doc.lines[self.doc.line_at(image.start)];
        let from = match line.start == image.start && line.end == image.end {
            true if image.end < self.text.len() => image.start..image.end + 1,
            true if image.start > 0 => image.start - 1..image.end, // the last line
            _ => image.clone(),
        };
        if (line.start..=from.end).contains(&to) {
            self.select(image.start, image.end, cx);
            self.autoscroll = false;
            return;
        }
        let markdown = match to == self.text.len() && !self.text.ends_with('\n') {
            true => format!("\n{}", &self.text[image]),
            false => format!("{}\n", &self.text[image]),
        };
        // The caret goes after the image so its syntax stays hidden.
        if to < from.start {
            let new = format!("{markdown}{}", &self.text[to..from.start]);
            self.step(to..from.end, &new, (to + markdown.len(), to + markdown.len()), cx);
        } else {
            let new = format!("{}{markdown}", &self.text[from.end..to]);
            let caret = to - from.len() + markdown.len();
            self.step(from.start..to, &new, (caret, caret), cx);
        }
    }

    /// Writes an image's width into its alt text as `|300`, as one undo step.
    fn set_width(&mut self, line: usize, image: usize, width: Pixels, cx: &mut Context<Self>) {
        let Some(image) = self.doc.lines.get(line).and_then(|line| line.images.get(image)) else { return };
        let range = image.width_range.clone();
        let new = format!("|{}", (f32::from(width) / theme::zoom()).round());
        let shift = |offset: usize| if offset >= range.end { offset + new.len() - range.len() } else { offset };
        self.step(range.clone(), &new, (shift(self.anchor), shift(self.head)), cx);
        self.autoscroll = false;
    }

    // Mouse

    /// The source offset nearest to a point, and whether the point is on the text itself.
    fn offset_at(&self, position: Point<Pixels>, window: &mut Window) -> (usize, bool) {
        let viewport = self.list.bounds;
        let first = self.list.first();
        let mut found = None;
        for ix in first..self.doc.lines.len() {
            let Some(bounds) = self.list.bounds_for_item(ix) else { break };
            found = Some((ix, bounds));
            if bounds.bottom() > position.y {
                break;
            }
        }
        let Some((ix, bounds)) = found else { return (self.head, false) };
        let shaped = self.shape(ix, window);
        let column = self.column(window);
        let local = position - bounds.origin - point((viewport.size.width - column) / 2., px(0.));
        let row = shaped.row_at(local.y);
        let index = shaped.index_in_row(row, local.x);
        let row_width = shaped.x(shaped.row_end(row)) - shaped.x(shaped.rows[row]);
        let inside = (px(0.)..=row_width).contains(&(local.x - shaped.origin.x))
            && (px(0.)..shaped.line_height * shaped.rows.len() as f32)
                .contains(&(local.y - shaped.origin.y));
        (shaped.display.to_source(index), inside)
    }

    /// The link under the mouse. Links being edited only open with the modifier held.
    fn link_at(&self, position: Point<Pixels>, modifiers: Modifiers, window: &mut Window) -> Option<usize> {
        let (offset, true) = self.offset_at(position, window) else { return None };
        self.doc.links.iter().position(|link| {
            let editing = self.reveal.as_ref().is_some_and(|reveal| {
                reveal.start <= link.range.end && reveal.end >= link.range.start
            });
            (link.range.start..=link.range.end).contains(&offset) && (!editing || modifiers.secondary())
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_swipe();
        self.coast = None;
        window.focus(&self.focus);
        let (offset, on_text) = self.offset_at(event.position, window);
        let selection = self.selection();
        if event.click_count == 1 && !event.modifiers.shift && on_text && selection.contains(&offset) {
            let before = (self.anchor, self.head);
            self.drag = Some(Drag { before, link: None, over: offset, moving: true, image: None });
            return;
        }
        let link = self
            .link_at(event.position, event.modifiers, window)
            .filter(|_| event.click_count == 1 && !event.modifiers.shift);
        self.drag = Some(Drag { before: (self.anchor, self.head), link, over: offset, moving: false, image: None });
        self.goal_x = None;
        let line = &self.doc.lines[self.doc.line_at(offset)];
        match event.click_count {
            2 => {
                let word = self.text[line.content..line.end]
                    .split_word_bound_indices()
                    .map(|(ix, word)| line.content + ix..line.content + ix + word.len())
                    .find(|word| offset < word.end)
                    .unwrap_or(offset..offset);
                self.select(word.start, word.end, cx);
            }
            3 => self.select(line.content, line.end, cx),
            _ if event.modifiers.shift => self.select(self.anchor, offset, cx),
            _ => self.select(offset, offset, cx),
        }
        self.autoscroll = false;
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(shaking) = &mut self.shaking {
            let moved = event.position - shaking.from;
            shaking.moved |= moved.x.abs() + moved.y.abs() > px(3.);
            let to = shaking.start + point(f32::from(moved.x), f32::from(moved.y)) * (1. / shaking.scale);
            if let Some(shake) = self.shakes.get_mut(&shaking.line) {
                shake.drag_to(to);
            }
            return cx.notify();
        }
        let column = self.column(window);
        if let Some(resize) = &mut self.resize {
            resize.width = (event.position.x - resize.from).clamp(px(32.), column);
            return cx.notify();
        }
        if let Some(drag) = &self.drag {
            let (mut offset, _) = self.offset_at(event.position, window);
            // An image lands before the line under the mouse, or after it from the line's lower half.
            if drag.image.is_some() {
                let ix = self.doc.line_at(offset);
                let next = self.doc.lines.get(ix + 1);
                let padding = if next.is_none() && self.field.is_none() { px(BOTTOM) } else { px(0.) };
                let below = self.list.bounds_for_item(ix).is_some_and(|line| {
                    event.position.y > line.top() + (line.size.height - padding) / 2.
                });
                offset = match (below, next) {
                    (false, _) => self.doc.lines[ix].start,
                    (true, Some(next)) => next.start,
                    (true, None) => self.text.len(),
                };
            }
            if let Some(drag) = self.drag.as_mut().filter(|drag| drag.over != offset) {
                drag.over = offset;
                if drag.moving {
                    cx.notify();
                } else {
                    self.select(self.anchor, offset, cx);
                }
            }
            return;
        }
        let over_link = self.link_at(event.position, event.modifiers, window).is_some();
        if over_link != self.over_link {
            self.over_link = over_link;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(shaking) = self.shaking.take() {
            let Some(shake) = self.shakes.get_mut(&shaking.line) else { return };
            shake.release();
            let layout = shake.layout();
            let Some((first, last)) = self.diagram_block(shaking.line) else { return };
            if shaking.moved {
                return self.save_layout(first, last, &layout, cx);
            }
            // Clicking a box of a diagram whose source is hidden shows the source.
            if self.collapsed(first, last) {
                let at = self.doc.lines[(first + 1).min(last)].start;
                self.select(at, at, cx);
            }
            return cx.notify();
        }
        if self.thumb_drag.take().is_some() {
            return cx.notify();
        }
        if let Some(resize) = self.resize.take() {
            return self.set_width(resize.line, resize.image, resize.width, cx);
        }
        let Some(drag) = self.drag.take() else { return };
        if let Some(image) = drag.image {
            return self.move_image(image, drag.over, cx);
        }
        if drag.moving {
            let to = self.clamp(drag.over);
            let selection = self.selection();
            // Dropped where it came from: a plain click, which collapses the selection.
            if (selection.start..=selection.end).contains(&to) {
                return self.select(to, to, cx);
            }
            let copy = if cfg!(target_os = "macos") { event.modifiers.alt } else { event.modifiers.control };
            return self.drop_selection(to, copy, cx);
        }
        if let Some(link) = drag.link.filter(|_| self.anchor == self.head) {
            (self.anchor, self.head) = drag.before;
            let link = &self.doc.links[link];
            // A footnote leads to where it's written out.
            if link.target.starts_with("[^") && link.target.ends_with("]:") {
                let found = self.text.match_indices(&link.target).find(|(ix, _)| *ix == 0 || self.text.as_bytes()[ix - 1] == b'\n');
                if let Some((ix, _)) = found {
                    let end = self.doc.lines[self.doc.line_at(ix)].end;
                    return self.show(ix..end, cx);
                }
            } else {
                cx.emit(EditorEvent::OpenLink { target: link.target.clone(), wiki: link.wiki });
            }
        } else {
            self.reveal = Some(self.selection());
        }
        cx.notify();
    }

    // Layout

    fn column(&self, window: &Window) -> Pixels {
        if let Some(width) = self.field {
            return px(width);
        }
        (window.viewport_size().width - px(self.inset) - px(GUTTER) * 2.).clamp(px(120.), px(COLUMN))
    }

    /// The outer quote is one panel even when the quote depth changes inside it.
    fn quote_edges(&self, ix: usize) -> (bool, bool) {
        let lines = &self.doc.lines;
        (
            ix == 0 || lines[ix - 1].quotes == 0,
            ix + 1 == lines.len() || lines[ix + 1].quotes == 0,
        )
    }

    fn metrics(&self, ix: usize, empty: bool) -> (f32, f32, f32, f32) {
        let line = &self.doc.lines[ix];
        let (font_size, mut line_height, mut above, mut below) = match line.block {
            Block::Heading(1) => (36., 46., 20., 6.),
            Block::Heading(2) => (26., 35., 15., 3.),
            Block::Heading(3) => (21., 30., 12., 2.),
            Block::Heading(4) => (18., 28., 10., 2.),
            Block::Heading(_) => (16., 27., 8., 0.),
            Block::Code { first, last } => {
                // A hidden fence needs only a little space. A blank line of code keeps its full height.
                let hidden = empty && line.content < line.end && (first || last);
                let height = if hidden { 3. } else { 23. };
                (14., height, if first { CODE_PADDING } else { 0. }, if last { CODE_PADDING } else { 0. })
            }
            Block::Table { divider: true, .. } if empty => (14., 1., 0., 0.),
            Block::Table { .. } => (14., 34., 0., 0.),
            _ => (16., 27., 0., 0.),
        };
        if ix == 0 && self.field.is_none() {
            above = TOP;
        }
        if line.quotes > 0 {
            let (first, last) = self.quote_edges(ix);
            if first {
                above += QUOTE_PADDING;
            }
            if last {
                below += QUOTE_PADDING;
            }
        }
        if empty && !line.images.is_empty() {
            line_height = 8.;
        } else if empty && line.start == line.end && line.block == Block::Text && self.field.is_none() && ix > 0 {
            line_height = 17.; // blank lines separate paragraphs
        }
        (font_size, line_height, above, below)
    }

    fn shape(&self, ix: usize, window: &mut Window) -> Shaped {
        let line = &self.doc.lines[ix];
        let display = line.display(&self.text, self.reveal.as_ref());
        let empty = display.text.is_empty();
        let (font_size, line_height, above, below) = self.metrics(ix, empty);
        let finished = matches!(line.marker, Some((Marker::Task(true), _)));
        let mono = matches!(line.block, Block::Code { .. } | Block::Table { .. });
        let heading = matches!(line.block, Block::Heading(_));
        let header = matches!(line.block, Block::Table { header: true, .. });
        let mut code = Vec::new();
        let mut end = 0;
        let runs: Vec<TextRun> = line
            .runs(&display)
            .into_iter()
            .map(|(len, style)| {
                if style.code && !mono {
                    code.push(end..end + len);
                }
                end += len;
                let mut font = font(if mono || style.code {
                    fonts::MONO
                } else if heading && !style.italic {
                    fonts::DISPLAY
                } else {
                    fonts::TEXT
                });
                if mono || style.code {
                    font.features = FontFeatures::disable_ligatures();
                }
                if style.bold || heading || header {
                    font.weight = FontWeight::SEMIBOLD;
                }
                if style.italic {
                    font.style = FontStyle::Italic;
                }
                let color = if style.muted || finished || line.block == Block::Heading(6) {
                    theme::muted()
                } else if let Some(token) = style.syntax {
                    match token {
                        Token::Keyword => theme::accent(),
                        Token::String | Token::Number => theme::code(),
                        Token::Comment => theme::muted(),
                    }
                } else if style.link || style.tag {
                    theme::accent()
                } else if style.math || style.code {
                    theme::code()
                } else if heading || header || style.bold {
                    theme::heading()
                } else if line.quotes > 0 {
                    theme::soft()
                } else {
                    theme::text()
                };
                TextRun {
                    len,
                    font,
                    color: color.into(),
                    background_color: None,
                    underline: (style.link && !style.muted).then(|| UnderlineStyle {
                        thickness: px(1.),
                        color: Some(theme::accent_line().into()),
                        wavy: false,
                    }),
                    strikethrough: (style.strike || finished && !style.muted).then(|| StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(theme::muted().into()),
                    }),
                }
            })
            .collect();
        let inset = match line.block {
            // A field has no margin for the caret to stick out into.
            _ if self.field.is_some() => px(2.),
            Block::Code { .. } | Block::Table { .. } => px(CODE_INSET),
            _ => px(0.),
        };
        let top = px(above);
        let x = px(QUOTE) * line.quotes as f32 + px(INDENT) * line.indent as f32 + inset;
        let right = if line.quotes > 0 { px(QUOTE) } else { px(0.) };
        let width = self.column(window) - x - inset - right;
        let width = if line.script.is_some() { (width - px(RUN_WIDTH)).max(px(16.)) } else { width.max(px(60.)) };
        // The suggestion is laid out as part of the line, after its end, so it wraps with it.
        let mut shown = display.text.clone();
        let mut runs = runs;
        if let Some((at, suggestion)) = &self.suggestion
            && line.start <= *at
            && *at <= line.end
            && display.to_display(*at) == shown.len()
        {
            shown.push_str(suggestion);
            runs.push(TextRun {
                len: suggestion.len(),
                font: runs.last().map_or_else(|| font(fonts::TEXT), |run| run.font.clone()),
                color: Hsla::from(theme::muted()).opacity(self.suggested.elapsed().div_duration_f32(SUGGESTION_FADE).min(1.)),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        let text = window
            .text_system()
            .shape_text(shown.into(), px(font_size), &runs, Some(width), None)
            .ok()
            .and_then(|lines| lines.into_iter().next())
            .unwrap_or_default();
        let mut rows = vec![0];
        rows.extend(text.wrap_boundaries.iter().map(|boundary| {
            text.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
        }));
        let line_height = px(line_height);
        Shaped {
            height: top + line_height * rows.len() as f32 + px(below),
            origin: point(x, top),
            text,
            display,
            code,
            line_height,
            rows,
        }
    }

    /// Scrolls so that the caret is visible. Runs after the lines have been laid out.
    fn scroll_to_caret(&mut self, window: &mut Window) {
        if !std::mem::take(&mut self.autoscroll) {
            return;
        }
        let ix = self.doc.line_at(self.head);
        let shaped = self.list.shaped.get(&ix).cloned().unwrap_or_else(|| Rc::new(self.shape(ix, window)));
        let caret = shaped.position(shaped.display.to_display(self.head)).y;
        let viewport = self.list.bounds;
        let margin = if self.field.is_some() { px(0.) } else { px(SCROLL_MARGIN) };
        let Some(bounds) = self.list.bounds_for_item(ix) else { return };
        let before = self.scroll_offset();
        let y = bounds.top() + caret;
        if y + shaped.line_height + margin > viewport.bottom() {
            self.set_scroll_offset(before + y + shaped.line_height + margin - viewport.bottom());
        } else if y < viewport.top() + margin {
            self.set_scroll_offset(before + y - viewport.top() - margin);
        } else {
            return;
        }
        // Longer jumps glide there, so it's clear where the view went.
        let after = self.scroll_offset();
        if before == after {
            return;
        }
        if self.field.is_none() && (self.coast.is_some() || (after - before).abs() > shaped.line_height * 2.) {
            self.set_scroll_offset(before);
            self.start_coast(Coast::Glide { from: before, to: after, start: Instant::now(), duration: GLIDE, follow_caret: true });
        }
        window.on_next_frame(|window, _| window.refresh());
    }

    fn scroll_offset(&self) -> Pixels {
        self.list.offset
    }

    fn set_scroll_offset(&mut self, offset: Pixels) {
        self.list.offset = offset.clamp(Pixels::ZERO, self.list.max_offset());
    }

    fn start_coast(&mut self, coast: Coast) {
        self.coast_at = self.scroll_offset();
        self.coast = Some(coast);
    }

    /// Advances coasting by one frame.
    fn step_coast(&mut self, window: &mut Window) {
        let current = self.scroll_offset();
        let Some(coast) = &mut self.coast else { return };
        // Anything else scrolling meanwhile takes over.
        if (current - self.coast_at).abs() > px(0.5) {
            self.coast = None;
            return;
        }
        let (offset, done) = match coast {
            Coast::Glide { from, to, start, duration, .. } => {
                let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.);
                (*from + (*to - *from) * (1. - (1. - t).powi(3)), t >= 1.)
            }
            Coast::Fling { velocity, last } => {
                let elapsed = last.elapsed().as_secs_f32();
                *last = Instant::now();
                let offset = current + gpui::px(*velocity * elapsed);
                *velocity *= (-elapsed / FRICTION).exp();
                (offset, velocity.abs() < 20.)
            }
        };
        self.set_scroll_offset(offset);
        self.coast_at = self.scroll_offset();
        // Finished, or held up at either end.
        if done || (self.coast_at - offset).abs() > px(0.5) {
            // A long jump crosses estimated rows. Check the destination after layout.
            self.autoscroll |= matches!(self.coast, Some(Coast::Glide { follow_caret: true, .. }));
            self.coast = None;
        } else {
            window.request_animation_frame();
        }
    }

    fn stop_swipe(&mut self) {
        self.swipe_end = None;
        self.swipe.clear();
    }

    /// Wheel steps glide. Pixel deltas follow the fingers directly.
    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        match event.delta {
            ScrollDelta::Lines(lines) => {
                self.stop_swipe();
                let from = self.scroll_offset();
                let base = match self.coast {
                    Some(Coast::Glide { to, .. }) => to,
                    _ => from,
                };
                let to = (base - px(WHEEL_LINE) * lines.y).clamp(px(0.), self.list.max_offset());
                self.start_coast(Coast::Glide { from, to, start: Instant::now(), duration: WHEEL_GLIDE, follow_caret: false });
            }
            ScrollDelta::Pixels(delta) => {
                // Hyprland marks fingers lifting with a movement of zero, so fling right away.
                if delta == Point::default() {
                    self.swipe_end = None;
                    self.fling(cx);
                    cx.notify();
                    return;
                }
                self.coast = None;
                let now = Instant::now();
                self.swipe.retain(|(at, _)| now - *at < SWIPE_SAMPLE);
                self.swipe.push((now, delta.y));
                self.set_scroll_offset(self.scroll_offset() - delta.y);
                // One sleeper per gesture. Frequent input only moves the deadline.
                self.swipe_deadline = cx.background_executor().now() + SWIPE_PAUSE;
                if self.swipe_end.is_none() {
                    self.swipe_end = Some(cx.spawn(async move |this, cx| {
                        loop {
                            let next = this.update(cx, |this, cx| {
                                let wait = this.swipe_deadline.saturating_duration_since(cx.background_executor().now());
                                if wait.is_zero() {
                                    this.swipe_end = None;
                                    this.fling(cx);
                                }
                                wait
                            });
                            let Ok(wait) = next else { break };
                            if wait.is_zero() {
                                break;
                            }
                            cx.background_executor().timer(wait).await;
                        }
                    }));
                }
            }
        }
        cx.notify();
    }

    /// Carries on a touchpad swipe that just stopped, at the speed it had.
    fn fling(&mut self, cx: &mut Context<Self>) {
        let swipe = std::mem::take(&mut self.swipe);
        // Each movement happened since the one before, so the first only marks the start.
        let (Some((start, _)), Some((end, _))) = (swipe.first(), swipe.last()) else { return };
        let span = (*end - *start).as_secs_f32();
        if span < 0.005 {
            return;
        }
        let moved: f32 = swipe[1..].iter().map(|(_, delta)| f32::from(*delta)).sum();
        let velocity = (-moved / span).clamp(-8000., 8000.);
        if velocity.abs() > 100. {
            // Timed from the last movement, so the first frame catches up on the time since.
            self.start_coast(Coast::Fling { velocity, last: *end });
            cx.notify();
        }
    }

    fn drag_thumb(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let (Some((from, offset)), Some((track, thumb, max))) = (self.thumb_drag, self.scrollbar()) else { return };
        self.set_scroll_offset(offset + (y - from) * (max / (track - thumb).max(px(1.))));
        cx.notify();
    }

    /// The scrollbar's track and thumb heights and the furthest scroll offset, when the note overflows.
    fn scrollbar(&self) -> Option<(Pixels, Pixels, Pixels)> {
        let max = self.list.max_offset();
        let viewport = self.list.bounds.size.height;
        let track = viewport - px(8.);
        if self.field.is_some() || max <= px(0.) || track <= px(0.) {
            return None;
        }
        let thumb = (track * (viewport / (viewport + max))).max(px(24.)).min(track);
        Some((track, thumb, max))
    }

    fn render_scrollbar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (track, thumb, max) = self.scrollbar()?;
        let top = (track - thumb) * (self.scroll_offset() / max).clamp(0., 1.);
        let dragging = self.thumb_drag.is_some();
        Some(
            div()
                .id("scrollbar")
                .absolute()
                .top(px(4.) + top)
                .right(px(3.))
                .w(px(6.))
                .h(thumb)
                .rounded_full()
                .cursor(CursorStyle::Arrow)
                .bg(theme::muted())
                .opacity(if dragging { 0.7 } else { 0.35 })
                .hover(|style| style.opacity(0.7))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.stop_swipe();
                        this.coast = None;
                        this.thumb_drag = Some((event.position.y, this.scroll_offset()));
                        cx.notify();
                    }),
                ),
        )
    }

    /// Writes where a diagram's boxes were moved into its `%% layout:` line, as one undo step.
    fn save_layout(&mut self, first: usize, last: usize, layout: &str, cx: &mut Context<Self>) {
        let lines = &self.doc.lines;
        let existing = (first + 1..last).find(|ix| diagram::is_layout(&self.text[lines[*ix].start..lines[*ix].end]));
        let (range, new) = match (existing, layout.is_empty()) {
            (Some(ix), false) => (lines[ix].start..lines[ix].end, layout.to_string()),
            (Some(ix), true) => (lines[ix].start..lines[ix + 1].start, String::new()),
            (None, false) => (lines[last].start..lines[last].start, format!("{layout}\n")),
            (None, true) => return cx.notify(),
        };
        let moved = |offset: usize| match offset {
            _ if offset <= range.start => offset,
            _ => (offset + new.len()).saturating_sub(range.len()).max(range.start),
        };
        let (selection, reveal) = ((moved(self.anchor), moved(self.head)), self.reveal.clone());
        self.step(range, &new, selection, cx);
        (self.reveal, self.autoscroll) = (reveal, false);
    }

    /// The first and last line of the ```` ```mermaid ```` block that line `ix` is in.
    fn diagram_block(&self, ix: usize) -> Option<(usize, usize)> {
        let (before, after) = self.doc.lines.get(ix)?.diagram_rows?;
        Some((ix - before, ix + after))
    }

    /// Whether a diagram's source is hidden: the selection is elsewhere.
    fn collapsed(&self, first: usize, last: usize) -> bool {
        let block = self.doc.lines[first].start..=self.doc.lines[last].end;
        !self.reveal.as_ref().is_some_and(|reveal| reveal.start <= *block.end() && reveal.end >= *block.start())
    }

    /// The diagram drawn under line `last`, and whether it's drawn from the current source.
    fn drawn(&mut self, last: usize, window: &mut Window, cx: &mut Context<Self>) -> (Option<Drawn>, bool) {
        let Some(src) = self.doc.lines[last].diagram.clone() else { return (None, false) };
        if let Some(language) = self.doc.lines[last].plugin.clone() {
            self.draw_block(last, language, src, cx);
            return (self.diagrams.get(&last).cloned(), true);
        }
        match window.use_asset::<Diagram>(&(src, diagram::palette()), cx) {
            Some(Some(drawn)) => {
                self.diagrams.insert(last, drawn.clone());
                (Some(drawn), true)
            }
            Some(None) => (self.diagrams.get(&last).cloned(), false),
            // Never flash the source on a cold load. A parse failure above reveals it.
            None => (self.diagrams.get(&last).cloned(), true),
        }
    }

    /// Asks a plugin to draw the code block above line `last`, unless its drawing is up to date or on the way.
    fn draw_block(&mut self, last: usize, language: Arc<str>, source: Arc<str>, cx: &mut Context<Self>) {
        let (round, colors) = (self.round, diagram::palette());
        let old = self.blocks.get(&last).filter(|block| block.language == language);
        if old.is_some_and(|block| block.source == source && block.round == round && block.colors == colors) {
            return;
        }
        let delay = if old.is_some_and(|block| block.source != source) { BLOCK_DELAY } else { Duration::ZERO };
        let id = old.map_or(self.last_block + 1, |block| block.id);
        self.last_block = self.last_block.max(id);
        let (wanted, drawn) = (language.clone(), source.clone());
        // Replacing the task drops the request before it, which the plugin then skips.
        let drawing = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let asked = cx.update(|cx| cx.try_global::<Plugins>()?.draw(&wanted, drawn, id.to_string()));
            let Ok(asked) = asked else { return };
            let Some((plugin, mut reply)) = asked else {
                let drawing = Arc::new(view::message("The plugin for this block isn't running", true));
                this.update(cx, |this, cx| this.show_block(id, wanted.to_string().into(), drawing, cx)).ok();
                return;
            };
            let mut patience = cx.background_executor().timer(BLOCK_PATIENCE).fuse();
            let answer = futures::select_biased! {
                answer = reply => answer,
                _ = patience => {
                    this.update(cx, |this, cx| {
                        if this.block_line(id).is_some_and(|last| !this.diagrams.contains_key(&last)) {
                            this.show_block(id, plugin.clone(), Arc::new(view::message("Drawing…", false)), cx);
                        }
                    }).ok();
                    reply.await
                }
            };
            let drawing = match answer {
                Ok(Ok(drawing)) => drawing,
                Ok(Err(error)) => Arc::new(view::message(&error, true)),
                // It was turned off, or stopped for being too slow.
                Err(_) => Arc::new(view::message("The plugin for this block isn't running", true)),
            };
            this.update(cx, |this, cx| this.show_block(id, plugin, drawing, cx)).ok();
        });
        self.blocks.insert(last, PluginBlock { id, language, source, colors, round, _drawing: drawing });
    }

    /// The line a plugin's block is drawn under: edits may have moved it since it was asked for.
    fn block_line(&self, id: usize) -> Option<usize> {
        self.blocks.iter().find(|(_, block)| block.id == id).map(|(ix, _)| *ix)
    }

    fn show_block(&mut self, id: usize, plugin: SharedString, drawing: Arc<Drawing>, cx: &mut Context<Self>) {
        let Some(last) = self.block_line(id) else { return };
        let old = match self.diagrams.remove(&last) {
            Some(Drawn::Plugin(_, old)) => Some(old),
            _ => None,
        };
        self.diagrams.insert(last, Drawn::Plugin(plugin, drawing.replacing(old.as_ref(), cx)));
        cx.notify();
    }

    fn render_diagram(&mut self, last: usize, drawn: Drawn, room: Pixels, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let shown = match drawn {
            Drawn::Picture(image, natural) => {
                let scale = theme::zoom().min(f32::from(room) / natural.width);
                img(image).w(gpui::px(natural.width * scale)).h(gpui::px(natural.height * scale)).into_any_element()
            }
            Drawn::Graph(graph) => {
                let shake = match self.shakes.remove(&last) {
                    Some(shake) if Arc::ptr_eq(&shake.graph, &graph) => shake,
                    Some(shake) => {
                        self.shaking.take_if(|shaking| shaking.line == last);
                        shake.redrawn(graph.clone())
                    }
                    None => Shake::new(graph.clone()),
                };
                let shake = self.shakes.entry(last).or_insert(shake);
                // Only diagrams on screen animate, and only until they settle.
                if shake.step() {
                    window.request_animation_frame();
                }
                let scale = theme::zoom().min(f32::from(room) / shake.frame().size.width);
                let grab = |node: usize| -> diagram::Grab {
                    Box::new(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus);
                        let Some(shake) = this.shakes.get_mut(&last) else { return };
                        shake.hold(node);
                        let start = shake.offset(node);
                        this.shaking = Some(Shaking { line: last, from: event.position, start, scale, moved: false });
                        cx.notify();
                    }))
                };
                shake.render(scale, grab).into_any_element()
            }
            Drawn::Plugin(plugin, drawing) => {
                let view = self.blocks.get(&last).map_or(String::new(), |block| block.id.to_string());
                let editor = cx.weak_entity();
                let click: Click = Rc::new(move |click, _, cx| {
                    let event = EditorEvent::PluginClick { plugin: plugin.clone(), view: view.clone(), click };
                    editor.update(cx, |_, cx| cx.emit(event)).ok();
                });
                let width = self.column(window);
                return div().w_full().py(px(8.)).text_size(px(14.5)).line_height(px(22.)).child(drawing.render(("block", last), width, &click));
            }
        };
        // Centered on the column even when wider than it.
        div().w_full().py(px(12.)).flex().justify_center().child(div().flex_none().child(shown))
    }

    /// The fence line that opens the code block line `ix` is in.
    fn code_opener(&self, ix: usize) -> usize {
        (0..=ix).rev().find(|&i| matches!(self.doc.lines[i].block, Block::Code { first: true, .. })).unwrap_or(ix)
    }

    fn script_block(&self, first: usize) -> Option<Range<usize>> {
        let opening = self.doc.lines.get(first)?;
        opening.script.as_ref()?;
        let closing = self.doc.lines[first + 1..].iter().find(|line| matches!(line.block, Block::Code { last: true, .. }))?;
        Some(opening.start..closing.end)
    }

    fn script_running(&self) -> bool {
        self.script_run.as_ref().is_some_and(|run| matches!(run.state, ScriptState::Running { .. }))
    }

    fn run_script(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.script_running() {
            return;
        }
        let Some(block) = self.script_block(ix) else { return };
        let script = self.doc.lines[ix].script.clone().unwrap();
        let result = cx.background_spawn(script.run());
        let task = cx.spawn(async move |this, cx| {
            let (status, output, failed) = match result.await {
                Ok((status, output)) if status.success() => ("Finished".into(), output, false),
                Ok((status, output)) => {
                    let label = status.code().map_or_else(|| status.to_string(), |code| format!("Exited with code {code}"));
                    (label, output, true)
                }
                Err(error) => ("Couldn't run".into(), error, true),
            };
            this.update(cx, |this, cx| {
                let Some(run) = &mut this.script_run else { return };
                fonts::ensure(&output, cx);
                run.state = ScriptState::Finished { status, output: output.into(), failed };
                cx.notify();
            })
            .ok();
        });
        self.script_run = Some(ScriptRun { block, state: ScriptState::Running { _task: task }, scroll: ScrollHandle::new() });
        cx.notify();
    }

    fn script_output_at(&self, position: Point<Pixels>) -> bool {
        self.script_run.as_ref().is_some_and(|run| {
            matches!(run.state, ScriptState::Finished { .. })
                && run.scroll.bounds().contains(&position)
                && self.list.bounds_for_item(self.doc.line_at(run.block.end)).is_some_and(|bounds| bounds.contains(&position))
        })
    }

    fn render_script_output(&self, ix: usize, left: Pixels, cx: &mut Context<Self>) -> Option<AnimationElement<Div>> {
        let run = self.script_run.as_ref().filter(|run| self.doc.line_at(run.block.end) == ix)?;
        let running = matches!(run.state, ScriptState::Running { .. });
        let (status, output, failed, button) = match &run.state {
            ScriptState::Running { .. } => ("Running…", None, false, "Stop"),
            ScriptState::Finished { status, output, failed } => {
                let output = if output.is_empty() { "No output".into() } else { output.clone() };
                (status.as_str(), Some(output), *failed, "Close")
            }
        };
        Some(
            div()
                .ml(left)
                .mt(px(4.))
                .mb(px(8.))
                .block_mouse_except_scroll()
                .cursor_default()
                .rounded(px(8.))
                .border_1()
                .border_color(theme::outline())
                .bg(theme::surface())
                .overflow_hidden()
                .text_size(px(13.))
                .line_height(px(20.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            div()
                                .text_color(if failed { theme::error() } else { theme::text() })
                                .child(status.to_string())
                                .map(|status| match running {
                                    true => status.with_animation("script-running", pulse(), |status, t| status.opacity(t)).into_any_element(),
                                    false => status.into_any_element(),
                                }),
                        )
                        .child(
                            div()
                                .id("close-script-output")
                                .cursor_pointer()
                                .rounded(px(5.))
                                .px(px(8.))
                                .text_color(theme::soft())
                                .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
                                .child(button)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.script_run = None;
                                    cx.notify();
                                })),
                        ),
                )
                .children(output.map(|output| {
                    div()
                        .id("script-output")
                        .track_scroll(&run.scroll)
                        .occlude()
                        .overflow_scroll()
                        .max_h(px(144.))
                        .px(px(12.))
                        .py(px(8.))
                        .border_t_1()
                        .border_color(theme::border())
                        .font_family(fonts::MONO)
                        .whitespace_nowrap()
                        .child(output)
                }))
                .with_animation("script-output", opening(), |panel, t| panel.opacity(t)),
        )
    }

    fn empty_actions(&self, cx: &mut Context<Self>) -> Div {
        let button = |name: &'static str, label: &'static str, action: Box<dyn Action>| {
            div()
                .id(name)
                .debug_selector(|| name.into())
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(30.))
                .px(px(9.))
                .rounded(px(7.))
                .border_1()
                .border_color(theme::border())
                .text_size(px(12.5))
                .text_color(theme::soft())
                .cursor_pointer()
                .hover(|style| style.bg(theme::raised()).text_color(theme::heading()))
                .child(icon(name, 15.).text_color(theme::accent()))
                .child(label)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus);
                    window.dispatch_action(action.boxed_clone(), cx);
                }))
        };
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .mt(px(16.))
            .child(button("heading", "Heading", Box::new(TurnInto(Kind::Heading(1)))))
            .child(button("tasks", "Task list", Box::new(TurnInto(Kind::Tasks))))
            .child(button("image", "Image", Box::new(InsertImage)))
    }

    fn render_line(
        &mut self,
        ix: usize,
        drawn: Option<Drawn>,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let column = self.column(window);
        let diagram = drawn.map(|drawn| {
            let room = (window.viewport_size().width - px(self.inset) - px(GUTTER) * 2.).max(column);
            self.render_diagram(ix, drawn, room, window, cx)
        });
        if collapsed {
            return div()
                .w_full()
                .flex()
                .justify_center()
                .when(ix + 1 == self.doc.lines.len(), |this| this.pb(px(BOTTOM)))
                .child(div().w(column).flex_none().children(diagram))
                .into_any_element();
        }
        // While a new suggestion fades in, its line is shaped again each frame.
        let (start, end) = (self.doc.lines[ix].start, self.doc.lines[ix].end);
        if self.suggested.elapsed() < SUGGESTION_FADE && self.suggestion.as_ref().is_some_and(|(at, _)| (start..=end).contains(at)) {
            self.list.shaped.remove(&ix);
            window.request_animation_frame();
        }
        let shaped = if let Some(shaped) = self.list.shaped.get(&ix) {
            shaped.clone()
        } else {
            // Math and footnotes show characters the note doesn't have.
            fonts::ensure(&self.doc.lines[ix].display(&self.text, self.reveal.as_ref()).text, cx);
            let shaped = Rc::new(self.shape(ix, window));
            self.list.shaped.insert(ix, shaped.clone());
            shaped
        };
        let line = &self.doc.lines[ix];
        let height = shaped.height;
        let script_output = self.render_script_output(ix, shaped.origin.x - px(CODE_INSET), cx);
        let run = line.script.as_ref().map(|_| {
            let running = self.script_running();
            div()
                .id(("run-script", ix))
                .absolute()
                .top(shaped.origin.y)
                .right(px(8.))
                .w(px(RUN_WIDTH - 8.))
                .h(shaped.line_height)
                .flex()
                .justify_center()
                .items_center()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(if running { theme::muted() } else { theme::accent() })
                .child("Run")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(!running, |button| {
                    button.cursor_pointer().hover(|style| style.bg(theme::raised())).on_click(cx.listener(move |this, _, _, cx| {
                        this.run_script(ix, cx);
                    }))
                })
        });
        let selection = self.selection();
        let focused = self.focus.is_focused(window);

        let selected = line_rects(&shaped, line, &selection);
        let mut flashed = Vec::new();
        let mut flash_color = theme::accent();
        if let Some((range, start)) = &self.flash {
            let t = start.elapsed().as_secs_f32() / FLASH.as_secs_f32();
            if t < 1. {
                flash_color.a = 0.4 * (1. - t).powi(2);
                flashed = line_rects(&shaped, line, range);
                window.request_animation_frame();
            }
        }
        let marked = self.marked.clone().filter(|marked| {
            !marked.is_empty() && line.start <= marked.start && marked.end <= line.end
        });
        let underlined = marked.map_or(Vec::new(), |marked| {
            shaped.rects(shaped.display.to_display(marked.start)..shaped.display.to_display(marked.end))
        });
        // The word being typed isn't underlined until the caret leaves it.
        let first = self.mistakes.partition_point(|mistake| mistake.range.start < line.start);
        let squiggles: Vec<_> = self.mistakes[first..]
            .iter()
            .map(|mistake| mistake.range.clone())
            .take_while(|mistake| mistake.start < line.end)
            .filter(|mistake| !(focused && self.quiet && mistake.start <= self.head && self.head <= mistake.end))
            .flat_map(|mistake| {
                let end = mistake.end.min(line.end);
                shaped.rects(shaped.display.to_display(mistake.start)..shaped.display.to_display(end))
            })
            .collect();
        let highlighted: Vec<_> = self.highlights.values().flat_map(|found| {
            // By start; the ends aren't in order when they overlap.
            found.iter().take_while(|(range, _)| range.start < line.end).filter(|(range, _)| range.end > line.start)
        }).flat_map(|(range, style)| {
            let shown = shaped.display.to_display(range.start.max(line.start))..shaped.display.to_display(range.end.min(line.end));
            shaped.rects(shown).into_iter().map(|rect| (rect, *style))
        }).collect();
        // While dragging the selection, the caret shows where it will land.
        let moving = self.drag.as_ref().filter(|drag| drag.moving);
        let head = moving.map_or(self.head, |drag| drag.over);
        let caret = (focused && (self.caret_on || moving.is_some()) && self.doc.line_at(head) == ix)
            .then(|| shaped.position(shaped.display.to_display(head)));

        let marker = line.marker.map(|(marker, _)| {
            let slot = div()
                .absolute()
                .top(shaped.origin.y)
                .left(shaped.origin.x - px(INDENT))
                .w(px(INDENT))
                .h(shaped.line_height)
                .flex()
                .items_center();
            match marker {
                Marker::Bullet => slot.pl(px(9.)).child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .border_1()
                        .border_color(theme::accent())
                        .when(line.indent == 1, |dot| dot.bg(theme::accent())),
                ),
                Marker::Number(number) => slot
                    .justify_end()
                    .pr(px(8.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::accent())
                    .child(div().flex_none().child(format!("{number}."))),
                Marker::Task(done) => slot.pl(px(2.)).child(
                    div()
                        .id(("task", ix))
                        .size(px(17.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .border_1()
                        .cursor_pointer()
                        .border_color(if done { theme::accent() } else { theme::muted() })
                        .hover(|style| style.border_color(theme::accent()))
                        .when(done, |this| {
                            this.bg(theme::accent()).child(
                                div().text_size(px(12.)).text_color(theme::background()).child("✓"),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_task(ix, cx);
                            }),
                        ),
                ),
            }
        });
        // Only local files: opening a note should never contact a server.
        let images: Vec<_> = line
            .images
            .iter()
            .enumerate()
            .filter(|(_, image)| !image.target.contains("://"))
            .map(|(n, image)| (n, image, self.directory.join(image.target.replace("%20", " "))))
            .filter(|(_, _, path)| path.is_file())
            .map(|(n, image, path)| {
                // gpui keeps an image's full height when its width is limited, so size it here.
                let resource = Resource::Path(path.clone().into());
                let loaded = window.use_asset::<ImgResourceLoader>(&resource, cx);
                // Until it's decoded, the file header gives the size, so the line doesn't grow when it appears.
                let size = match loaded {
                    Some(loaded) => loaded.ok().map(|image| image.size(0)).map(|size| (i32::from(size.width) as u32, i32::from(size.height) as u32)),
                    None => ::image::image_dimensions(&path).ok(),
                };
                let (width, height) = size.map_or((0., 0.), |(width, height)| (width as f32, height as f32));
                let resizing = self.resize.as_ref().filter(|resize| (resize.line, resize.image) == (ix, n));
                let chosen = resizing.map(|resize| f32::from(resize.width)).or(image.width.map(|width| width * theme::zoom()));
                let scale = match chosen {
                    Some(chosen) => chosen.min(f32::from(column)) / width,
                    None => (f32::from(column) / width).min(f32::from(px(440.)) / height).min(1.),
                };
                let shown = gpui::px(width * scale);
                let range = image.range.clone();
                let selected = self.selection() == range;
                div().py(px(8.)).child(
                    div()
                        .group("image")
                        .relative()
                        .w(shown)
                        .h(gpui::px(height * scale))
                        .cursor(CursorStyle::OpenHand)
                        .child(img(path).size_full().rounded(px(8.)))
                        .when(self.describing.contains(&image.target), |this| {
                            let pill = div()
                                .absolute()
                                .left(px(8.))
                                .bottom(px(8.))
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(theme::surface())
                                .text_size(px(12.))
                                .text_color(theme::soft())
                                .child("Describing…");
                            this.child(pill.with_animation(("describing", n), pulse(), |pill, t| pill.opacity(t)))
                        })
                        .when(selected, |this| {
                            let outline = div().absolute().inset_0().rounded(px(8.)).border_2();
                            this.child(outline.border_color(theme::accent()))
                        })
                        // Pressing the image selects its markdown, which then drags like any selection.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus);
                                let over = this.line_start(this.offset_at(event.position, window).0);
                                let before = (this.anchor, this.head);
                                let image = Some(range.clone());
                                this.drag = Some(Drag { before, link: None, over, moving: true, image });
                                this.select(range.start, range.end, cx);
                                this.autoscroll = false;
                            }),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(-5.))
                                .bottom(px(-5.))
                                .size(px(14.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme::background())
                                .bg(theme::accent())
                                .cursor(CursorStyle::ResizeLeftRight)
                                .opacity(if resizing.is_some() { 1. } else { 0. })
                                .group_hover("image", |style| style.opacity(1.))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let from = event.position.x - shown;
                                        this.resize = Some(Resize { line: ix, image: n, from, width: shown });
                                        cx.notify();
                                    }),
                                ),
                        ),
                )
            })
            .collect();
        let block = line.block;
        let quotes = line.quotes;
        let quote_edges = (quotes > 0).then(|| self.quote_edges(ix));
        let callout = line.callout.map(callout_color);
        let hidden_rule = block == Block::Rule && shaped.display.text.is_empty();
        let placeholder = self.text.is_empty().then(|| {
            div()
                .absolute()
                .top(shaped.origin.y + (shaped.line_height - px(27.)) / 2.)
                .left(shaped.origin.x)
                .text_color(theme::muted())
                .child(self.placeholder.clone())
                .when(self.field.is_none(), |this| this.w(column).child(self.empty_actions(cx)))
        });
        let editor = cx.entity();
        let painting = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let at = |rect: Bounds<Pixels>| Bounds::new(bounds.origin + rect.origin, rect.size);
                let text_height = shaped.line_height * shaped.rows.len() as f32;
                // Adjacent rows share their edges so wrapped and multi-line blocks read as one.
                let corners = |first, last| {
                    let top = if first { px(9.) } else { px(0.) };
                    let bottom = if last { px(9.) } else { px(0.) };
                    Corners { top_left: top, top_right: top, bottom_left: bottom, bottom_right: bottom }
                };
                if let Some((first, last)) = quote_edges {
                    let top = if ix == 0 { px(TOP) } else { px(0.) };
                    let height = shaped.height - top;
                    let panel = Bounds::new(point(px(0.), top), size(bounds.size.width, height));
                    let color = callout.unwrap_or(theme::accent().into());
                    let tint = color.opacity(if callout.is_some() { 0.1 } else { 0.06 });
                    window.paint_quad(fill(at(panel), tint).corner_radii(corners(first, last)));
                    for depth in 0..quotes {
                        let bar = Bounds::new(point(px(QUOTE) * depth as f32, top), size(px(3.), height));
                        window.paint_quad(fill(at(bar), if depth == 0 { color } else { color.opacity(0.33) }));
                    }
                }
                match block {
                    Block::Code { first, last } => {
                        let left = shaped.origin.x - px(CODE_INSET);
                        let top = shaped.origin.y - px(if first { CODE_PADDING } else { 0. });
                        let panel = Bounds::new(
                            point(left, top),
                            size(bounds.size.width - left, shaped.height - top),
                        );
                        let edges = Edges {
                            top: if first { px(1.) } else { px(0.) },
                            bottom: if last { px(1.) } else { px(0.) },
                            left: px(1.),
                            right: px(1.),
                        };
                        window.paint_quad(
                            fill(at(panel), theme::surface())
                                .corner_radii(corners(first, last))
                                .border_widths(edges)
                                .border_color(theme::outline()),
                        );
                    }
                    Block::Table { header, divider: false } => {
                        let left = shaped.origin.x - px(CODE_INSET);
                        let width = bounds.size.width - left;
                        if header {
                            let panel = Bounds::new(point(left, shaped.origin.y), size(width, text_height));
                            window.paint_quad(fill(at(panel), theme::raised()).corner_radii(corners(true, false)));
                        }
                        let border = Bounds::new(point(left, shaped.height - px(1.)), size(width, px(1.)));
                        window.paint_quad(fill(at(border), theme::border()));
                    }
                    Block::Rule if hidden_rule => {
                        let middle = shaped.origin.y + text_height / 2.;
                        let rule = Bounds::new(
                            point(shaped.origin.x, middle),
                            size(bounds.size.width - shaped.origin.x, px(1.)),
                        );
                        window.paint_quad(fill(at(rule), theme::border()));
                    }
                    _ => {}
                }
                for rect in shaped.code.iter().flat_map(|range| shaped.rects(range.clone())) {
                    let pill = Bounds::new(
                        rect.origin + point(px(-2.), px(3.)),
                        size(rect.size.width + px(4.), rect.size.height - px(6.)),
                    );
                    window.paint_quad(fill(at(pill), Hsla::from(theme::code()).opacity(0.1)).corner_radii(px(4.)));
                }
                for (rect, style) in highlighted {
                    let accent = Hsla::from(theme::accent());
                    match style {
                        Highlight::Background => {
                            let mark = Bounds::new(rect.origin + point(px(-1.), px(2.)), size(rect.size.width + px(2.), rect.size.height - px(4.)));
                            window.paint_quad(fill(at(mark), accent.opacity(0.22)).corner_radii(px(3.)));
                        }
                        Highlight::Underline => {
                            let mark = Bounds::new(rect.origin + point(px(0.), rect.size.height - px(4.)), size(rect.size.width, px(2.)));
                            window.paint_quad(fill(at(mark), accent.opacity(0.7)));
                        }
                    }
                }
                for rect in flashed {
                    let rect = Bounds::new(
                        rect.origin - point(px(3.), px(0.)),
                        size(rect.size.width + px(6.), rect.size.height),
                    );
                    window.paint_quad(fill(at(rect), flash_color).corner_radii(px(4.)));
                }
                for rect in selected {
                    window.paint_quad(fill(at(rect), theme::selection()));
                }
                let origin = bounds.origin + shaped.origin;
                shaped.text.paint(origin, shaped.line_height, TextAlign::Left, None, window, cx).ok();
                for rect in underlined {
                    let line = Bounds::new(
                        rect.origin + point(px(0.), rect.size.height - px(4.)),
                        size(rect.size.width, px(1.)),
                    );
                    window.paint_quad(fill(at(line), theme::text()));
                }
                for rect in squiggles {
                    let origin = at(rect).origin + point(px(0.), rect.size.height - px(5.));
                    let color = Hsla::from(theme::error()).opacity(0.75);
                    let wavy = UnderlineStyle { thickness: px(1.), color: Some(color), wavy: true };
                    window.paint_underline(origin, rect.size.width, &wavy);
                }
                if let Some(caret) = caret {
                    let inset = (shaped.line_height * 0.14).round();
                    let caret = at(Bounds::new(
                        caret + point(px(-1.), inset),
                        size(px(2.), shaped.line_height - inset * 2.),
                    ));
                    window.paint_quad(fill(caret, theme::accent()).corner_radii(px(1.)));
                    editor.update(cx, |editor, cx| {
                        // The picker and fixes sit at the caret, which is only known now.
                        let popup = editor.picker.is_some() || editor.caret_mistake().is_some();
                        if popup && editor.caret_bounds != Some(caret) {
                            cx.notify();
                        }
                        editor.caret_bounds = Some(caret);
                    });
                }
            },
        );
        div()
            .w_full()
            .flex()
            .justify_center()
            .when(ix + 1 == self.doc.lines.len() && self.field.is_none(), |this| this.pb(px(BOTTOM)))
            .child(
                div()
                    .relative()
                    .w(column)
                    .flex_none()
                    .child(painting.w_full().h(height))
                    .children(run)
                    .children(marker)
                    .children(images)
                    .children(diagram)
                    .children(script_output)
                    .children(placeholder),
            )
            .into_any_element()
    }

    // UTF-16 offsets, as used by input methods

    /// Counts from the start of the line, which knows its own UTF-16 offset.
    fn byte_offset(&self, utf16: usize) -> usize {
        let lines = &self.doc.lines;
        let line = &lines[lines.partition_point(|line| line.utf16 <= utf16).saturating_sub(1)];
        let mut units = line.utf16;
        for (ix, c) in self.text[line.start..].char_indices() {
            if units >= utf16 {
                return line.start + ix;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    fn utf16_offset(&self, offset: usize) -> usize {
        let line = &self.doc.lines[self.doc.line_at(offset)];
        line.utf16 + self.text[line.start..offset].encode_utf16().count()
    }

    fn byte_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.byte_offset(range.start);
        start..self.byte_offset(range.end).max(start)
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset(range.start)..self.utf16_offset(range.end)
    }

    /// The range an input method means: the one given, else the marked text, else the selection.
    /// Clears the marked text.
    fn input_range(&mut self, range: Option<Range<usize>>) -> Range<usize> {
        let marked = self.marked.take();
        range.map(|range| self.byte_range(&range)).or(marked).unwrap_or(self.selection())
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.byte_range(&range);
        actual.replace(self.utf16_range(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(&self.selection()),
            reversed: self.head < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.input_range(range);
        // Typing a delimiter over selected text wraps it, and the text stays selected for another.
        let close = match new {
            "*" | "_" | "`" | "~" => Some(new),
            "[" => Some("]"),
            "(" => Some(")"),
            _ => None,
        };
        if let Some(close) = close.filter(|_| self.field.is_none() && !range.is_empty() && range == self.selection()) {
            let wrapped = format!("{new}{}{close}", &self.text[range.clone()]);
            let inner = (range.start + new.len(), range.end + new.len());
            let selection = if self.anchor > self.head { (inner.1, inner.0) } else { inner };
            return self.step(range, &wrapped, selection, cx);
        }
        // Typing what the suggestion says shrinks it, without asking the model again; typing all of it takes it.
        let typed = self
            .suggestion
            .take_if(|(at, text)| range == (*at..*at) && !new.is_empty() && text.starts_with(new));
        if typed.as_ref().is_some_and(|(_, text)| text.len() == new.len()) {
            complete::outcome(true);
        }
        let rest = typed.filter(|(_, text)| text.len() > new.len()).map(|(at, text)| (at + new.len(), text[new.len()..].to_string()));
        let caret = range.start + new.len();
        self.edit(range, new, (caret, caret), cx);
        if new == ":" {
            self.emojify(cx);
        }
        self.pick(cx);
        match rest {
            Some(rest) => self.suggestion = Some(rest),
            None if self.picker.is_none() => self.suggest(cx),
            None => {}
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.input_range(range);
        let start = range.start;
        self.edit(range, new, (start + new.len(), start + new.len()), cx);
        self.marked = (!new.is_empty()).then(|| start..start + new.len());
        if let Some(selected) = selected {
            let base = self.utf16_range(&(start..start)).start;
            let selected = self.byte_range(&(base + selected.start..base + selected.end));
            self.select(selected.start, selected.end, cx);
        }
    }

    /// Where the text is on screen, for the input method's window. The caret if it's out of view.
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.byte_range(&range);
        let ix = self.doc.line_at(range.start);
        let Some(item) = self.list.bounds_for_item(ix) else { return self.caret_bounds };
        let shaped = self.shape(ix, window);
        let end = shaped.display.to_display(range.end.min(self.doc.lines[ix].end));
        let rect = shaped.rects(shaped.display.to_display(range.start)..end).into_iter().next()?;
        // Lines are centered in the list, as `offset_at` assumes too.
        let left = (self.list.bounds.size.width - self.column(window)) / 2.;
        Some(Bounds::new(item.origin + point(left, px(0.)) + rect.origin, rect.size))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (offset, _) = self.offset_at(position, window);
        Some(self.utf16_range(&(offset..offset)).start)
    }
}

impl EventEmitter<EditorEvent> for Editor {}

/// Rectangles covering the part of `range` on this line, plus the line break when it runs past.
/// The `:name` that `before` ends with, and where its colon is. The colon starts a line or follows a space, so
/// times like 10:30 and links stay as they are.
fn shortcode(before: &str) -> Option<(usize, &str)> {
    let rest = before.trim_end_matches(|char: char| char.is_ascii_alphanumeric() || "_+-".contains(char));
    let start = rest.strip_suffix(':')?.len();
    let opens = rest[..start].chars().next_back().is_none_or(char::is_whitespace);
    (opens && rest.len() < before.len()).then_some((start, &before[rest.len()..]))
}

/// Breathes while something works in the background.
fn pulse() -> Animation {
    Animation::new(Duration::from_millis(1200)).repeat().with_easing(pulsating_between(0.4, 1.))
}

/// A callout's color, the same in every theme.
fn callout_color(kind: Callout) -> Hsla {
    match kind {
        Callout::Note => theme::accent().into(),
        Callout::Tip => rgb(0x3aa876).into(),
        Callout::Warning => rgb(0xe0913a).into(),
        Callout::Danger => theme::error().into(),
        Callout::Quote => theme::muted().into(),
    }
}

fn line_rects(shaped: &Shaped, line: &Line, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    if range.is_empty() || range.start > line.end || range.end <= line.start {
        return Vec::new();
    }
    let end = shaped.display.to_display(range.end.min(line.end));
    let mut rects = shaped.rects(shaped.display.to_display(range.start)..end);
    if let Some(last) = rects.last_mut().filter(|_| range.end > line.end) {
        last.size.width += px(7.);
    }
    rects
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.active = self.focus.is_focused(window) && window.is_window_active();
        self.step_coast(window);
        let editor = cx.entity();
        div()
            .size_full()
            .relative()
            .key_context(if self.field.is_some() { "Field" } else { "Note" })
            .track_focus(&self.focus)
            .cursor(if self.over_link { CursorStyle::PointingHand } else { CursorStyle::IBeam })
            .font_family(fonts::TEXT)
            .text_size(px(16.))
            .line_height(px(27.))
            .on_action(cx.listener(Self::on_move))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word))
            .on_action(cx.listener(Self::delete_next_word))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::fix))
            .on_action(cx.listener(Self::ignore_word))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::format))
            .on_action(cx.listener(Self::insert_link))
            .on_action(cx.listener(Self::insert_image))
            .on_action(cx.listener(Self::turn_into))
            .on_action(cx.listener(Self::toggle_tasks))
            .on_action(cx.listener(Self::move_lines))
            .on_action(cx.listener(Self::duplicate_lines))
            .on_action(cx.listener(Self::delete_lines))
            .on_action(cx.listener(Self::change_table))
            .on_action(cx.listener(Self::insert_table))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_files(paths.paths(), window.mouse_position(), window, cx);
            }))
            .child({
                let editor = editor.clone();
                canvas(
                    move |bounds, window, cx| editor.update(cx, |editor, cx| editor.layout_lines(bounds, window, cx)),
                    viewport::paint_lines,
                )
                .size_full()
            })
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        let focus = editor.read(cx).focus.clone();
                        if editor.read(cx).field.is_none() {
                            let scrolled = editor.clone();
                            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                                if phase == DispatchPhase::Bubble
                                    && hitbox.should_handle_scroll(window)
                                    && !scrolled.read(cx).script_output_at(event.position)
                                {
                                    cx.stop_propagation();
                                    scrolled.update(cx, |editor, cx| editor.scroll_wheel(event, cx));
                                }
                            });
                        }
                        let handler = ElementInputHandler::new(bounds, editor.clone());
                        window.handle_input(&focus, handler, cx);
                        // Window-wide, so the scrollbar keeps following the mouse outside the editor.
                        let dragged = editor.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                dragged.update(cx, |editor, cx| editor.drag_thumb(event.position.y, cx));
                            }
                        });
                        editor.update(cx, |editor, _| editor.scroll_to_caret(window));
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(self.render_scrollbar(cx))
            .children(self.render_picker(cx))
            .children(self.render_fixes(cx))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's own `test` attribute would shadow the built-in one.
    use super::Editor;
    use crate::commands::bind_keys;
    use gpui::{Bounds, Entity, EntityInputHandler, TestAppContext, VisualTestContext, px};
    use std::{path::PathBuf, time::Duration};

    /// An editor with `text` open and focused.
    fn open<'a>(cx: &'a mut TestAppContext, text: &str) -> (Entity<Editor>, &'a mut VisualTestContext) {
        cx.add_window_view(|window, cx| {
            bind_keys(cx);
            let mut editor = Editor::new(0., cx);
            editor.open(text.into(), PathBuf::new(), PathBuf::new(), cx);
            window.focus(&editor.focus);
            editor
        })
    }

    /// Opens `text` with the caret at `|`, presses keys, and returns the result the same way.
    /// `'…'` types text, anything else is a keystroke.
    fn press(cx: &mut TestAppContext, text: &str, keys: &[&str]) -> String {
        let caret = text.find('|').unwrap();
        let (editor, cx) = open(cx, &text.replacen('|', "", 1));
        editor.update(cx, |editor, cx| editor.select(caret, caret, cx));
        cx.run_until_parked();
        for key in keys {
            match key.strip_prefix('\'') {
                Some(text) => cx.simulate_input(text.trim_end_matches('\'')),
                None => cx.simulate_keystrokes(key),
            }
        }
        editor.update(cx, |editor, _| {
            assert_eq!(editor.list.item_count(), editor.doc.lines.len());
            let mut text = editor.text.clone();
            let range = editor.selection();
            text.insert(range.end, '|');
            if !range.is_empty() {
                text.insert(range.start, '|');
            }
            text
        })
    }

    #[gpui::test]
    fn empty_note_buttons_apply_the_format_and_leave_the_caret_ready(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "");
        cx.run_until_parked();
        for (button, prefix) in [("heading", "# "), ("tasks", "- [ ] ")] {
            let center = cx.debug_bounds(button).unwrap().center();
            cx.simulate_click(center, gpui::Modifiers::none());
            cx.simulate_input("One");
            cx.run_until_parked();
            // The same spot is part of the editor again, so clicking cannot toggle the format off.
            cx.simulate_click(center, gpui::Modifiers::none());
            assert_eq!(editor.read_with(cx, |editor, _| editor.text.clone()), format!("{prefix}One"));
            cx.simulate_keystrokes("secondary-a backspace");
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn lists_continue_and_end(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "- a|", &["enter", "'b'"]), "- a\n- b|");
        assert_eq!(press(cx, "9. a|", &["enter", "'b'"]), "9. a\n10. b|");
        assert_eq!(press(cx, "- [x] a|", &["enter", "'b'"]), "- [x] a\n- [ ] b|");
        assert_eq!(press(cx, "> a|", &["enter", "'b'"]), "> a\n> b|");
        assert_eq!(press(cx, "- a|", &["enter", "enter", "'b'"]), "- a\n\nb|");
        assert_eq!(press(cx, "> a|", &["enter", "enter", "'b'"]), "> a\n\nb|");
        assert_eq!(press(cx, "|", &["'- a'", "enter", "tab", "'b'"]), "- a\n    - b|");
        assert_eq!(press(cx, "- a|", &["tab"]), "- a|");
        assert_eq!(press(cx, "- a\n    - b|", &["shift-tab"]), "- a\n- b|");
        assert_eq!(press(cx, "- a\n    - |b", &["backspace"]), "- a\n- |b");
        assert_eq!(press(cx, "- a\n- |b", &["backspace"]), "- a\n|b");
        assert_eq!(press(cx, "- a|\n- b", &["delete"]), "- a|b");
    }

    #[gpui::test]
    fn suggestions_shrink_and_tab_accepts_them(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "Dear An");
        editor.update(cx, |editor, cx| {
            editor.select(7, 7, cx);
            editor.suggestion = Some((7, "na, thanks".into()));
        });
        cx.simulate_input("n");
        editor.read_with(cx, |editor, _| assert_eq!(editor.suggestion, Some((8, "a, thanks".into()))));
        cx.simulate_keystrokes("tab");
        editor.read_with(cx, |editor, _| assert_eq!((editor.text.as_str(), editor.head), ("Dear Anna, thanks", 17)));
        cx.simulate_keystrokes("secondary-z");
        editor.read_with(cx, |editor, _| assert_eq!(editor.text, "Dear Ann"));
        // Typing something else, moving, or Esc drops it.
        editor.update(cx, |editor, cx| {
            editor.select(8, 8, cx);
            editor.suggestion = Some((8, "a".into()));
        });
        cx.simulate_input("e");
        editor.read_with(cx, |editor, _| assert_eq!(editor.suggestion, None));
        editor.update(cx, |editor, _| editor.suggestion = Some((9, "!".into())));
        cx.simulate_keystrokes("escape");
        editor.read_with(cx, |editor, _| assert_eq!(editor.suggestion, None));
        cx.simulate_keystrokes("tab");
        editor.read_with(cx, |editor, _| assert_eq!(editor.text, "Dear Anne\t"));
    }

    #[gpui::test]
    fn mistakes_are_found_after_a_pause_and_move_with_edits(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "This is an test.\n\n```\nan test\n```\n");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        let ranges = |cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| editor.mistakes.iter().map(|mistake| mistake.range.clone()).collect::<Vec<_>>())
        };
        assert_eq!(ranges(cx), vec![8..10]);
        // Typing before it moves the underline at once, before the recheck.
        cx.simulate_input("Oh. ");
        assert_eq!(ranges(cx), vec![12..14]);
    }

    #[gpui::test]
    fn the_caret_in_a_mistake_offers_fixes(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "This is an test.");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        // Typing hides the mistake at the caret; moving into it shows it, and Escape hides it again.
        cx.simulate_input("!");
        editor.update(cx, |editor, cx| editor.select(9, 9, cx));
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        let rule = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.caret_mistake().map(|mistake| mistake.rule.clone()));
        assert_eq!(rule(cx).as_deref(), Some("AnA"));
        cx.simulate_keystrokes("escape");
        assert_eq!(rule(cx), None);
        editor.update(cx, |editor, cx| editor.select(11, 11, cx));
        cx.simulate_keystrokes("alt-1");
        editor.read_with(cx, |editor, _| assert_eq!((editor.text.as_str(), editor.head), ("!This is a test.", 10)));
        cx.simulate_keystrokes("secondary-z");
        editor.read_with(cx, |editor, _| assert_eq!(editor.text, "!This is an test."));
    }

    #[gpui::test]
    fn ignoring_a_word_clears_it_everywhere(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "The Zorblax went home, and then the zorblax slept.");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        let count = |cx: &mut VisualTestContext| {
            editor.read_with(cx, |editor, _| editor.mistakes.iter().filter(|mistake| mistake.spelling()).count())
        };
        assert_eq!(count(cx), 2);
        editor.update(cx, |editor, cx| editor.select(5, 5, cx));
        cx.simulate_keystrokes("alt-i");
        assert_eq!(count(cx), 0);
    }

    #[gpui::test]
    fn colon_names_turn_into_emoji(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "hi :rocket|", &["':'"]), "hi 🚀|");
        assert_eq!(press(cx, "hi :rocket|", &["':'", "secondary-z"]), "hi :rocket:|");
        // Two letters open the picker: arrows pick, Enter or Tab take, Escape closes it.
        assert_eq!(press(cx, "|", &["':'", "'rocke'", "enter"]), "🚀|");
        assert_eq!(press(cx, "a |", &["':'", "'roc'", "down", "tab"]), "a 🚀|");
        assert_eq!(press(cx, "|", &["':'", "'roc'", "up", "down", "down", "enter"]), "🚀|");
        assert_eq!(press(cx, "|", &["':'", "'rocx'", "backspace", "down", "enter"]), "🚀|");
        assert_eq!(press(cx, "|", &["':'", "'roc'", "escape", "enter"]), ":roc\n|");
        assert_eq!(press(cx, "|", &["':'", "'r'", "enter"]), ":r\n|");
        assert_eq!(press(cx, "at 10:30|", &["':'"]), "at 10:30:|");
        assert_eq!(press(cx, "hi :nope|", &["':'"]), "hi :nope:|");
        assert_eq!(press(cx, "```\n:rocket|\n```", &["':'"]), "```\n:rocket:|\n```");
    }

    #[gpui::test]
    fn double_brackets_offer_notes_and_footnotes_jump(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "");
        let entry = |name: &str, folder: &str| crate::notes::Entry {
            path: PathBuf::from(format!("/n/{folder}/{name}.md")),
            name: name.into(),
            draft: false,
            folder: folder.into(),
            root: PathBuf::new(),
        };
        editor.update(cx, |editor, _| editor.set_notes(&[entry("Plan", ""), entry("Plan", "Old"), entry("Recipes", "")]));
        cx.simulate_input("See [[rec");
        cx.simulate_keystrokes("enter");
        assert_eq!(editor.read_with(cx, |editor, _| editor.text.clone()), "See [[Recipes]]");
        cx.simulate_input(" [[pl");
        cx.simulate_keystrokes("down tab");
        assert_eq!(editor.read_with(cx, |editor, _| editor.text.clone()), "See [[Recipes]] [[Old/Plan]]");
        cx.simulate_input(" [[zzz");
        cx.simulate_keystrokes("enter");
        assert_eq!(editor.read_with(cx, |editor, _| editor.text.clone()), "See [[Recipes]] [[Old/Plan]] [[zzz\n");
    }

    #[gpui::test]
    fn markdown_links_offer_note_paths(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "");
        let entry = |name: &str, folder: &str| crate::notes::Entry {
            path: PathBuf::from(format!("/n/{folder}/{name}.md")),
            name: name.into(),
            draft: false,
            folder: folder.into(),
            root: PathBuf::new(),
        };
        editor.update(cx, |editor, _| {
            editor.set_directory("/n/Work".into());
            editor.set_notes(&[entry("Big plan", "Work"), entry("Recipes", "")]);
        });
        let text = |cx: &mut gpui::VisualTestContext| editor.read_with(cx, |editor, _| editor.text.clone());
        cx.simulate_input("[food](rec");
        cx.simulate_keystrokes("enter");
        assert_eq!(text(cx), "[food](../Recipes.md)");
        // Ctrl+L on selected text puts the caret in the `()` and offers every note right away.
        cx.simulate_input(" plan");
        editor.update(cx, |editor, cx| editor.select(22, 26, cx));
        cx.simulate_keystrokes("secondary-l enter");
        assert_eq!(text(cx), "[food](../Recipes.md) [plan](Big%20plan.md)");
        // Not in images or web addresses.
        cx.simulate_input(" ![x](re");
        cx.simulate_keystrokes("enter");
        assert!(text(cx).ends_with("![x](re\n"));
        cx.simulate_input("[x](https:re");
        cx.simulate_keystrokes("enter");
        assert!(text(cx).ends_with("[x](https:re\n"));
    }

    #[gpui::test]
    fn word_right_accepts_a_suggestion_word_by_word(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "run");
        editor.update(cx, |editor, cx| {
            editor.select(3, 3, cx);
            editor.suggestion = Some((3, " the following command:".into()));
        });
        let word = if cfg!(target_os = "macos") { "alt-right" } else { "ctrl-right" };
        cx.simulate_keystrokes(word);
        editor.read_with(cx, |editor, _| {
            assert_eq!((editor.text.as_str(), editor.head), ("run the", 7));
            assert_eq!(editor.suggestion, Some((7, " following command:".into())));
        });
        cx.simulate_keystrokes(&format!("{word} {word}"));
        editor.read_with(cx, |editor, _| assert_eq!((editor.text.as_str(), &editor.suggestion), ("run the following command:", &None)));
        // Without a suggestion it moves as before.
        cx.simulate_keystrokes("home");
        cx.simulate_keystrokes(word);
        editor.read_with(cx, |editor, _| assert_eq!(editor.text, "run the following command:"));
    }

    #[gpui::test]
    fn suggestions_are_laid_out_after_the_line(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "- **Milk**\n- Br");
        editor.update_in(cx, |editor, window, cx| {
            editor.select(15, 15, cx);
            editor.suggestion = Some((15, "ead and butter ".repeat(20)));
            let shaped = editor.shape(1, window);
            assert!(shaped.text.text.ends_with("butter "));
            assert!(shaped.rows.len() > 1, "a long suggestion wraps");
            // Clicks and arrow keys stop at the end of the real text.
            let last = shaped.rows.len() - 1;
            assert_eq!(shaped.row_end(last), shaped.display.text.len());
            assert_eq!(shaped.index_in_row(last, px(10_000.)), shaped.display.text.len());
            // Only on its own line.
            assert!(!editor.shape(0, window).text.text.contains("butter"));
        });
    }

    #[gpui::test]
    fn pasting_an_image_saves_it_beside_the_note(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("noted-test-{}-paste", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (editor, cx) = open(cx, "");
        editor.update(cx, |editor, _| editor.set_directory(folder.clone()));
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, b"png".to_vec());
        cx.write_to_clipboard(image.into());
        cx.simulate_keystrokes("secondary-v");
        let text = editor.read_with(cx, |editor, _| editor.text.clone());
        let name = text.strip_prefix("![](").and_then(|rest| rest.strip_suffix(".png)")).unwrap();
        assert_eq!(std::fs::read(folder.join(name).with_extension("png")).unwrap(), b"png");
        editor.update(cx, |editor, cx| {
            editor.select(0, editor.text.len(), cx);
            editor.add_image("a b.png", b"one", cx); // new
            editor.add_image("a b.png", b"one", cx); // the same file again: reused
            editor.add_image("a b.png", b"two", cx); // a different file: kept, not linked
            assert_eq!(editor.text, "![](a%20b.png)![](a%20b.png)");
        });
        assert_eq!(std::fs::read(folder.join("a b.png")).unwrap(), b"one");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn dropped_images_are_linked_and_resized(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("noted-test-{}-drop", std::process::id()));
        std::fs::create_dir_all(folder.join("note")).unwrap();
        std::fs::write(folder.join("a.png"), b"png").unwrap();
        std::fs::write(folder.join("b.txt"), b"text").unwrap();
        let (editor, cx) = open(cx, "");
        editor.update_in(cx, |editor, window, cx| {
            editor.set_directory(folder.join("note"));
            let paths = [folder.join("a.png"), folder.join("b.txt")];
            editor.drop_files(&paths, gpui::point(px(0.), px(0.)), window, cx);
            assert_eq!(editor.text, "![](a.png)"); // not the text file
            editor.set_width(0, 0, px(300.), cx);
            assert_eq!(editor.text, "![|300](a.png)");
            editor.set_width(0, 0, px(120.4), cx);
            assert_eq!(editor.text, "![|120](a.png)");
        });
        assert_eq!(std::fs::read(folder.join("note/a.png")).unwrap(), b"png");
        editor.update(cx, |editor, cx| {
            let mut moved = |text: &str, image: std::ops::Range<usize>, to: usize| {
                editor.open(text.into(), PathBuf::new(), PathBuf::new(), cx);
                editor.move_image(image, to, cx);
                editor.text.clone()
            };
            assert_eq!(moved("a\n![](x)\nb c\nd", 2..8, 13), "a\nb c\n![](x)\nd");
            assert_eq!(moved("a b\n![](x)", 4..10, 0), "![](x)\na b");
            assert_eq!(moved("a ![](x)b\nc", 2..8, 10), "a b\n![](x)\nc");
            assert_eq!(moved("a\n![](x)\nb", 2..8, 10), "a\nb\n![](x)"); // to the end
            assert_eq!(moved("![](x)\n![](y)", 0..6, 13), "![](y)\n![](x)"); // below a last image
            assert_eq!(moved("a\n![](x)\nb", 2..9, 2), "a\n![](x)\nb"); // its own line: a click
            assert_eq!(editor.reveal, Some(2..9)); // selected, with its markdown shown
        });
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn code_fences_close_themselves(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "```rs|\nrest", &["enter", "'x'"]), "```rs\nx|\n```\nrest");
        assert_eq!(press(cx, "```|\nx\n```", &["enter"]), "```\n|\nx\n```");
        assert_eq!(press(cx, "```\n  x|\n```", &["enter"]), "```\n  x\n  |\n```");
        assert_eq!(press(cx, "```py\nif x:|\n```", &["enter"]), "```py\nif x:\n    |\n```");
        assert_eq!(press(cx, "```py\ndef f():\n    return 1|\n```", &["enter"]), "```py\ndef f():\n    return 1\n|\n```");
        assert_eq!(press(cx, "```rs\nif x:|\n```", &["enter"]), "```rs\nif x:\n|\n```");
    }

    #[gpui::test]
    fn dragging_moves_or_copies_the_selection(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "one two three");
        editor.update(cx, |editor, cx| {
            editor.select(4, 8, cx); // "two "
            editor.drop_selection(0, false, cx);
            assert_eq!((editor.text.as_str(), editor.selection()), ("two one three", 0..4));
            editor.drop_selection(13, false, cx);
            assert_eq!((editor.text.as_str(), editor.selection()), ("one threetwo ", 9..13));
            editor.drop_selection(0, true, cx);
            assert_eq!((editor.text.as_str(), editor.selection()), ("two one threetwo ", 0..4));
        });
        cx.simulate_keystrokes("secondary-z secondary-z");
        editor.update(cx, |editor, _| assert_eq!(editor.text, "two one three"));
    }

    #[gpui::test]
    fn pasting_far_glides_to_the_caret(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "start");
        editor.update(cx, |editor, cx| editor.select(5, 5, cx));
        cx.run_until_parked();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("\nline".repeat(200)));
        cx.simulate_keystrokes("secondary-v");
        let mut glided = false;
        for _ in 0..100 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let gliding = editor.read_with(cx, |editor, _| editor.coast.is_some());
            glided |= gliding;
            if glided && !gliding {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(glided);
        editor.update(cx, |editor, _| {
            assert!(editor.coast.is_none());
            let last = editor.list.bounds_for_item(editor.doc.lines.len() - 1).unwrap();
            assert!(last.top() < editor.list.bounds.bottom(), "the caret's line is in view");
        });
    }

    #[gpui::test]
    fn wheel_steps_glide_and_swipes_fling(cx: &mut TestAppContext) {
        use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, TouchPhase, point};
        let (editor, cx) = open(cx, &"line\n".repeat(300));
        // Hovering first, as a real wheel would be.
        cx.simulate_mouse_move(point(px(300.), px(300.)), None, Modifiers::none());
        cx.run_until_parked();
        let scroll = |delta: ScrollDelta, cx: &mut VisualTestContext| {
            let position = point(px(300.), px(300.));
            cx.simulate_event(ScrollWheelEvent { position, delta, modifiers: Modifiers::none(), touch_phase: TouchPhase::Moved });
        };
        // Lets animation frames run until scrolling comes to rest, and returns where.
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..200 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
                if editor.read_with(cx, |editor, _| editor.coast.is_none()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            editor.read_with(cx, |editor, _| editor.scroll_offset())
        };
        // A wheel notch (three lines) glides rather than jumps.
        scroll(ScrollDelta::Lines(point(0., -3.)), cx);
        assert!(editor.read_with(cx, |editor, _| editor.coast.is_some()));
        assert_eq!(settle(cx), px(60.));
        // A swipe keeps going after its last movement.
        for _ in 0..6 {
            scroll(ScrollDelta::Pixels(point(px(0.), px(-30.))), cx);
            std::thread::sleep(Duration::from_millis(10));
        }
        let lifted = editor.read_with(cx, |editor, _| editor.scroll_offset());
        assert_eq!(lifted, px(240.));
        cx.executor().advance_clock(super::SWIPE_PAUSE);
        cx.run_until_parked();
        let flung = settle(cx);
        assert!(flung > lifted + px(100.), "it flung on");
        // A zero movement means the fingers lifted, so the fling starts without waiting.
        for _ in 0..6 {
            scroll(ScrollDelta::Pixels(point(px(0.), px(-30.))), cx);
            std::thread::sleep(Duration::from_millis(10));
        }
        scroll(ScrollDelta::Pixels(point(px(0.), px(0.))), cx);
        assert!(editor.read_with(cx, |editor, _| matches!(editor.coast, Some(super::Coast::Fling { .. }))));
        assert!(settle(cx) > flung + px(280.), "it flung on");
    }

    #[gpui::test]
    fn the_scrollbar_drags_the_view(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        let (editor, cx) = open(cx, &"line\n".repeat(300));
        cx.run_until_parked();
        let (thumb, max, right) = editor.read_with(cx, |editor, _| {
            let (_, thumb, max) = editor.scrollbar().expect("a long note has a scrollbar");
            (thumb, max, editor.list.bounds.right())
        });
        let grab = point(right - px(6.), px(4.) + thumb / 2.);
        cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(grab + point(px(0.), px(5000.)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(grab + point(px(0.), px(5000.)), MouseButton::Left, Modifiers::none());
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.selection(), 0..0, "the drag didn't select text");
            assert!((editor.scroll_offset() - max).abs() < px(1.), "dragged to the end");
        });
    }

    #[gpui::test]
    fn ctrl_enter_runs_the_script_under_the_caret(cx: &mut TestAppContext) {
        let text = "```python\nprint(1)\n```";
        assert_eq!(press(cx, "```python\nprint(1)|\n```", &["secondary-enter"]), "```python\nprint(1)|\n```");
        let (editor, cx) = open(cx, text);
        editor.update(cx, |editor, cx| editor.select(12, 12, cx));
        cx.simulate_keystrokes("secondary-enter");
        editor.read_with(cx, |editor, _| assert!(editor.script_run.is_some()));
    }

    #[gpui::test]
    fn clicking_run_places_output_below_its_script(cx: &mut TestAppContext) {
        use gpui::{Modifiers, point};
        let text = "```python\nprint(21 * 2)\n```\n\nAfter";
        let (editor, cx) = open(cx, text);
        cx.run_until_parked();
        let button = editor.update_in(cx, |editor, window, _| {
            let bounds = editor.list.bounds_for_item(0).unwrap();
            let shaped = editor.shape(0, window);
            let column_right = bounds.left() + (bounds.size.width + editor.column(window)) / 2.;
            let center = px(8. + (super::RUN_WIDTH - 8.) / 2.);
            point(column_right - center, bounds.top() + shaped.origin.y + shaped.line_height / 2.)
        });
        cx.simulate_click(button, Modifiers::none());
        editor.read_with(cx, |editor, _| {
            assert!(editor.script_run.is_some());
            assert_eq!(editor.text, text);
            assert_eq!(editor.selection(), 0..0);
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, window, cx| {
            let closing = editor.list.bounds_for_item(2).unwrap();
            assert!(closing.size.height > editor.shape(2, window).height);
            assert_eq!(closing.bottom(), editor.list.bounds_for_item(3).unwrap().top());

            editor.step(0..0, "Before\n\n", (0, 0), cx);
            let run = editor.script_run.as_ref().unwrap();
            assert_eq!(editor.doc.line_at(run.block.end), 4);
            assert_eq!(&editor.text[run.block.clone()], "```python\nprint(21 * 2)\n```");

            let at = editor.text.find("21").unwrap();
            editor.step(at..at + 2, "22", (0, 0), cx);
            assert!(editor.script_run.is_none());
        });
    }

    #[gpui::test]
    fn large_notes_shape_only_visible_rows_and_reuse_them(cx: &mut TestAppContext) {
        use std::rc::Rc;
        let (editor, cx) = open(cx, &"a short line\n".repeat(5000));
        cx.run_until_parked();
        let initial = editor.read_with(cx, |editor, _| {
            assert!(editor.list.shaped.len() < 100);
            assert!(editor.list.max_offset() > px(130_000.));
            editor.list.shaped[&1].clone()
        });
        editor.update(cx, |editor, cx| {
            editor.set_scroll_offset(px(15.));
            cx.notify();
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            assert!(Rc::ptr_eq(&initial, &editor.list.shaped[&1]));
            let start = editor.doc.lines[1].start;
            editor.step(start..start + 1, "the", (start, start), cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| assert_eq!(editor.list.shaped[&1].display.text, "the short line"));
    }

    #[gpui::test]
    fn a_cold_diagram_never_flashes_its_source(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "Intro\n```mermaid\nflowchart TD\n A --> B\n B --> C\n```\nAfter");
        let check = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| {
            assert!((1..=5).all(|ix| !editor.list.shaped.contains_key(&ix)));
            let after = editor.list.bounds_for_item(6).unwrap();
            if editor.list.shaped.contains_key(&6) {
                assert!(editor.diagrams.contains_key(&5));
                return Some(after.top());
            }
            None
        });
        let initial = check(cx);
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let loaded = check(cx).expect("the diagram and following text appeared");
        assert!(initial.is_none_or(|y| y == loaded));
        editor.update(cx, |editor, cx| {
            let at = editor.doc.lines[2].start;
            editor.select(at, at, cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| assert!(editor.list.shaped.contains_key(&2)));
    }

    #[gpui::test]
    fn scrolling_up_into_a_new_diagram_keeps_the_text_below_anchored(cx: &mut TestAppContext) {
        let text = "before\n".repeat(150) + "```mermaid\nflowchart TD\n A --> B\n B --> C\n```\nAfter\n" + &"end\n".repeat(150);
        let (editor, cx) = open(cx, &text);
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            assert!(editor.diagrams.is_empty());
            let top = editor.list.bounds_for_item(155).unwrap().top();
            editor.set_scroll_offset(top);
            cx.notify();
        });
        cx.run_until_parked();
        for step in 1..=8 {
            editor.update(cx, |editor, cx| {
                editor.set_scroll_offset(editor.scroll_offset() - px(10.));
                cx.notify();
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.list.bounds_for_item(155).unwrap().top(), px(10. * step as f32));
            });
        }
        editor.read_with(cx, |editor, _| assert!(editor.diagrams.contains_key(&154)));
    }

    #[gpui::test]
    fn invalid_mermaid_stays_editable(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "```mermaid\ngraph TD\n A -->\n```\nAfter");
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.list.shaped[&2].display.text, " A -->");
            assert!(editor.list.shaped.contains_key(&4));
        });
    }

    #[gpui::test]
    fn resizing_keeps_the_whole_note_scrollable(cx: &mut TestAppContext) {
        use gpui::size;
        let (editor, cx) = open(cx, &"line\n".repeat(300));
        cx.run_until_parked();
        let max = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.list.max_offset());
        let before = max(cx);
        cx.simulate_resize(size(px(700.), px(600.)));
        cx.run_until_parked();
        // gpui forgets every line's height when the width changes, so lines off screen would count as 0 px.
        assert!(max(cx) > before / 2., "still scrolls through the whole note: {:?} vs {before:?}", max(cx));
    }

    #[gpui::test]
    fn the_mouse_drags_the_selection(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        let (editor, cx) = open(cx, "one two three");
        cx.run_until_parked();
        // Finds a point on the text for an offset by sweeping across the first line.
        let at = |offset: usize, cx: &mut VisualTestContext| {
            editor.update_in(cx, |editor, window, _| {
                let top = editor.list.bounds_for_item(0).unwrap().top();
                (0..100)
                    .flat_map(|y| (0..2000).map(move |x| point(px(x as f32), top + px(y as f32))))
                    .find(|&p| editor.offset_at(p, window) == (offset, true))
                    .unwrap()
            })
        };
        editor.update(cx, |editor, cx| editor.select(4, 8, cx)); // "two "
        let (from, to) = (at(5, cx), at(13, cx));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        editor.update(cx, |editor, _| {
            assert_eq!((editor.text.as_str(), editor.selection()), ("one threetwo ", 9..13));
        });
        // A click on the selection without dragging just places the caret.
        let on = at(10, cx);
        cx.simulate_click(on, Modifiers::none());
        editor.update(cx, |editor, _| assert_eq!(editor.selection(), 10..10));
    }

    #[gpui::test]
    fn caret_skips_list_syntax(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "a\n- |b", &["left"]), "a|\n- b");
        assert_eq!(press(cx, "a|\n- b", &["right"]), "a\n- |b");
        assert_eq!(press(cx, "- [ ] ab|", &["home"]), "- [ ] |ab");
        assert_eq!(press(cx, "one two|", &["ctrl-left", "shift-end"]), "one |two|");
        assert_eq!(press(cx, "é🙂|", &["left", "backspace"]), "|🙂");
    }

    #[gpui::test]
    fn formatting_toggles(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "|ab", &["shift-end", "secondary-shift-b"]), "**|ab|**");
        assert_eq!(press(cx, "|ab", &["shift-end", "secondary-shift-b", "secondary-shift-b"]), "|ab|");
        assert_eq!(press(cx, "|ab", &["shift-end", "secondary-shift-b", "secondary-i"]), "***|ab|***");
        assert_eq!(
            press(cx, "|ab", &["shift-end", "secondary-shift-b", "secondary-i", "secondary-shift-b"]),
            "*|ab|*"
        );
        assert_eq!(press(cx, "|ab", &["shift-end", "secondary-l", "'u'"]), "[ab](u|)");
    }

    #[gpui::test]
    fn lines_turn_into_blocks_and_back(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "a|b", &["secondary-2"]), "## a|b");
        assert_eq!(press(cx, "## a|b", &["secondary-1"]), "# a|b");
        assert_eq!(press(cx, "# a|b", &["secondary-1"]), "a|b");
        assert_eq!(press(cx, "> - [ ] # a|", &["secondary-0"]), "a|");
        assert_eq!(press(cx, "|", &["secondary-shift-t", "'b'"]), "- [ ] b|");
        let all = |key| ["secondary-a", key];
        assert_eq!(press(cx, "|a\n\nb", &all("secondary-shift-l")), "- |a\n\n- b|");
        assert_eq!(press(cx, "|- a\n- b", &all("secondary-shift-l")), "|a\nb|");
        assert_eq!(
            press(cx, "|- a\n    - b\n    - c\n- d", &all("secondary-shift-o")),
            "1. |a\n    1. b\n    2. c\n2. d|"
        );
        assert_eq!(press(cx, "|a\n\nb", &all("secondary-shift-u")), "> |a\n> \n> b|");
        assert_eq!(press(cx, "|> a\nb", &all("secondary-shift-u")), "|a\nb|");
        assert_eq!(press(cx, "- [ ] a|", &["secondary-enter"]), "- [x] a|");
        assert_eq!(press(cx, "a|", &["secondary-enter"]), "- [ ] a|");
    }

    #[gpui::test]
    fn lines_move_duplicate_and_delete(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "a|\nbc\nd", &["alt-down", "alt-down", "alt-down"]), "bc\nd\na|");
        assert_eq!(press(cx, "a\n- b|", &["alt-up", "alt-up"]), "- b|\na");
        assert_eq!(press(cx, "a|\nb", &["secondary-shift-d"]), "a\na|\nb");
        assert_eq!(press(cx, "a|\nb", &["secondary-shift-k"]), "|b");
        assert_eq!(press(cx, "a\nb|", &["secondary-shift-k"]), "a|");
        assert_eq!(press(cx, "a|", &["secondary-shift-k", "secondary-shift-k", "secondary-z"]), "a|");
    }

    #[gpui::test]
    fn undo_goes_back_word_by_word(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "|", &["'one two'", "secondary-z"]), "one |");
        assert_eq!(press(cx, "|", &["'one two'", "secondary-z", "secondary-z"]), "|");
        assert_eq!(
            press(cx, "|", &["'one two'", "secondary-z", "secondary-z", "secondary-y", "secondary-y"]),
            "one two|"
        );
        let all = ["secondary-a", "backspace", "secondary-z"];
        assert_eq!(press(cx, "a\nb|\n- c", &all), "|a\nb\n- c|");
        let cut = ["secondary-a", "secondary-x", "secondary-v", "secondary-v"];
        assert_eq!(press(cx, "a\n|b", &cut), "a\nba\nb|");
    }

    #[gpui::test]
    fn clicking_a_checkbox_keeps_the_caret(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "a\n- [ ] b");
        editor.update(cx, |editor, cx| {
            editor.toggle_task(1, cx);
            assert_eq!(editor.text, "a\n- [x] b");
            editor.toggle_task(1, cx);
            assert_eq!((editor.text.as_str(), editor.head, editor.reveal.clone()), ("a\n- [ ] b", 0, None));
        });
    }

    #[gpui::test]
    fn the_caret_blinks_and_holds_still_while_typing(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "one");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let blink = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(super::BLINK);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| editor.caret_on)
        };
        assert!(!blink(cx));
        assert!(blink(cx));
        assert!(!blink(cx));
        cx.simulate_input("!");
        assert!(editor.read_with(cx, |editor, _| editor.caret_on));
    }

    /// Like `press`, with the caret at `^`, since tables are full of `|`.
    fn press_in_table(cx: &mut TestAppContext, text: &str, keys: &[&str]) -> String {
        let caret = text.find('^').unwrap();
        let (editor, cx) = open(cx, &text.replacen('^', "", 1));
        editor.update(cx, |editor, cx| editor.select(caret, caret, cx));
        cx.run_until_parked();
        for key in keys {
            match key.strip_prefix('\'') {
                Some(text) => cx.simulate_input(text.trim_end_matches('\'')),
                None => cx.simulate_keystrokes(key),
            }
        }
        editor.read_with(cx, |editor, _| {
            let mut text = editor.text.clone();
            text.insert(editor.head, '^');
            text
        })
    }

    #[gpui::test]
    fn tab_and_enter_move_through_tables(cx: &mut TestAppContext) {
        let table = "| a | bb |\n|-|-:|\n| c | d |";
        let at = |after: &str| table.replacen(after, &format!("{after}^"), 1);
        assert_eq!(press_in_table(cx, &at("a"), &["tab"]), "| a   |  bb^ |\n| --- | --: |\n| c   |   d |");
        assert_eq!(press_in_table(cx, &at("d"), &["tab", "'x'"]), "| a   |  bb |\n| --- | --: |\n| c   |   d |\n| x^    |     |");
        assert_eq!(press_in_table(cx, &at("c"), &["shift-tab"]), "| a   |  bb^ |\n| --- | --: |\n| c   |   d |");
        assert_eq!(press_in_table(cx, &at("a"), &["enter", "'new'"]), "| a   |  bb |\n| --- | --: |\n| new^    |     |\n| c   |   d |");
        // Enter on an empty last row leaves the table.
        assert_eq!(press_in_table(cx, &format!("{table}\n| ^| |"), &["enter"]), format!("{table}\n\n^"));
        assert_eq!(press_in_table(cx, "x^", &["enter"]), "x\n^");
    }

    #[gpui::test]
    fn commands_change_tables(cx: &mut TestAppContext) {
        use super::{EditTable, InsertTable, TableChange};
        let run = |cx: &mut TestAppContext, text: &str, action: Box<dyn gpui::Action>| {
            let caret = text.find('^').unwrap();
            let (editor, cx) = open(cx, &text.replacen('^', "", 1));
            editor.update(cx, |editor, cx| editor.select(caret, caret, cx));
            cx.update(|window, cx| window.dispatch_action(action, cx));
            editor.read_with(cx, |editor, _| editor.text.clone())
        };
        let table = "| a | b |\n|-|-|\n| c^ | d |";
        assert_eq!(run(cx, table, Box::new(EditTable(TableChange::AddColumn))), "| a   |     | b   |\n| --- | --- | --- |\n| c   |     | d   |");
        assert_eq!(run(cx, table, Box::new(EditTable(TableChange::DeleteColumn))), "| b   |\n| --- |\n| d   |");
        assert_eq!(run(cx, table, Box::new(EditTable(TableChange::DeleteRow))), "| a   | b   |\n| --- | --- |");
        assert_eq!(run(cx, table, Box::new(EditTable(TableChange::AddRow))), "| a   | b   |\n| --- | --- |\n| c   | d   |\n|     |     |");
        assert_eq!(run(cx, "Intro^", Box::new(InsertTable)), "Intro\n\n| Column 1 | Column 2 |\n| -------- | -------- |\n|          |          |");
        // The lines and the table below aren't made part of the new one.
        let new = "| Column 1 | Column 2 |\n| -------- | -------- |\n|          |          |";
        assert_eq!(run(cx, "a^\nb", Box::new(InsertTable)), format!("a\n\n{new}\n\nb"));
        assert_eq!(run(cx, "| a^ |\n|-|\n| b |\n\nc", Box::new(InsertTable)), format!("| a |\n|-|\n| b |\n\n{new}\n\nc"));
    }

    #[gpui::test]
    fn moving_through_a_table_is_nothing_to_undo(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "| a   | b   |\n| --- | --- |\n| c   | d   |");
        editor.update(cx, |editor, cx| editor.select(3, 3, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("tab tab");
        editor.read_with(cx, |editor, _| assert!(editor.undo.is_empty()));
    }

    #[gpui::test]
    fn new_text_from_elsewhere_ends_what_was_going_on(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "a long line of text");
        editor.update_in(cx, |editor, window, cx| {
            editor.select(19, 19, cx);
            // As an input method does while a word is being composed.
            editor.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            assert!(editor.apply("a long line of textni", "a".into(), None, cx));
            editor.replace_text_in_range(None, "b", window, cx);
            assert_eq!(editor.text, "ab");
        });
    }

    #[gpui::test]
    fn each_note_keeps_its_undo_steps(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "");
        let text = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.text.clone());
        editor.update(cx, |editor, cx| {
            let (a, b) = (PathBuf::from("a.md"), PathBuf::from("b.md"));
            editor.open("one".into(), a.clone(), PathBuf::new(), cx);
            editor.select(3, 3, cx);
            editor.insert(" two", cx);
            editor.open("x".into(), b, PathBuf::new(), cx);
            assert!(editor.undo.is_empty());
            // Back to a, which changed elsewhere meanwhile: that change is one more step.
            editor.open("zero one two".into(), a, PathBuf::new(), cx);
        });
        assert_eq!(text(cx), "zero one two");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(cx), "one two");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(cx), "one");
    }

    #[gpui::test]
    fn keys_for_words_paragraphs_and_wrapping(cx: &mut TestAppContext) {
        assert_eq!(press(cx, "|one two", &["ctrl-delete"]), "| two");
        assert_eq!(press(cx, "one|\ntwo", &["ctrl-delete"]), "one|two");
        assert_eq!(press(cx, "a|\nb\n\nc\nd\n\ne", &["ctrl-down"]), "a\nb\n\n|c\nd\n\ne");
        assert_eq!(press(cx, "a\n\nc\nd|", &["ctrl-up"]), "a\n\n|c\nd");
        assert_eq!(press(cx, "a\n\n|c\nd", &["ctrl-up"]), "|a\n\nc\nd");
        assert_eq!(press(cx, "|a\n\nb", &["ctrl-shift-down"]), "|a\n\n|b");
        assert_eq!(press(cx, "|ab", &["shift-end", "'*'", "'*'"]), "**|ab|**");
        assert_eq!(press(cx, "|ab", &["shift-end", "'['"]), "[|ab|]");
        assert_eq!(press(cx, "|ab", &["shift-end", "'x'"]), "x|");
    }

    #[gpui::test]
    fn pages_move_by_height(cx: &mut TestAppContext) {
        let mut moved = |line: &str| {
            let after = press(cx, &format!("|{}", format!("{line}\n").repeat(200)), &["pagedown"]);
            after[..after.find('|').unwrap()].matches('\n').count()
        };
        let (plain, headings) = (moved("line"), moved("# heading"));
        assert!(plain > headings * 2 && headings > 1, "{plain} lines vs {headings} headings");
    }

    #[gpui::test]
    fn input_methods_get_offsets_and_bounds(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx, "a🙂\nb é\n\n🙂c");
        cx.run_until_parked();
        editor.update_in(cx, |editor, window, cx| {
            let text = editor.text.clone();
            for ix in (0..=text.len()).filter(|ix| text.is_char_boundary(*ix)) {
                let utf16 = text[..ix].encode_utf16().count();
                assert_eq!(editor.utf16_range(&(ix..ix)), utf16..utf16);
                assert_eq!(editor.byte_range(&(utf16..utf16)), ix..ix);
            }
            let first = editor.bounds_for_range(0..1, Bounds::default(), window, cx).unwrap();
            let second = editor.bounds_for_range(4..5, Bounds::default(), window, cx).unwrap(); // "b"
            assert!(first.size.width > px(0.) && second.top() > first.top());
        });
    }
}
