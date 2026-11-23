//! A server's upcoming events, to mark yourself interested in.

use chrono::{DateTime, Local};
use crabcord_api::Snowflake;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, on_tokio};
use crate::theme::palette;
use crate::ui::{Loading, loaded};

pub fn open_events(session: Entity<Session>, guild: Snowflake, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Events::new(session, guild, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(480.)).title("Events").child(view.clone())
    });
}

/// The events, and those you're interested in.
type Loaded = (Vec<Value>, Vec<Snowflake>);

struct Events {
    session: Entity<Session>,
    guild: Snowflake,
    loaded: Loading<Loaded>,
}

impl Events {
    fn new(session: Entity<Session>, guild: Snowflake, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let loaded = on_tokio(async move {
                let events = client.scheduled_events(guild).await?;
                // Without them the events still show, just not which you marked.
                let interested = client
                    .interesting_events(guild)
                    .await
                    .inspect_err(|err| {
                        tracing::warn!("couldn't load your interested events: {err}");
                    })
                    .unwrap_or_default();
                Ok::<_, crabcord_api::Error>((events, interested))
            })
            .await;
            this.update(cx, |this, cx| {
                if let Ok((events, _)) = &loaded {
                    let count = events.len();
                    this.session.update(cx, |s, cx| {
                        if let Some(guild) = s.store.guilds.get_mut(&guild) {
                            guild.events = count;
                        }
                        cx.notify();
                    });
                }
                this.loaded = Some(loaded.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            session,
            guild,
            loaded: None,
        }
    }

    fn set_interest(&mut self, event: Snowflake, on: bool, cx: &mut Context<Self>) {
        if let Some(Ok((events, interested))) = &mut self.loaded {
            interested.retain(|e| *e != event);
            if on {
                interested.push(event);
            }
            // The count moves with you.
            let id = event.to_string();
            if let Some(found) = events
                .iter_mut()
                .find(|e| e["id"].as_str() == Some(id.as_str()))
            {
                let count = found["user_count"].as_i64().unwrap_or(0) + if on { 1 } else { -1 };
                found["user_count"] = Value::from(count.max(0));
            }
        }
        cx.notify();
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        self.session.update(cx, |_, cx| {
            cx.spawn(async move |_, _| {
                let set =
                    on_tokio(async move { client.set_event_interest(guild, event, on).await })
                        .await;
                if let Err(err) = set {
                    tracing::warn!("couldn't change your interest in an event: {err}");
                }
            })
            .detach();
        });
    }
}

/// When an event starts, as Discord shows it.
fn starts(event: &Value) -> String {
    event["scheduled_start_time"]
        .as_str()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map_or_default(|t| {
            let format = format!("%a %b %-d, {}", crate::settings::time_format(false));
            t.with_timezone(&Local).format(&format).to_string()
        })
}

impl Render for Events {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let body = match loaded(&self.loaded) {
            Err(status) => status,
            Ok((events, _)) if events.is_empty() => div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("There are no upcoming events.")
                .into_any_element(),
            Ok((events, interested)) => div()
                .flex()
                .flex_col()
                .gap_3()
                .children(events.iter().filter_map(|event| {
                    let id = Snowflake::from_json(&event["id"])?;
                    let on = interested.contains(&id);
                    let live = event["status"].as_u64() == Some(2);
                    let place = event["entity_metadata"]["location"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| {
                            let channel = Snowflake::from_json(&event["channel_id"])?;
                            let name = self
                                .session
                                .read(cx)
                                .store
                                .channels
                                .get(&channel)?
                                .name
                                .clone()?;
                            Some(format!("#{name}"))
                        });
                    Some(
                        div()
                            .p_3()
                            .rounded_lg()
                            .bg(palette.rail)
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if live {
                                        palette.online
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(if live {
                                        "HAPPENING NOW".to_owned()
                                    } else {
                                        starts(event)
                                    }),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(event["name"].as_str().unwrap_or("Event").to_owned()),
                            )
                            .when_some(event["description"].as_str(), |s, text| {
                                s.child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text_muted)
                                        .child(text.to_owned()),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().text_xs().text_color(palette.text_faint).child(
                                        format!(
                                            "{}{} interested",
                                            place.map_or_default(|p| format!("{p} · ")),
                                            event["user_count"].as_u64().unwrap_or(0)
                                        ),
                                    ))
                                    .child(
                                        Button::new(SharedString::from(format!("interest-{id}")))
                                            .small()
                                            .map(|b| if on { b.primary() } else { b.secondary() })
                                            .label(if on { "Interested ✓" } else { "Interested" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_interest(id, !on, cx);
                                            })),
                                    ),
                            ),
                    )
                }))
                .into_any_element(),
        };
        div()
            .id("events")
            .max_h(px(520.))
            .overflow_y_scroll()
            .child(body)
    }
}
