//! Runs one plugin on a thread of its own, in its own QuickJS engine. It never touches the editor: messages come in,
//! and what the plugin wants goes out in one `Outcome` per message, so a slow or stuck plugin can't hold up typing.

use super::{
    Manifest,
    view::{self, Drawing},
};
use crate::{
    markdown,
    notes::{self, Entry, Note},
    script::Language,
    theme,
};
use futures::channel::oneshot;
use rquickjs::{Context, Ctx, Function, Module, Object, Runtime, Value as Js};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque, hash_map::DefaultHasher},
    fs,
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    ops::Range,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

const API: &str = include_str!("api.js");
/// How long a plugin may compute. Waiting for a file or the network doesn't count.
// shortcut: a few built-in loops, as in `[].join.call({ length: 1e15 })`, never check the time and keep a core busy
// until Noted quits; run plugins as processes if that ever matters.
const COMMAND_LIMIT: Duration = Duration::from_secs(5);
const EVENT_LIMIT: Duration = Duration::from_secs(1);
/// A plugin that overruns this often is stopped.
const STRIKES: u32 = 3;
const MEMORY: usize = 64 * 1024 * 1024;
const DATA_LIMIT: usize = 5 * 1024 * 1024;
const PAGE_LIMIT: u64 = 5 * 1024 * 1024;
const MAX_FOUND: usize = 2000;
const MAX_HIGHLIGHTS: usize = 5000;
const MAX_REGISTERED: usize = 200;

/// The open note at some moment.
#[derive(Clone)]
pub struct Open {
    pub path: PathBuf,
    pub name: String,
    pub text: Arc<str>,
}

/// What plugin threads may look at while they run.
#[derive(Default)]
pub struct Shared {
    pub entries: Vec<Entry>,
    /// Where new notes go.
    pub folder: PathBuf,
    pub drafts: PathBuf,
    pub open: Option<Open>,
}

