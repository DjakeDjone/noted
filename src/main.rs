mod caption;
mod commands;
mod complete;
mod diagram;
mod editor;
mod export;
mod find;
mod fonts;
mod graph;
mod grammar;
mod icons;
mod markdown;
mod math;
mod notes;
mod palette;
mod plugins;
#[cfg(target_os = "linux")]
mod prompt;
mod script;
mod settings;
mod syntax;
mod table;
mod theme;

use editor::{Editor, EditorEvent};
use find::{Find, FindClosed};
use graph::{Graph, GraphEvent};
use futures::{FutureExt, StreamExt, future::Shared};
use gpui::{prelude::*, *};
use icons::icon;
use notes::{Entry, Note, Sort};
use palette::{Current, Palette, PaletteEvent, opening};
use plugins::{Plugins, RunPlugin, Said, engine::{Message, Open}, page::{Page, PageEvent}, view::Click};
use settings::{Settings, SettingsEvent};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Component, Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use theme::px;

const SIDEBAR: f32 = 232.;
/// The plugins' panels, on the right.
const PANELS: f32 = 268.;
/// In a narrower window they'd leave too little for the note.
const PANELS_MIN_WINDOW: f32 = 860.;
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// How long a pause in typing is before plugins hear of the new text.
const TELL_DELAY: Duration = Duration::from_millis(150);
const NOTICE: Duration = Duration::from_secs(6);
/// How often to look whether another program changed the open note.
const DISK_CHECK: Duration = Duration::from_secs(2);

actions!(
    noted,
    [
        Quit, Save, SaveAs, NewNote, OpenPath, NextNote, PreviousNote, ToggleSidebar, TogglePalette, ToggleSettings, FindInNote, ReplaceInNote,
        ZoomIn, ZoomOut, RenameNote, MoveNote, DeleteNote, TodaysNote, GoToHeading, ExportHtml, ExportPdf, AddFolder, RemoveFolder,
        RevealNote, CollapseFolders, ExpandFolders, CloseMenu, ToggleGraph, TogglePin, NoteHistory, TogglePlugins, ReloadPlugins, TogglePanels
    ]
);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SortBy {
    Name,
    Modified,
    Created,
    /// Asks which property.
    Property,
}

/// Orders the notes in each folder of the sidebar.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = noted, no_json)]
pub struct SortNotes(pub SortBy);

type Saved = (Note, Result<Option<PathBuf>, String>);

/// What the name asked for in the menu is for.
enum Question {
    RenameNote,
    RenameFolder(PathBuf),
    NewNoteIn(PathBuf),
    SortProperty,
    /// A plugin's question.
    Plugin(SharedString),
    /// The new value of a plugin's setting, a number if it was one.
    PluginSetting { plugin: String, key: String, number: bool },
}

/// A right-click menu, where the mouse was.
struct Menu {
    at: Point<Pixels>,
    items: Vec<MenuItem>,
}

type Run = dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

struct MenuItem {
    label: &'static str,
    /// The shortcut, as shown.
    keys: String,
    /// Draws a line above, to set it apart from the items before.
    apart: bool,
    run: Rc<Run>,
}

/// A menu item that runs `run`, showing the shortcut of `action` if it has one.
fn item(label: &'static str, action: Option<&dyn Action>, run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> MenuItem {
    let keys = action
        .and_then(|action| commands::all().into_iter().find(|command| command.action.partial_eq(action)))
        .map_or(String::new(), |command| commands::labels(command.keys).join("+"));
    MenuItem { label, keys, apart: false, run: Rc::new(run) }
}

fn persist(mut note: Note, text: &str, draft: bool, drafts: &Path) -> Saved {
    // Keeping the version this one replaces is a safety net; failing to mustn't stop the save.
    if !draft && let Some(old) = note.on_disk().filter(|old| old != text) {
        notes::keep_version(drafts, &note.path, &old, false).ok();
    }
    let result = if draft && text.trim().is_empty() {
        note.discard().map(|()| None)
    } else if draft {
        std::fs::create_dir_all(note.folder()).and_then(|()| note.write(text))
    } else {
        note.write(text)
    };
    (note, result.map_err(|error| error.to_string()))
}

struct Workspace {
    editor: Entity<Editor>,
    note: Note,
    /// The folders in the sidebar, each with its subfolders, wherever they are on disk.
    folders: Vec<PathBuf>,
    /// The one new notes go to: the open note's, or the one used last.
    folder: PathBuf,
    /// Where notes live that the user hasn't saved anywhere.
    drafts: PathBuf,
    /// Drafts, then the notes in each of `folders`.
    entries: Vec<Entry>,
    /// Folders folded away in the sidebar.
    collapsed: HashSet<PathBuf>,
    /// Notes opened lately, the latest first.
    recent: Vec<PathBuf>,
    /// Notes shown first in the sidebar, in the order they were pinned.
    pinned: Vec<PathBuf>,
    sort: Sort,
    /// The notes that link to this one.
    backlinks: Vec<Entry>,
    sidebar: bool,
    palette: Option<Entity<Palette>>,
    /// What the palette's question is for, when it asks one.
    question: Question,
    menu: Option<Menu>,
    menu_focus: FocusHandle,
    settings: Option<Entity<Settings>>,
    graph: Option<Entity<Graph>>,
    plugins: Option<Entity<Page>>,
    /// Whether the plugins' panels are shown, if there are any.
    panels: bool,
    /// The pending message to plugins about the text; replacing it drops the old one.
    telling: Task<()>,
    /// What a plugin wants to say, and the wait before it goes.
    notice: Option<(SharedString, Task<()>)>,
    find: Option<Entity<Find>>,
    error: Option<SharedString>,
    save: Option<Task<()>>,
    /// The debounce can be cancelled. A disk write must finish before another starts.
    writing: Option<Shared<Task<Saved>>>,
    listing: Option<Task<()>>,
    /// Set once closing was refused because saving failed; the next attempt goes through.
    close_anyway: bool,
}

