//! The Ctrl+F bar: finds text in the open note, ignoring case, and replaces it.

use crate::{
    editor::{Editor, EditorEvent},
    palette::{lowercase, opening},
    theme::{self, px},
};
use gpui::{prelude::*, *};
use std::ops::Range;

const WIDTH: f32 = 400.;
const FIELD: f32 = 230.;

actions!(find, [Next, Previous, ReplaceNext, ReplaceAll, SwitchField, Close]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Next, Some("Find")),
        KeyBinding::new("shift-enter", Previous, Some("Find")),
        KeyBinding::new("enter", ReplaceNext, Some("Replace")),
        KeyBinding::new("secondary-alt-enter", ReplaceAll, Some("Find")),
        KeyBinding::new("tab", SwitchField, Some("Find")),
        KeyBinding::new("escape", Close, Some("Find")),
    ]);
}

pub struct FindClosed;

pub struct Find {
    note: Entity<Editor>,
    query: Entity<Editor>,
    replacement: Option<Entity<Editor>>,
    matches: Vec<Range<usize>>,
    current: Option<usize>,
}

impl Find {
    pub fn new(note: Entity<Editor>, replace: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| Editor::field(FIELD, "Find in note", cx));
        cx.subscribe(&query, |this, _, _: &EditorEvent, cx| this.search(true, cx)).detach();
        cx.subscribe(&note, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::Changed = event {
                this.search(false, cx);
            }
        })
        .detach();
        let mut this = Self { note, query, replacement: None, matches: Vec::new(), current: None };
        this.focus(replace, window, cx);
        this
    }

    /// Focuses the query, or the replacement, which shows it.
    pub fn focus(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let field = if replace {
            self.replacement.get_or_insert_with(|| cx.new(|cx| Editor::field(FIELD, "Replace with", cx)))
        } else {
            &self.query
        };
        window.focus(&field.focus_handle(cx));
        cx.notify();
    }

    /// Finds every match. The current one is the first from the note's selection on, and
    /// `select` selects it in the note.
    fn search(&mut self, select: bool, cx: &mut Context<Self>) {
        let query = lowercase(self.query.read(cx).text());
        let note = self.note.read(cx);
        let from = note.selection().start;
        self.matches = match query.is_empty() {
            true => Vec::new(),
            false => lowercase(note.text()).match_indices(&query).map(|(at, _)| at..at + query.len()).collect(),
        };
        self.current = self.matches.iter().position(|found| found.start >= from).or((!self.matches.is_empty()).then_some(0));
        if select {
            self.show(cx);
        }
        cx.notify();
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        if let Some(found) = self.current.map(|ix| self.matches[ix].clone()) {
            self.note.update(cx, |note, cx| note.show(found, cx));
        }
        cx.notify();
    }

    /// Moves on from the current match, once it is selected; until then, selects it.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(ix) = self.current else { return };
        if self.note.read(cx).selection() == self.matches[ix] {
            self.current = Some((ix as isize + by).rem_euclid(self.matches.len() as isize) as usize);
        }
        self.show(cx);
    }

    fn replacement(&self, cx: &App) -> String {
        self.replacement.as_ref().map_or_else(String::new, |field| field.read(cx).text().to_string())
    }

    /// Replaces the current match if it is selected, and selects the next.
    fn replace_next(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.current else { return };
        if self.note.read(cx).selection() != self.matches[ix] {
            return self.show(cx);
        }
        let replacement = self.replacement(cx);
        self.note.update(cx, |note, cx| note.replace_selection(&replacement, cx));
        self.search(true, cx);
    }

    /// Replaces every match as one undo step.
    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let replacement = self.replacement(cx);
        let changes = self.matches.iter().map(|found| (found.clone(), replacement.clone())).collect();
        self.note.update(cx, |note, cx| note.rewrite(changes, cx));
        self.search(false, cx);
    }

    fn switch_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_query = self.query.focus_handle(cx).is_focused(window);
        self.focus(in_query, window, cx);
    }
}

impl EventEmitter<FindClosed> for Find {}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.))
        .h(px(26.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme::soft())
        .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
        .child(label)
}

impl Render for Find {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = match (self.current, self.matches.len()) {
            _ if self.query.read(cx).text().is_empty() => String::new(),
            (Some(ix), count) => format!("{} of {count}", ix + 1),
            _ => "No results".into(),
        };
        let field = |editor: Entity<Editor>| div().w(px(FIELD)).h(px(27.)).flex_none().child(editor);
        let row = || div().flex().items_center().justify_between().gap(px(8.));
        div()
            .key_context("Find")
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ReplaceNext, _, cx| this.replace_next(cx)))
            .on_action(cx.listener(|this, _: &ReplaceAll, _, cx| this.replace_all(cx)))
            .on_action(cx.listener(|this, _: &SwitchField, window, cx| this.switch_field(window, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(FindClosed)))
            .occlude()
            .absolute()
            .top(px(12.))
            .right(px(20.))
            .w(px(WIDTH))
            .max_w_full()
            .px(px(12.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme::outline())
            .bg(theme::surface())
            .shadow_lg()
            .text_size(px(12.5))
            .child(row().child(field(self.query.clone())).child(div().text_color(theme::muted()).child(count)))
            .children(self.replacement.clone().map(|replacement| {
                row().child(field(replacement).key_context("Replace")).child(
                    div()
                        .flex()
                        .child(button("replace", "Replace").on_click(cx.listener(|this, _, _, cx| this.replace_next(cx))))
                        .child(button("all", "All").on_click(cx.listener(|this, _, _, cx| this.replace_all(cx)))),
                )
            }))
            .with_animation("find", opening(), |find, t| find.top(px(12. - 6. * (1. - t))).opacity(t))
    }
}