pub enum Message {
    /// Something happened to the open note.
    Note { event: &'static str, note: Open, from: Option<PathBuf> },
    /// The user ran a command, clicked something or answered. `call` says what; the selection is in bytes.
    Call { call: Value, note: Open, selection: Range<usize> },
    Setting { key: String, value: Value },
    /// Other notes changed.
    Notes,
    /// Draw a code block. Clicks in it come back with the same `view`.
    Block { language: String, source: Arc<str>, view: String, reply: oneshot::Sender<Result<Arc<Drawing>, String>> },
}

#[derive(Debug, PartialEq)]
pub struct Setting {
    pub key: String,
    pub name: String,
    pub description: String,
    /// A bool, number or string, as its default is.
    pub value: Value,
    pub kind: String,
}

/// What a plugin has to offer.
#[derive(Debug, Default)]
pub struct Registered {
    pub commands: Vec<String>,
    pub blocks: Vec<String>,
    pub panels: Vec<String>,
    pub settings: Vec<Setting>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Highlight {
    Background,
    Underline,
}

/// A change to the open note, made from `base`.
#[derive(Debug)]
pub struct Edit {
    pub path: PathBuf,
    pub base: Arc<str>,
    pub text: String,
    /// `None` leaves the selection on its text.
    pub selection: Option<Range<usize>>,
}

pub type Highlights = Vec<(Range<usize>, Highlight)>;

#[derive(Default)]
pub struct Outcome {
    pub registered: Option<Registered>,
    pub panels: Option<Vec<Arc<Drawing>>>,
    /// Byte ranges in the text they were found in.
    pub highlights: Option<(Arc<str>, Highlights)>,
    pub edits: Vec<Edit>,
    pub notice: Option<String>,
    /// A note to open, and a line in it.
    pub open: Option<(PathBuf, Option<usize>)>,
    pub ask: Option<(String, String)>,
    pub error: Option<String>,
    /// Whether it changed notes on disk.
    pub wrote: bool,
    /// Whether its code blocks may look different now.
    pub refresh: bool,
    /// Whether it has ended, by itself or for being too slow.
    pub stopped: bool,
}

struct Host {
    manifest: Manifest,
    folder: PathBuf,
    shared: Arc<Mutex<Shared>>,
    deadline: Cell<Instant>,
    overran: Cell<bool>,
    wrote: Cell<bool>,
    /// Whether the plugin runs for an event, which mustn't change the open note: that would set off the next event.
    event: Cell<bool>,
    edits: RefCell<Vec<Edit>>,
    /// The open note as the plugin last saw it: what it writes was made from this.
    seen: RefCell<Option<Open>>,
    /// A hash of what it last wrote to each note, to tell the user's work from its own.
    written: RefCell<HashMap<PathBuf, u64>>,
    /// Set once it was turned off.
    stop: Arc<AtomicBool>,
}

/// Runs until every sender of `messages` is gone or `stop` is set. `folder` is the plugin's own.
pub fn run(manifest: Manifest, folder: PathBuf, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>, messages: Receiver<Message>, send: impl Fn(Outcome)) {
    let host = Rc::new(Host {
        manifest,
        folder,
        shared,
        deadline: Cell::new(Instant::now()),
        overran: Cell::new(false),
        wrote: Cell::new(false),
        event: Cell::new(false),
        edits: RefCell::default(),
        seen: RefCell::default(),
        written: RefCell::default(),
        stop,
    });
    if let Err(error) = serve(&host, messages, &send) {
        send(Outcome { error: Some(error), stopped: true, ..Outcome::default() });
    }
}

fn serve(host: &Rc<Host>, messages: Receiver<Message>, send: &impl Fn(Outcome)) -> Result<(), String> {
    let source = fs::read_to_string(host.folder.join("main.js")).map_err(|error| format!("can't read main.js: {error}"))?;
    let data = match fs::read_to_string(host.folder.join("data.json")) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => "null".into(),
        Err(error) => return Err(format!("can't read its data: {error}")),
    };
    let runtime = Runtime::new().map_err(|error| error.to_string())?;
    runtime.set_memory_limit(MEMORY);
    let context = Context::full(&runtime).map_err(|error| error.to_string())?;
    runtime.set_interrupt_handler(Some(Box::new({
        let host = host.clone();
        move || {
            let over = host.stopped() || Instant::now() > host.deadline.get();
            host.overran.set(host.overran.get() || over);
            over
        }
    })));
    // Everything stays in this closure: only this thread uses the engine.
    context.with(|ctx| {
        let api: Object = host.limited(&ctx, COMMAND_LIMIT, || {
            let make: Function = ctx.eval(API)?;
            let called = host.clone();
            let call = Function::new(ctx.clone(), move |name: String, args: String| {
                let start = Instant::now();
                let args = serde_json::from_str(&args).map_err(|error| format!("{name} can't take that: {error}"));
                let result = match args.and_then(|args: Value| called.call(&name, &args)) {
                    Ok(ok) => json!({ "ok": ok }),
                    Err(error) => json!({ "error": error }),
                };
                called.deadline.set(called.deadline.get() + start.elapsed());
                result.to_string()
            })?;
            make.call((call,))
        })?;
        host.limited(&ctx, COMMAND_LIMIT, || {
            let (module, evaluated) = Module::declare(ctx.clone(), "main.js", source)?.eval()?;
            evaluated.finish::<()>()?;
            let class: Js = module.namespace()?.get("default").unwrap_or(Js::new_undefined(ctx.clone()));
            api.get::<_, Function>("load")?.call::<_, ()>((class, data))
        })?;
        let mut outcome = host.finish(&ctx, &api, None)?;
        // One that doesn't get through its onload has nothing to offer.
        outcome.stopped = outcome.error.is_some();
        let stopped = outcome.stopped;
        send(outcome);
        if stopped {
            return Ok(());
        }
        let mut waiting = VecDeque::new();
        if let Some(note) = host.shared().open.clone() {
            waiting.push_back(Message::Note { event: "open", note, from: None });
        }
        let mut strikes = 0;
        loop {
            if waiting.is_empty() {
                match messages.recv() {
                    Ok(message) => waiting.push_back(message),
                    Err(_) => return Ok(()),
                }
            }
            waiting.extend(messages.try_iter());
            let Some(message) = waiting.pop_front() else { continue };
            if host.stopped() {
                return Ok(());
            }
            host.overran.set(false);
            match message {
                Message::Block { language, source, view, reply } => {
                    // The block was edited or closed in the meantime.
                    if reply.is_canceled() {
                        continue;
                    }
                    let drawn = host.block(&ctx, &api, &language, &source, &view);
                    reply.send(drawn).ok();
                }
                // Only the newest text matters.
                Message::Note { event: "change", .. } if waiting.iter().any(|next| matches!(next, Message::Note { .. })) => continue,
                Message::Notes if waiting.iter().any(|next| matches!(next, Message::Notes)) => continue,
                message => send(host.handle(&ctx, &api, message)?),
            }
            strikes += u32::from(host.overran.get());
            if strikes >= STRIKES {
                return Err("stopped, because it was too slow three times".into());
            }
        }
    })
}

impl Host {
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Runs `f` and the promises it leaves, for at most `limit`.
    fn limited<'js, T>(&self, ctx: &Ctx<'js>, limit: Duration, f: impl FnOnce() -> rquickjs::Result<T>) -> Result<T, String> {
        self.deadline.set(Instant::now() + limit);
        let result = f().map_err(|error| rquickjs::CaughtError::from_error(ctx, error).to_string());
        let jobs = ctx.drain_jobs().map_err(|error| error.to_string());
        if self.overran.get() {
            return Err(format!("took longer than {} s", limit.as_secs()));
        }
        jobs.and(result)
    }

