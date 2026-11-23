//! Polls attached to messages. As in Discord, you pick answers and press
//! Vote; results show once you've voted, chosen to see them, or the poll
//! has closed.

use std::cell::RefCell;
use std::rc::Rc;

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::format_count;
use crate::session::Session;
use crate::theme::palette;
use crabcord_api::CreateMessage;

/// What a chat needs to let you vote; pins and search show polls without it.
pub struct PollActions {
    pub message: Snowflake,
    /// Answers picked but not yet voted for.
    pub picked: Vec<u64>,
    /// Whether you asked to see the results without voting.
    pub results_shown: bool,
    pub on_pick: OnPick,
    /// Sends the vote; with no answers, takes it back.
    pub on_vote: OnVote,
    pub on_show_results: OnShowResults,
}

pub type OnPick = Rc<dyn Fn(u64, &mut Window, &mut App)>;
pub type OnVote = Rc<dyn Fn(Vec<u64>, &mut Window, &mut App)>;
pub type OnShowResults = Rc<dyn Fn(bool, &mut Window, &mut App)>;

pub fn render_poll(poll: &Value, actions: Option<PollActions>) -> Option<Div> {
    let palette = palette();
    let question = poll["question"]["text"].as_str()?.to_owned();
    let answers = poll["answers"].as_array()?;
    let results = &poll["results"];
    let counts: Vec<(u64, u64, bool)> =
        results["answer_counts"]
            .as_array()
            .map_or_default(|counts| {
                counts
                    .iter()
                    .filter_map(|c| {
                        Some((
                            c["id"].as_u64()?,
                            c["count"].as_u64().unwrap_or(0),
                            c["me_voted"].as_bool().unwrap_or(false),
                        ))
                    })
                    .collect()
            });
    let total: u64 = counts.iter().map(|(_, count, _)| count).sum();
    let voted = counts.iter().any(|(_, _, mine)| *mine);
    let expiry = poll["expiry"]
        .as_str()
        .and_then(|e| e.parse::<DateTime<Utc>>().ok());
    let closed = results["is_finalized"].as_bool().unwrap_or(false)
        || expiry.is_some_and(|e| e <= Utc::now());
    let show_results = voted || closed || actions.as_ref().is_some_and(|a| a.results_shown);
    let multiselect = poll["allow_multiselect"].as_bool() == Some(true);
    let voting = actions.as_ref().filter(|_| !show_results);
    let message = actions.as_ref().map_or(0, |a| a.message.0);

    let rows = answers.iter().filter_map(|answer| {
        let id = answer["answer_id"].as_u64()?;
        let media = &answer["poll_media"];
        let emoji = media["emoji"]["name"]
            .as_str()
            .filter(|_| media["emoji"]["id"].is_null());
        let text = media["text"].as_str().unwrap_or_default();
        let label = match emoji {
            Some(emoji) => format!("{emoji} {text}"),
            None => text.to_owned(),
        };
        let (count, mine) = counts
            .iter()
            .find(|(answer, ..)| *answer == id)
            .map_or_default(|(_, count, mine)| (*count, *mine));
        let percent = (count * 100).checked_div(total).unwrap_or(0);
        let picked = voting.is_some_and(|a| a.picked.contains(&id));
        Some(
            div()
                .id(ElementId::Name(
                    format!("poll-answer-{message}-{id}").into(),
                ))
                .relative()
                .h(px(44.))
                .px_3()
                .rounded_md()
                .overflow_hidden()
                .bg(palette.input)
                .border_1()
                .border_color(if mine || picked {
                    palette.accent
                } else {
                    palette.divider
                })
                .flex()
                .items_center()
                .gap_2()
                .when_some(voting, |s, actions| {
                    let on_pick = actions.on_pick.clone();
                    s.cursor_pointer()
                        .hover(|s| s.bg(palette.hover))
                        .on_click(move |_, window, cx| on_pick(id, window, cx))
                        .child(pick_mark(picked, multiselect))
                })
                .when(show_results, |s| {
                    s.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .h_full()
                            .w(relative(percent as f32 / 100.))
                            .bg(palette.accent.opacity(if mine { 0.35 } else { 0.15 })),
                    )
                })
                .child(div().relative().flex_1().min_w_0().truncate().child(label))
                .when(show_results, |s| {
                    s.child(
                        div()
                            .relative()
                            .flex_none()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{percent}%")),
                    )
                }),
        )
    });

    let votes = match total {
        1 => "1 vote".to_owned(),
        votes => format!("{} votes", format_count(votes)),
    };
    let footer = match expiry {
        _ if closed => format!("{votes} • Poll closed"),
        Some(expiry) => format!("{votes} • {}", time_left(expiry - Utc::now())),
        None => votes,
    };

    Some(
        div()
            .max_w(px(440.))
            .p_4()
            .rounded_lg()
            .bg(palette.sidebar)
            .border_1()
            .border_color(palette.divider)
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(question))
            .when(!show_results, |s| {
                s.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(if multiselect {
                            "Select one or more answers"
                        } else {
                            "Select one answer"
                        }),
                )
            })
            .children(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(footer),
                    )
                    .children(
                        actions
                            .filter(|_| !closed)
                            .map(|actions| poll_buttons(&actions, voted, show_results)),
                    ),
            ),
    )
}

