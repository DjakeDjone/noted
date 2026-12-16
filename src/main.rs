mod caption;
mod commands;
mod complete;
mod diagram;
mod editor;
mod find;
mod fonts;
mod grammar;
mod icons;
mod markdown;
mod notes;
mod palette;
mod script;
mod settings;
mod syntax;
mod theme;

use editor::{Editor, EditorEvent};
use find::{Find, FindClosed};
use futures::{FutureExt, future::Shared};
use gpui::{prelude::*, *};
use icons::icon;
use notes::{Entry, Note};
use palette::{Palette, PaletteEvent};
use settings::{Settings, SettingsEvent};
use std::{env, path::PathBuf, time::Duration};
use theme::px;

const SIDEBAR: f32 = 232.;
const SAVE_DELAY: Duration = Duration::from_millis(500);

actions!(
    noted,
    [Quit, Save, SaveAs, NewNote, OpenPath, NextNote, PreviousNote, ToggleSidebar, TogglePalette, ToggleSettings, FindInNote, ReplaceInNote, ZoomIn, ZoomOut]
);

type Saved = (Note, Result<Option<PathBuf>, String>);

fn persist(mut note: Note, text: &str, draft: bool) -> Saved {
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
    /// The folder shown in the sidebar.
    folder: PathBuf,
    /// Where notes live that the user hasn't saved anywhere.
    drafts: PathBuf,
    /// Drafts, then the notes in `folder`.
    entries: Vec<Entry>,
    sidebar: bool,
    palette: Option<Entity<Palette>>,
    settings: Option<Entity<Settings>>,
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
    /// Opens `path`, or the latest draft.
    fn new(
        folder: PathBuf,
        path: Option<PathBuf>,
        drafts: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = path
            .or_else(|| notes::list(&drafts).pop().map(|draft| draft.path))
            .unwrap_or_else(|| notes::new_draft(&drafts));
        let editor = cx.new(|cx| Editor::new(SIDEBAR, cx));
        cx.subscribe_in(&editor, window, Self::on_editor_event).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(cx);
            } else {
                this.save(cx);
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
            folder,
            drafts,
            entries: Vec::new(),
            sidebar: true,
            palette: None,
            settings: None,
            find: None,
            error: None,
            save: None,
            writing: None,
            listing: None,
            close_anyway: false,
        };
        this.open(path, window, cx);
        this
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
                if !self.is_draft() && self.folder != self.note.folder() {
                    self.folder = self.note.folder();
                    self.entries.clear();
                }
                self.editor.update(cx, |editor, cx| {
                    editor.open(text.unwrap_or_default(), self.note.path.clone(), self.folder.clone(), cx)
                });
                self.error = None;
                self.update_title(window, cx);
            }
            Err(error) => self.fail(format!("Can't open {}: {error}", note.name())),
        }
        self.list_notes(cx);
        cx.notify();
    }

    fn is_draft(&self) -> bool {
        self.note.folder() == self.drafts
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
        let (drafts, folder) = (self.drafts.clone(), self.folder.clone());
        // Replacing the task cancels delivery of obsolete directory listings.
        self.listing = Some(cx.spawn(async move |this, cx| {
            let entries = cx.background_spawn(async move {
                let mut entries = notes::drafts(&drafts);
                entries.extend(notes::list(&folder));
                entries
            }).await;
            this.update(cx, |this, cx| {
                let previous = std::mem::replace(&mut this.entries, entries);
                this.include_draft(cx);
                if this.entries == previous {
                    return;
                }
                if let Some(palette) = &this.palette {
                    palette.update(cx, |palette, cx| palette.set_notes(&this.entries, cx));
                }
                for entry in &this.entries {
                    fonts::ensure(&entry.name, cx);
                }
                cx.notify();
            }).ok();
        }));
    }

    fn include_draft(&mut self, cx: &App) {
        if self.is_draft() && !self.entries.iter().any(|entry| entry.path == self.note.path) {
            // Nothing has been written yet, so there is no file.
            let entry = Entry { path: self.note.path.clone(), name: self.title(cx), draft: true };
            self.entries.insert(0, entry);
        }
    }

    /// Picks up changes other programs made while the window was in the background.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list_notes(cx);
        if self.writing.is_none() && !self.note.is_dirty(self.editor.read(cx).text())
            && let Ok(Some(text)) = self.note.read()
            && text != self.editor.read(cx).text()
        {
            self.editor.update(cx, |editor, cx| editor.reload(text, cx));
        }
        cx.notify();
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
        let (note, text, draft) = (self.note.clone(), text.to_owned(), self.is_draft());
        let job = cx.background_spawn(async move { persist(note, &text, draft) }).shared();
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
        let result = persist(self.note.clone(), text, self.is_draft());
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
                if self.is_draft() {
                    self.update_title(window, cx);
                }
                cx.notify();
            }
            EditorEvent::OpenLink { target, wiki } => {
                let web = ["https://", "http://", "mailto:"];
                if !wiki && web.iter().any(|scheme| target.starts_with(scheme)) {
                    cx.open_url(target);
                } else if let Some(path) = notes::resolve(&self.folder, target, *wiki) {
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
        }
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
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update_in(cx, |this, window, cx| {
                match answer {
                    Ok(Some(_)) if this.note.path != from => {
                        this.fail("Not saved: another note was opened in the meantime".into());
                    }
                    Ok(Some(path)) => this.save_to(path, window, cx),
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
        let text = self.editor.read(cx).text().to_string();
        let mut note = Note::new(notes::with_extension(picked.clone()));
        // The dialog asked about replacing the file that was picked. If adding the extension led
        // to another one, leave it unread: writing then treats it as a conflict and keeps a copy.
        let known = if note.path == picked { note.read().map(|_| ()) } else { Ok(()) };
        let conflict = match known.and_then(|()| note.write(&text)) {
            Ok(conflict) => conflict,
            Err(error) => return self.fail(format!("Can't save: {error}")),
        };
        let moved = note.path != self.note.path;
        let discarded = if self.is_draft() && moved { self.note.discard() } else { Ok(()) };
        self.note = note;
        self.save = None;
        self.error = conflict.map(|path| {
            format!("That note existed; the old version is in “{}”", notes::name(&path)).into()
        });
        if let Err(error) = discarded {
            self.fail(format!("Saved, but the draft is still there: {error}"));
        }
        if !self.is_draft() && self.folder != self.note.folder() {
            self.folder = self.note.folder();
            self.entries.clear();
        }
        self.editor.update(cx, |editor, _| {
            editor.set_directory(self.folder.clone());
            editor.set_path(self.note.path.clone());
        });
        self.update_title(window, cx);
        self.list_notes(cx);
    }

    fn open_path(&mut self, _: &OpenPath, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match answer {
                Ok(paths) => {
                    if let Some(path) = paths.into_iter().flatten().next() {
                        this.open(path, window, cx);
                    }
                }
                Err(error) => {
                    this.fail(format!("Can't show the file dialog: {error}"));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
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
        let inset = if self.sidebar { SIDEBAR } else { 0. };
        self.editor.update(cx, |editor, cx| editor.set_inset(inset, cx));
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
        self.save(cx);
        self.include_draft(cx);
        self.list_notes(cx);
        let palette = cx.new(|cx| Palette::new(&self.entries, window, cx));
        cx.subscribe_in(&palette, window, |this, _, event, window, cx| match event {
            PaletteEvent::Dismiss => this.close_palette(window, cx),
            PaletteEvent::Open(path) => this.open(path.clone(), window, cx),
            PaletteEvent::Show(path, range) => {
                this.open(path.clone(), window, cx);
                if this.note.path == *path {
                    this.editor.update(cx, |editor, cx| editor.show(range.clone(), cx));
                }
            }
            PaletteEvent::Run(action) => {
                // Commands act on the note, so it has to have the focus again first.
                this.close_palette(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
        })
        .detach();
        self.palette = Some(palette);
        cx.notify();
    }

    fn toggle_settings(&mut self, _: &ToggleSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if self.settings.take().is_some() {
            return;
        }
        let settings = cx.new(|cx| Settings::new(window, cx));
        cx.subscribe_in(&settings, window, |this, _, event, window, cx| match event {
            SettingsEvent::Close => this.close_palette(window, cx),
            SettingsEvent::Failed(message) => {
                this.fail(message.clone());
                cx.notify();
            }
        })
        .detach();
        self.settings = Some(settings);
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

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.folder.file_name().map_or("/".into(), |name| name.to_string_lossy().into_owned());
        let drafts = self.entries.partition_point(|entry| entry.draft);
        let notes = self.entries.len() - drafts;
        let draft_rows = drafts + usize::from(drafts > 0);
        let headings = usize::from(drafts > 0) + usize::from(notes > 0);
        let rows = cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|row| match row {
                    0 if drafts > 0 => render_heading("DRAFTS", drafts).into_any_element(),
                    _ if row < draft_rows => this.render_entry(row - 1, cx).into_any_element(),
                    _ if row == draft_rows => render_heading("NOTES", notes).into_any_element(),
                    _ => this.render_entry(row - headings, cx).into_any_element(),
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
                    .child(icon("notebook", 22.).text_color(theme::accent()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .text_color(theme::heading())
                            .child(title),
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
                    )),
            )
            .child(
                uniform_list("notes", self.entries.len() + headings, rows)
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

    fn render_entry(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Entry { path, name, draft } = self.entries[ix].clone();
        let active = path == self.note.path;
        let name = if active { self.title(cx) } else { name };
        let glyph = icon(if draft { "draft" } else { "note" }, 16.);
        div().h(px(36.)).w_full().child(
            div()
                .id(ix)
                .h(px(34.))
                .px(px(10.))
                .flex()
                .gap(px(9.))
                .items_center()
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(theme::soft())
                .when(active, |this| this.bg(theme::active()).text_color(theme::heading()).font_weight(FontWeight::SEMIBOLD))
                .when(!active, |this| this.hover(|style| style.bg(theme::hover()).text_color(theme::text())))
                .child(glyph.text_color(if active { theme::accent() } else { theme::muted() }))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open(path.clone(), window, cx)
                })),
        )
    }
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

fn render_heading(name: &'static str, count: usize) -> impl IntoElement {
    div()
        .w_full()
        .h(px(36.))
        .px(px(10.))
        .pb(px(6.))
        .flex()
        .items_end()
        .justify_between()
        .text_size(px(11.))
        .text_color(theme::muted())
        .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
        .child(count.to_string())
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .text_color(theme::text())
            .font_family(fonts::TEXT)
            .text_size(px(13.5))
            .on_action(cx.listener(Self::save_now))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                if this.may_close(cx) {
                    cx.quit();
                }
            }))
            .on_action(cx.listener(Self::new_note))
            .on_action(cx.listener(Self::open_path))
            .on_action(cx.listener(|this, _: &NextNote, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousNote, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::toggle_settings))
            .on_action(cx.listener(|this, _: &FindInNote, window, cx| this.find(false, window, cx)))
            .on_action(cx.listener(|this, _: &ReplaceInNote, window, cx| this.find(true, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, window, _| this.zoom(1, window)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, _| this.zoom(-1, window)))
            .relative()
            .when(self.sidebar, |this| this.child(self.render_sidebar(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .bg(theme::background())
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(self.editor.clone()))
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
                        this.child(div().flex_none().truncate().px(px(16.)).py(px(6.)).text_color(theme::error()).child(error))
                    })
                    .children(self.find.clone()),
            )
            .children(self.palette.clone())
            .children(self.settings.clone())
    }
}

fn main() {
    let argument = env::args_os().nth(1).map_or_else(|| PathBuf::from("."), PathBuf::from);
    let (folder, path) = match notes::initial(&argument) {
        Ok(initial) => initial,
        Err(error) => {
            eprintln!("noted: {}: {error}", argument.display());
            std::process::exit(1);
        }
    };
    fonts::application().with_assets(icons::Icons).run(move |cx| {
        fonts::install(cx);
        theme::load();
        if theme::autocomplete() && complete::downloaded() {
            complete::warm();
        }
        commands::bind_keys(cx);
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
        let drafts = notes::drafts_folder();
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
    use super::{Workspace, commands};
    use gpui::TestAppContext;
    use std::{fs, path::Path};

    #[gpui::test]
    fn the_menu_opens_notes_and_runs_commands(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("noted-test-{}-menu", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for name in ["Apples", "Reading list", "Zebra"] {
            fs::write(folder.join(name).with_extension("md"), name).unwrap();
        }
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(folder.clone(), Some(folder.join("Apples.md")), folder.join("drafts"), window, cx)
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
        let root = std::env::temp_dir().join(format!("noted-test-{}-drafts", std::process::id()));
        let (folder, drafts) = (root.join("notes"), root.join("data/drafts"));
        fs::create_dir_all(&folder).unwrap();
        cx.update(commands::bind_keys);
        let count = |path: &Path| fs::read_dir(path).unwrap().count();
        {
            let (_, cx) = cx.add_window_view(|window, cx| {
                Workspace::new(folder.clone(), None, drafts.clone(), window, cx)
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
            Workspace::new(folder.clone(), None, drafts.clone(), window, cx)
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
        let folder = std::env::temp_dir().join(format!("noted-test-{}-autosave", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("note.md");
        fs::write(&path, "").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(folder.clone(), Some(path.clone()), folder.join("drafts"), window, cx)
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
        let folder = std::env::temp_dir().join(format!("noted-test-{}-pending", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let a = folder.join("a.md");
        let b = folder.join("b.md");
        fs::write(&a, "").unwrap();
        fs::write(&b, "other").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(folder.clone(), Some(a.clone()), folder.join("drafts"), window, cx)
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
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[gpui::test]
    fn finds_and_replaces_in_the_note(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("noted-test-{}-find", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Pear.md"), "Pear pear\npEAR").unwrap();
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            commands::bind_keys(cx);
            Workspace::new(folder.clone(), Some(folder.join("Pear.md")), folder.join("drafts"), window, cx)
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
}