    fn handle<'js>(&self, ctx: &Ctx<'js>, api: &Object<'js>, message: Message) -> Result<Outcome, String> {
        let (mut json, note, limit, refresh) = match message {
            Message::Note { event, note, from } => {
                (json!({ "kind": "note", "event": event, "from": from.map(|from| from.to_string_lossy().into_owned()) }), Some((note, None)), EVENT_LIMIT, false)
            }
            Message::Call { call, note, selection } => (call, Some((note, Some(selection))), COMMAND_LIMIT, true),
            Message::Setting { key, value } => (json!({ "kind": "setting", "key": key, "value": value }), None, EVENT_LIMIT, true),
            Message::Notes => (json!({ "kind": "notes" }), None, EVENT_LIMIT, false),
            Message::Block { .. } => unreachable!("blocks are drawn, not handled"),
        };
        json["colors"] = colors();
        if let Some((note, selection)) = &note {
            json["note"] = json!({ "path": note.path.to_string_lossy(), "name": note.name, "text": &*note.text });
            if let Some(range) = selection {
                json["selection"] = json!([utf16(&note.text, range.start), utf16(&note.text, range.end)]);
            }
        }
        self.event.set(json["kind"] == "note" || json["kind"] == "setting");
        self.edits.borrow_mut().clear();
        *self.seen.borrow_mut() = note.as_ref().map(|(note, _)| note.clone());
        let json = json.to_string();
        let handled = self.limited(ctx, limit, || api.get::<_, Function>("handle")?.call::<_, ()>((json,)));
        // Also after an error, so that nothing of it is left for the next message.
        let note = note.map(|(note, _)| note).or_else(|| self.shared().open.clone());
        let mut outcome = self.finish(ctx, api, note)?;
        outcome.refresh = refresh;
        if let Err(error) = handled {
            outcome.edits.clear();
            outcome.error = Some(error);
        }
        Ok(outcome)
    }

    /// Collects what the plugin wants. `Err` if the engine is beyond use.
    fn finish<'js>(&self, ctx: &Ctx<'js>, api: &Object<'js>, note: Option<Open>) -> Result<Outcome, String> {
        // An overrun is counted once, not again for drawing panels in time.
        let overran = self.overran.replace(false);
        let finished = self.limited(ctx, EVENT_LIMIT, || api.get::<_, Function>("finish")?.call::<_, String>(()));
        self.overran.set(overran || self.overran.get());
        let json = match finished {
            Ok(json) => json,
            Err(error) => return Ok(Outcome { error: Some(error), wrote: self.wrote.take(), ..Outcome::default() }),
        };
        let json: Value = match serde_json::from_str(&json) {
            Ok(json) => json,
            Err(error) => return Ok(Outcome { error: Some(error.to_string()), wrote: self.wrote.take(), ..Outcome::default() }),
        };
        let string = |value: &Value| value.as_str().map(str::to_string);
        let mut outcome = Outcome {
            registered: json.get("registered").map(registered),
            panels: json["panels"].as_array().map(|panels| panels.iter().map(|panel| Arc::new(view::parse(panel))).collect()),
            edits: self.edits.take(),
            notice: string(&json["notice"]),
            ask: json.get("ask").and_then(|ask| Some((string(&ask["question"])?, string(&ask["value"])?))),
            error: string(&json["error"]),
            wrote: self.wrote.take(),
            ..Outcome::default()
        };
        if let Some(open) = json.get("open")
            && let Some(path) = string(&open["path"])
        {
            // Any plugin sees the open note, so opening another shows it that one.
            let own = self.shared().open.as_ref().is_some_and(|open| open.path == Path::new(&path));
            let may = if own { Ok(()) } else { self.may("notes:read").or_else(|_| self.may("notes:write")) };
            match may.and_then(|()| self.note(&path)) {
                Ok(path) => outcome.open = Some((path, open["line"].as_u64().map(|line| line as usize))),
                Err(error) => outcome.error = Some(error),
            }
        }
        if let Some(note) = note {
            if let Some(found) = json["highlights"].as_array() {
                let mut highlights: Vec<_> = found.iter().take(MAX_HIGHLIGHTS).filter_map(|found| {
                    let range = bytes(&note.text, found["from"].as_u64()?, found["to"].as_u64()?);
                    let style = if found["style"] == "underline" { Highlight::Underline } else { Highlight::Background };
                    (!range.is_empty()).then_some((range, style))
                }).collect();
                highlights.sort_by_key(|(range, _)| range.start);
                outcome.highlights = Some((note.text.clone(), highlights));
            }
            if let Some(edit) = json.get("edit")
                && let (Some(text), Some(from), Some(to)) = (string(&edit["text"]), edit["from"].as_u64(), edit["to"].as_u64())
            {
                let selection = Some(bytes(&text, from, to));
                outcome.edits.push(Edit { path: note.path, base: note.text, text, selection });
            }
        }
        Ok(outcome)
    }

    fn block<'js>(&self, ctx: &Ctx<'js>, api: &Object<'js>, language: &str, source: &str, view: &str) -> Result<Arc<Drawing>, String> {
        let json = json!({ "kind": "block", "language": language, "source": source, "view": view, "colors": colors() }).to_string();
        let drawn = self.limited(ctx, EVENT_LIMIT, || api.get::<_, Function>("draw")?.call::<_, String>((json,)))?;
        let drawn: Value = serde_json::from_str(&drawn).map_err(|error| error.to_string())?;
        Ok(Arc::new(view::parse(&drawn)))
    }

    fn may(&self, permission: &str) -> Result<(), String> {
        let allowed = self.manifest.permissions.iter().any(|have| have == permission);
        allowed.then_some(()).ok_or_else(|| format!("needs the “{permission}” permission in its manifest.json"))
    }

    /// A note plugins may use: one of those Noted lists.
    fn note(&self, path: &str) -> Result<PathBuf, String> {
        let shared = self.shared();
        let open = shared.open.as_ref().is_some_and(|open| open.path == Path::new(path));
        let listed = open || shared.entries.iter().any(|entry| entry.path == Path::new(path));
        listed.then(|| path.into()).ok_or_else(|| format!("there is no note {path}"))
    }

    /// The open note's text, if that's the one at `path`, with what the plugin already changed in it. `read` is
    /// whether it asked for this note: with others it may still write what it made from an earlier text.
    fn open_text(&self, path: &Path, read: bool) -> Option<String> {
        let open = self.shared().open.clone().filter(|open| open.path == path)?;
        if let Some(edit) = self.edits.borrow().iter().find(|edit| edit.path == path) {
            return Some(edit.text.clone());
        }
        let text = open.text.to_string();
        let mut seen = self.seen.borrow_mut();
        if read || seen.as_ref().is_none_or(|seen| seen.path != path) {
            *seen = Some(open);
        }
        Some(text)
    }

    /// The notes' texts, the open one as it is in the editor.
    fn texts(&self) -> Vec<(Entry, String)> {
        let entries = self.shared().entries.clone();
        entries.into_iter().filter_map(|entry| {
            let text = match self.open_text(&entry.path, false) {
                Some(text) => text,
                None => Note::new(entry.path.clone()).read().ok()??,
            };
            Some((entry, text))
        }).collect()
    }

    fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        if self.stopped() {
            return Err("it was turned off".into());
        }
        let text = |ix: usize| args[ix].as_str().ok_or_else(|| format!("{name} needs text"));
        match name {
            "log" => {
                eprintln!("{}: {}", self.manifest.id, text(0)?);
                Ok(Value::Null)
            }
            "store" => {
                let data = args[0].to_string();
                if data.len() > DATA_LIMIT {
                    return Err("can't keep more than 5 MB of data".into());
                }
                replace(&self.folder.join("data.json"), data.as_bytes()).map_err(|error| format!("can't save its data: {error}"))?;
                Ok(Value::Null)
            }
            "list" => {
                self.may("notes:read")?;
                let entries = self.shared().entries.clone();
                Ok(entries.iter().map(|entry| {
                    let modified = fs::metadata(&entry.path).and_then(|file| file.modified()).ok();
                    let modified = modified.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map(|time| time.as_millis() as u64);
                    let mut json = listed(entry);
                    json["modified"] = json!(modified);
                    json
                }).collect())
            }
            "read" => {
                self.may("notes:read")?;
                let path = self.note(text(0)?)?;
                if let Some(text) = self.open_text(&path, true) {
                    return Ok(json!(text));
                }
                let read = Note::new(path).read().map_err(|error| format!("can't read the note: {error}"))?;
                Ok(json!(read.unwrap_or_default()))
            }
            "search" => {
                self.may("notes:read")?;
                let wanted = text(0)?.to_lowercase();
                let mut found = Vec::new();
                for (entry, text) in self.texts() {
                    for (ix, line) in text.lines().enumerate().filter(|(_, line)| line.to_lowercase().contains(&wanted)) {
                        let mut json = listed(&entry);
                        json["line"] = json!(ix + 1);
                        json["text"] = json!(line);
                        found.push(json);
                    }
                    if found.len() >= MAX_FOUND {
                        found.truncate(MAX_FOUND);
                        break;
                    }
                }
                Ok(found.into())
            }
            "properties" => {
                self.may("notes:read")?;
                Ok(self.texts().into_iter().map(|(entry, text)| {
                    let properties = markdown::front_matter(&text).map(|(_, properties)| properties).unwrap_or_default();
                    let mut json = listed(&entry);
                    json["properties"] = properties.into_iter().map(|property| {
                        let mut values = property.values;
                        (property.key, if values.len() > 1 { json!(values) } else { json!(values.pop().unwrap_or_default()) })
                    }).collect::<serde_json::Map<_, _>>().into();
                    json
                }).collect())
            }
            "write" => {
                self.may("notes:write")?;
                let (path, new) = (self.note(text(0)?)?, text(1)?);
                let open = self.shared().open.clone().filter(|open| open.path == path);
                if let Some(open) = open {
                    // The editor has it, and may be ahead of the file.
                    if self.event.get() {
                        return Err("an event can't change the open note, use a command".into());
                    }
                    let mut edits = self.edits.borrow_mut();
                    if let Some(edit) = edits.iter_mut().find(|edit| edit.path == path) {
                        edit.text = new.into();
                        return Ok(Value::Null);
                    }
                    // Not the text of now: the user may have typed since the plugin read it, and mustn't lose that.
                    let base = self.seen.borrow().as_ref().filter(|seen| seen.path == path).map_or(open.text, |seen| seen.text.clone());
                    edits.push(Edit { path, base, text: new.into(), selection: None });
                    return Ok(Value::Null);
                }
                let drafts = self.shared().drafts.clone();
                let mut note = Note::new(path);
                let hash = |text: &str| {
                    let mut hasher = DefaultHasher::new();
                    text.hash(&mut hasher);
                    hasher.finish()
                };
                let written = note.read().and_then(|old| {
                    // Writing would bring back a note that was deleted or renamed.
                    let old = old.ok_or(io::ErrorKind::NotFound)?;
                    if old != new {
                        // Always kept, unless it's only what this plugin wrote before.
                        let own = self.written.borrow().get(&note.path) == Some(&hash(&old));
                        notes::keep_version(&drafts, &note.path, &old, !own)?;
                    }
                    note.write(new)
                });
                written.map_err(|error| format!("can't change the note: {error}"))?;
                self.written.borrow_mut().insert(note.path, hash(new));
                self.wrote.set(true);
                Ok(Value::Null)
            }
            "create" => {
                self.may("notes:write")?;
                let path = self.create(text(0)?, args[1].as_str().unwrap_or_default())?;
                self.wrote.set(true);
                Ok(json!(path.to_string_lossy()))
            }
            "fetch" => {
                self.may("network")?;
                fetch(text(0)?, &args[1])
            }
            _ => Err(format!("there is no {name}")),
        }
    }

    /// Creates `name` or `folder/name` in the folder new notes go to. Never replaces one.
    fn create(&self, name: &str, text: &str) -> Result<PathBuf, String> {
        let name = name.strip_suffix(".md").unwrap_or(name);
        let parts: Vec<_> = Path::new(name).components().collect();
        let plain = parts.iter().all(|part| matches!(part, Component::Normal(part) if !part.to_string_lossy().starts_with('.')));
        let (Some(Component::Normal(last)), true) = (parts.last(), plain) else {
            return Err(format!("can't create “{name}”: use a name, or folder/name"));
        };
        let root = self.shared().folder.clone();
        if root.as_os_str().is_empty() {
            return Err("new notes need a folder: add one to the sidebar first".into());
        }
        let subfolder = Path::new(name).parent().unwrap_or(Path::new(""));
        let path = root.join(subfolder).join(notes::file_name(&last.to_string_lossy()));
        let created = fs::create_dir_all(root.join(subfolder)).and_then(|()| {
            fs::File::create_new(&path)?.write_all(text.as_bytes())
        });
        created.map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => format!("there already is a note “{name}”"),
            _ => format!("can't create “{name}”: {error}"),
        })?;
        let folder = subfolder.to_string_lossy().into_owned();
        // Noted lists it soon; until then this lets the plugin open it.
        self.shared().entries.push(Entry { path: path.clone(), name: notes::name(&path), draft: false, folder, root });
        Ok(path)
    }
}

