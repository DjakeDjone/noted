//! The settings page. Changes apply and save at once.

use crate::{
    caption,
    theme::{self, THEMES},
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

    /// Turning captions on downloads the model first, if needed.
    fn toggle_captions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (current, translucent) = (theme::current_index(), theme::translucent());
        if theme::captions() || caption::downloaded() {
            return self.apply(current, translucent, !theme::captions(), window, cx);
        }
        let Some(download) = caption::download(cx) else { return };
        cx.spawn_in(window, async move |this, cx| {
            let result = download.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.apply(theme::current_index(), theme::translucent(), true, window, cx),
                Err(error) => {
                    cx.emit(SettingsEvent::Failed(format!("Can't download the captioning model: {error}")));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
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
fn toggle(id: &'static str, name: &'static str, description: &'static str, on: bool) -> Stateful<Div> {
    row(id, false)
        .py(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .child(div().text_size(px(12.)).text_color(theme::muted()).child(description)),
        )
        .child(switch(on))
}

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
                            if caption::downloading() {
                                "Downloading the model (40 MB)…"
                            } else {
                                "Writes alt text with a 40 MB model that runs offline"
                            },
                            captions,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_captions(window, cx))),
                    ),
            )
    }
}