/// A radio button, or a checkbox when several answers may be picked.
fn pick_mark(picked: bool, multiselect: bool) -> Div {
    let palette = palette();
    div()
        .relative()
        .flex_none()
        .size(px(18.))
        .when(multiselect, |s| s.rounded_sm())
        .when(!multiselect, |s| s.rounded_full())
        .border_2()
        .border_color(if picked {
            palette.accent
        } else {
            palette.text_faint
        })
        .when(picked, |s| s.bg(palette.accent))
        .flex()
        .items_center()
        .justify_center()
        .when(picked, |s| {
            s.child(
                Icon::new(IconName::Check)
                    .size_3()
                    .text_color(gpui_kit::white()),
            )
        })
}

/// Show results and Vote while choosing; Remove Vote after voting.
fn poll_buttons(actions: &PollActions, voted: bool, show_results: bool) -> Div {
    let message = actions.message;
    let row = div().flex_none().flex().gap_2();
    if voted {
        let on_vote = actions.on_vote.clone();
        return row.child(
            Button::new(ElementId::Name(format!("poll-remove-{message}").into()))
                .ghost()
                .small()
                .label("Remove Vote")
                .on_click(move |_, window, cx| on_vote(Vec::new(), window, cx)),
        );
    }
    let on_show = actions.on_show_results.clone();
    let on_vote = actions.on_vote.clone();
    let picked = actions.picked.clone();
    row.child(
        Button::new(ElementId::Name(format!("poll-results-{message}").into()))
            .ghost()
            .small()
            .label(if show_results {
                "Back to Voting"
            } else {
                "Show Results"
            })
            .on_click(move |_, window, cx| on_show(!show_results, window, cx)),
    )
    .when(!show_results, |s| {
        s.child(
            Button::new(ElementId::Name(format!("poll-vote-{message}").into()))
                .primary()
                .small()
                .label("Vote")
                .disabled(picked.is_empty())
                .on_click(move |_, window, cx| on_vote(picked.clone(), window, cx)),
        )
    })
}

/// "3d left", "5h left" or "12m left".
fn time_left(left: chrono::TimeDelta) -> String {
    if left.num_days() > 0 {
        format!("{}d left", left.num_days())
    } else if left.num_hours() > 0 {
        format!("{}h left", left.num_hours())
    } else {
        format!("{}m left", left.num_minutes().max(1))
    }
}