fn listed(entry: &Entry) -> Value {
    json!({ "path": entry.path.to_string_lossy(), "name": entry.name, "folder": entry.folder, "draft": entry.draft })
}

/// The theme's colors, as plugins use them in SVG.
fn colors() -> Value {
    let c = &theme::current().colors;
    let hex = |color: u32| format!("#{:06x}", color >> 8);
    json!({
        "text": hex(c.text), "heading": hex(c.heading), "soft": hex(c.soft), "muted": hex(c.muted), "accent": hex(c.accent),
        "background": hex(c.background), "surface": hex(c.surface), "outline": hex(c.outline), "error": hex(c.error),
    })
}

fn registered(json: &Value) -> Registered {
    let strings = |key: &str| -> Vec<String> {
        json[key].as_array().into_iter().flatten().filter_map(Value::as_str).take(MAX_REGISTERED).map(str::to_string).collect()
    };
    let plain = |language: &String| {
        // Noted draws or runs these itself.
        language != "mermaid"
            && Language::from_fence(language).is_none()
            && !language.is_empty()
            && language.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    Registered {
        commands: strings("commands"),
        blocks: strings("blocks").into_iter().filter(plain).collect(),
        panels: strings("panels"),
        settings: json["settings"].as_array().into_iter().flatten().take(MAX_REGISTERED).filter_map(|setting| {
            let string = |key: &str| setting[key].as_str().map(str::to_string);
            let kind = string("type").filter(|kind| ["boolean", "number", "string"].contains(&kind.as_str()))?;
            Some(Setting { key: string("key")?, name: string("name")?, description: string("description")?, value: setting["value"].clone(), kind })
        }).collect(),
    }
}

/// JavaScript counts text in UTF-16 units.
fn utf16(text: &str, offset: usize) -> usize {
    text[..text.floor_char_boundary(offset)].encode_utf16().count()
}

fn bytes(text: &str, from: u64, to: u64) -> Range<usize> {
    let offset = |wanted: u64| {
        let mut units = 0;
        text.char_indices().find(|(_, c)| {
            let here = units >= wanted;
            units += c.len_utf16() as u64;
            here
        }).map_or(text.len(), |(ix, _)| ix)
    };
    let start = offset(from.min(to));
    start..offset(from.max(to))
}

/// Swaps in a finished copy, so that a crash can't leave half a file.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_extension("part");
    fs::write(&part, bytes)?;
    fs::rename(part, path)
}