impl Workspace {
    /// Opens `path`, or the note opened last, or the latest draft. `folder` joins the sidebar.
    fn new(
        folder: Option<PathBuf>,
        path: Option<PathBuf>,
        drafts: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (recent, folders) = (notes::recent(&drafts), notes::folders(&drafts));
        let (pinned, sort) = (notes::pinned(&drafts), notes::sort(&drafts));
        // Not one from a folder taken out of the sidebar, which opening would add back.
        let listed = |path: &&PathBuf| path.starts_with(&drafts) || folders.iter().any(|folder| path.starts_with(folder));
        let path = path
            .or_else(|| recent.first().filter(|path| path.is_file() && listed(path)).cloned())
            .or_else(|| notes::list(&drafts).pop().map(|draft| draft.path))
            .unwrap_or_else(|| notes::new_draft(&drafts));
        let editor = cx.new(|cx| Editor::new(SIDEBAR, cx));
        cx.subscribe_in(&editor, window, Self::on_editor_event).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                let appearance = theme::appearance();
                theme::load();
                if theme::appearance() != appearance {
                    window.set_background_appearance(theme::appearance());
                }
                window.refresh();
                this.refresh(cx);
            } else {
                this.save(cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DISK_CHECK).await;
                if this.update(cx, |this, cx| this.check_disk(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |this, cx| this.may_close(cx)).unwrap_or(true)
        });
        window.focus(&editor.focus_handle(cx));
        let mut this = Self {
            editor,
            note: Note::new(path.clone()),
            folder: first_or_home(&folders),
            folders,
            drafts,
            entries: Vec::new(),
            collapsed: HashSet::new(),
            recent,
            pinned,
            sort,
            backlinks: Vec::new(),
            sidebar: true,
            palette: None,
            question: Question::RenameNote,
            menu: None,
            menu_focus: cx.focus_handle(),
            settings: None,
            graph: None,
            plugins: None,
            panels: true,
            telling: Task::ready(()),
            notice: None,
            find: None,
            error: None,
            save: None,
            writing: None,
            listing: None,
            close_anyway: false,
        };
        if let Some(folder) = folder
            && !this.folders.iter().any(|shown| folder.starts_with(shown))
        {
            this.show_folder(folder.clone());
            this.folder = folder;
        }
        this.open(path, window, cx);
        this.start_plugins(window, cx);
        this
    }

    /// Does what plugins ask for, once they're loaded: `list_notes` does that when it knows which notes there are.
    fn start_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (plugins, mut heard) = Plugins::new(&self.drafts);
        cx.set_global(plugins);
        // What plugins offer changes as they're turned on and off.
        cx.observe_global::<Plugins>(|this, cx| {
            let plugins = cx.global::<Plugins>();
            let languages = plugins.languages();
            let running: HashSet<String> = plugins.installed.iter().filter(|plugin| plugin.is_on()).map(|plugin| plugin.manifest.id.clone()).collect();
            this.editor.update(cx, |editor, cx| {
                editor.set_languages(languages, cx);
                editor.keep_highlights(|id| running.contains(id));
            });
            cx.notify();
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(said) = heard.next().await {
                if this.update_in(cx, |this, window, cx| this.hear(said, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn reload_plugins(&mut self, cx: &mut Context<Self>) {
        self.tell("open", None, cx);
        for error in cx.update_global::<Plugins, _>(|plugins, cx| plugins.load(cx)) {
            self.fail(error);
        }
        cx.notify();
    }

    /// The open note as plugins see it.
    fn note_now(&self, cx: &App) -> Open {
        Open { path: self.note.path.clone(), name: self.title(cx), text: self.editor.read(cx).text().into() }
    }

    fn tell(&mut self, event: &'static str, from: Option<PathBuf>, cx: &mut Context<Self>) {
        // It's about the text as it is, so an earlier change needn't be told anymore.
        self.telling = Task::ready(());
        if let Some(plugins) = cx.try_global::<Plugins>() {
            plugins.tell(event, self.note_now(cx), from);
        }
    }

    /// Does what a plugin asked for.
    fn hear(&mut self, mut said: Said, window: &mut Window, cx: &mut Context<Self>) {
        let plugins = cx.global::<Plugins>();
        if !plugins.heeds(&said) {
            return;
        }
        if plugins.is_news(&said) {
            cx.update_global::<Plugins, _>(|plugins, cx| plugins.hear(&mut said, cx));
        }
        let (plugin, outcome) = (said.plugin, said.outcome);
        let name = cx.global::<Plugins>().name(&plugin);
        if let Some((base, found)) = outcome.highlights {
            self.editor.update(cx, |editor, cx| editor.set_highlights(plugin.clone(), &base, found, cx));
        }
        for edit in outcome.edits {
            let same = edit.path == self.note.path;
            if same && self.editor.update(cx, |editor, cx| editor.apply(&edit.base, edit.text, edit.selection, cx)) {
                // Now, so that its code blocks below are drawn from the new text.
                self.tell("change", None, cx);
            } else {
                self.say(format!("{name}: the note changed in the meantime, so it was left as it is. Try again"), cx);
            }
            cx.notify();
        }
        // An error matters more than a notice.
        if let Some(text) = outcome.error.or(outcome.notice) {
            self.say(format!("{name}: {text}"), cx);
        }
        if outcome.wrote {
            self.list_notes(cx);
            cx.global::<Plugins>().notes_changed();
        }
        if outcome.refresh || outcome.wrote {
            self.editor.update(cx, |editor, cx| editor.redraw_blocks(cx));
        }
        if let Some((path, line)) = outcome.open {
            if path != self.note.path {
                self.open(path.clone(), window, cx);
            }
            if let Some(line) = line.filter(|_| self.note.path == path) {
                self.editor.update(cx, |editor, cx| {
                    let start = editor.text().split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum::<usize>();
                    let end = start + editor.text()[start..].lines().next().unwrap_or_default().len();
                    editor.show(start..end, cx);
                });
            }
        }
        if let Some((question, value)) = outcome.ask {
            self.close_palette(window, cx);
            self.ask(Question::Plugin(plugin), question, &value, window, cx);
        }
    }

    /// Shows something a plugin says for a while. Unlike an error of ours, saving the note doesn't end it.
    fn say(&mut self, text: String, cx: &mut Context<Self>) {
        let wait = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        });
        fonts::ensure(&text, cx);
        self.notice = Some((text.into(), wait));
        cx.notify();
    }

    fn call_plugin(&mut self, plugin: &str, call: Value, cx: &mut Context<Self>) {
        let selection = self.editor.read(cx).selection();
        cx.global::<Plugins>().call(plugin, call, self.note_now(cx), selection);
    }

    fn toggle_plugins(&mut self, _: &TogglePlugins, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.plugins.is_some();
        self.close_palette(window, cx);
        if open {
            return;
        }
        let page = cx.new(|cx| Page::new(window, cx));
        cx.subscribe_in(&page, window, |this, _, event, window, cx| match event {
            PageEvent::Close => this.close_palette(window, cx),
            PageEvent::Failed(message) => {
                this.fail(message.clone());
                cx.notify();
            }
            PageEvent::Ask { plugin, key, name, value } => {
                let number = value.is_number();
                let value = value.as_str().map_or_else(|| value.to_string(), str::to_string);
                this.ask(Question::PluginSetting { plugin: plugin.clone(), key: key.clone(), number }, name.clone(), &value, window, cx);
            }
        })
        .detach();
        self.plugins = Some(page);
    }

    /// The plugins' panels, one above the other.
    fn render_panels(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let panels = cx.try_global::<Plugins>()?.panels();
        if panels.is_empty() {
            return None;
        }
        let shown: Vec<_> = panels.into_iter().map(|(plugin, ix, title, panel)| {
            let this = cx.weak_entity();
            let id = SharedString::from(format!("panel {plugin} {ix}"));
            let click: Click = Rc::new(move |click, _, cx| {
                let call = json!({ "kind": "click", "view": format!("panel {ix}"), "click": click });
                this.update(cx, |this, cx| this.call_plugin(&plugin, call, cx)).ok();
            });
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child(title.to_uppercase()))
                .child(panel.render(id, px(PANELS - 40.), &click))
        }).collect();
        Some(
            div()
                .id("panels")
                .w(px(PANELS))
                .h_full()
                .flex_none()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(26.))
                .bg(theme::sidebar())
                .border_l_1()
                .border_color(theme::border())
                .text_size(px(13.))
                .children(shown),
        )
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if !self.save(cx) {
            return;
        }
        let mut note = Note::new(path);
        match note.read() {
            Ok(text) => {
                self.note = note;
                self.find = None;
                self.backlinks.clear();
                self.enter_folder();
                let text = text.unwrap_or_default();
                self.gather_images(&text);
                self.editor.update(cx, |editor, cx| editor.open(text, self.note.path.clone(), self.note.folder(), cx));
                self.error = None;
                notes::opened(&mut self.recent, &self.note.path, &self.drafts);
                self.update_title(window, cx);
                self.tell("open", None, cx);
            }
            Err(error) => self.fail(format!("Can't open {}: {error}", note.name())),
        }
        self.list_notes(cx);
        cx.notify();
    }

    fn is_draft(&self) -> bool {
        self.note.folder() == self.drafts
    }

    /// Copies a draft's images beside it. Versions up to 0.2.0 put them in the sidebar folder used last.
    fn gather_images(&self, text: &str) {
        if !self.is_draft() {
            return;
        }
        for name in notes::images(text).into_iter().filter(|name| !self.drafts.join(name).exists()) {
            let bytes = self.folders.iter().chain([&self.folder]).find_map(|folder| std::fs::read(folder.join(&name)).ok());
            if let Some(bytes) = bytes {
                // Without it the image is only missing here, as it was.
                notes::add_file(&self.drafts, &name, &bytes).ok();
            }
        }
    }

    /// The innermost sidebar folder that holds `path`, should one be inside another.
    fn holding(&self, path: &Path) -> Option<PathBuf> {
        self.folders.iter().filter(|folder| path.starts_with(folder)).max_by_key(|folder| folder.as_os_str().len()).cloned()
    }

    /// Makes the sidebar folder that holds the note the one new notes go to. A note from
    /// elsewhere adds its own folder to the sidebar.
    fn enter_folder(&mut self) {
        if self.is_draft() {
            return;
        }
        self.folder = match self.holding(&self.note.path) {
            Some(folder) => folder,
            None => {
                let folder = self.note.folder();
                self.show_folder(folder.clone());
                folder
            }
        };
    }

    /// Adds a folder to the sidebar, for this and later sessions.
    fn show_folder(&mut self, folder: PathBuf) {
        if self.folders.contains(&folder) {
            return;
        }
        self.folders.push(folder);
        if let Err(error) = notes::save_folders(&self.drafts, &self.folders) {
            self.fail(format!("Can't remember the folder for next time: {error}"));
        }
    }

    fn add_folder(&mut self, _: &AddFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let answer = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        self.when_picked(answer, window, cx, |this, picked: Vec<PathBuf>, _, cx| {
            if let Some(folder) = picked.into_iter().next() {
                this.show_folder(folder.clone());
                this.folder = folder;
                this.list_notes(cx);
            }
        });
    }

    /// Takes the folder new notes go to out of the sidebar.
    fn remove_folder(&mut self, _: &RemoveFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let folder = self.folder.clone();
        self.hide_folder(&folder, cx);
    }

    /// Takes a folder out of the sidebar. Its files stay where they are.
    fn hide_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.folders.retain(|shown| shown != folder);
        if let Err(error) = notes::save_folders(&self.drafts, &self.folders) {
            self.fail(format!("Can't remember that for next time: {error}"));
        }
        if self.folder == folder {
            self.folder = first_or_home(&self.folders);
        }
        self.list_notes(cx);
        cx.notify();
    }

    /// Where notes and pages made from this one go. Drafts have the folder shown.
    fn directory(&self) -> PathBuf {
        if self.is_draft() { self.folder.clone() } else { self.note.folder() }
    }

    fn title(&self, cx: &App) -> String {
        if self.is_draft() { notes::title(self.editor.read(cx).text()) } else { self.note.name() }
    }

    fn update_title(&self, window: &mut Window, cx: &App) {
        window.set_window_title(&format!("{} — Noted", self.title(cx)));
    }

    fn fail(&mut self, message: String) {
        self.error = Some(message.into());
    }

    fn list_notes(&mut self, cx: &mut Context<Self>) {
        let (drafts, folders, sort) = (self.drafts.clone(), self.folders.clone(), self.sort.clone());
        let note = (!self.is_draft()).then(|| self.note.path.clone());
        // Replacing the task cancels delivery of obsolete directory listings.
        self.listing = Some(cx.spawn(async move |this, cx| {
            let (entries, backlinks) = cx.background_spawn(async move {
                let mut entries = notes::drafts(&drafts);
                entries.extend(folders.iter().flat_map(|folder| notes::tree(folder, &sort)));
                let backlinks = note.map_or_else(Vec::new, |note| notes::backlinks(&entries, &note));
                (entries, backlinks)
            }).await;
            this.update(cx, |this, cx| {
                if this.backlinks != backlinks {
                    this.backlinks = backlinks;
                    cx.notify();
                }
                let previous = std::mem::replace(&mut this.entries, entries);
                this.include_draft(cx);
                if let Some(plugins) = cx.try_global::<Plugins>() {
                    let mut shared = plugins.shared();
                    // Without a folder in the sidebar, new notes have no place.
                    let folder = if this.folders.is_empty() { PathBuf::new() } else { this.folder.clone() };
                    (shared.entries, shared.folder) = (this.entries.clone(), folder);
                }
                if cx.try_global::<Plugins>().is_some_and(|plugins| !plugins.loaded) {
                    this.reload_plugins(cx);
                }
                if this.entries == previous {
                    return;
                }
                this.editor.update(cx, |editor, _| editor.set_notes(&this.entries));
                if let Some(palette) = &this.palette {
                    palette.update(cx, |palette, cx| palette.set_notes(&this.entries, cx));
                }
                for entry in &this.entries {
                    fonts::ensure(&entry.name, cx);
                }
                if let Some(plugins) = cx.try_global::<Plugins>() {
                    plugins.notes_changed();
                }
                this.editor.update(cx, |editor, cx| editor.redraw_blocks(cx));
                cx.notify();
            }).ok();
        }));
    }

    fn include_draft(&mut self, cx: &App) {
        if self.is_draft() && !self.entries.iter().any(|entry| entry.path == self.note.path) {
            // Nothing has been written yet, so there is no file.
            let entry = Entry { path: self.note.path.clone(), name: self.title(cx), draft: true, folder: String::new(), root: PathBuf::new() };
            self.entries.insert(0, entry);
        }
    }

    /// Picks up changes other programs made while the window was in the background. Another Noted may have
    /// changed the sidebar, which saving ours would undo.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        (self.folders, self.pinned) = (notes::folders(&self.drafts), notes::pinned(&self.drafts));
        (self.recent, self.sort) = (notes::recent(&self.drafts), notes::sort(&self.drafts));
        if !self.folders.contains(&self.folder) {
            self.folder = first_or_home(&self.folders);
        }
        self.list_notes(cx);
        self.check_disk(cx);
        cx.notify();
    }

    /// Shows what another program wrote to the open note. With edits of our own not yet saved,
    /// saving them now keeps that program's version as a separate note, and says so.
    fn check_disk(&mut self, cx: &mut Context<Self>) {
        if self.writing.is_some() {
            return;
        }
        let Ok(Some(theirs)) = self.note.changed_elsewhere() else { return };
        let text = self.editor.read(cx).text();
        if theirs == text {
            self.note.read().ok();
        } else if self.note.is_dirty(text) {
            self.save(cx);
        } else if let Ok(Some(theirs)) = self.note.read() {
            if !self.is_draft() {
                notes::keep_version(&self.drafts, &self.note.path, text, true).ok();
            }
            self.editor.update(cx, |editor, cx| editor.reload(theirs, cx));
            cx.notify();
        }
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| this.autosave(cx)).ok();
        }));
    }

    fn autosave(&mut self, cx: &mut Context<Self>) {
        if self.writing.is_some() {
            return self.schedule_save(cx);
        }
        let text = self.editor.read(cx).text();
        if !self.note.is_dirty(text) {
            return;
        }
        let (note, text, draft, drafts) = (self.note.clone(), text.to_owned(), self.is_draft(), self.drafts.clone());
        let job = cx.background_spawn(async move { persist(note, &text, draft, &drafts) }).shared();
        self.writing = Some(job.clone());
        cx.spawn(async move |this, cx| {
            let saved = job.clone().await;
            this.update(cx, |this, cx| {
                // A switch or explicit save may already have consumed this result.
                if this.writing.as_ref().is_some_and(|pending| pending.ptr_eq(&job)) {
                    this.writing = None;
                    this.saved(saved, cx);
                }
            }).ok();
        }).detach();
    }

    fn finish_write(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = self.writing.take() {
            let saved = cx.background_executor().block(job);
            self.saved(saved, cx);
        }
    }

    /// Explicit saves, note switches and closing must commit even the last keystroke.
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self.save = None;
        self.finish_write(cx);
        let text = self.editor.read(cx).text();
        if !self.note.is_dirty(text) {
            return true;
        }
        let result = persist(self.note.clone(), text, self.is_draft(), &self.drafts);
        self.saved(result, cx)
    }

    fn saved(&mut self, (note, result): Saved, cx: &mut Context<Self>) -> bool {
        self.note = note;
        match &result {
            Ok(conflict) => {
                self.error = conflict.as_ref().map(|path| {
                    format!("Changed elsewhere; that version is in “{}”", notes::name(path)).into()
                });
                let listed = self.entries.iter().any(|entry| entry.path == self.note.path);
                if !listed || conflict.is_some() {
                    self.list_notes(cx);
                }
            }
            Err(error) => self.fail(format!("Can't save: {error}")),
        }
        if result.is_ok() {
            self.tell("save", None, cx);
            self.editor.update(cx, |editor, cx| editor.redraw_blocks(cx));
        }
        cx.notify();
        result.is_ok()
    }

    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.save(cx) || std::mem::replace(&mut self.close_anyway, true)
    }

    fn on_editor_event(
        &mut self,
        _: &Entity<Editor>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Changed => {
                self.close_anyway = false;
                self.schedule_save(cx);
                if cx.try_global::<Plugins>().is_some_and(Plugins::any_running) {
                    self.telling = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(TELL_DELAY).await;
                        this.update(cx, |this, cx| {
                            if let Some(plugins) = cx.try_global::<Plugins>() {
                                plugins.tell("change", this.note_now(cx), None);
                            }
                        })
                        .ok();
                    });
                }
                if self.is_draft() {
                    self.update_title(window, cx);
                }
                cx.notify();
            }
            EditorEvent::OpenLink { target, wiki } => {
                let web = ["https://", "http://", "mailto:"];
                if !wiki && web.iter().any(|scheme| target.starts_with(scheme)) {
                    cx.open_url(target);
                } else if let Some(path) = self.linked(target, *wiki) {
                    self.open(path, window, cx);
                } else {
                    self.fail(format!("Can't open “{target}”"));
                    cx.notify();
                }
            }
            EditorEvent::Failed(message) => {
                self.fail(message.clone());
                cx.notify();
            }
            EditorEvent::PluginClick { plugin, view, click } => {
                self.call_plugin(plugin, json!({ "kind": "click", "view": view, "click": click }), cx);
            }
        }
    }

    /// Where a link in the note leads. In a draft it may also be written as from the folder shown, where a wiki
    /// link's new note goes too.
    fn linked(&self, target: &str, wiki: bool) -> Option<PathBuf> {
        let beside = if wiki { None } else { notes::target(&self.entries, &self.note.folder(), target, wiki) };
        beside.or_else(|| notes::target(&self.entries, &self.directory(), target, wiki))
    }

    /// Whether a note or folder may get this name. Says so if not.
    fn may_name(&mut self, name: &str) -> bool {
        let may = notes::linkable(name);
        if !may {
            self.fail(format!("Links can't lead to “{name}”: use a name without #, |, [ and ]"));
        }
        may
    }

    fn new_note(&mut self, _: &NewNote, window: &mut Window, cx: &mut Context<Self>) {
        self.open(notes::new_draft(&self.drafts), window, cx);
    }

    /// Notes save themselves, but a draft can only be saved by giving it a place.
    fn save_now(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_draft() {
            self.save_as(&SaveAs, window, cx);
        } else {
            self.save(cx);
        }
    }

    fn save_as(&mut self, _: &SaveAs, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let from = self.note.path.clone();
        let suggestion = notes::file_name(&self.title(cx));
        let answer = cx.prompt_for_new_path(&self.folder, Some(&suggestion));
        self.when_picked(answer, window, cx, move |this, path, window, cx| {
            if this.note.path != from {
                this.fail("Not saved: another note was opened in the meantime".into());
            } else {
                this.save_to(path, window, cx);
            }
        });
    }

    /// Waits for a save dialog, then hands on the path picked, if any.
    fn when_picked<T: 'static>(
        &self,
        answer: futures::channel::oneshot::Receiver<Result<Option<T>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update_in(cx, |this, window, cx| {
                match answer {
                    Ok(Some(path)) => then(this, path, window, cx),
                    Ok(None) => {}
                    Err(error) => this.fail(format!("Can't show the file dialog: {error}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Writes the note to a new place and continues there. A draft moves, a saved note is copied.
    fn save_to(&mut self, picked: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_write(cx);
        let mut note = Note::new(notes::with_extension(picked.clone()));
        if !self.may_name(&note.name()) {
            return;
        }
        let from = self.note.path.clone();
        let text = match self.text_at(&from, self.editor.read(cx).text(), &note.path) {
            Ok(text) => text,
            Err(error) => return self.fail(format!("Can't save the note's images: {error}")),
        };
        // The dialog asked about replacing the file that was picked. If adding the extension led
        // to another one, leave it unread: writing then treats it as a conflict and keeps a copy.
        let known = if note.path == picked { note.read().map(|_| ()) } else { Ok(()) };
        let conflict = match known.and_then(|()| note.write(&text)) {
            Ok(conflict) => conflict,
            Err(error) => return self.fail(format!("Can't save: {error}")),
        };
        let moved = note.path != from;
        let discarded = if self.is_draft() && moved { self.note.discard() } else { Ok(()) };
        self.note = note;
        self.save = None;
        self.error = conflict.map(|path| {
            format!("That note existed; the old version is in “{}”", notes::name(&path)).into()
        });
        if let Err(error) = discarded {
            self.fail(format!("Saved, but the draft is still there: {error}"));
        }
        self.enter_folder();
        self.editor.update(cx, |editor, cx| {
            editor.set_directory(self.note.folder());
            editor.set_path(self.note.path.clone());
            if text != editor.text() {
                editor.reload(text, cx);
            }
        });
        notes::opened(&mut self.recent, &self.note.path, &self.drafts);
        self.update_title(window, cx);
        self.tell("rename", Some(from), cx);
        self.list_notes(cx);
    }

    /// `text`, of the note at `from`, as it has to be at `to`, so that its links and images still work there. A
    /// draft's images are copied along.
    // shortcut: the draft's own copies stay in the drafts folder, as another draft may show them too; delete the
    // ones no draft shows if they ever add up.
    fn text_at(&self, from: &Path, text: &str, to: &Path) -> std::io::Result<String> {
        let folder = to.parent().unwrap_or(Path::new(""));
        let draft = from.parent() == Some(&self.drafts);
        let mut places = HashMap::from([(from.to_path_buf(), to.to_path_buf())]);
        if draft {
            for image in notes::images(text).into_iter().map(|name| self.drafts.join(name)).filter(|image| image.is_file()) {
                let name = image.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let copy = notes::add_file(folder, &name, &std::fs::read(&image)?)?;
                places.insert(image, copy);
            }
        }
        let moved = |path: &Path| places.get(path).map_or_else(|| path.to_path_buf(), PathBuf::clone);
        let root = self.holding(to).unwrap_or_else(|| folder.to_path_buf());
        let also = draft.then_some(self.folder.as_path());
        Ok(notes::relink(text, from, &self.entries, &moved, &root, also).unwrap_or_else(|| text.to_string()))
    }

    /// Asks for a new name; a draft has none yet, so it's saved somewhere instead.
    fn rename(&mut self, _: &RenameNote, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_draft() {
            return self.save_as(&SaveAs, window, cx);
        }
        self.close_palette(window, cx);
        let current = self.note.path.strip_prefix(&self.folder).unwrap_or(&self.note.path).with_extension("");
        let current = current.to_string_lossy().into_owned();
        self.ask(Question::RenameNote, "New name, or folder/name to move it", &current, window, cx);
    }

    fn ask(&mut self, question: Question, text: impl Into<SharedString>, answer: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.question = question;
        let text = text.into();
        fonts::ensure(&text, cx);
        let palette = cx.new(|cx| Palette::ask(text, answer, window, cx));
        self.show_palette(palette, window, cx);
    }

    fn answered(&mut self, answer: &str, window: &mut Window, cx: &mut Context<Self>) {
        match &self.question {
            Question::Plugin(plugin) => {
                let plugin = plugin.clone();
                return self.call_plugin(&plugin, json!({ "kind": "answer", "value": answer }), cx);
            }
            Question::PluginSetting { plugin, key, number } => {
                let value = if *number { answer.trim().parse::<f64>().ok().filter(|number| number.is_finite()).map(|number| json!(number)) } else { Some(json!(answer)) };
                match value {
                    Some(value) => cx.global::<Plugins>().send(plugin, Message::Setting { key: key.clone(), value }),
                    None => self.fail(format!("“{answer}” isn't a number")),
                }
                // Back to where the setting is.
                return self.toggle_plugins(&TogglePlugins, window, cx);
            }
            _ => {}
        }
        let answer = answer.trim().trim_end_matches(".md");
        let plain = Path::new(answer).components().all(|part| matches!(part, Component::Normal(_)));
        if answer.is_empty() || !plain || answer.ends_with('/') {
            self.fail("Use a name, or folder/name".into());
            return cx.notify();
        }
        // Only the name itself: the folders before it may be there already.
        if !matches!(self.question, Question::SortProperty) && !self.may_name(answer.rsplit('/').next().unwrap_or(answer)) {
            return cx.notify();
        }
        match std::mem::replace(&mut self.question, Question::RenameNote) {
            Question::RenameNote => self.move_to(notes::with_extension(self.folder.join(answer)), window, cx),
            Question::RenameFolder(from) if !answer.contains('/') => self.rename_folder(from, answer, window, cx),
            Question::RenameFolder(_) => {
                self.fail("Use a name without /; drag folders elsewhere in the file manager".into());
                cx.notify();
            }
            Question::SortProperty => self.set_sort(Sort::Property(answer.to_string()), cx),
            Question::NewNoteIn(folder) => {
                let path = notes::with_extension(folder.join(answer));
                let created = if path.exists() {
                    Ok(())
                } else {
                    std::fs::create_dir_all(path.parent().unwrap_or(&folder)).and_then(|()| std::fs::write(&path, ""))
                };
                match created {
                    Ok(()) => self.open(path, window, cx),
                    Err(error) => {
                        self.fail(format!("Can't create the note: {error}"));
                        cx.notify();
                    }
                }
            }
            Question::Plugin(_) | Question::PluginSetting { .. } => unreachable!("answered above"),
        }
    }

    /// Renames a folder on disk, and follows it in the sidebar and the open note.
    fn rename_folder(&mut self, from: PathBuf, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let to = from.with_file_name(name);
        if to == from || !self.save(cx) {
            return;
        }
        let moved = |path: &PathBuf| match path.strip_prefix(&from) {
            Ok(rest) if rest.as_os_str().is_empty() => to.clone(),
            Ok(rest) => to.join(rest),
            Err(_) => path.clone(),
        };
        let root = self.holding(&from);
        let relinked = self.relinked(|path| moved(&path.to_path_buf()), &moved(&root.unwrap_or_default()));
        if let Err(error) = notes::rename(&from, &to) {
            self.fail(format!("Can't rename: {error}"));
            return cx.notify();
        }
        self.folders = self.folders.iter().map(moved).collect();
        if let Err(error) = notes::save_folders(&self.drafts, &self.folders) {
            self.fail(format!("Can't remember the new name for next time: {error}"));
        }
        self.collapsed = self.collapsed.iter().map(moved).collect();
        self.recent = self.recent.iter().map(moved).collect();
        self.pinned = self.pinned.iter().map(moved).collect();
        self.save_pinned();
        for entry in self.entries.iter().filter(|entry| entry.path.starts_with(&from)) {
            if let Err(error) = notes::move_versions(&self.drafts, &entry.path, &moved(&entry.path)) {
                self.error = Some(format!("Renamed, but the earlier versions of “{}” stay behind: {error}", entry.name).into());
            }
        }
        self.folder = moved(&self.folder);
        let old = self.note.path.clone();
        self.note.path = moved(&old);
        let stale = relinked.into_iter().filter_map(|(mut note, text)| {
            note.path = moved(&note.path);
            note.write(&text).is_err().then_some(())
        }).count();
        if stale > 0 {
            self.fail(format!("Renamed, but {stale} notes still link to the old name"));
        }
        let mut note = Note::new(self.note.path.clone());
        let text = note.read();
        self.editor.update(cx, |editor, cx| {
            editor.set_directory(self.note.folder());
            editor.set_path(self.note.path.clone());
            if let Ok(Some(text)) = text {
                self.note = note;
                if text != editor.text() {
                    editor.reload(text, cx);
                }
            }
        });
        notes::opened(&mut self.recent, &self.note.path, &self.drafts);
        self.update_title(window, cx);
        self.tell("rename", Some(old), cx);
        self.list_notes(cx);
        cx.notify();
    }

    /// The notes with links that `moved`, which gives each path its new place, changes, and their new texts. To be
    /// found before moving, while the links still lead somewhere. `root` is the sidebar folder of the new places.
    fn relinked(&self, moved: impl Fn(&Path) -> PathBuf, root: &Path) -> Vec<(Note, String)> {
        self.entries.iter().filter_map(|entry| {
            let mut note = Note::new(entry.path.clone());
            let text = note.read().ok()??;
            let text = notes::relink(&text, &entry.path, &self.entries, &moved, root, None)?;
            Some((note, text))
        }).collect()
    }

    fn reveal_note(&mut self, _: &RevealNote, _: &mut Window, cx: &mut Context<Self>) {
        cx.reveal_path(&self.note.path);
    }

    /// Folds every folder in the sidebar, or with `false` unfolds them all.
    fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        self.collapsed.clear();
        if fold {
            self.collapsed.extend(self.folders.iter().cloned());
            for entry in self.entries.iter().filter(|entry| !entry.draft) {
                let parts: Vec<&str> = entry.folder.split('/').filter(|part| !part.is_empty()).collect();
                self.collapsed.extend((1..=parts.len()).map(|n| entry.root.join(parts[..n].join("/"))));
            }
        }
        cx.notify();
    }

    fn show_menu(&mut self, at: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.menu = Some(Menu { at, items });
        window.focus(&self.menu_focus);
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            window.focus(&self.editor.focus_handle(cx));
            cx.notify();
        }
    }

    /// What can be done to a note in the sidebar. Most commands act on the open note, so it opens first.
    fn note_menu(path: PathBuf, pinned: bool) -> Vec<MenuItem> {
        fn on(path: &Path, run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static {
            let path = path.to_path_buf();
            move |this, window, cx| {
                if this.note.path != path {
                    this.open(path.clone(), window, cx);
                }
                // Not if opening it failed.
                if this.note.path == path {
                    run(this, window, cx);
                }
            }
        }
        let mut delete = item("Delete…", Some(&DeleteNote), on(&path, |this, window, cx| this.delete_note(&DeleteNote, window, cx)));
        delete.apart = true;
        let pin = {
            let path = path.clone();
            item(if pinned { "Unpin" } else { "Pin to the top" }, Some(&TogglePin), move |this, _, cx| this.pin(path.clone(), cx))
        };
        vec![
            pin,
            item("Earlier versions…", Some(&NoteHistory), on(&path, |this, window, cx| this.note_history(&NoteHistory, window, cx))),
            item("Rename…", Some(&RenameNote), on(&path, |this, window, cx| this.rename(&RenameNote, window, cx))),
            item("Move to another folder…", Some(&MoveNote), on(&path, |this, window, cx| this.move_note(&MoveNote, window, cx))),
            item("Export as HTML…", Some(&ExportHtml), on(&path, |this, window, cx| this.export_html(&ExportHtml, window, cx))),
            item("Export as PDF…", Some(&ExportPdf), on(&path, |this, window, cx| this.export_pdf(&ExportPdf, window, cx))),
            item("Show in file manager", Some(&RevealNote), move |_, _, cx| cx.reveal_path(&path)),
            delete,
        ]
    }

    /// What can be done to a folder in the sidebar; `top` for one of the sidebar's own.
    fn folder_menu(path: PathBuf, top: bool) -> Vec<MenuItem> {
        let name = path.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
        let mut items = vec![
            item("New note here…", None, {
                let path = path.clone();
                move |this, window, cx| this.ask(Question::NewNoteIn(path.clone()), "Name of the new note", "", window, cx)
            }),
            item("Rename folder…", None, {
                let path = path.clone();
                move |this, window, cx| this.ask(Question::RenameFolder(path.clone()), "New name of the folder", &name, window, cx)
            }),
            item("Show in file manager", None, {
                let path = path.clone();
                move |_, _, cx| cx.open_with_system(&path)
            }),
        ];
        items.extend(Self::folders_menu());
        if top {
            let mut remove = item("Remove from sidebar", None, move |this, _, cx| this.hide_folder(&path, cx));
            remove.apart = true;
            items.push(remove);
        }
        items
    }

    /// The orders the notes can be in; the current one is ticked.
    fn sort_menu(&self) -> Vec<MenuItem> {
        let ticked = |sort: Sort, label: &'static str, ticked_label: &'static str| {
            let shown = if std::mem::discriminant(&self.sort) == std::mem::discriminant(&sort) { ticked_label } else { label };
            item(shown, None, move |this, _, cx| this.set_sort(sort.clone(), cx))
        };
        let mut items = vec![
            ticked(Sort::Name, "Sort by name", "✓ Sort by name"),
            ticked(Sort::Modified, "Sort by date modified", "✓ Sort by date modified"),
            ticked(Sort::Created, "Sort by date created", "✓ Sort by date created"),
        ];
        let property = matches!(self.sort, Sort::Property(_));
        items.push(item(if property { "✓ Sort by a property…" } else { "Sort by a property…" }, None, |this, window, cx| {
            this.sort_notes(&SortNotes(SortBy::Property), window, cx)
        }));
        items[0].apart = true;
        items
    }

    fn sort_notes(&mut self, action: &SortNotes, window: &mut Window, cx: &mut Context<Self>) {
        let sort = match action.0 {
            SortBy::Name => Sort::Name,
            SortBy::Modified => Sort::Modified,
            SortBy::Created => Sort::Created,
            SortBy::Property => {
                let current = if let Sort::Property(key) = &self.sort { key.clone() } else { String::new() };
                return self.ask(Question::SortProperty, "Front matter property to sort by, as in due", &current, window, cx);
            }
        };
        self.set_sort(sort, cx);
    }

    fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.sort = sort;
        if let Err(error) = notes::save_sort(&self.drafts, &self.sort) {
            self.fail(format!("Can't remember the order for next time: {error}"));
        }
        self.list_notes(cx);
        cx.notify();
    }

    /// Pins the note to the top of the sidebar, or unpins it.
    fn pin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match self.pinned.iter().position(|pinned| *pinned == path) {
            Some(at) => {
                self.pinned.remove(at);
            }
            None => self.pinned.push(path),
        }
        self.save_pinned();
        cx.notify();
    }

    fn save_pinned(&mut self) {
        if let Err(error) = notes::save_pinned(&self.drafts, &self.pinned) {
            self.fail(format!("Can't remember the pinned notes for next time: {error}"));
        }
    }

    /// Lists the open note's earlier versions to restore one.
    fn note_history(&mut self, _: &NoteHistory, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.save(cx);
        let versions = notes::versions(&self.drafts, &self.note.path).into_iter().map(|(time, path)| (notes::when(time), path)).collect();
        let palette = cx.new(|cx| Palette::versions(versions, window, cx));
        self.show_palette(palette, window, cx);
    }

    /// Puts an earlier version in place as one undo step, after keeping the current one.
    fn restore(&mut self, version: &Path, cx: &mut Context<Self>) {
        let restored = std::fs::read_to_string(version).and_then(|text| {
            notes::keep_version(&self.drafts, &self.note.path, self.editor.read(cx).text(), true)?;
            Ok(text)
        });
        match restored {
            Ok(text) => self.editor.update(cx, |editor, cx| editor.reload(text, cx)),
            Err(error) => self.fail(format!("Can't restore that version: {error}")),
        }
        cx.notify();
    }

    /// What can be done to the sidebar's folders as a whole.
    fn folders_menu() -> Vec<MenuItem> {
        let mut collapse = item("Collapse all", Some(&CollapseFolders), |this, _, cx| this.fold_all(true, cx));
        collapse.apart = true;
        vec![
            collapse,
            item("Expand all", Some(&ExpandFolders), |this, _, cx| this.fold_all(false, cx)),
        ]
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let menu = self.menu.as_ref()?;
        let items = menu.items.iter().enumerate().map(|(ix, item)| {
            let run = item.run.clone();
            div()
                .when(item.apart && ix > 0, |this| this.mt(px(4.)).pt(px(4.)).border_t_1().border_color(theme::border()))
                .child(
                    div()
                        .id(("menu-item", ix))
                        .h(px(30.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(24.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::raised()).text_color(theme::heading()))
                        .child(item.label)
                        .child(div().text_size(px(12.)).text_color(theme::muted()).child(item.keys.clone()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_menu(window, cx);
                            run(this, window, cx);
                        })),
                )
        });
        let popup = div()
            .occlude()
            .track_focus(&self.menu_focus)
            .key_context("Menu")
            .on_action(cx.listener(|this, _: &CloseMenu, window, cx| this.close_menu(window, cx)))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
            .min_w(px(220.))
            .p(px(4.))
            .text_size(px(13.5))
            .text_color(theme::text())
            .rounded(px(8.))
            .border_1()
            .border_color(theme::outline())
            .bg(theme::surface())
            .shadow_lg()
            .children(items);
        Some(deferred(anchored().position(menu.at).snap_to_window_with_margin(px(8.)).child(popup)))
    }

    /// Picks another folder for the note. A draft is saved there instead.
    fn move_note(&mut self, _: &MoveNote, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_draft() {
            return self.save_as(&SaveAs, window, cx);
        }
        self.close_palette(window, cx);
        let from = self.note.path.clone();
        let name = from.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
        let answer = cx.prompt_for_new_path(&self.note.folder(), Some(&name));
        self.when_picked(answer, window, cx, move |this, path, window, cx| {
            if this.note.path != from {
                this.fail("Not moved: another note was opened in the meantime".into());
            } else if this.may_name(&notes::name(&notes::with_extension(path.clone()))) {
                this.move_to(notes::with_extension(path), window, cx);
            }
        });
    }

    /// Renames or moves the note, and changes the links to it in every note shown.
    fn move_to(&mut self, to: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.note.path.clone();
        if to == from || !self.save(cx) {
            return;
        }
        let root = self.holding(&to).unwrap_or_else(|| to.parent().map(Path::to_path_buf).unwrap_or_default());
        let relinked = self.relinked(|path| if path == from { to.clone() } else { path.to_path_buf() }, &root);
        if let Err(error) = notes::rename(&from, &to) {
            self.fail(format!("Can't rename: {error}"));
            return cx.notify();
        }
        let old = notes::name(&from);
        let mut stale = 0;
        for (mut note, text) in relinked {
            if note.path == from {
                note.path = to.clone();
            }
            if note.write(&text).is_err() {
                stale += 1;
            }
        }
        if let Some(pinned) = self.pinned.iter_mut().find(|pinned| **pinned == from) {
            *pinned = to.clone();
            self.save_pinned();
        }
        let versions = notes::move_versions(&self.drafts, &from, &to);
        let mut note = Note::new(to);
        let text = note.read();
        self.note = note;
        self.enter_folder();
        self.editor.update(cx, |editor, cx| {
            editor.set_directory(self.note.folder());
            editor.set_path(self.note.path.clone());
            if let Ok(Some(text)) = text
                && text != editor.text()
            {
                editor.reload(text, cx);
            }
        });
        self.tell("rename", Some(from.clone()), cx);
        self.recent.retain(|path| *path != from);
        notes::opened(&mut self.recent, &self.note.path, &self.drafts);
        self.error = (stale > 0).then(|| format!("Renamed, but {stale} notes still link to “{old}”").into());
        if let Err(error) = versions {
            self.fail(format!("Renamed, but its earlier versions stay behind: {error}"));
        }
        self.update_title(window, cx);
        self.list_notes(cx);
        cx.notify();
    }

    /// Asks, then moves the note to the trash and opens the next one.
    fn delete_note(&mut self, _: &DeleteNote, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let path = self.note.path.clone();
        let question = format!("Delete “{}”?", self.title(cx));
        let detail = Some("It goes to the trash, where you can restore it.");
        let answer = window.prompt(PromptLevel::Warning, &question, detail, &["Move to Trash", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if this.note.path == path {
                    this.trash(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Saved first, so the trash has the latest version and switching notes writes nothing.
        if !self.save(cx) {
            return;
        }
        let path = self.note.path.clone();
        if path.exists()
            && let Err(error) = notes::trash(&path)
        {
            self.fail(format!("Can't delete: {error}"));
            return cx.notify();
        }
        let at = self.entries.iter().position(|entry| entry.path == path);
        self.entries.retain(|entry| entry.path != path);
        self.recent.retain(|other| *other != path);
        if self.pinned.contains(&path) {
            self.pinned.retain(|other| *other != path);
            self.save_pinned();
        }
        let next = at.and_then(|at| self.entries.get(at).or_else(|| self.entries.get(at.checked_sub(1)?)));
        let next = next.map_or_else(|| notes::new_draft(&self.drafts), |entry| entry.path.clone());
        self.open(next, window, cx);
    }

    fn todays_note(&mut self, _: &TodaysNote, window: &mut Window, cx: &mut Context<Self>) {
        if self.folders.is_empty() {
            self.fail("Today's notes need a folder: add one from the menu (Ctrl+K)".into());
            return cx.notify();
        }
        self.open(notes::daily(&self.folder), window, cx);
    }

    /// Writes the note as a web page and opens it, so the browser can print it as a PDF.
    fn export_html(&mut self, _: &ExportHtml, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let title = self.title(cx);
        let name = notes::file_name(&title);
        let suggestion = format!("{}.html", name.trim_end_matches(".md"));
        let answer = cx.prompt_for_new_path(&self.directory(), Some(&suggestion));
        let (from, text) = (self.note.path.clone(), self.editor.read(cx).text().to_string());
        self.when_picked(answer, window, cx, move |this, path: PathBuf, _, cx| {
            let written = this.text_at(&from, &text, &path).and_then(|text| std::fs::write(&path, export::html(&title, &text)));
            match written {
                Ok(()) => cx.open_with_system(&path),
                Err(error) => this.fail(format!("Can't export: {error}")),
            }
        });
    }

    /// Prints the note's web page to a PDF in the background and opens it.
    fn export_pdf(&mut self, _: &ExportPdf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let title = self.title(cx);
        let suggestion = format!("{}.pdf", notes::file_name(&title).trim_end_matches(".md"));
        let answer = cx.prompt_for_new_path(&self.directory(), Some(&suggestion));
        let page = export::html(&title, self.editor.read(cx).text());
        // Images sit beside the note, drafts included.
        let folder = self.note.folder();
        self.when_picked(answer, window, cx, move |_, path: PathBuf, _, cx| {
            let printed = cx.background_spawn(async move { export::pdf(page, &folder, &path).await.map(|()| path) });
            cx.spawn(async move |this, cx| {
                let printed = printed.await;
                this.update(cx, |this, cx| {
                    match printed {
                        Ok(path) => cx.open_with_system(&path),
                        Err(error) => this.fail(format!("Can't export: {error}")),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        });
    }

    fn open_path(&mut self, _: &OpenPath, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.when_picked(answer, window, cx, |this, picked: Vec<PathBuf>, window, cx| {
            if let Some(path) = picked.into_iter().next() {
                this.open(path, window, cx);
            }
        });
    }

    /// Opens the note `by` places further in the sidebar, wrapping around.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.entries.iter().position(|entry| entry.path == self.note.path);
        let next = current.map_or(0, |ix| {
            (ix as isize + by).rem_euclid(self.entries.len() as isize) as usize
        });
        if let Some(path) = self.entries.get(next).map(|entry| entry.path.clone())
            && path != self.note.path
        {
            self.open(path, window, cx);
        }
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        cx.notify();
    }

    fn zoom(&mut self, steps: i32, window: &mut Window) {
        theme::step_zoom(steps);
        if let Err(error) = theme::save() {
            self.fail(format!("Can't save the settings: {error}"));
        }
        window.refresh();
    }

    fn toggle_palette(&mut self, _: &TogglePalette, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        self.open_palette("", window, cx);
    }

    fn open_palette(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.save(cx);
        self.include_draft(cx);
        self.list_notes(cx);
        let current = Current {
            path: self.note.path.clone(),
            recent: self.recent.clone(),
            headings: self.editor.read(cx).headings(),
        };
        let palette = cx.new(|cx| Palette::new(&self.entries, current, query, window, cx));
        self.show_palette(palette, window, cx);
    }

    fn show_palette(&mut self, palette: Entity<Palette>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(&palette, window, |this, _, event, window, cx| match event {
            PaletteEvent::Dismiss => this.close_palette(window, cx),
            PaletteEvent::Open(path) => this.open(path.clone(), window, cx),
            PaletteEvent::Show(path, range) => {
                if this.note.path == *path {
                    this.close_palette(window, cx);
                } else {
                    this.open(path.clone(), window, cx);
                }
                if this.note.path == *path {
                    this.editor.update(cx, |editor, cx| editor.show(range.clone(), cx));
                }
            }
            PaletteEvent::Run(action) => {
                // Commands act on the note, so it has to have the focus again first.
                this.close_palette(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
            PaletteEvent::Answer(answer) => {
                this.close_palette(window, cx);
                this.answered(answer, window, cx);
            }
            PaletteEvent::Restore(version) => {
                this.close_palette(window, cx);
                this.restore(version, cx);
            }
        })
        .detach();
        self.palette = Some(palette);
        cx.notify();
    }

    fn toggle_settings(&mut self, _: &ToggleSettings, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.settings.is_some();
        self.close_palette(window, cx);
        if open {
            return;
        }
        let settings = cx.new(|cx| Settings::new(window, cx));
        cx.subscribe_in(&settings, window, |this, _, event, window, cx| match event {
            SettingsEvent::Close => this.close_palette(window, cx),
            SettingsEvent::Plugins => this.toggle_plugins(&TogglePlugins, window, cx),
            SettingsEvent::Failed(message) => {
                this.fail(message.clone());
                cx.notify();
            }
        })
        .detach();
        self.settings = Some(settings);
    }

    fn toggle_graph(&mut self, _: &ToggleGraph, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.graph.is_some();
        self.close_palette(window, cx);
        if open {
            return;
        }
        let graph = cx.new(|cx| Graph::new(self.entries.clone(), &self.note.path, window, cx));
        cx.subscribe_in(&graph, window, |this, _, event, window, cx| match event {
            GraphEvent::Open(path) => this.open(path.clone(), window, cx),
            GraphEvent::Close => this.close_palette(window, cx),
        })
        .detach();
        self.graph = Some(graph);
    }

    /// Opens the find bar, or focuses it; `replace` shows and focuses the replacement too.
    fn find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match &self.find {
            Some(find) => find.update(cx, |find, cx| find.focus(replace, window, cx)),
            None => {
                let find = cx.new(|cx| Find::new(self.editor.clone(), replace, window, cx));
                cx.subscribe_in(&find, window, |this, _, _: &FindClosed, window, cx| {
                    this.find = None;
                    this.close_palette(window, cx);
                })
                .detach();
                self.find = Some(find);
            }
        }
    }

    /// Closes the menu and the settings, and gives the note the focus.
    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.settings = None;
        self.graph = None;
        self.plugins = None;
        window.focus(&self.editor.focus_handle(cx));
        cx.notify();
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("toggle-sidebar")
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::key()))
            .child(icon("sidebar", 18.).text_color(theme::soft()))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(&ToggleSidebar, window, cx)))
    }

    fn search_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        action_row("search", "Search", "secondary-k")
            .when(self.sidebar, |row| row.bg(theme::background()).border_1().border_color(theme::border()))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_palette(&TogglePalette, window, cx)))
    }

    fn word_count(&self, cx: &App) -> Div {
        let editor = self.editor.read(cx);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(px(12.))
            .text_color(theme::muted())
            .when(self.note.is_dirty(editor.text()), |this| {
                this.child(div().size(px(6.)).rounded_full().bg(theme::accent()))
            })
            .child(match editor.words() {
                1 => "1 word".to_string(),
                words => format!("{words} words"),
            })
    }

    /// The sidebar's rows: drafts, then each sidebar folder with its notes, and a row for each
    /// subfolder that isn't folded away.
    fn sidebar_rows(&self) -> Vec<Row> {
        let drafts = self.entries.partition_point(|entry| entry.draft);
        let notes = self.entries.len() - drafts;
        let mut rows = Vec::new();
        let pinned: Vec<usize> = self.pinned.iter().filter_map(|path| self.entries.iter().position(|entry| entry.path == *path)).collect();
        if !pinned.is_empty() {
            rows.push(Row::Heading("PINNED", pinned.len()));
            rows.extend(pinned.into_iter().map(Row::Pinned));
        }
        if drafts > 0 {
            rows.push(Row::Heading("DRAFTS", drafts));
            rows.extend((0..drafts).map(|ix| Row::Entry { ix, depth: 0 }));
        }
        rows.push(Row::Heading("NOTES", notes));
        for root in &self.folders {
            rows.push(Row::Folder { path: root.clone(), depth: 0 });
            if self.collapsed.contains(root) {
                continue;
            }
            let mut shown: Vec<&str> = Vec::new();
            for ix in (drafts..self.entries.len()).filter(|&ix| self.entries[ix].root == *root) {
                let parts: Vec<&str> = self.entries[ix].folder.split('/').filter(|part| !part.is_empty()).collect();
                let folded = |depth: usize| (1..=depth).any(|n| self.collapsed.contains(&root.join(parts[..n].join("/"))));
                let same = shown.iter().zip(&parts).take_while(|(a, b)| a == b).count();
                for depth in same..parts.len() {
                    if !folded(depth) {
                        rows.push(Row::Folder { path: root.join(parts[..=depth].join("/")), depth: depth + 1 });
                    }
                }
                if !folded(parts.len()) {
                    rows.push(Row::Entry { ix, depth: parts.len() + 1 });
                }
                shown = parts;
            }
        }
        rows
    }

    fn render_folder(&self, path: &Path, depth: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folded = self.collapsed.contains(path);
        let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
        let path = path.to_path_buf();
        div().h(px(36.)).w_full().child(
            tree_row(SharedString::from(format!("folder-{}", path.display())), depth)
                .when(depth == 0, |row| row.font_weight(FontWeight::MEDIUM))
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .child(icon(if folded { "folder" } else { "folder-open" }, 16.).text_color(theme::muted()))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(depth == 0, |row| {
                    let path = path.clone();
                    row.group("folder-row").child(
                        row_button("remove-folder", "close")
                            .invisible()
                            .group_hover("folder-row", |style| style.visible())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.hide_folder(&path, cx);
                            })),
                    )
                })
                .on_mouse_down(MouseButton::Right, cx.listener({
                    let path = path.clone();
                    move |this, event: &MouseDownEvent, window, cx| this.show_menu(event.position, Self::folder_menu(path.clone(), depth == 0), window, cx)
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.collapsed.remove(&path) {
                        this.collapsed.insert(path.clone());
                    }
                    cx.notify();
                })),
        )
    }

    /// The notes that link to this one, under it.
    fn render_backlinks(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        const SHOWN: usize = 12;
        if self.backlinks.is_empty() {
            return None;
        }
        let more = self.backlinks.len().saturating_sub(SHOWN);
        let links = self.backlinks.iter().take(SHOWN).enumerate().map(|(ix, entry)| {
            let path = entry.path.clone();
            div()
                .id(("backlink", ix))
                .px(px(8.))
                .py(px(2.))
                .rounded(px(6.))
                .bg(theme::key())
                .text_color(theme::soft())
                .cursor_pointer()
                .hover(|style| style.text_color(theme::heading()))
                .child(entry.name.clone())
                .on_click(cx.listener(move |this, _, window, cx| this.open(path.clone(), window, cx)))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .px(px(16.))
                .py(px(7.))
                .border_t_1()
                .border_color(theme::border())
                .text_size(px(12.5))
                .text_color(theme::muted())
                .child("Linked from")
                .children(links)
                .when(more > 0, |this| this.child(format!("and {more} more"))),
        )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = Rc::new(self.sidebar_rows());
        let count = rows.len();
        let rows = cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|row| match &rows[row] {
                    Row::Heading(name, count) => render_heading(name, *count)
                        .when(*name == "NOTES", |heading| {
                            heading
                                .child(
                                    row_button("add-folder", "plus")
                                        .on_click(cx.listener(|this, _, window, cx| this.add_folder(&AddFolder, window, cx))),
                                )
                                .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    let mut items = vec![item("Add folder…", Some(&AddFolder), |this, window, cx| this.add_folder(&AddFolder, window, cx))];
                                    items.extend(Self::folders_menu());
                                    items.extend(this.sort_menu());
                                    this.show_menu(event.position, items, window, cx);
                                }))
                        })
                        .into_any_element(),
                    Row::Folder { path, depth } => this.render_folder(path, *depth, cx).into_any_element(),
                    Row::Entry { ix, depth } => this.render_entry(*ix, *depth, false, cx).into_any_element(),
                    Row::Pinned(ix) => this.render_entry(*ix, 0, true, cx).into_any_element(),
                })
                .collect::<Vec<_>>()
        });
        div()
            .w(px(SIDEBAR))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::sidebar())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .h(px(60.))
                    .flex_none()
                    .pl(px(20.))
                    .pr(px(14.))
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .child(img("logo.svg").flex_none().size(px(24.)))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .text_color(theme::heading())
                            .child("Noted"),
                    )
                    .child(self.sidebar_toggle(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(self.search_button(cx))
                    .child(action_row("plus", "New note", "secondary-n").on_click(
                        cx.listener(|this, _, window, cx| this.new_note(&NewNote, window, cx)),
                    ))
                    .child(action_row("graph", "Graph view", "secondary-shift-g").on_click(
                        cx.listener(|this, _, window, cx| this.toggle_graph(&ToggleGraph, window, cx)),
                    )),
            )
            .child(
                uniform_list("notes", count, rows)
                    .flex_1()
                    .px(px(12.))
                    .pb(px(10.)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme::border())
                    .pl(px(12.))
                    .pr(px(20.))
                    .py(px(9.))
                    .child(
                        action_row("settings", "Settings", "")
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(&ToggleSettings, window, cx))),
                    )
                    .child(self.word_count(cx)),
            )
    }

    /// A note's row; `pinned` for its copy among the pinned notes.
    fn render_entry(&self, ix: usize, depth: usize, pinned: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Entry { path, name, draft, .. } = self.entries[ix].clone();
        let active = path == self.note.path;
        let name = if active { self.title(cx) } else { name };
        let glyph = icon(if pinned { "pin" } else if draft { "draft" } else { "note" }, 16.);
        let is_pinned = self.pinned.contains(&path);
        let id = if pinned { ElementId::from(("pinned", ix)) } else { ElementId::from(ix) };
        div().h(px(36.)).w_full().child(
            tree_row(id, depth)
                .when(active, |this| this.bg(theme::active()).text_color(theme::heading()).font_weight(FontWeight::SEMIBOLD))
                .when(!active, |this| this.hover(|style| style.bg(theme::hover()).text_color(theme::text())))
                .child(glyph.text_color(if active { theme::accent() } else { theme::muted() }))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .on_mouse_down(MouseButton::Right, cx.listener({
                    let path = path.clone();
                    move |this, event: &MouseDownEvent, window, cx| this.show_menu(event.position, Self::note_menu(path.clone(), is_pinned), window, cx)
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open(path.clone(), window, cx)
                })),
        )
    }
}

