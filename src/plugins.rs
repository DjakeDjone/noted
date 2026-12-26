//! Plugins: JavaScript in folders of their own, `plugins/<id>/` beside the drafts, each with a `manifest.json` and a
//! `main.js`. This is the editor's side of them: which there are, which are on, and what each has to offer. They run
//! in src/plugins/engine.rs, on their own threads; drawing and typing never wait for one.

pub mod engine;
pub mod page;
#[cfg(test)]
mod tests;
pub mod view;

use crate::fonts;
use engine::{Message, Open, Outcome, Registered, Shared};
use futures::channel::{mpsc, oneshot};
use gpui::{Action, App, Global, SharedString};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use view::Drawing;

/// Runs a plugin's command, by its place among them.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = plugins, no_json)]
pub struct RunPlugin {
    pub plugin: SharedString,
    pub command: usize,
}

/// What plugins can ask for, and how that's put to the user.
const PERMISSIONS: [(&str, &str); 3] = [
    ("notes:read", "read all your notes"),
    ("notes:write", "change and create notes"),
    ("network", "use the internet and your local network, and send what it can read there"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub permissions: Vec<String>,
}

impl Manifest {
    fn parse(json: &Value) -> Result<Self, String> {
        let text = |key: &str| json[key].as_str().map(str::to_string).filter(|text| !text.is_empty());
        let need = |key: &str| text(key).ok_or_else(|| format!("its manifest.json has no {key}"));
        let id = need("id")?;
        // It names a folder.
        if id.len() > 40 || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Err("its id may only have a-z, 0-9 and -".into());
        }
        let permissions: Vec<String> = match &json["permissions"] {
            Value::Null => Vec::new(),
            list => serde_json::from_value(list.clone()).map_err(|_| "its permissions aren't a list of names")?,
        };
        if let Some(unknown) = permissions.iter().find(|name| !PERMISSIONS.iter().any(|(known, _)| known == name)) {
            return Err(format!("it needs “{unknown}”, which this version of Noted doesn't have"));
        }
        Ok(Self {
            id,
            name: need("name")?,
            version: need("version")?,
            description: text("description").unwrap_or_default(),
            author: text("author").unwrap_or_default(),
            permissions,
        })
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "version": self.version, "description": self.description,
            "author": self.author, "permissions": self.permissions,
        })
    }

    /// What the plugin may do, as a sentence.
    pub fn allowed(&self) -> String {
        let mut can: Vec<&str> = PERMISSIONS.iter().filter(|(name, _)| self.permissions.iter().any(|have| have == name)).map(|(_, can)| *can).collect();
        can.insert(0, "see and change the open note");
        let last = can.pop().unwrap_or_default();
        if can.is_empty() { format!("Can {last}.") } else { format!("Can {}, and {last}.", can.join(", ")) }
    }
}

struct Running {
    /// Tells its messages from those of an earlier run of the same plugin.
    run: usize,
    messages: std::sync::mpsc::Sender<Message>,
    offers: Registered,
    panels: Vec<Arc<Drawing>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Running {
    /// It mustn't go on with what it was doing.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct Installed {
    pub manifest: Manifest,
    running: Option<Running>,
    /// Why it isn't running although it's on, or what went wrong last.
    pub error: Option<String>,
}

impl Installed {
    pub fn is_on(&self) -> bool {
        self.running.is_some()
    }

    pub fn settings(&self) -> &[engine::Setting] {
        self.running.as_ref().map_or(&[], |running| &running.offers.settings)
    }
}

/// What a plugin said, and which run of it.
pub struct Said {
    pub plugin: SharedString,
    run: usize,
    pub outcome: Outcome,
}

/// A drawing to come, or why there is none.
type Drawn = oneshot::Receiver<Result<Arc<Drawing>, String>>;

pub struct Plugins {
    folder: PathBuf,
    pub installed: Vec<Installed>,
    /// The plugins that are on, with the permissions they were allowed.
    approved: BTreeMap<String, Vec<String>>,
    shared: Arc<Mutex<Shared>>,
    said: mpsc::UnboundedSender<Said>,
    runs: usize,
    pub loaded: bool,
}

impl Global for Plugins {}

impl Plugins {
    /// Nothing runs until `load`.
    pub fn new(drafts: &Path) -> (Self, mpsc::UnboundedReceiver<Said>) {
        let (said, heard) = mpsc::unbounded();
        let shared = Shared { drafts: drafts.to_path_buf(), ..Shared::default() };
        let folder = drafts.with_file_name("plugins");
        (Self { folder, installed: Vec::new(), approved: BTreeMap::new(), shared: Arc::new(Mutex::new(shared)), said, runs: 0, loaded: false }, heard)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads which plugins there are, and starts the ones that are on. Returns what's wrong with the others.
    pub fn load(&mut self, cx: &mut App) -> Vec<String> {
        for running in self.installed.drain(..).filter_map(|mut plugin| plugin.running.take()) {
            running.panels.iter().for_each(|panel| panel.forget(cx));
        }
        self.approved.clear();
        self.loaded = true;
        let mut wrong = Vec::new();
        match fs::read_to_string(self.folder.join("approved.json")) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(approved) => self.approved = approved,
                Err(error) => wrong.push(format!("All plugins are off, because approved.json is damaged: {error}")),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => wrong.push(format!("All plugins are off, because approved.json can't be read: {error}")),
        }
        let folders = fs::read_dir(&self.folder).into_iter().flatten().flatten().map(|entry| entry.path());
        for folder in folders.filter(|path| path.join("manifest.json").is_file()) {
            match read(&folder) {
                Ok(manifest) => {
                    fonts::ensure(&manifest.name, cx);
                    self.installed.push(Installed { manifest, running: None, error: None });
                }
                Err(error) => wrong.push(format!("Can't load the plugin in {}: {error}", folder.display())),
            }
        }
        self.sort();
        let on: Vec<String> = self.installed.iter().filter(|plugin| self.is_approved(&plugin.manifest)).map(|plugin| plugin.manifest.id.clone()).collect();
        for id in on {
            self.start(&id);
        }
        wrong
    }

