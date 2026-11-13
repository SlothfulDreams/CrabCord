//! The call stage shown above a channel while you're in its call: a tile
//! per participant with their video or avatar. Stage channels show their
//! speakers, raised hands and audience instead.

use std::cell::Cell;
use std::rc::Rc;

use crabcord_api::models::{ChannelType, VoiceState};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::{Session, StageAction};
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
    if store
        .channels
        .get(&channel)
        .is_some_and(|c| c.kind == ChannelType::GuildStageVoice)
    {
        return Some(render_stage(session, channel, cx));
    }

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
    let live: Vec<Snowflake> = store
        .voice_members(channel)
        .iter()
        .filter(|s| s.self_stream)
        .map(|s| s.user_id)
        .collect();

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
        let is_live = live.contains(&user);
        let watch = session.clone();
        let has_video = call.videos.contains_key(&user);
        let popout = session.clone();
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
            .when(is_live, |s| {
                s.child(
                    div()
                        .absolute()
                        .top_2()
                        .right_2()
                        .px_1p5()
                        .rounded_sm()
                        .bg(palette.danger)
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(gpui_kit::white())
                        .child("LIVE"),
                )
            })
            .when(has_video, |s| {
                s.child(
                    div()
                        .id(SharedString::from(format!("pop-out-{user}")))
                        .absolute()
                        .top_2()
                        .left_2()
                        .p_1()
                        .rounded_md()
                        .bg(gpui_kit::black().opacity(0.6))
                        .text_color(gpui_kit::white())
                        .cursor_pointer()
                        .tooltip(super::tip("Pop Out"))
                        .child(Icon::new(IconName::ExternalLink).size_4())
                        .on_click(move |_, _, cx| {
                            super::video_popout::open(
                                popout.clone(),
                                super::video_popout::Shown::Camera(user),
                                cx,
                            );
                        }),
                )
            })
            .when(is_live && user != me, |s| {
                s.child(
                    div().absolute().bottom_2().right_2().child(
                        Button::new(SharedString::from(format!("watch-{user}")))
                            .small()
                            .primary()
                            .label("Watch Stream")
                            .on_click(move |_, _, cx| {
                                watch.update(cx, |s, cx| s.watch_stream(user, cx));
                            }),
                    ),
                )
            })
    });
    // The stream being watched, or your own while live, large above.
    let feature = state
        .watching
        .as_ref()
        .map(|w| (w, false))
        .or_else(|| state.streaming.as_ref().map(|s| (s, true)))
        .map(|(stream, mine)| {
            let stop = session.clone();
            let popout = session.clone();
            let title = if mine {
                "Your stream".to_owned()
            } else {
                format!(
                    "{}'s stream",
                    store.display_name(call.guild_id, stream.owner)
                )
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(720.))
                        .h(px(405.))
                        .rounded_lg()
                        .overflow_hidden()
                        .bg(gpui_kit::black())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(match stream.frame.clone() {
                            Some(frame) => img(frame)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None => div()
                                .text_sm()
                                .text_color(gpui_kit::white().opacity(0.6))
                                .child("Connecting to the stream…")
                                .into_any_element(),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().text_sm().text_color(gpui_kit::white()).child(title))
                        .child(
                            Button::new("pop-out-stream")
                                .small()
                                .secondary()
                                .icon(IconName::ExternalLink)
                                .label("Pop Out")
                                .on_click(move |_, _, cx| {
                                    super::video_popout::open(
                                        popout.clone(),
                                        super::video_popout::Shown::Stream,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            Button::new("stop-stream-view")
                                .small()
                                .secondary()
                                .label(if mine {
                                    "Stop Streaming"
                                } else {
                                    "Stop Watching"
                                })
                                .on_click(move |_, _, cx| {
                                    stop.update(cx, |s, cx| {
                                        if mine {
                                            s.stop_streaming(cx);
                                        } else {
                                            s.stop_watching(cx);
                                        }
                                    });
                                }),
                        ),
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
            .children(feature)
            .children(tiles)
            .children(
                store
                    .activities
                    .get(&channel)
                    .into_iter()
                    .flatten()
                    .map(|activity| {
                        let link = super::sidebar::activity_link(activity);
                        let (joining, session) = (activity.clone(), session.clone());
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .child(super::sidebar::activity_label(store, activity)),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "join-activity-{}",
                                    activity.instance_id
                                )))
                                .small()
                                .primary()
                                .label("Join")
                                .on_click(move |_, _, cx| {
                                    let joining = joining.clone();
                                    session.update(cx, |s, cx| s.join_activity(joining, cx));
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "browser-activity-{}",
                                    activity.instance_id
                                )))
                                .small()
                                .ghost()
                                .label("Open in Browser")
                                .on_click(move |_, _, cx| cx.open_url(&link)),
                            )
                    }),
            )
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

/// Where someone stands on a stage.
fn stage_role(state: &VoiceState) -> StageRole {
    match (state.suppress, state.request_to_speak_timestamp.is_some()) {
        (false, false) => StageRole::Speaker,
        (false, true) => StageRole::Invited,
        (true, true) => StageRole::RaisedHand,
        (true, false) => StageRole::Audience,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StageRole {
    Speaker,
    /// Asked up by a moderator, not yet accepted.
    Invited,
    RaisedHand,
    Audience,
}

fn render_stage(session: &Entity<Session>, channel: Snowflake, cx: &App) -> AnyElement {
    let palette = palette();
    let state = session.read(cx);
    let store = &state.store;
    let me = store.my_id();
    let guild = store.channels.get(&channel).and_then(|c| c.guild_id);
    let permissions = store.permissions_in(channel);
    let moderator = permissions.contains(Permissions::MUTE_MEMBERS);
    let can_request = permissions.contains(Permissions::REQUEST_TO_SPEAK);
    let topic = store.stage_instances.get(&channel).map(|s| s.topic.clone());
    let members = store.voice_members(channel);
    let my_role = members
        .iter()
        .find(|s| s.user_id == me)
        .map_or(StageRole::Audience, |s| stage_role(s));
    let in_role = |role: StageRole| -> Vec<Snowflake> {
        members
            .iter()
            .filter(|s| stage_role(s) == role)
            .map(|s| s.user_id)
            .collect()
    };
    let (speakers, invited, hands, audience) = (
        in_role(StageRole::Speaker),
        in_role(StageRole::Invited),
        in_role(StageRole::RaisedHand),
        in_role(StageRole::Audience),
    );
    let face = |user: Snowflake, size: f32| {
        avatar(
            store
                .user(user)
                .map(|u| u.avatar_url(160))
                .unwrap_or_default(),
            px(size),
            None,
        )
    };
    let name = |user: Snowflake| store.display_name(guild, user);
    let act = |id: String, label: &'static str, action: StageAction| {
        let session = session.clone();
        Button::new(SharedString::from(id))
            .small()
            .secondary()
            .label(label)
            .on_click(move |_, _, cx| session.update(cx, |s, cx| s.stage(channel, action, cx)))
    };
    let heading = |title: String| {
        div()
            .w_full()
            .pt_2()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(gpui_kit::white().opacity(0.6))
            .child(title)
    };

    let speaker_tiles = speakers.iter().map(|user| {
        let user = *user;
        let speaking = state
            .voice
            .as_ref()
            .is_some_and(|c| c.speaking.contains(&user));
        div()
            .w(px(120.))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .rounded_full()
                    .border_2()
                    .border_color(if speaking {
                        palette.online
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .child(face(user, 64.)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(gpui_kit::white())
                    .truncate()
                    .child(name(user)),
            )
            .when(moderator && user != me, |s| {
                s.child(act(
                    format!("stage-audience-{user}"),
                    "Move to Audience",
                    StageAction::SendToAudience(user),
                ))
            })
    });
    let hand_rows = hands.iter().map(|user| {
        let user = *user;
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .child(face(user, 24.))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(gpui_kit::white())
                    .child(name(user)),
            )
            .when(moderator, |s| {
                s.child(act(
                    format!("stage-invite-{user}"),
                    "Invite to Speak",
                    StageAction::Invite(user),
                ))
                .child(act(
                    format!("stage-dismiss-{user}"),
                    "Dismiss",
                    StageAction::SendToAudience(user),
                ))
            })
    });
    let listeners = invited.iter().chain(&audience).map(|user| face(*user, 32.));

    let mine = match my_role {
        StageRole::Audience if can_request || moderator => Some(if moderator {
            act("stage-speak".into(), "Speak", StageAction::Speak)
        } else {
            act(
                "stage-request".into(),
                "Request to Speak",
                StageAction::RequestToSpeak,
            )
        }),
        StageRole::RaisedHand => Some(act(
            "stage-lower".into(),
            "Lower Hand",
            StageAction::LowerHand,
        )),
        StageRole::Speaker => Some(act(
            "stage-listen".into(),
            "Move to Audience",
            StageAction::Listen,
        )),
        _ => None,
    };
    let invitation = (my_role == StageRole::Invited).then(|| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(gpui_kit::white())
            .child("You've been invited to speak.")
            .child(act("stage-accept".into(), "Accept", StageAction::Speak).primary())
            .child(act("stage-decline".into(), "Decline", StageAction::Listen))
    });
    let host = moderator.then(|| {
        let session = session.clone();
        match topic.is_some() {
            true => Button::new("stage-end")
                .small()
                .danger()
                .label("End Stage")
                .on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.set_stage(channel, None, cx));
                }),
            false => Button::new("stage-start")
                .small()
                .primary()
                .label("Start Stage")
                .on_click(move |_, window, cx| {
                    open_start_stage(session.clone(), channel, window, cx);
                }),
        }
    });

    div()
        .flex_none()
        .p_4()
        .bg(gpui_kit::black().opacity(0.85))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui_kit::white())
                        .child(topic.unwrap_or_else(|| "No stage running".to_owned())),
                )
                .children(host),
        )
        .child(heading(format!("SPEAKERS — {}", speakers.len())))
        .child(div().flex().flex_wrap().gap_3().children(speaker_tiles))
        .when(!hands.is_empty(), |s| {
            s.child(heading(format!("REQUESTED TO SPEAK — {}", hands.len())))
                .children(hand_rows)
        })
        .child(heading(format!(
            "AUDIENCE — {}",
            invited.len() + audience.len()
        )))
        .child(div().flex().flex_wrap().gap_2().children(listeners))
        .children(invitation)
        .children(mine.map(|button| div().child(button)))
        .into_any_element()
}