enum Row {
    Heading(&'static str, usize),
    /// A sidebar folder at depth 0, or one of its subfolders.
    Folder { path: PathBuf, depth: usize },
    /// A note, by its index in the entries.
    Entry { ix: usize, depth: usize },
    /// A pinned note, again at the top.
    Pinned(usize),
}

/// A note or folder in the sidebar, indented by how deep it is.
fn tree_row(id: impl Into<ElementId>, depth: usize) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(34.))
        .pl(px(10. + 14. * depth as f32))
        .pr(px(10.))
        .flex()
        .gap(px(9.))
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .text_color(theme::soft())
}

fn action_row(name: &'static str, label: &'static str, keys: &'static str) -> Stateful<Div> {
    div()
        .id(name)
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(10.))
        .h(px(34.))
        .rounded(px(8.))
        .cursor_pointer()
        .text_color(theme::soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::heading()))
        .child(icon(name, 16.).text_color(if name == "plus" { theme::accent() } else { theme::soft() }))
        .child(label)
        .when(!keys.is_empty(), |row| {
            row.child(div().flex_1()).child(
                div().text_size(px(11.)).text_color(theme::muted()).child(commands::labels(keys).join("+")),
            )
        })
}

fn render_heading(name: &'static str, count: usize) -> Div {
    div()
        .w_full()
        .h(px(36.))
        .px(px(10.))
        .pb(px(6.))
        .flex()
        .items_end()
        .gap(px(6.))
        .text_size(px(11.))
        .text_color(theme::muted())
        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(name))
        .child(count.to_string())
}