    fn sort(&mut self) {
        self.installed.sort_by_key(|plugin| plugin.manifest.name.to_lowercase());
    }

    /// Whether it's on, and asks for nothing the user hasn't allowed.
    fn is_approved(&self, manifest: &Manifest) -> bool {
        self.approved.get(&manifest.id).is_some_and(|allowed| manifest.permissions.iter().all(|name| allowed.contains(name)))
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Installed> {
        self.installed.iter_mut().find(|plugin| plugin.manifest.id == id)
    }

    fn start(&mut self, id: &str) {
        self.runs += 1;
        let (run, shared, said) = (self.runs, self.shared.clone(), self.said.clone());
        let folder = self.folder.join(id);
        let Some(plugin) = self.get_mut(id) else { return };
        let (messages, inbox) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (manifest, name) = (plugin.manifest.clone(), SharedString::from(id.to_string()));
        let thread = std::thread::Builder::new().name(format!("plugin {id}")).spawn(move || {
            // Once the window is gone, nobody listens.
            engine::run(manifest, folder, shared, stopped, inbox, |outcome| {
                said.unbounded_send(Said { plugin: name.clone(), run, outcome }).ok();
            });
        });
        (plugin.running, plugin.error) = match thread {
            Ok(_) => (Some(Running { run, messages, offers: Registered::default(), panels: Vec::new(), stop }), None),
            Err(error) => (None, Some(format!("can't start it: {error}"))),
        };
    }

    /// Turns a plugin on, with the permissions it asks for, or off.
    pub fn turn(&mut self, id: &str, on: bool, cx: &mut App) -> io::Result<()> {
        let Some(plugin) = self.get_mut(id) else { return Ok(()) };
        // Its thread ends once nobody can send it messages.
        if let Some(running) = plugin.running.take() {
            running.panels.iter().for_each(|panel| panel.forget(cx));
        }
        plugin.error = None;
        let permissions = plugin.manifest.permissions.clone();
        if on {
            self.approved.insert(id.to_string(), permissions);
            self.start(id);
        } else {
            self.approved.remove(id);
        }
        fs::create_dir_all(&self.folder)?;
        engine::replace(&self.folder.join("approved.json"), json!(self.approved).to_string().as_bytes())
    }

    /// Puts a plugin from the store in its folder, over an older version of it, and turns it on.
    pub fn install(&mut self, manifest: Manifest, source: &str, cx: &mut App) -> io::Result<()> {
        let folder = self.folder.join(&manifest.id);
        fs::create_dir_all(&folder)?;
        engine::replace(&folder.join("main.js"), source.as_bytes())?;
        engine::replace(&folder.join("manifest.json"), format!("{:#}\n", manifest.json()).as_bytes())?;
        let id = manifest.id.clone();
        match self.get_mut(&id) {
            Some(plugin) => plugin.manifest = manifest,
            None => self.installed.push(Installed { manifest, running: None, error: None }),
        }
        self.sort();
        self.turn(&id, true, cx)
    }

    /// Deletes a plugin with its settings and data.
    pub fn remove(&mut self, id: &str, cx: &mut App) -> io::Result<()> {
        self.turn(id, false, cx)?;
        fs::remove_dir_all(self.folder.join(id))?;
        self.installed.retain(|plugin| plugin.manifest.id != id);
        Ok(())
    }

    fn speaker(&self, said: &Said) -> Option<&Running> {
        self.running().find(|(manifest, running)| said.plugin == manifest.id && running.run == said.run).map(|(_, running)| running)
    }

    /// Whether the plugin still has a say: it may have been turned off since.
    pub fn heeds(&self, said: &Said) -> bool {
        self.speaker(said).is_some()
    }

    /// Whether what a plugin offers or shows is different now. Often it isn't, and then nothing has to be drawn again.
    pub fn is_news(&self, said: &Said) -> bool {
        let Said { outcome, .. } = said;
        let panels = outcome.panels.as_ref().is_some_and(|new| {
            self.speaker(said).is_none_or(|running| new.len() != running.panels.len() || new.iter().zip(&running.panels).any(|(new, old)| !new.same(old)))
        });
        panels || outcome.registered.is_some() || outcome.error.is_some() || outcome.stopped
    }

    /// Keeps what a plugin said about itself.
    pub fn hear(&mut self, said: &mut Said, cx: &mut App) {
        let outcome = &mut said.outcome;
        let Some(plugin) = self.get_mut(&said.plugin) else { return };
        let Some(running) = plugin.running.as_mut().filter(|running| running.run == said.run) else { return };
        if let Some(registered) = outcome.registered.take() {
            let settings = registered.settings.iter().flat_map(|setting| [&setting.name, &setting.description]);
            for name in registered.commands.iter().chain(&registered.panels).chain(settings) {
                fonts::ensure(name, cx);
            }
            running.offers = registered;
        }
        if let Some(panels) = outcome.panels.take() {
            let old = std::mem::take(&mut running.panels);
            running.panels = panels.into_iter().enumerate().map(|(ix, panel)| panel.replacing(old.get(ix), cx)).collect();
        }
        if let Some(error) = &outcome.error {
            plugin.error = Some(error.clone());
        }
        if outcome.stopped
            && let Some(running) = plugin.running.take()
        {
            running.panels.iter().for_each(|panel| panel.forget(cx));
        }
    }

    fn running(&self) -> impl Iterator<Item = (&Manifest, &Running)> {
        self.installed.iter().filter_map(|plugin| Some((&plugin.manifest, plugin.running.as_ref()?)))
    }

    pub fn any_running(&self) -> bool {
        self.running().next().is_some()
    }

    pub fn name(&self, id: &str) -> String {
        self.installed.iter().find(|plugin| plugin.manifest.id == id).map_or(id.to_string(), |plugin| plugin.manifest.name.clone())
    }

    /// Every command, as in “Text tools: Sort lines”.
    pub fn commands(&self) -> Vec<(SharedString, RunPlugin)> {
        self.running().flat_map(|(manifest, running)| {
            running.offers.commands.iter().enumerate().map(|(command, name)| {
                let action = RunPlugin { plugin: manifest.id.clone().into(), command };
                (format!("{}: {name}", manifest.name).into(), action)
            })
        }).collect()
    }

    /// The code block languages plugins draw.
    pub fn languages(&self) -> Arc<[String]> {
        self.running().flat_map(|(_, running)| running.offers.blocks.iter().cloned()).collect()
    }

    /// Every panel: its plugin, its place among that one's, its title and what's in it.
    pub fn panels(&self) -> Vec<(SharedString, usize, SharedString, Arc<Drawing>)> {
        self.running().flat_map(|(manifest, running)| {
            running.offers.panels.iter().zip(&running.panels).enumerate().map(|(ix, (title, panel))| {
                (manifest.id.clone().into(), ix, title.clone().into(), panel.clone())
            })
        }).collect()
    }

    /// Tells every plugin what happened to the open note.
    pub fn tell(&self, event: &'static str, note: Open, from: Option<PathBuf>) {
        self.shared().open = Some(note.clone());
        for (_, running) in self.running() {
            running.messages.send(Message::Note { event, note: note.clone(), from: from.clone() }).ok();
        }
    }

    /// Tells every plugin that notes on disk changed.
    pub fn notes_changed(&self) {
        for (_, running) in self.running() {
            running.messages.send(Message::Notes).ok();
        }
    }

    pub fn send(&self, id: &str, message: Message) {
        if let Some((_, running)) = self.running().find(|(manifest, _)| manifest.id == id) {
            running.messages.send(message).ok();
        }
    }

    /// Has a plugin do something with the open note, which `call` says.
    pub fn call(&self, id: &str, call: Value, note: Open, selection: Range<usize>) {
        self.shared().open = Some(note.clone());
        self.send(id, Message::Call { call, note, selection });
    }

    /// Asks the plugin that has `language` for a drawing of a code block. It answers later.
    pub fn draw(&self, language: &str, source: Arc<str>, view: String) -> Option<(SharedString, Drawn)> {
        let (manifest, running) = self.running().find(|(_, running)| running.offers.blocks.iter().any(|block| block == language))?;
        let (reply, drawn) = oneshot::channel();
        running.messages.send(Message::Block { language: language.to_string(), source, view, reply }).ok()?;
        Some((manifest.id.clone().into(), drawn))
    }
}

fn read(folder: &Path) -> Result<Manifest, String> {
    let text = fs::read_to_string(folder.join("manifest.json")).map_err(|error| error.to_string())?;
    let manifest = Manifest::parse(&serde_json::from_str(&text).map_err(|error| error.to_string())?)?;
    if folder.file_name().is_none_or(|name| name != manifest.id.as_str()) {
        return Err(format!("its folder must be called {}", manifest.id));
    }
    Ok(manifest)
}
