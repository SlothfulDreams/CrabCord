use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crabcord_api::Snowflake;

use crate::accounts::{Account, Accounts};
use crate::theme::palette;

pub enum LoginEvent {
    /// The user obtained a token, from the login window or by pasting it.
    Token(String),
    /// The user picked an account that's already saved.
    UseSaved(Snowflake),
}

pub struct LoginView {
    token_input: Entity<InputState>,
    show_token_input: bool,
    waiting: bool,
    error: Option<SharedString>,
    saved: Vec<Account>,
}

impl EventEmitter<LoginEvent> for LoginView {}

impl LoginView {
    pub fn new(error: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste a token")
                .masked(true)
        });
        Self {
            token_input,
            show_token_input: false,
            waiting: false,
            error,
            saved: Accounts::load().accounts,
        }
    }

    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.error = error;
        self.waiting = false;
        cx.notify();
    }

    fn open_login_window(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.waiting = true;
        self.error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { crabcord_login::request_token() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(token) => cx.emit(LoginEvent::Token(token)),
                Err(err) => this.set_error(Some(err.to_string().into()), cx),
            })
            .ok();
        })
        .detach();
    }

    fn submit_token(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let token = self.token_input.read(cx).value().trim().to_owned();
        if !token.is_empty() {
            self.waiting = true;
            cx.emit(LoginEvent::Token(token));
        }
    }
}

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let card = v_flex()
            .w(px(420.))
            .p_8()
            .gap_4()
            .rounded_lg()
            .bg(palette.sidebar)
            .shadow_lg()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text)
                    .child("Welcome to CrabCord"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Sign in with your Discord account. A window with Discord's login page will open; it closes on its own once you are in."),
            )
            .child(
                Button::new("open-login")
                    .primary()
                    .large()
                    .w_full()
                    .label(if self.waiting { "Waiting for login…" } else { "Log in with Discord" })
                    .loading(self.waiting)
                    .disabled(self.waiting)
                    .on_click(cx.listener(Self::open_login_window)),
            );

        let card = if self.show_token_input {
            card.child(Input::new(&self.token_input)).child(
                Button::new("submit-token")
                    .primary()
                    .label("Use token")
                    .w_full()
                    .disabled(self.waiting)
                    .on_click(cx.listener(Self::submit_token)),
            )
        } else {
            card.child(
                div()
                    .id("show-token")
                    .text_xs()
                    .text_color(palette.text_faint)
                    .cursor_pointer()
                    .hover(|s| s.text_color(palette.text_muted))
                    .child("Log in with a token instead")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_token_input = true;
                        cx.notify();
                    })),
            )
        };

        let card = card.when(!self.saved.is_empty(), |card| {
            card.child(
                div()
                    .pt_2()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text_muted)
                    .child("SAVED ACCOUNTS"),
            )
            .children(self.saved.iter().map(|account| {
                let id = account.id;
                Button::new(ElementId::Integer(id.0))
                    .secondary()
                    .w_full()
                    .label(account.name.clone())
                    .disabled(self.waiting)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(LoginEvent::UseSaved(id))))
            }))
        });

        let card = card.when_some(self.error.clone(), |card, error| {
            card.child(div().text_sm().text_color(palette.danger).child(error))
        });

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(palette.rail)
            .child(card)
    }
}