/// A small icon button at the end of a sidebar row.
fn row_button(id: &'static str, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .p(px(3.))
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(icon(name, 14.).text_color(theme::muted()))
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on_note = self.graph.is_none() && self.settings.is_none() && self.plugins.is_none();
        let wide = window.viewport_size().width >= px(PANELS_MIN_WINDOW);
        let panels = if on_note && wide && self.panels { self.render_panels(cx) } else { None };
        let inset = if self.sidebar { SIDEBAR } else { 0. } + if panels.is_some() { PANELS } else { 0. };
        self.editor.update(cx, |editor, cx| editor.set_inset(inset, cx));
        div()
            .size_full()
            .flex()
            .text_color(theme::text())
            .font_family(fonts::TEXT)
            .text_size(px(13.5))
            .on_action(cx.listener(Self::toggle_plugins))
            .on_action(cx.listener(|this, _: &ReloadPlugins, _, cx| this.reload_plugins(cx)))
            .on_action(cx.listener(|this, _: &TogglePanels, _, cx| {
                this.panels = !this.panels;
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &RunPlugin, _, cx| {
                this.call_plugin(&action.plugin, json!({ "kind": "command", "index": action.command }), cx);
            }))
            .on_action(cx.listener(Self::save_now))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                if this.may_close(cx) {
                    cx.quit();
                }
            }))
            .on_action(cx.listener(Self::new_note))
            .on_action(cx.listener(Self::open_path))
            .on_action(cx.listener(Self::add_folder))
            .on_action(cx.listener(Self::remove_folder))
            .on_action(cx.listener(|this, _: &NextNote, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousNote, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::toggle_settings))
            .on_action(cx.listener(Self::toggle_graph))
            .on_action(cx.listener(|this, _: &FindInNote, window, cx| this.find(false, window, cx)))
            .on_action(cx.listener(|this, _: &ReplaceInNote, window, cx| this.find(true, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, window, _| this.zoom(1, window)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, _| this.zoom(-1, window)))
            .on_action(cx.listener(Self::rename))
            .on_action(cx.listener(Self::move_note))
            .on_action(cx.listener(Self::delete_note))
            .on_action(cx.listener(Self::todays_note))
            .on_action(cx.listener(Self::export_html))
            .on_action(cx.listener(Self::export_pdf))
            .on_action(cx.listener(Self::reveal_note))
            .on_action(cx.listener(|this, _: &TogglePin, _, cx| this.pin(this.note.path.clone(), cx)))
            .on_action(cx.listener(Self::note_history))
            .on_action(cx.listener(Self::sort_notes))
            .on_action(cx.listener(|this, _: &CollapseFolders, _, cx| this.fold_all(true, cx)))
            .on_action(cx.listener(|this, _: &ExpandFolders, _, cx| this.fold_all(false, cx)))
            .on_action(cx.listener(|this, _: &GoToHeading, window, cx| {
                this.close_palette(window, cx);
                this.open_palette("@", window, cx);
            }))
            .relative()
            .when(self.sidebar, |this| {
                // Slides in from the left edge; the note column glides along instead of jumping.
                let sidebar = div().h_full().flex_none().child(self.render_sidebar(cx));
                this.child(sidebar.with_animation("sidebar", opening(), |sidebar, t| sidebar.ml(px(-SIDEBAR * (1. - t)))))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .bg(theme::background())
                    .flex()
                    .flex_col()
                    // The graph, the settings and the plugins open as pages in place of the note.
                    .child(div().flex_1().min_h_0().map(|this| match (&self.graph, &self.settings, &self.plugins) {
                        (Some(graph), ..) => this.child(graph.clone()),
                        (None, Some(settings), _) => this.child(settings.clone()),
                        (None, None, Some(plugins)) => this.child(plugins.clone()),
                        (None, None, None) => this.child(self.editor.clone()),
                    }))
                    .when(on_note, |this| this.children(self.render_backlinks(cx)))
                    .when(!self.sidebar, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .px(px(14.))
                                .gap(px(6.))
                                .child(self.sidebar_toggle(cx))
                                .child(self.search_button(cx))
                                .child(div().flex_1())
                                .child(self.word_count(cx)),
                        )
                    })
                    .when_some(self.error.clone(), |this, error| {
                        let line = div().flex_none().truncate().px(px(16.)).py(px(6.)).text_color(theme::error()).child(error);
                        this.child(line.with_animation("error", opening(), |line, t| line.opacity(t)))
                    })
                    .when_some(self.notice.as_ref().map(|(notice, _)| notice.clone()), |this, notice| {
                        let line = div().flex_none().truncate().px(px(16.)).py(px(6.)).text_color(theme::soft()).child(notice);
                        this.child(line.with_animation("notice", opening(), |line, t| line.opacity(t)))
                    })
                    .children(self.find.clone()),
            )
            .children(panels)
            .children(self.palette.clone())
            .children(self.render_menu(cx))
    }
}

