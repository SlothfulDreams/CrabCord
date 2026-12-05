//! Scheduling a message for later, and starting a thread from the
//! composer's + menu, as Discord's does.

use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Weekday};
use crabcord_api::{CreateMessage, Snowflake};
use crabcord_gateway::Event;
use crabcord_store::Change;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;
use crate::ui::chat::{ChatEvent, ChatView};
use crate::ui::field_label;

/// `now`'s day at `hour`:00, local time.
fn at_hour(day: DateTime<Local>, hour: u32) -> Option<DateTime<Local>> {
    let time = NaiveTime::from_hms_opt(hour, 0, 0)?;
    Local
        .from_local_datetime(&day.date_naive().and_time(time))
        .earliest()
}

/// Discord's choices: tomorrow at 9 and at 1, and next Monday at 9.
pub fn presets(now: DateTime<Local>) -> Vec<(&'static str, DateTime<Local>)> {
    let tomorrow = now + Duration::days(1);
    let until_monday = (7 - now.weekday().num_days_from_monday()) % 7;
    let monday = now + Duration::days(i64::from(if until_monday == 0 { 7 } else { until_monday }));
    [
        ("Tomorrow at 9:00am", at_hour(tomorrow, 9)),
        ("Tomorrow at 1:00pm", at_hour(tomorrow, 13)),
        ("Monday at 9:00am", at_hour(monday, 9)),
    ]
    .into_iter()
    .filter_map(|(label, at)| Some((label, at?)))
    .collect()
}

/// "Tomorrow at 9:00 AM", "Monday at 9:00 AM" or a date.
pub fn describe(at: DateTime<Local>) -> String {
    let time = at.format(crate::settings::time_format(false)).to_string();
    let days = (at.date_naive() - Local::now().date_naive()).num_days();
    match days {
        0 => format!("Today at {time}"),
        1 => format!("Tomorrow at {time}"),
        2..=6 => format!("{} at {time}", weekday(at.weekday())),
        _ => format!("{} at {time}", at.format("%b %-d")),
    }
}

fn weekday(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

impl ChatView {
    /// Hands `content` to Discord to send at `at`.
    pub(super) fn schedule(
        &mut self,
        content: String,
        at: DateTime<Local>,
        cx: &mut Context<Self>,
    ) {
        let client = self.session.read(cx).client.clone();
        let channel = self.channel;
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                client
                    .schedule_message(channel, &content, at.with_timezone(&chrono::Utc))
                    .await
            })
            .await;
            this.update(cx, |_, cx| {
                let note = match result {
                    Ok(()) => format!("Message scheduled for {}", describe(at)),
                    Err(err) => format!("Couldn't schedule it: {err}"),
                };
                cx.emit(ChatEvent::Notify(note.into()));
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

/// Discord's thread starter: a name and the first message, then the thread
/// opens.
pub fn open_create_thread(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("New Thread"));
    let message =
        cx.new(|cx| InputState::new(window, cx).placeholder("Starter message (optional)"));
    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette();
        let (name, message, session) = (name.clone(), message.clone(), session.clone());
        dialog.w(px(440.)).title("Create Thread").child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(field_label("THREAD NAME"))
                .child(Input::new(&name))
                .child(div().h_2())
                .child(field_label("MESSAGE"))
                .child(Input::new(&message))
                .child(
                    div()
                        .mt_4()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("Threads close after three days without messages."),
                )
                .child(
                    div().mt_2().child(
                        Button::new("create-thread")
                            .primary()
                            .w_full()
                            .h_10()
                            .label("Create Thread")
                            .on_click(move |_, window, cx| {
                                let title = name.read(cx).value().trim().to_owned();
                                if title.is_empty() {
                                    window.push_notification("The thread needs a name", cx);
                                    return;
                                }
                                let first = message.read(cx).value().trim().to_owned();
                                window.close_dialog(cx);
                                start_thread(session.clone(), channel, title, first, cx);
                            }),
                    ),
                ),
        )
    });
}

fn start_thread(
    session: Entity<Session>,
    channel: Snowflake,
    name: String,
    first: String,
    cx: &mut App,
) {
    let client = session.read(cx).client.clone();
    cx.spawn(async move |cx| {
        let thread = on_tokio(async move { client.create_thread(channel, &name).await }).await;
        cx.update(|cx| {
            session.update(cx, |s, cx| match thread {
                Ok(thread) => {
                    let id = thread.id;
                    s.store.apply(Event::ThreadCreate(Box::new(thread)));
                    cx.emit(SessionEvent::Changed(Change::Channels(None)));
                    if !first.is_empty() {
                        s.send_message(id, CreateMessage::text(first), cx);
                    }
                    cx.emit(SessionEvent::OpenChannel(id));
                }
                Err(err) => cx.emit(SessionEvent::Error(err.to_string().into())),
            });
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};

    #[test]
    fn offers_discords_times() {
        // A Friday afternoon.
        let friday = Local.with_ymd_and_hms(2026, 12, 4, 15, 30, 0).unwrap();
        let presets = super::presets(friday);
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[0].1.day(), 5);
        assert_eq!(presets[0].1.hour(), 9);
        assert_eq!(presets[1].1.hour(), 13);
        assert_eq!(presets[2].1.weekday(), Weekday::Mon);
        assert_eq!(presets[2].1.day(), 7);
    }
}