/// Asks a stage moderator for the topic, then starts the stage.
fn open_start_stage(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("What's the stage about?"));
    let focus_once = Rc::new(Cell::new(true));
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_once.replace(false) {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        let (session, input) = (session.clone(), input.clone());
        dialog
            .title("Start a stage")
            .child(Input::new(&input))
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("stage-start-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("stage-start-go")
                            .primary()
                            .label("Start Stage")
                            .on_click(move |_, window, cx| {
                                let topic = input.read(cx).value().trim().to_owned();
                                if topic.is_empty() {
                                    return;
                                }
                                session.update(cx, |s, cx| s.set_stage(channel, Some(topic), cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::{StageRole, stage_role};
    use crabcord_api::models::VoiceState;

    fn state(suppress: bool, requested: bool) -> VoiceState {
        VoiceState {
            suppress,
            request_to_speak_timestamp: requested.then(chrono::Utc::now),
            ..Default::default()
        }
    }

    #[test]
    fn stage_roles_follow_suppression_and_requests() {
        let roles = [
            stage_role(&state(false, false)),
            stage_role(&state(false, true)),
            stage_role(&state(true, true)),
            stage_role(&state(true, false)),
        ];
        assert!(
            roles
                == [
                    StageRole::Speaker,
                    StageRole::Invited,
                    StageRole::RaisedHand,
                    StageRole::Audience
                ]
        );
    }
}