/// Where new notes go when no note says otherwise.
fn first_or_home(folders: &[PathBuf]) -> PathBuf {
    folders.first().cloned().unwrap_or_else(|| env::home_dir().unwrap_or_default())
}

fn main() {
    let drafts = notes::drafts_folder();
    // Until a folder is in the sidebar, the current one is, as before folders were remembered.
    let argument = env::args_os().nth(1).map(PathBuf::from).or_else(|| notes::folders(&drafts).is_empty().then(|| ".".into()));
    let (folder, path) = match argument.as_deref().map(notes::initial) {
        Some(Ok((folder, path))) => (Some(folder), path),
        Some(Err(error)) => {
            eprintln!("noted: {}: {error}", argument.unwrap_or_default().display());
            std::process::exit(1);
        }
        None => (None, None),
    };
    fonts::application().with_assets(icons::Icons).run(move |cx| {
        fonts::install(cx);
        theme::load();
        complete::adopt();
        caption::adopt();
        if theme::autocomplete() {
            if complete::downloaded() {
                complete::warm();
            } else {
                // A new version of Noted may bring a new model.
                drop(complete::download(cx));
            }
        }
        commands::bind_keys(cx);
        #[cfg(target_os = "linux")]
        prompt::install(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1160.), px(800.)), cx)),
            window_min_size: Some(size(px(520.), px(320.))),
            app_id: Some("noted".into()),
            window_background: theme::appearance(),
            titlebar: Some(TitlebarOptions { title: Some("Noted".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(options, |window, cx| {
            cx.new(|cx| Workspace::new(folder, path, drafts, window, cx))
        });
        if let Err(error) = window {
            eprintln!("noted: can't open a window: {error}");
            std::process::exit(1);
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{Plugins, TELL_DELAY, Workspace, commands, notes};
    use gpui::{BorrowAppContext, TestAppContext};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    /// A folder of the test's own.
    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("noted-test-{}-{name}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[gpui::test]
    fn the_menu_opens_notes_and_runs_commands(cx: &mut TestAppContext) {
        let folder = temp("menu");
        for name in ["Apples", "Reading list", "Zebra"] {
            fs::write(folder.join(name).with_extension("md"), name).unwrap();
        }
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(folder.clone()), Some(folder.join("Apples.md")), folder.join("drafts"), window, cx)
        });
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, cx| {
                (this.note.name(), this.editor.read(cx).text().to_string(), this.palette.is_some())
            })
        };
        let expect = |name: &str, text: &str, open| (name.to_string(), text.to_string(), open);

        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("rlist");
        assert_eq!(state(cx), expect("Apples", "Apples", true));
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), expect("Reading list", "Reading list", false));

        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("heading 2");
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), expect("Reading list", "## Reading list", false));

        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("%zEB");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), expect("Zebra", "Zebra", false));

        cx.simulate_keystrokes("secondary-k escape ctrl-shift-tab ctrl-tab");
        assert_eq!(state(cx), expect("Zebra", "Zebra", false));
        cx.simulate_keystrokes("ctrl-tab ctrl-shift-tab ctrl-shift-tab");
        assert_eq!(state(cx).0, "Reading list");
        assert_eq!(fs::read_to_string(folder.join("Reading list.md")).unwrap(), "## Reading list");

        let settings = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |this, _| this.settings.is_some());
        cx.simulate_keystrokes("secondary-,");
        assert!(settings(cx));
        cx.simulate_keystrokes("escape");
        assert!(!settings(cx));
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn drafts_survive_restarts_until_saved_somewhere(cx: &mut TestAppContext) {
        let root = temp("drafts");
        let (folder, drafts) = (root.join("notes"), root.join("data/drafts"));
        fs::create_dir_all(&folder).unwrap();
        cx.update(commands::bind_keys);
        let count = |path: &Path| fs::read_dir(path).unwrap().count();
        {
            let (_, cx) = cx.add_window_view(|window, cx| {
                Workspace::new(Some(folder.clone()), None, drafts.clone(), window, cx)
            });
            cx.run_until_parked();
            cx.simulate_input("# One: a");
            cx.simulate_keystrokes("secondary-n secondary-n");
            cx.simulate_input("Two");
            cx.simulate_keystrokes("secondary-n");
            assert_eq!(count(&drafts), 2);
        }
        // A new window, as after a restart.
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Some(folder.clone()), None, drafts.clone(), window, cx)
        });
        cx.run_until_parked();
        let names = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, _| {
                this.entries.iter().map(|entry| (entry.name.clone(), entry.draft)).collect::<Vec<_>>()
            })
        };
        assert_eq!(names(cx), [("Two".into(), true), ("One: a".into(), true)]);

        cx.simulate_keystrokes("ctrl-tab end");
        cx.simulate_input("!");
        cx.simulate_keystrokes("secondary-shift-s");
        cx.simulate_new_path_selection(|suggested| {
            assert_eq!(suggested, folder);
            Some(folder.join("First"))
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(folder.join("First.md")).unwrap(), "# One: a!");
        assert_eq!(names(cx), [("Two".into(), true), ("First".into(), false)]);
        assert_eq!(count(&drafts), 1);

        // Adding the extension must not replace a note the dialog never asked about.
        fs::write(folder.join("Other.md"), "precious").unwrap();
        cx.simulate_keystrokes("secondary-shift-s");
        cx.simulate_new_path_selection(|_| Some(folder.join("Other")));
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(folder.join("Other (conflict 1).md")).unwrap(), "precious");
        fs::remove_file(folder.join("Other.md")).unwrap();
        fs::remove_file(folder.join("Other (conflict 1).md")).unwrap();
        cx.simulate_keystrokes("ctrl-tab ctrl-tab ctrl-tab"); // past the copy, then "Two"
        assert_eq!(names(cx), [("Two".into(), true), ("First".into(), false)]);
        cx.simulate_keystrokes("end");
        cx.simulate_input("?");

        // Undo works across saves; emptying a draft removes it.
        cx.simulate_keystrokes("secondary-s");
        assert_eq!(fs::read_to_string(folder.join("First.md")).unwrap(), "# One: a!?");
        cx.simulate_keystrokes("secondary-z secondary-s");
        assert_eq!(fs::read_to_string(folder.join("First.md")).unwrap(), "# One: a!");
        cx.simulate_keystrokes("ctrl-tab secondary-a backspace ctrl-tab");
        assert_eq!(names(cx), [("First".into(), false)]);
        assert_eq!(count(&drafts), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn autosave_updates_the_disk_snapshot_after_the_delay(cx: &mut TestAppContext) {
        let folder = temp("autosave");
        let path = folder.join("note.md");
        fs::write(&path, "").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Some(folder.clone()), Some(path.clone()), folder.join("drafts"), window, cx)
        });
        cx.run_until_parked();
        cx.simulate_input("edited");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        cx.executor().advance_clock(super::SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(path).unwrap(), "edited");
        workspace.read_with(cx, |this, _| {
            assert!(this.writing.is_none());
            assert!(!this.note.is_dirty("edited"));
        });
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn switching_notes_finishes_an_autosave_and_includes_newer_edits(cx: &mut TestAppContext) {
        let folder = temp("pending");
        let a = folder.join("a.md");
        let b = folder.join("b.md");
        fs::write(&a, "").unwrap();
        fs::write(&b, "other").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Some(folder.clone()), Some(a.clone()), folder.join("drafts"), window, cx)
        });
        cx.run_until_parked();
        cx.simulate_input("one");
        workspace.update_in(cx, |this, window, cx| {
            this.autosave(cx);
            assert!(this.writing.is_some());
            this.editor.update(cx, |editor, cx| editor.replace_selection(" two", cx));
            this.open(b.clone(), window, cx);
        });
        cx.run_until_parked();
        workspace.read_with(cx, |this, cx| {
            assert_eq!(this.editor.read(cx).text(), "other");
            assert_eq!(this.note.path, b);
            assert!(!this.note.is_dirty("other"));
            assert!(this.writing.is_none());
        });
        assert_eq!(fs::read_to_string(a).unwrap(), "one two");
        assert_eq!(super::notes::list(&folder).len(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn notes_in_subfolders_link_back_and_rename_with_their_links(cx: &mut TestAppContext) {
        let folder = temp("rename");
        fs::create_dir_all(folder.join("Work")).unwrap();
        fs::write(folder.join("Plan.md"), "# Plan\n\ntext\n\n## Budget #money\n").unwrap();
        fs::write(folder.join("Other.md"), "[p](Plan.md)").unwrap();
        fs::write(folder.join("Work/Ref.md"), "See [[plan|the plan]]").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(folder.clone()), Some(folder.join("Plan.md")), folder.join("drafts"), window, cx)
        });
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, _| {
                let links: Vec<_> = this.backlinks.iter().map(|entry| entry.name.clone()).collect();
                let rows: Vec<_> = this
                    .sidebar_rows()
                    .iter()
                    .map(|row| match row {
                        super::Row::Heading(name, _) => name.to_string(),
                        super::Row::Folder { path, .. } => format!("{}/", path.file_name().unwrap().to_string_lossy()),
                        super::Row::Entry { ix, .. } => this.entries[*ix].name.clone(),
                        super::Row::Pinned(ix) => format!("*{}", this.entries[*ix].name),
                    })
                    .collect();
                (this.note.name(), links, rows)
            })
        };
        let (name, links, rows) = state(cx);
        assert_eq!((name.as_str(), links), ("Plan", vec!["Other".to_string(), "Ref".into()]));
        let root = format!("{}/", folder.file_name().unwrap().to_string_lossy());
        assert_eq!(rows, ["NOTES", &root, "Other", "Plan", "Work/", "Ref"]);
        workspace.update(cx, |this, cx| {
            this.collapsed.insert(folder.join("Work"));
            cx.notify();
        });
        assert_eq!(state(cx).2, ["NOTES", &root, "Other", "Plan", "Work/"]);

        // F2 asks for the new name, starting from the old one.
        cx.simulate_keystrokes("f2 secondary-a");
        cx.simulate_input("Goals");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!folder.join("Plan.md").exists());
        assert_eq!(state(cx).0, "Goals");
        assert_eq!(fs::read_to_string(folder.join("Other.md")).unwrap(), "[p](Goals.md)");
        assert_eq!(fs::read_to_string(folder.join("Work/Ref.md")).unwrap(), "See [[Goals|the plan]]");

        // A folder in the name moves it; wiki links still find it by name.
        cx.simulate_keystrokes("f2 secondary-a");
        cx.simulate_input("Work/Goals");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(folder.join("Work/Goals.md").is_file());
        assert_eq!(state(cx).1, ["Other", "Ref"]);
        assert_eq!(fs::read_to_string(folder.join("Other.md")).unwrap(), "[p](Work/Goals.md)");

        // @ lists the headings; # finds tags.
        cx.simulate_keystrokes("secondary-g");
        cx.simulate_input("bud");
        cx.simulate_keystrokes("enter");
        let selected = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, cx| {
                let editor = this.editor.read(cx);
                editor.text()[editor.selection()].to_string()
            })
        };
        assert_eq!(selected(cx), "Budget #money");
        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("#mon");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(selected(cx), "#money");

        // Today's note is named by the date.
        cx.simulate_keystrokes("secondary-t");
        let name = state(cx).0;
        assert!(name.len() == 10 && name.starts_with("20") && name.matches('-').count() == 2, "{name}");
        assert_eq!(workspace.read_with(cx, |this, _| this.recent[1].clone()), folder.join("Work/Goals.md"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn folders_anywhere_share_the_sidebar_across_restarts(cx: &mut TestAppContext) {
        let root = temp("folders");
        let (a, b, drafts) = (root.join("x/Alpha"), root.join("y/z/Beta"), root.join("data/drafts"));
        for path in [a.join("One.md"), b.join("Sub/Two.md"), root.join("y/Loose.md")] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "text").unwrap();
        }
        let rows = |workspace: &gpui::Entity<Workspace>, cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, _| {
                this.sidebar_rows()
                    .iter()
                    .map(|row| match row {
                        super::Row::Heading(name, _) => name.to_string(),
                        super::Row::Folder { path, depth } => format!("{depth}{}/", path.file_name().unwrap().to_string_lossy()),
                        super::Row::Entry { ix, depth } => format!("{depth}{}", this.entries[*ix].name),
                        super::Row::Pinned(ix) => format!("*{}", this.entries[*ix].name),
                    })
                    .collect::<Vec<_>>()
            })
        };
        {
            let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(Some(a.clone()), None, drafts.clone(), window, cx));
            workspace.update_in(cx, |this, window, cx| {
                this.show_folder(b.clone());
                // A note inside a sidebar folder adds none; one from elsewhere adds its own.
                this.open(b.join("Sub/Two.md"), window, cx);
                assert_eq!(this.folder, b);
                this.open(root.join("y/Loose.md"), window, cx);
            });
            cx.run_until_parked();
            assert_eq!(rows(&workspace, cx), ["NOTES", "0Alpha/", "1One", "0Beta/", "1Sub/", "2Two", "0y/", "1Loose", "1z/", "2Beta/", "3Sub/", "4Two"]);
            workspace.update_in(cx, |this, window, cx| {
                this.collapsed.insert(a.clone());
                this.remove_folder(&super::RemoveFolder, window, cx);
            });
            cx.run_until_parked();
            assert_eq!(rows(&workspace, cx), ["NOTES", "0Alpha/", "0Beta/", "1Sub/", "2Two"]);
        }
        // After a restart without a folder, the sidebar is the same and the removed one stays away.
        let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(None, None, drafts.clone(), window, cx));
        cx.run_until_parked();
        assert_eq!(rows(&workspace, cx), ["DRAFTS", "0Untitled", "NOTES", "0Alpha/", "1One", "0Beta/", "1Sub/", "2Two"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn the_sidebar_menus_rename_folders_add_notes_and_fold(cx: &mut TestAppContext) {
        let root = temp("menus");
        fs::create_dir_all(root.join("Work")).unwrap();
        fs::write(root.join("Work/Plan.md"), "plan [[Work/Plan]]").unwrap();
        fs::write(root.join("Links.md"), "[p](Work/Plan.md) [[Work/Plan]]").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(root.clone()), Some(root.join("Work/Plan.md")), root.join("data/drafts"), window, cx)
        });
        cx.run_until_parked();
        let run = |items: Vec<super::MenuItem>, label: &str, cx: &mut gpui::VisualTestContext| {
            let item = items.into_iter().find(|item| item.label == label).unwrap();
            workspace.update_in(cx, |this, window, cx| {
                (item.run)(this, window, cx);
            });
            cx.run_until_parked();
        };

        run(Workspace::folder_menu(root.join("Work"), false), "Rename folder…", cx);
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Jobs");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(root.join("Jobs/Plan.md").is_file() && !root.join("Work").exists());
        assert_eq!(workspace.read_with(cx, |this, _| this.note.path.clone()), root.join("Jobs/Plan.md"));
        // Links into the folder follow, in other notes and in the open one.
        assert_eq!(fs::read_to_string(root.join("Links.md")).unwrap(), "[p](Jobs/Plan.md) [[Jobs/Plan]]");
        assert_eq!(fs::read_to_string(root.join("Jobs/Plan.md")).unwrap(), "plan [[Jobs/Plan]]");
        assert_eq!(workspace.read_with(cx, |this, cx| this.editor.read(cx).text().to_string()), "plan [[Jobs/Plan]]");
        workspace.read_with(cx, |this, _| assert_eq!(this.error, None));

        run(Workspace::folder_menu(root.clone(), true), "New note here…", cx);
        cx.simulate_input("Idea");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(root.join("Idea.md").is_file());
        assert_eq!(workspace.read_with(cx, |this, _| this.note.path.clone()), root.join("Idea.md"));

        run(Workspace::folders_menu(), "Collapse all", cx);
        assert_eq!(workspace.read_with(cx, |this, _| this.sidebar_rows().len()), 2); // NOTES and the folder
        cx.simulate_keystrokes("secondary-shift-e");
        assert_eq!(workspace.read_with(cx, |this, _| this.sidebar_rows().len()), 6);

        // Escape closes the menu; items show their shortcuts.
        workspace.update_in(cx, |this, window, cx| this.show_menu(Default::default(), Workspace::folders_menu(), window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert!(workspace.read_with(cx, |this, _| this.menu.is_none()));
        assert!(!Workspace::note_menu(root.join("Idea.md"), false)[0].keys.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn pins_sorts_follows_the_disk_and_restores_versions(cx: &mut TestAppContext) {
        use super::{NoteHistory, Sort, notes};
        let folder = temp("pins");
        let drafts = temp("pins-data").join("drafts");
        fs::write(folder.join("a.md"), "---\ndue: 2025\n---\nA").unwrap();
        fs::write(folder.join("b.md"), "B").unwrap();
        fs::write(folder.join("c.md"), "---\ndue: 2024\n---\nC").unwrap();
        let b = folder.join("b.md");
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(folder.clone()), Some(b.clone()), drafts.clone(), window, cx)
        });
        cx.run_until_parked();
        let rows = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, _| {
                this.sidebar_rows()
                    .iter()
                    .map(|row| match row {
                        super::Row::Heading(name, _) => name.to_string(),
                        super::Row::Folder { .. } => "/".into(),
                        super::Row::Entry { ix, .. } => this.entries[*ix].name.clone(),
                        super::Row::Pinned(ix) => format!("*{}", this.entries[*ix].name),
                    })
                    .collect::<Vec<_>>()
            })
        };
        cx.simulate_keystrokes("secondary-shift-p");
        workspace.update(cx, |this, cx| this.set_sort(Sort::Property("due".into()), cx));
        cx.run_until_parked();
        assert_eq!(rows(cx), ["PINNED", "*b", "NOTES", "/", "c", "a", "b"]);
        assert_eq!(notes::pinned(&drafts), std::slice::from_ref(&b));
        assert_eq!(notes::sort(&drafts), Sort::Property("due".into()));

        // Another program's change shows up without switching notes, and the version before is kept,
        // although one was kept a moment ago.
        notes::keep_version(&drafts, &b, "older", true).unwrap();
        let text = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |this, cx| this.editor.read(cx).text().to_string());
        fs::write(&b, "B changed").unwrap();
        cx.executor().advance_clock(super::DISK_CHECK);
        cx.run_until_parked();
        assert_eq!(text(cx), "B changed");
        assert_eq!(notes::versions(&drafts, &b).len(), 2);

        // Restoring it keeps the current version first; Ctrl+Z takes it back.
        workspace.update_in(cx, |this, window, cx| this.note_history(&NoteHistory, window, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(text(cx), "B");
        assert_eq!(notes::versions(&drafts, &b).len(), 3);
        cx.executor().advance_clock(super::SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&b).unwrap(), "B");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(cx), "B changed");

        // With edits not saved yet, their version is kept as a separate note.
        cx.simulate_input("!");
        fs::write(&b, "theirs").unwrap();
        cx.executor().advance_clock(super::DISK_CHECK);
        cx.run_until_parked();
        let mine = text(cx);
        assert!(mine.contains('!'), "{mine}");
        assert_eq!(fs::read_to_string(&b).unwrap(), mine);
        assert_eq!(fs::read_to_string(folder.join("b (conflict 1).md")).unwrap(), "theirs");
        fs::remove_dir_all(folder).unwrap();
        fs::remove_dir_all(drafts.parent().unwrap()).unwrap();
    }

    #[gpui::test]
    fn finds_and_replaces_in_the_note(cx: &mut TestAppContext) {
        let folder = temp("find");
        fs::write(folder.join("Pear.md"), "Pear pear\npEAR").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(folder.clone()), Some(folder.join("Pear.md")), folder.join("drafts"), window, cx)
        });
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |this, cx| {
                let editor = this.editor.read(cx);
                (editor.text().to_string(), editor.selection(), this.find.is_some())
            })
        };
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("pear");
        assert_eq!(state(cx), ("Pear pear\npEAR".into(), 0..4, true));
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx).1, 5..9);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(state(cx).1, 0..4);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "secondary-alt-f" } else { "secondary-h" });
        cx.simulate_input("apple");
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx), ("apple pear\npEAR".into(), 6..10, true));
        cx.simulate_keystrokes("secondary-alt-enter escape");
        assert_eq!(state(cx).0, "apple apple\napple");
        assert!(!state(cx).2);
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(state(cx).0, "apple pear\npEAR");
        fs::remove_dir_all(folder).unwrap();
    }

    /// Lets the plugins' threads work until `done`, or panics.
    fn wait(cx: &mut gpui::VisualTestContext, what: &str, mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool) {
        let start = Instant::now();
        while !done(cx) {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
    }

    /// Puts plugins in the folder of a workspace whose drafts are in `folder`, all of them on.
    fn add_plugins(folder: &Path, plugins: &[(&str, serde_json::Value, String)]) {
        let plugins_folder = folder.join("plugins");
        for (id, permissions, source) in plugins {
            fs::create_dir_all(plugins_folder.join(id)).unwrap();
            let manifest = serde_json::json!({ "id": id, "name": id, "version": "1", "permissions": permissions });
            fs::write(plugins_folder.join(id).join("manifest.json"), manifest.to_string()).unwrap();
            fs::write(plugins_folder.join(id).join("main.js"), source).unwrap();
        }
        let approved: serde_json::Map<_, _> = plugins.iter().map(|(id, permissions, _)| (id.to_string(), permissions.clone())).collect();
        fs::write(plugins_folder.join("approved.json"), serde_json::Value::from(approved).to_string()).unwrap();
    }

    #[gpui::test]
    fn plugins_add_commands_blocks_and_panels(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        // Beside the notes, not among them, as for real.
        let folder = temp("plugins");
        let notes = folder.join("notes");
        fs::create_dir_all(&notes).unwrap();
        fs::write(notes.join("A.md"), "one\n\n```tasks\n```\n\n- [ ] here").unwrap();
        fs::write(notes.join("B.md"), "- [ ] there").unwrap();
        let store = |id: &str| fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("store/plugins").join(id).join("main.js")).unwrap();
        add_plugins(&folder, &[
            ("tasks", serde_json::json!(["notes:read", "notes:write"]), store("tasks")),
            ("statistics", serde_json::json!([]), store("statistics")),
            ("asks", serde_json::json!([]), "export default class extends Plugin { onload() {
                this.addCommand({ name: 'Shout', run: () => this.ask('What?', (answer, editor) => editor.replaceSelection(answer.toUpperCase())) });
            } }".into()),
        ]);
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(notes.clone()), Some(notes.join("A.md")), folder.join("drafts"), window, cx)
        });
        let text = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |this, cx| this.editor.read(cx).text().to_string());
        wait(cx, "panel", |cx| cx.update(|_, cx| cx.global::<Plugins>().panels().len() == 1));
        let block = |cx: &mut gpui::VisualTestContext| workspace.read_with(cx, |this, cx| this.editor.read(cx).plugin_drawings());
        wait(cx, "tasks", |cx| block(cx).first().is_some_and(|json| json.contains("here") && json.contains("there")));
        workspace.read_with(cx, |this, _| assert_eq!(this.error, None));

        // A click in the block ticks the task in the other note, and it goes from the block.
        let json: serde_json::Value = serde_json::from_str(&block(cx)[0]).unwrap();
        let clicks: Vec<u64> = json["children"].as_array().unwrap().iter().map(|note| note["children"][1]["click"].as_u64().unwrap()).collect();
        workspace.update(cx, |this, cx| this.editor.update(cx, |editor, cx| editor.click_block(clicks[1], cx)));
        wait(cx, "ticked task", |_| fs::read_to_string(notes.join("B.md")).unwrap() == "- [x] there");
        wait(cx, "shorter list", |cx| !block(cx)[0].contains("there"));
        // One in the open note changes in the editor, as an undo step.
        let json: serde_json::Value = serde_json::from_str(&block(cx)[0]).unwrap();
        let click = json["children"][0]["children"][1]["click"].as_u64().unwrap();
        workspace.update(cx, |this, cx| this.editor.update(cx, |editor, cx| editor.click_block(click, cx)));
        wait(cx, "change here", |cx| text(cx).ends_with("- [x] here"));
        wait(cx, "empty list", |cx| block(cx)[0].contains("No tasks"));
        cx.simulate_keystrokes("secondary-z");
        assert!(text(cx).ends_with("- [ ] here"));

        cx.simulate_keystrokes("secondary-k");
        cx.simulate_input("asks: shout");
        cx.simulate_keystrokes("enter");
        wait(cx, "question", |cx| workspace.read_with(cx, |this, _| this.palette.is_some()));
        cx.simulate_input("hey: https://x.y");
        cx.simulate_keystrokes("enter");
        wait(cx, "answer", |cx| text(cx).contains("HEY: HTTPS://X.Y"));

        // Turned off, its block is code again and its commands are gone.
        cx.update(|_, cx| cx.update_global::<Plugins, _>(|plugins, cx| plugins.turn("tasks", false, cx)).unwrap());
        cx.run_until_parked();
        assert!(block(cx).is_empty());
        assert!(!cx.update(|_, cx| commands::plugins(cx).iter().any(|command| command.name.starts_with("tasks"))));
        assert!(!fs::read_to_string(folder.join("plugins/approved.json")).unwrap().contains("tasks"));
        workspace.read_with(cx, |this, _| assert_eq!(this.error, None));
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn a_stuck_plugin_does_not_hold_up_typing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = temp("stuck");
        fs::write(folder.join("A.md"), "Some words here.\n".repeat(6000)).unwrap();
        let stuck = "export default class extends Plugin { onload() {
            this.addCommand({ name: 'Hang', run: () => { while (true) {} } });
        } }";
        let panel = "export default class extends Plugin { onload() { this.addPanel('Words', note => note.text.split(/\\s+/).length); } }";
        let plugins: Vec<_> = (0..10).map(|ix| (format!("p{ix}"), if ix == 0 { stuck } else { panel })).collect();
        let plugins: Vec<_> = plugins.iter().map(|(id, source)| (id.as_str(), serde_json::json!([]), source.to_string())).collect();
        add_plugins(&folder, &plugins);
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(Some(folder.clone()), Some(folder.join("A.md")), folder.join("drafts"), window, cx)
        });
        let time = |cx: &mut gpui::VisualTestContext| {
            let mut took: Vec<Duration> = (0..30).map(|_| {
                let start = Instant::now();
                cx.simulate_input("x");
                let took = start.elapsed();
                // Every pause is long enough for the plugins to be told.
                cx.executor().advance_clock(TELL_DELAY);
                took
            }).collect();
            took.sort();
            (took[15], took[29])
        };
        cx.update(|_, cx| cx.update_global::<Plugins, _>(|plugins, _| plugins.installed.clear()));
        cx.run_until_parked();
        let without = time(cx);
        workspace.update(cx, |this, cx| this.reload_plugins(cx));
        wait(cx, "panels", |cx| cx.update(|_, cx| cx.global::<Plugins>().panels().len() == 9));
        workspace.update(cx, |this, cx| this.call_plugin("p0", serde_json::json!({ "kind": "command", "index": 0 }), cx));
        let with = time(cx);
        eprintln!("a keystroke in 100 KB, median and longest: {without:?} without plugins, {with:?} with nine counting and one stuck");
        // The stuck one runs for five seconds.
        assert!(with.0 < without.0 * 2 + Duration::from_millis(20), "{with:?} against {without:?}");
        assert!(with.1 < Duration::from_secs(1));
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn a_draft_takes_its_images_and_links_along(cx: &mut TestAppContext) {
        let root = temp("draft-images");
        let (folder, drafts) = (root.join("notes"), root.join("data/drafts"));
        fs::create_dir_all(folder.join("Work")).unwrap();
        fs::create_dir_all(&drafts).unwrap();
        fs::write(folder.join("Plan.md"), "x").unwrap();
        // An image from when they went to the sidebar folder, and one whose name is taken where the draft goes.
        fs::write(folder.join("old.png"), "old").unwrap();
        fs::write(drafts.join("a.png"), "mine").unwrap();
        fs::write(folder.join("Work/a.png"), "other").unwrap();
        fs::write(drafts.join("1.md"), "Trip [p](Plan.md) ![](a.png) ![](old.png)").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Some(folder.clone()), Some(drafts.join("1.md")), drafts.clone(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(drafts.join("old.png")).unwrap(), "old");
        workspace.read_with(cx, |this, _| assert_eq!(this.linked("Plan.md", false), Some(folder.join("Plan.md"))));
        workspace.update_in(cx, |this, window, cx| this.save_to(folder.join("Work/Trip.md"), window, cx));
        cx.run_until_parked();
        let saved = "Trip [p](../Plan.md) ![](a%202.png) ![](old.png)";
        assert_eq!(fs::read_to_string(folder.join("Work/Trip.md")).unwrap(), saved);
        assert_eq!(fs::read_to_string(folder.join("Work/a 2.png")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(folder.join("Work/a.png")).unwrap(), "other");
        assert_eq!(fs::read_to_string(folder.join("Work/old.png")).unwrap(), "old");
        assert!(!drafts.join("1.md").exists());
        // A copy of a saved note keeps its links too.
        workspace.update_in(cx, |this, window, cx| {
            assert_eq!(this.editor.read(cx).text(), saved);
            this.save_to(folder.join("Copy.md"), window, cx);
        });
        assert_eq!(fs::read_to_string(folder.join("Copy.md")).unwrap(), "Trip [p](Plan.md) ![](Work/a%202.png) ![](Work/old.png)");
        assert!(folder.join("Work/Trip.md").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn names_that_links_cannot_have_are_refused(cx: &mut TestAppContext) {
        let root = temp("names");
        let folder = root.join("notes");
        fs::create_dir_all(folder.join("C#")).unwrap();
        fs::write(folder.join("Sharp.md"), "x").unwrap();
        fs::write(folder.join("Me.md"), "[[Sharp]]").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Some(folder.clone()), Some(folder.join("Sharp.md")), root.join("data/drafts"), window, cx)
        });
        cx.run_until_parked();
        workspace.update_in(cx, |this, window, cx| {
            this.answered("C# notes", window, cx);
            assert!(this.error.take().is_some());
            this.save_to(folder.join("a|b.md"), window, cx);
            assert!(this.error.take().is_some());
        });
        assert!(folder.join("Sharp.md").exists() && !folder.join("a|b.md").exists());
        // A folder that has such a name already can still be used.
        workspace.update_in(cx, |this, window, cx| this.answered("C#/Flat", window, cx));
        cx.run_until_parked();
        assert!(folder.join("C#/Flat.md").exists());
        assert_eq!(fs::read_to_string(folder.join("Me.md")).unwrap(), "[[Flat]]");
        fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn two_windows_keep_each_others_folders_and_pins(cx: &mut TestAppContext) {
        let root = temp("two");
        let drafts = root.join("data/drafts");
        for name in ["A", "B", "C"] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("n.md"), "x").unwrap();
        }
        let (one, _) = cx.add_window_view(|window, cx| Workspace::new(Some(root.join("A")), None, drafts.clone(), window, cx));
        let (two, cx) = cx.add_window_view(|window, cx| Workspace::new(None, None, drafts.clone(), window, cx));
        cx.run_until_parked();
        two.update(cx, |this, cx| {
            this.show_folder(root.join("B"));
            this.pin(root.join("B/n.md"), cx);
        });
        // Going to the other window.
        one.update(cx, |this, cx| {
            this.refresh(cx);
            this.show_folder(root.join("C"));
            this.pin(root.join("A/n.md"), cx);
        });
        assert_eq!(notes::folders(&drafts), ["A", "B", "C"].map(|name| root.join(name)));
        assert_eq!(notes::pinned(&drafts).len(), 2);
        // New notes don't go to a folder the other window took out.
        one.update(cx, |this, cx| this.hide_folder(&root.join("A"), cx));
        two.update(cx, |this, cx| {
            this.refresh(cx);
            assert_eq!(this.folder, root.join("B"));
        });
        fs::remove_dir_all(root).unwrap();
    }
}
