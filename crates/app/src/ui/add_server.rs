//! "Add a Server": create one from scratch, or join one by invite. Joining
//! opens the invite in the browser, as invite cards do, because Discord
//! usually asks for a captcha there, which CrabCord doesn't show.

use std::cell::RefCell;
use std::rc::Rc;

use crabcord_api::models::{Invite, invite_codes};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::palette;

/// What the invite field has found so far.
#[derive(Default)]
enum Lookup {
    #[default]
    None,
    Loading(String),
    Found(String, Box<Invite>),
    Invalid(String),
}

pub fn open_add_server(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let me = session
        .read(cx)
        .store
        .me
        .as_ref()
        .map(|me| me.user.display_name().to_owned())
        .unwrap_or_default();
    let name = cx.new(|cx| InputState::new(window, cx).default_value(format!("{me}'s server")));
    let invite = cx
        .new(|cx| InputState::new(window, cx).placeholder("https://discord.gg/hTKzmak or hTKzmak"));
    name.read(cx).focus_handle(cx).focus(window, cx);
    let lookup: Rc<RefCell<Lookup>> = Rc::default();
    window.open_dialog(cx, move |dialog, window, cx| {
        let palette = palette();
        look_up_invite(&session, &invite, &lookup, window, cx);
        let label = |text: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(text)
        };
        let (create_session, create_name) = (session.clone(), name.clone());
        let found = match &*lookup.borrow() {
            Lookup::None => None,
            Lookup::Loading(_) => Some(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Looking up the invite…")
                    .into_any_element(),
            ),
            Lookup::Invalid(_) => Some(
                div()
                    .text_sm()
                    .text_color(palette.danger)
                    .child("That invite is invalid or has expired.")
                    .into_any_element(),
            ),
            Lookup::Found(code, invite) => {
                let link = format!("https://discord.com/invite/{code}");
                let server = invite
                    .guild
                    .as_ref()
                    .map_or_else(String::new, |g| g.name.clone());
                Some(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(palette.input)
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(server),
                                )
                                .child(div().text_xs().text_color(palette.text_muted).child(
                                    format!(
                                        "{} online · {} members",
                                        invite.approximate_presence_count.unwrap_or(0),
                                        invite.approximate_member_count.unwrap_or(0)
                                    ),
                                )),
                        )
                        .child(
                            Button::new("join-server")
                                .success()
                                .label("Join in Browser")
                                .on_click(move |_, window, cx| {
                                    cx.open_url(&link);
                                    window.close_dialog(cx);
                                }),
                        )
                        .into_any_element(),
                )
            }
        };
        let creatable = !name.read(cx).value().trim().is_empty();
        dialog.w(px(440.)).title("Add a Server").child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(label("CREATE YOUR OWN"))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&name)))
                        .child(
                            Button::new("create-server")
                                .primary()
                                .label("Create")
                                .disabled(!creatable)
                                .on_click(move |_, window, cx| {
                                    let name = create_name.read(cx).value().trim().to_owned();
                                    create_session.update(cx, |s, cx| s.create_guild(name, cx));
                                    window.close_dialog(cx);
                                }),
                        ),
                )
                .child(label("HAVE AN INVITE ALREADY?"))
                .child(Input::new(&invite))
                .children(found),
        )
    });
}

/// Looks up the invite in the field when it changes.
fn look_up_invite(
    session: &Entity<Session>,
    field: &Entity<InputState>,
    lookup: &Rc<RefCell<Lookup>>,
    window: &mut Window,
    cx: &mut App,
) {
    let text = field.read(cx).value().trim().to_owned();
    let code = invite_codes(&text)
        .first()
        .map(|c| (*c).to_owned())
        .or_else(|| {
            let bare =
                !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            bare.then(|| text.clone())
        });
    let tried = match &*lookup.borrow() {
        Lookup::Loading(code) | Lookup::Found(code, _) | Lookup::Invalid(code) => {
            Some(code.clone())
        }
        Lookup::None => None,
    };
    let Some(code) = code else {
        *lookup.borrow_mut() = Lookup::None;
        return;
    };
    // Each code is looked up once.
    if tried.as_ref() == Some(&code) {
        return;
    }
    *lookup.borrow_mut() = Lookup::Loading(code.clone());
    let (client, lookup) = (session.read(cx).client.clone(), lookup.clone());
    window
        .spawn(cx, async move |cx| {
            let fetched = {
                let code = code.clone();
                on_tokio(async move { client.invite(&code).await }).await
            };
            *lookup.borrow_mut() = match fetched {
                Ok(invite) => Lookup::Found(code, Box::new(invite)),
                Err(_) => Lookup::Invalid(code),
            };
            cx.update(|window, _| window.refresh()).ok();
        })
        .detach();
}