/// How long a new poll can run, as Discord offers: (label, hours).
const DURATIONS: [(&str, u32); 7] = [
    ("1 hour", 1),
    ("4 hours", 4),
    ("8 hours", 8),
    ("24 hours", 24),
    ("3 days", 72),
    ("1 week", 168),
    ("2 weeks", 336),
];
const MAX_ANSWERS: usize = 10;
const QUESTION_LENGTH: usize = 300;
const ANSWER_LENGTH: usize = 55;

/// The poll being written in the Create Poll dialog.
struct Draft {
    question: Entity<InputState>,
    answers: Vec<Entity<InputState>>,
    hours: u32,
    multiselect: bool,
}

fn answer_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Type your answer")
            .validate(|text, _| text.chars().count() <= ANSWER_LENGTH)
    })
}

/// Opens the Create Poll dialog for `channel`.
pub fn open_create_poll(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let question = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("What question do you want to ask?")
            .validate(|text, _| text.chars().count() <= QUESTION_LENGTH)
    });
    question.read(cx).focus_handle(cx).focus(window, cx);
    let draft = Rc::new(RefCell::new(Draft {
        question,
        answers: vec![answer_input(window, cx), answer_input(window, cx)],
        hours: 24,
        multiselect: false,
    }));
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let state = draft.borrow();
        let label = |text: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(text)
        };
        let durations = DURATIONS.iter().map(|&(name, hours)| {
            let draft = draft.clone();
            Button::new(SharedString::from(format!("poll-hours-{hours}")))
                .small()
                .label(name)
                .when(state.hours == hours, |b| b.primary())
                .when(state.hours != hours, |b| b.ghost())
                .on_click(move |_, window, _| {
                    draft.borrow_mut().hours = hours;
                    window.refresh();
                })
        });
        let can_add = state.answers.len() < MAX_ANSWERS;
        let ready = !state.question.read(cx).value().trim().is_empty()
            && state
                .answers
                .iter()
                .any(|a| !a.read(cx).value().trim().is_empty());
        let (add_draft, multi_draft, post_draft) = (draft.clone(), draft.clone(), draft.clone());
        let session = session.clone();
        dialog
            .w(px(480.))
            .title("Create a Poll")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(label("QUESTION"))
                    .child(Input::new(&state.question))
                    .child(label("ANSWERS"))
                    .children(state.answers.iter().map(Input::new))
                    .when(can_add, |s| {
                        s.child(
                            Button::new("poll-add-answer")
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::Plus))
                                .label("Add Answer")
                                .on_click(move |_, window, cx| {
                                    let input = answer_input(window, cx);
                                    add_draft.borrow_mut().answers.push(input);
                                    window.refresh();
                                }),
                        )
                    })
                    .child(label("DURATION"))
                    .child(div().flex().flex_wrap().gap_1().children(durations))
                    .child(
                        Checkbox::new("poll-multiselect")
                            .label("Allow multiple answers")
                            .checked(state.multiselect)
                            .on_click(move |checked, window, _| {
                                multi_draft.borrow_mut().multiselect = *checked;
                                window.refresh();
                            }),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("poll-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("poll-post")
                            .primary()
                            .label("Post")
                            .disabled(!ready)
                            .on_click(move |_, window, cx| {
                                let draft = post_draft.borrow();
                                let question = draft.question.read(cx).value().to_string();
                                let answers: Vec<String> = draft
                                    .answers
                                    .iter()
                                    .map(|a| a.read(cx).value().trim().to_owned())
                                    .filter(|a| !a.is_empty())
                                    .collect();
                                let poll = CreateMessage::poll(
                                    &question,
                                    &answers,
                                    draft.hours,
                                    draft.multiselect,
                                );
                                session.update(cx, |s, cx| s.send_message(channel, poll, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::time_left;
    use chrono::TimeDelta;

    #[test]
    fn rounds_time_left_down_to_the_largest_unit() {
        assert_eq!(time_left(TimeDelta::hours(50)), "2d left");
        assert_eq!(time_left(TimeDelta::minutes(90)), "1h left");
        assert_eq!(time_left(TimeDelta::seconds(20)), "1m left");
    }
}
