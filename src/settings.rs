//! The settings page. Changes apply and save at once.

use crate::{
    caption, complete,
    palette::opening,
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

/// The panel's width; the theme previews and the descriptions need the room.
const WIDTH: f32 = 600.;

fn section(name: &'static str) -> Div {
    div()
        .px(px(4.))
        .pt(px(20.))
        .pb(px(8.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::muted())
        .child(name)
}

/// Rows that belong together, in one box with lines between them.
fn group(rows: Vec<AnyElement>) -> Div {
    div().flex().flex_col().rounded(px(10.)).border_1().border_color(theme::outline()).children(
        rows.into_iter()
            .enumerate()
            .map(|(ix, row)| div().when(ix > 0, |this| this.border_t_1().border_color(theme::outline())).child(row)),
    )
}

fn switch(on: bool) -> Div {
    div()
        .w(px(36.))
        .h(px(20.))
        .flex_none()
        .p(px(3.))
        .flex()
        .rounded_full()
        .when(on, |this| this.justify_end())
        .bg(if on { theme::accent() } else { theme::outline() })
        .child(div().size(px(14.)).rounded_full().bg(if on { theme::surface() } else { theme::muted() }))
}

/// A name with what it does under it, and `control` on the right.
fn labeled(id: &'static str, name: &'static str, description: impl Into<SharedString>, control: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(16.))
        .py(px(12.))
        .flex()
        .items_center()
        .gap(px(20.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_color(theme::heading()).child(name))
                .child(div().text_size(px(12.)).text_color(theme::muted()).child(description.into())),
        )
        .child(control)
}

/// A setting that is on or off.
fn toggle(id: &'static str, name: &'static str, description: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    labeled(id, name, description, switch(on)).cursor_pointer()
}

/// How sure the model must be to show a suggestion, in percent, with what that gives on held-out notes.
const THRESHOLDS: [(u32, &str, &str); 3] = [
    (10, "Often", "At about 2 in 5 pauses, a third of them right"),
    (20, "Sometimes", "At about 1 in 4 pauses, half of them right"),
    (40, "Rarely", "At about 1 in 7 pauses, 2 in 3 right"),
];

/// A small picture of the theme: its sidebar, a heading, a line of text and a link.
fn preview(theme: &theme::Theme, selected: bool) -> Div {
    let colors = &theme.colors;
    let line = |width: f32, height: f32, color: u32| div().w(px(width)).h(px(height)).rounded_full().bg(rgba(color));
    div()
        .h(px(68.))
        .flex()
        .rounded(px(8.))
        .border_2()
        .border_color(if selected { theme::accent() } else { theme::outline() })
        .bg(rgba(colors.background))
        .child(div().w(px(22.)).h_full().rounded_l(px(6.)).bg(rgba(colors.sidebar)))
        .child(
            div()
                .flex_1()
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(line(34., 6., colors.heading))
                .child(line(56., 4., colors.muted))
                .child(line(40., 4., colors.accent)),
        )
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (current, translucent, captions) = (theme::current_index(), theme::translucent(), theme::captions());
        let themes = THEMES.iter().enumerate().map(|(ix, option)| {
            let selected = ix == current;
            div()
                .id(("theme", ix))
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(8.))
                .cursor_pointer()
                .text_color(if selected { theme::heading() } else { theme::soft() })
                .when(selected, |this| this.font_weight(FontWeight::SEMIBOLD))
                .when(!selected, |this| this.hover(|style| style.text_color(theme::heading())))
                .child(preview(option, selected))
                .child(div().px(px(2.)).child(option.name))
                .on_click(cx.listener(move |this, _, window, cx| this.apply(ix, translucent, captions, window, cx)))
        });
        let chosen = (theme::threshold() * 100.).round() as u32;
        let segments = THRESHOLDS.map(|(percent, name, _)| {
            div()
                .id(("threshold", percent as usize))
                .flex_1()
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .when(percent == chosen, |this| {
                    this.bg(theme::selected()).text_color(theme::heading()).font_weight(FontWeight::SEMIBOLD)
                })
                .when(percent != chosen, |this| this.text_color(theme::soft()).hover(|style| style.text_color(theme::heading())))
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    theme::set_threshold(percent);
                    this.apply(theme::current_index(), theme::translucent(), theme::captions(), window, cx);
                }))
        });
        let outcome = THRESHOLDS.iter().find(|(percent, ..)| *percent == chosen).map_or("", |(.., outcome)| outcome);
        let mut writing = vec![
            toggle(
                "autocomplete",
                "Suggest how lines go on",
                match complete::progress(cx) {
                    Some(done) => format!("Downloading the model… {:.0}%", done * 100.),
                    None => format!("Grey text after the caret, Tab accepts it. A {} model that runs offline", complete::SIZE),
                },
                theme::autocomplete(),
            )
            .on_click(cx.listener(|this, _, window, cx| this.toggle_autocomplete(window, cx)))
            .into_any_element(),
        ];
        if theme::autocomplete() {
            writing.push(
                labeled(
                    "thresholds",
                    "How often",
                    outcome,
                    div().flex_none().w(px(240.)).p(px(3.)).flex().rounded(px(8.)).bg(theme::key()).children(segments),
                )
                .into_any_element(),
            );
            writing.push(
                toggle(
                    "learn",
                    "Learn from what I take",
                    "Keeps each suggestion, the text before it and whether you took it on this computer, and tunes \
                     when to suggest to that",
                    theme::learn(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    theme::set_learn(!theme::learn());
                    this.apply(theme::current_index(), theme::translucent(), theme::captions(), window, cx);
                }))
                .into_any_element(),
            );
        }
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
                    .id("settings")
                    .w(px(WIDTH))
                    .max_w_full()
                    .max_h(window.viewport_size().height - px(96.))
                    .overflow_y_scroll()
                    .px(px(20.))
                    .pt(px(16.))
                    .pb(px(20.))
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::outline())
                    .bg(theme::surface())
                    .shadow_xl()
                    .text_size(px(14.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::heading())
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .id("close")
                                    .h(px(22.))
                                    .px(px(7.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .bg(theme::key())
                                    .text_size(px(11.5))
                                    .text_color(theme::soft())
                                    .hover(|style| style.text_color(theme::heading()))
                                    .child("Esc")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close))),
                            ),
                    )
                    .child(section("APPEARANCE"))
                    .child(div().flex().gap(px(12.)).children(themes))
                    .child(div().h(px(12.)))
                    .child(group(vec![
                        toggle("translucent", "See-through background", "Blurred where the system supports it", translucent)
                            .on_click(cx.listener(move |this, _, window, cx| this.apply(current, !translucent, captions, window, cx)))
                            .into_any_element(),
                    ]))
                    .child(section("IMAGES"))
                    .child(group(vec![
                        toggle(
                            "captions",
                            "Describe added images",
                            match caption::progress(cx) {
                                Some(done) => format!("Downloading the model… {:.0}%", done * 100.),
                                None => format!("Writes alt text with a {} model that runs offline", caption::SIZE),
                            },
                            captions,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_captions(window, cx)))
                        .into_any_element(),
                    ]))
                    .child(section("WRITING"))
                    .child(group(writing))
                    .with_animation("panel", opening(), |panel, t| panel.relative().top(px(-6. * (1. - t)))),
            )
            .with_animation("settings", opening(), |settings, t| settings.opacity(t))
    }
}
