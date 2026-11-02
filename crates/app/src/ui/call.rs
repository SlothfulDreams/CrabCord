//! The call stage shown above a channel while you're in its call: a tile
//! per participant with their video or avatar.

use crabcord_api::Snowflake;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::Session;
use crate::theme::palette;

/// Renders the stage if `channel` is the call the user is in.
pub fn render_call_stage(
    session: &Entity<Session>,
    channel: Snowflake,
    cx: &App,
) -> Option<AnyElement> {
    let palette = palette();
    let state = session.read(cx);
    let call = state.voice.as_ref().filter(|c| c.channel_id == channel)?;
    let store = &state.store;
    let me = store.my_id();

    let mut participants: Vec<Snowflake> = store
        .voice_members(channel)
        .iter()
        .map(|s| s.user_id)
        .collect();
    if !participants.contains(&me) {
        participants.insert(0, me);
    }
    // People with video first, then everyone else.
    participants.sort_by_key(|user| (!call.videos.contains_key(user), *user != me));

    let any_video = !call.videos.is_empty();
    let tile_width = if any_video { px(320.) } else { px(160.) };
    let tile_height = if any_video { px(180.) } else { px(120.) };

    let tiles = participants.into_iter().map(|user| {
        let speaking = call.speaking.contains(&user);
        let name = store.display_name(call.guild_id, user);
        let content: AnyElement = match call.videos.get(&user) {
            Some(frame) => img(frame.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(avatar(
                    store
                        .user(user)
                        .map(|u| u.avatar_url(160))
                        .unwrap_or_default(),
                    px(64.),
                    None,
                ))
                .into_any_element(),
        };
        div()
            .relative()
            .w(tile_width)
            .h(tile_height)
            .rounded_lg()
            .overflow_hidden()
            .bg(palette.rail)
            .border_2()
            .border_color(if speaking {
                palette.online
            } else {
                gpui_kit::transparent_black()
            })
            .child(content)
            .child(
                div()
                    .absolute()
                    .left_2()
                    .bottom_2()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(gpui_kit::black().opacity(0.6))
                    .text_xs()
                    .text_color(gpui_kit::white())
                    .child(name),
            )
    });

    Some(
        div()
            .flex_none()
            .p_4()
            .bg(gpui_kit::black().opacity(0.85))
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_3()
            .children(tiles)
            .when_some(call.video_error.clone(), |s, err| {
                s.child(
                    div()
                        .w_full()
                        .text_center()
                        .text_sm()
                        .text_color(palette.danger)
                        .child(err),
                )
            })
            .into_any_element(),
    )
}
