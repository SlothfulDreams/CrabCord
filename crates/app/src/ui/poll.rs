//! Polls attached to messages, drawn read-only: results appear once the
//! user has voted or the poll has closed, as in Discord.

use chrono::{DateTime, Utc};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::format_count;
use crate::theme::palette;

pub fn render_poll(poll: &Value) -> Option<Div> {
    let palette = palette();
    let question = poll["question"]["text"].as_str()?.to_owned();
    let answers = poll["answers"].as_array()?;
    let results = &poll["results"];
    let counts: Vec<(u64, u64, bool)> = results["answer_counts"]
        .as_array()
        .map(|counts| {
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
        })
        .unwrap_or_default();
    let total: u64 = counts.iter().map(|(_, count, _)| count).sum();
    let voted = counts.iter().any(|(_, _, mine)| *mine);
    let expiry = poll["expiry"]
        .as_str()
        .and_then(|e| e.parse::<DateTime<Utc>>().ok());
    let closed = results["is_finalized"].as_bool().unwrap_or(false)
        || expiry.is_some_and(|e| e <= Utc::now());
    let show_results = voted || closed;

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
            .map(|(_, count, mine)| (*count, *mine))
            .unwrap_or_default();
        let percent = (count * 100).checked_div(total).unwrap_or(0);
        Some(
            div()
                .relative()
                .h(px(44.))
                .px_3()
                .rounded_md()
                .overflow_hidden()
                .bg(palette.input)
                .border_1()
                .border_color(if mine {
                    palette.accent
                } else {
                    palette.divider
                })
                .flex()
                .items_center()
                .justify_between()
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
                .child(div().relative().truncate().child(label))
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
                s.child(div().text_xs().text_color(palette.text_muted).child(
                    if poll["allow_multiselect"].as_bool() == Some(true) {
                        "Select one or more answers"
                    } else {
                        "Select one answer"
                    },
                ))
            })
            .children(rows)
            .child(div().text_sm().text_color(palette.text_muted).child(footer)),
    )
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
