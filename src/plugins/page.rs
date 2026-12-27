//! The plugins page: what's installed, with its settings, and the store. The store is only asked while this is open.

use super::{Manifest, Message, Plugins, engine};
use crate::{
    editor::{COLUMN, Editor, EditorEvent, GUTTER},
    fonts,
    icons::icon,
    palette::{lowercase, opening},
    settings::{close_button, group, labeled, section, switch, toggle},
    theme::{self, px},
};
use gpui::{prelude::*, *};
use serde_json::{Value, json};

/// Where the store in `store/` is hosted. `NOTED_PLUGIN_STORE` names another, such as one running on this computer.
const STORE: &str = "https://noted-plugins.fri3dl.dev";

actions!(plugins, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Plugins"))]);
}

pub enum PageEvent {
    Close,
    Failed(String),
    /// Asks for a setting's new value.
    Ask { plugin: String, key: String, name: String, value: Value },
}

enum Store {
    Loading,
    Failed(String),
    Listed(Vec<Manifest>),
}

pub struct Page {
    focus: FocusHandle,
    query: Entity<Editor>,
    store: Store,
    /// The plugin being downloaded.
    busy: Option<String>,
}

impl EventEmitter<PageEvent> for Page {}

/// A page of the store, as JSON.
fn get(path: &str) -> Result<Value, String> {
    let store = std::env::var("NOTED_PLUGIN_STORE").unwrap_or(STORE.into());
    let (status, text) = engine::curl(&format!("{store}{path}"), "GET", &[], None).map_err(|error| error.to_string())?;
    if status != 200 {
        return Err(format!("the store answered with status {status}"));
    }
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

fn list() -> Result<Vec<Manifest>, String> {
    let json = get("/api/plugins")?;
    // One this version can't read, such as for needing something new, doesn't hide the others.
    Ok(json["plugins"].as_array().ok_or("the store's answer has no plugins")?.iter().filter_map(|json| Manifest::parse(json).ok()).collect())
}

/// Whether version `a` comes after `b`, as 1.10.0 does after 1.9.2.
fn newer(a: &str, b: &str) -> bool {
    let parts = |version: &str| version.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    parts(a) > parts(b)
}

/// Whether every word of the query is in the plugin's name or description, as in the store's own search.
fn matches(plugin: &Manifest, query: &str) -> bool {
    let text = lowercase(&format!("{} {}", plugin.name, plugin.description));
    lowercase(query).split_whitespace().all(|word| text.contains(word))
}

/// Downloads a plugin, which must be the one that was `shown`: nobody agreed to other permissions.
fn download(shown: &Manifest) -> Result<(Manifest, String), String> {
    let json = get(&format!("/api/plugins/{}", shown.id))?;
    let manifest = Manifest::parse(&json)?;
    if manifest.id != shown.id || manifest.permissions != shown.permissions {
        return Err("it changed in the meantime; open this page again".into());
    }
    let source = json["main"].as_str().ok_or("it has no main.js")?;
    Ok((manifest, source.to_string()))
}

impl Page {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| Editor::field(COLUMN - 60., "Search plugins", cx));
        cx.subscribe(&query, |_, _, _: &EditorEvent, cx| cx.notify()).detach();
        window.focus(&query.focus_handle(cx));
        cx.observe_global::<Plugins>(|_, cx| cx.notify()).detach();
        cx.spawn(async move |this, cx| {
            let listed = cx.background_spawn(async { list() }).await;
            this.update(cx, |this, cx| {
                this.store = match listed {
                    Ok(plugins) => {
                        for plugin in &plugins {
                            fonts::ensure(&format!("{}{}{}", plugin.name, plugin.author, plugin.description), cx);
                        }
                        Store::Listed(plugins)
                    }
                    Err(error) => Store::Failed(error),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self { focus: cx.focus_handle(), query, store: Store::Loading, busy: None }
    }

    /// Runs `then` once the user agrees to what a plugin may do.
    fn agree(
        &self,
        verb: &'static str,
        plugin: &Manifest,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let question = format!("{verb} “{}”?", plugin.name);
        let answer = window.prompt(PromptLevel::Info, &question, Some(&plugin.allowed()), &[verb, "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| then(this, cx)).ok();
            }
        })
        .detach();
    }

    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Plugins, &mut App) -> std::io::Result<()>) {
        if let Err(error) = cx.update_global::<Plugins, _>(|plugins, cx| change(plugins, cx)) {
            cx.emit(PageEvent::Failed(format!("Can't change the plugins: {error}")));
        }
        cx.notify();
    }

    fn turn(&mut self, plugin: &Manifest, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = plugin.id.clone();
        if on && !plugin.permissions.is_empty() {
            return self.agree("Turn on", plugin, window, cx, move |this, cx| this.change(cx, |plugins, cx| plugins.turn(&id, true, cx)));
        }
        self.change(cx, |plugins, cx| plugins.turn(&id, on, cx));
    }

    fn fetch(&mut self, plugin: Manifest, cx: &mut Context<Self>) {
        self.busy = Some(plugin.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let name = plugin.name.clone();
            let downloaded = cx.background_spawn(async move { download(&plugin) }).await;
            // Also if the page was left in the meantime: the user agreed.
            let installed = downloaded.and_then(|(manifest, source)| {
                let installed = cx.update_global::<Plugins, _>(|plugins, cx| plugins.install(manifest, &source, cx));
                installed.map_err(|error| error.to_string())?.map_err(|error| error.to_string())
            });
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(error) = installed {
                    cx.emit(PageEvent::Failed(format!("Can't install “{name}”: {error}")));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, plugin: &Manifest, window: &mut Window, cx: &mut Context<Self>) {
        let id = plugin.id.clone();
        let question = format!("Remove “{}”?", plugin.name);
        let answer = window.prompt(PromptLevel::Warning, &question, Some("This deletes its settings and data too."), &["Remove", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.change(cx, |plugins, cx| plugins.remove(&id, cx))).ok();
            }
        })
        .detach();
    }

    fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
        div()
            .id(id)
            .flex_none()
            .h(px(26.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .bg(theme::key())
            .text_size(px(12.5))
            .text_color(theme::soft())
            .hover(|style| style.text_color(theme::heading()))
            .child(label.into())
    }

    /// A plugin's name, version and what it does and may do.
    fn row(id: &'static str, plugin: &Manifest, error: Option<&str>, controls: Vec<AnyElement>) -> AnyElement {
        let by = if plugin.author.is_empty() { String::new() } else { format!("By {}. ", plugin.author) };
        let description = format!("{}\n{by}{}", plugin.description, plugin.allowed());
        let row = labeled(
            SharedString::from(format!("{id} {}", plugin.id)),
            format!("{} {}", plugin.name, plugin.version),
            description,
            div().flex().flex_none().items_center().gap(px(10.)).children(controls),
        );
        div()
            .child(row)
            .when_some(error.map(str::to_string), |this, error| {
                this.child(div().px(px(16.)).pb(px(12.)).text_size(px(12.)).text_color(theme::error()).child(error))
            })
            .into_any_element()
    }

    fn installed(&self, query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let plugins = cx.global::<Plugins>();
        let mut rows = Vec::new();
        for plugin in plugins.installed.iter().filter(|plugin| matches(&plugin.manifest, query)) {
            let (manifest, on) = (plugin.manifest.clone(), plugin.is_on());
            let newer = match &self.store {
                Store::Listed(listed) => listed.iter().find(|other| other.id == manifest.id && newer(&other.version, &manifest.version)),
                _ => None,
            };
            let mut controls = Vec::new();
            if self.busy.as_ref() == Some(&manifest.id) {
                controls.push(div().text_size(px(12.5)).text_color(theme::muted()).child("Downloading…").into_any_element());
            } else if let Some(newer) = newer.cloned() {
                let more = newer.permissions.iter().any(|name| !manifest.permissions.contains(name));
                controls.push(
                    Self::button(SharedString::from(format!("update {}", manifest.id)), format!("Update to {}", newer.version))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if more || !on {
                                let plugin = newer.clone();
                                this.agree("Update", &newer, window, cx, move |this, cx| this.fetch(plugin, cx));
                            } else {
                                this.fetch(newer.clone(), cx);
                            }
                        }))
                        .into_any_element(),
                );
            }
            controls.push(
                Self::button(SharedString::from(format!("remove {}", manifest.id)), "Remove")
                    .on_click(cx.listener({
                        let plugin = manifest.clone();
                        move |this, _, window, cx| this.remove(&plugin, window, cx)
                    }))
                    .into_any_element(),
            );
            controls.push(
                div()
                    .id(SharedString::from(format!("turn {}", manifest.id)))
                    .cursor_pointer()
                    .child(switch(on))
                    .on_click(cx.listener({
                        let plugin = manifest.clone();
                        move |this, _, window, cx| this.turn(&plugin, !on, window, cx)
                    }))
                    .into_any_element(),
            );
            rows.push(Self::row("installed", &manifest, plugin.error.as_deref(), controls));
            for setting in plugin.settings() {
                let id = SharedString::from(format!("setting {} {}", manifest.id, setting.key));
                let (plugin, key, name, value) = (manifest.id.clone(), setting.key.clone(), setting.name.clone(), setting.value.clone());
                let row = if setting.kind == "boolean" {
                    let on = value.as_bool().unwrap_or(false);
                    toggle(id, name, setting.description.clone(), on).on_click(cx.listener(move |_, _, _, cx| {
                        let change = Message::Setting { key: key.clone(), value: json!(!on) };
                        cx.global::<Plugins>().send(&plugin, change);
                    }))
                } else {
                    let shown = match &value {
                        Value::String(text) if text.is_empty() => "Not set".to_string(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    let shown = div().max_w(px(220.)).flex_none().truncate().text_color(theme::accent()).child(shown);
                    labeled(id, name.clone(), setting.description.clone(), shown).cursor_pointer().on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PageEvent::Ask { plugin: plugin.clone(), key: key.clone(), name: name.clone(), value: value.clone() });
                    }))
                };
                rows.push(row.pl(px(32.)).into_any_element());
            }
        }
        rows
    }

    fn available(&self, plugins: &[Manifest], query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let new = plugins.iter().filter(|plugin| !cx.global::<Plugins>().installed.iter().any(|installed| installed.manifest.id == plugin.id));
        let new: Vec<Manifest> = new.filter(|plugin| matches(plugin, query)).cloned().collect();
        new.into_iter()
            .map(|plugin| {
                let control = if self.busy.as_ref() == Some(&plugin.id) {
                    div().text_size(px(12.5)).text_color(theme::muted()).child("Downloading…").into_any_element()
                } else {
                    let install = plugin.clone();
                    Self::button(SharedString::from(format!("install {}", plugin.id)), "Install")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let plugin = install.clone();
                            this.agree("Install", &install, window, cx, move |this, cx| this.fetch(plugin, cx));
                        }))
                        .into_any_element()
                };
                Self::row("available", &plugin, None, vec![control])
            })
            .collect()
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: String| div().px(px(4.)).text_size(px(12.5)).text_color(theme::muted()).child(text).into_any_element();
        let query = self.query.read(cx).text().to_string();
        let installed = self.installed(&query, cx);
        let store = match &self.store {
            Store::Loading => note("Looking for plugins…".into()),
            Store::Failed(error) => note(format!("Can't reach the store: {error}")),
            Store::Listed(plugins) => match self.available(plugins, &query, cx) {
                rows if rows.is_empty() && query.trim().is_empty() => note("You have every plugin there is.".into()),
                rows if rows.is_empty() => note(if installed.is_empty() { "No plugins found." } else { "No other plugins found." }.into()),
                rows => group(rows).into_any_element(),
            },
        };
        div()
            .id("plugins-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(48.))
            .px(px(GUTTER))
            .key_context("Plugins")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PageEvent::Close)))
            .child(
                div()
                    .w(px(COLUMN))
                    .max_w_full()
                    .flex_none()
                    .pb(px(48.))
                    .flex()
                    .flex_col()
                    .text_size(px(14.))
                    .child(
                        div()
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::heading())
                                    .child("Plugins"),
                            )
                            .child(Self::button("plugins-folder", "Open folder").on_click(cx.listener(|_, _, _, cx| {
                                let folder = cx.global::<Plugins>().folder().to_path_buf();
                                match std::fs::create_dir_all(&folder) {
                                    Ok(()) => cx.open_with_system(&folder),
                                    Err(error) => cx.emit(PageEvent::Failed(format!("Can't open the plugins folder: {error}"))),
                                }
                            })))
                            .child(close_button().on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Close)))),
                    )
                    .child(
                        div()
                            .mt(px(16.))
                            .px(px(14.))
                            .py(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme::outline())
                            .child(icon("search", 15.).text_color(theme::muted()))
                            .child(div().h(px(27.)).flex_1().min_w_0().overflow_hidden().child(self.query.clone())),
                    )
                    .when(!installed.is_empty(), |this| this.child(section("INSTALLED")).child(group(installed)))
                    .child(section("STORE"))
                    .child(store),
            )
            .with_animation("plugins", opening(), |page, t| page.opacity(t))
    }
}

#[cfg(test)]
mod tests {
    use super::{Manifest, json, matches};

    #[test]
    fn search_takes_words_in_any_order() {
        let plugin = Manifest::parse(&json!({ "id": "charts", "name": "Charts", "version": "1", "description": "Draws pie charts." })).unwrap();
        for (query, found) in [("", true), (" ", true), ("PIE chart", true), ("pie table", false)] {
            assert_eq!(matches(&plugin, query), found, "{query:?}");
        }
    }
}