/// Runs the system's curl for a web page, and returns the status and what came back.
pub fn curl(url: &str, method: &str, headers: &[String], body: Option<&str>) -> io::Result<(u16, String)> {
    let mut command = Command::new("curl");
    // No settings of the user's own, and nothing but the web: curl also reads files.
    command.args(["-q", "--silent", "--show-error", "--location", "--globoff", "--proto", "=http,https", "--max-time", "20"]);
    command.args(["--max-filesize", "5242880", "--write-out", "\n%{http_code}", "--request", method]);
    for header in headers {
        command.args(["--header", header]);
    }
    if body.is_some() {
        command.args(["--data-binary", "@-"]);
    }
    let mut child = command.args(["--url", url]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // curl reads all of it before it answers. If it gave up already, its error says why.
        stdin.write_all(body.unwrap_or_default().as_bytes()).ok();
    }
    // Older versions of curl don't stop at --max-filesize if the server didn't say the size.
    let mut page = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(PAGE_LIMIT + 100).read_to_end(&mut page)?;
    }
    if page.len() as u64 >= PAGE_LIMIT + 100 {
        child.kill().ok();
        child.wait()?;
        return Err(io::Error::other("the page is larger than 5 MB"));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
    }
    let text = String::from_utf8_lossy(&page);
    let (text, status) = text.rsplit_once('\n').unwrap_or_default();
    Ok((status.parse().unwrap_or(0), text.to_string()))
}

fn fetch(url: &str, options: &Value) -> Result<Value, String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(format!("can't fetch {url}: only http and https"));
    }
    let method = options["method"].as_str().unwrap_or("GET").to_uppercase();
    if !["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&method.as_str()) {
        return Err(format!("can't {method} a page"));
    }
    let mut headers = Vec::new();
    for (name, value) in options["headers"].as_object().into_iter().flatten() {
        let value = value.as_str().unwrap_or_default();
        // To curl, a header that starts with @ is a file to read.
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || value.contains(['\r', '\n']) {
            return Err(format!("“{name}” isn't a header"));
        }
        headers.push(format!("{name}: {value}"));
    }
    let (status, text) = curl(url, &method, &headers, options["body"].as_str()).map_err(|error| error.to_string())?;
    Ok(json!({ "status": status, "text": text }))
}
