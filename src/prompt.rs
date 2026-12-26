//! Questions with a few answers. gpui's own, for systems without a native one, needs
//! system fonts, which Noted doesn't load.

use crate::{
    fonts,
    theme::{self, px},
};
use gpui::{
    App, AppContext, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PromptButton,
    PromptResponse, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};

struct Prompt {
    question: SharedString,
    detail: Option<SharedString>,
    /// The first is what Enter gives, the last is what Escape gives.
    answers: Vec<SharedString>,
    focus: FocusHandle,
}

pub fn install(cx: &mut App) {
    cx.set_prompt_builder(|_, question, detail, answers: &[PromptButton], handle, window, cx| {
        let prompt = cx.new(|cx| Prompt {
            question: question.to_string().into(),
            detail: detail.map(|detail| detail.to_string().into()),
            answers: answers.iter().map(|answer| answer.label().clone()).collect(),
            focus: cx.focus_handle(),
        });
        for text in std::iter::once(question).chain(detail) {
            fonts::ensure(text, cx);
        }
        handle.with_view(prompt, window, cx)
    });
}

impl EventEmitter<PromptResponse> for Prompt {}

impl Focusable for Prompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let answers = self.answers.iter().enumerate().rev().map(|(ix, answer)| {
            div()
                .id(ix)
                .px(px(12.))
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .bg(if ix == 0 { theme::selected() } else { theme::key() })
                .text_color(if ix == 0 { theme::heading() } else { theme::soft() })
                .hover(|style| style.text_color(theme::heading()))
                .child(answer.clone())
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(ix))))
        });
        div()
            .size_full()
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                // The Enter that chose the command, held a little long, isn't an answer.
                _ if event.is_held => {}
                "enter" => cx.emit(PromptResponse(0)),
                "escape" => cx.emit(PromptResponse(this.answers.len().saturating_sub(1))),
                _ => {}
            }))
            .bg(theme::shade())
            .font_family(fonts::TEXT)
            .text_size(px(13.5))
            .text_color(theme::text())
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .child(
                div()
                    .w(px(380.))
                    .max_w_full()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::outline())
                    .bg(theme::surface())
                    .shadow_xl()
                    .child(div().text_size(px(15.)).text_color(theme::heading()).child(self.question.clone()))
                    .when_some(self.detail.clone(), |this, detail| this.child(div().text_color(theme::muted()).child(detail)))
                    .child(div().pt(px(8.)).flex().justify_end().gap(px(8.)).children(answers)),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{PromptLevel, TestAppContext};

    #[gpui::test]
    fn enter_agrees_and_escape_cancels(cx: &mut TestAppContext) {
        cx.update(super::install);
        let cx = cx.add_empty_window();
        for (key, expected) in [("enter", 0), ("escape", 1)] {
            let mut answer = cx.update(|window, cx| window.prompt(PromptLevel::Info, "Sure?", Some("Really"), &["Yes", "No"], cx));
            cx.run_until_parked();
            cx.simulate_keystrokes(key);
            assert_eq!(answer.try_recv(), Ok(Some(expected)));
        }
        // Still held from choosing the command.
        let mut answer = cx.update(|window, cx| window.prompt(PromptLevel::Info, "Sure?", None, &["Yes", "No"], cx));
        cx.run_until_parked();
        cx.simulate_event(gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("enter").unwrap(), is_held: true });
        assert_eq!(answer.try_recv(), Ok(None));
        {
        }
    }
}
