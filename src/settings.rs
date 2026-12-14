//! The settings page. Changes apply and save at once.

use crate::{
    caption, complete,
    theme::{self, THEMES, px},
};
use gpui::{prelude::*, *};

actions!(settings, [Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Settings"))]);
}

pub enum SettingsEvent {
    Close,
    Failed(String),
}

pub struct Settings {
    focus: FocusHandle,
}

impl EventEmitter<SettingsEvent> for Settings {}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        Self { focus }
    }

    fn apply(&mut self, theme: usize, translucent: bool, captions: bool, window: &mut Window, cx: &mut Context<Self>) {
        theme::set(theme, translucent, captions);
        window.set_background_appearance(theme::appearance());
        if let Err(error) = theme::save() {
            cx.emit(SettingsEvent::Failed(format!("Can't save the settings: {error}")));
        }
        window.refresh();
    }

    /// Turning captions on starts the model download, which goes on after the settings close.
    fn toggle_captions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(theme::current_index(), theme::translucent(), !theme::captions(), window, cx);
        if !theme::captions() || caption::downloaded() {
            return;
        }
        let download = caption::download(cx);
        self.watch(download, "captioning", cx);
    }

    /// Turning autocomplete on starts its model download, like captions.
    fn toggle_autocomplete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        theme::set_autocomplete(!theme::autocomplete());
        self.apply(theme::current_index(), theme::translucent(), theme::captions(), window, cx);
        if !theme::autocomplete() {
            return;
        }
        if complete::downloaded() {
            return complete::warm();
        }
        let download = complete::download(cx);
        self.watch(download, "autocomplete", cx);
    }

    fn watch(&mut self, download: caption::Download, model: &'static str, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Redraws the progress until the download ends.
            while download.peek().is_none() {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            if let Some(Err(error)) = download.peek() {
                let message = format!("Can't download the {model} model: {error}");
                this.update(cx, |_, cx| cx.emit(SettingsEvent::Failed(message))).ok();
            }
        })
        .detach();
    }
}

fn section(name: &'static str) -> Div {
    div().px(px(12.)).pt(px(10.)).pb(px(6.)).text_size(px(12.)).text_color(theme::muted()).child(name)
}

fn switch(on: bool) -> Div {
    div()
        .w(px(34.))
        .h(px(20.))
        .flex_none()
        .p(px(3.))
        .flex()
        .rounded_full()
        .when(on, |this| this.justify_end())
        .bg(if on { theme::accent() } else { theme::outline() })
        .child(div().size(px(14.)).rounded_full().bg(if on { theme::surface() } else { theme::muted() }))
}

/// A setting that is on or off.
fn toggle(id: &'static str, name: &'static str, description: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    row(id, false)
        .py(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .child(div().text_size(px(12.)).text_color(theme::muted()).child(description.into())),
        )
        .child(switch(on))
}

/// How sure the model must be to show a suggestion, in percent, with what that gives on held-out notes.
const THRESHOLDS: [(u32, &str, &str); 3] = [
    (10, "Often", "At about 2 in 5 pauses, a third of them right"),
    (20, "Sometimes", "At about 1 in 4 pauses, half of them right"),
    (40, "Rarely", "At about 1 in 7 pauses, 2 in 3 right"),
];

fn row(id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .min_h(px(38.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .rounded(px(8.))
        .cursor_pointer()
        .when(selected, |this| this.bg(theme::selected()).text_color(theme::heading()))
        .when(!selected, |this| this.hover(|style| style.bg(theme::raised())))
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (current, translucent, captions) = (theme::current_index(), theme::translucent(), theme::captions());
        let themes = THEMES.iter().enumerate().map(|(ix, option)| {
            row(("theme", ix), ix == current)
                .child(
                    div()
                        .size(px(18.))
                        .flex_none()
                        .rounded_full()
                        .border_2()
                        .border_color(rgba(option.colors.accent))
                        .bg(rgba(option.colors.background)),
                )
                .child(option.name)
                .on_click(cx.listener(move |this, _, window, cx| this.apply(ix, translucent, captions, window, cx)))
        });
        let chosen = (theme::threshold() * 100.).round() as u32;
        let thresholds = THRESHOLDS.map(|(percent, name, description)| {
            row(("threshold", percent as usize), percent == chosen)
                .py(px(6.))
                .child(
                    div()
                        .flex_1()
                        .child(format!("Suggest {}", name.to_lowercase()))
                        .child(div().text_size(px(12.)).text_color(theme::muted()).child(description)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    theme::set_threshold(percent);
                    this.apply(theme::current_index(), theme::translucent(), theme::captions(), window, cx);
                }))
        });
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
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(SettingsEvent::Close)))
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
            .child(
                div()
                    .w(px(420.))
                    .max_w_full()
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::outline())
                    .bg(theme::surface())
                    .shadow_xl()
                    .text_size(px(14.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(section("Theme"))
                    .children(themes)
                    .child(section("Window"))
                    .child(
                        toggle("translucent", "See-through background", "Blurred where the system supports it", translucent)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply(current, !translucent, captions, window, cx)
                            })),
                    )
                    .child(section("Images"))
                    .child(
                        toggle(
                            "captions",
                            "Describe added images",
                            match caption::progress(cx) {
                                Some(done) => format!("Downloading the model… {:.0}%", done * 100.),
                                None => format!("Writes alt text with a {} model that runs offline", caption::SIZE),
                            },
                            captions,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_captions(window, cx))),
                    )
                    .child(section("Writing"))
                    .child(
                        toggle(
                            "autocomplete",
                            "Suggest how lines go on",
                            match complete::progress(cx) {
                                Some(done) => format!("Downloading the model… {:.0}%", done * 100.),
                                None => format!("Grey text after the caret, Tab accepts it. A {} model that runs offline", complete::SIZE),
                            },
                            theme::autocomplete(),
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_autocomplete(window, cx))),
                    )
                    .when(theme::autocomplete(), |this| {
                        this.children(thresholds).child(
                            toggle(
                                "learn",
                                "Learn from what I take",
                                "Keeps each suggestion, the text before it and whether you took it on this computer, and \
                                 tunes when to suggest to that",
                                theme::learn(),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                theme::set_learn(!theme::learn());
                                this.apply(theme::current_index(), theme::translucent(), theme::captions(), window, cx);
                            })),
                        )
                    }),
            )
    }
}
