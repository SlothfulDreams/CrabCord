//! Settings → Connections: the accounts linked to yours.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, on_tokio};
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::{Loading, field_label};

/// Accounts Discord can link, as (type, name), in its Connections order.
const LINKABLE: [(&str, &str); 8] = [
    ("steam", "Steam"),
    ("spotify", "Spotify"),
    ("github", "GitHub"),
    ("twitch", "Twitch"),
    ("youtube", "YouTube"),
    ("xbox", "Xbox"),
    ("battlenet", "Battle.net"),
    ("reddit", "Reddit"),
];

/// Settings → Connections: the accounts you've linked to Discord.
pub struct ConnectionsView {
    session: Entity<Session>,
    connections: Loading<Vec<Value>>,
}

impl ConnectionsView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            connections: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let connections = on_tokio(async move { client.connections().await }).await;
            this.update(cx, |this, cx| {
                this.connections = Some(connections.map_err(|e| e.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, kind: String, id: String, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let removed = on_tokio(async move { client.remove_connection(&kind, &id).await }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = removed {
                    tracing::warn!("couldn't remove a connection: {err}");
                }
                this.load(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Linking happens on the service's own sign-in page, in the browser.
    fn link(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |_, cx| {
            let url = on_tokio(async move { client.connection_authorize_url(kind).await }).await;
            match url {
                Ok(url) if !url.is_empty() => {
                    cx.update(|cx| cx.open_url(&url));
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("couldn't start linking {kind}: {err}"),
            }
        })
        .detach();
    }
}

impl Render for ConnectionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let hide_names = AppSettings::get(cx).hide_personal_info();
        let list: AnyElement = match &self.connections {
            None => div()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element(),
            Some(Err(err)) => div()
                .text_color(palette.danger)
                .child(err.clone())
                .into_any_element(),
            Some(Ok(connections)) if connections.is_empty() => div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("No accounts linked yet.")
                .into_any_element(),
            Some(Ok(connections)) => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    connections
                        .iter()
                        .enumerate()
                        .map(|(index, connection)| {
                            let kind = connection["type"].as_str().unwrap_or_default().to_owned();
                            let id = connection["id"].as_str().unwrap_or_default().to_owned();
                            let name = if hide_names {
                                "Hidden by Streamer Mode".to_owned()
                            } else {
                                connection["name"].as_str().unwrap_or_default().to_owned()
                            };
                            let service = LINKABLE
                                .iter()
                                .find(|(k, _)| *k == kind)
                                .map_or_else(|| kind.clone(), |(_, name)| (*name).to_owned());
                            div()
                                .id(ElementId::Integer(index as u64))
                                .p_3()
                                .rounded_md()
                                .bg(palette.panel)
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div().flex_1().child(div().text_sm().child(name)).child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_muted)
                                            .child(service),
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("unlink-{index}")))
                                        .small()
                                        .danger()
                                        .label("Remove")
                                        .on_click(cx.listener(move |_, _, window, cx| {
                                            let (kind, id, this) =
                                                (kind.clone(), id.clone(), cx.weak_entity());
                                            crate::ui::confirm_danger(
                                                "Remove this connection?",
                                                "It will no longer show on your profile.",
                                                "Remove",
                                                move |cx| {
                                                    this.update(cx, |this, cx| {
                                                        this.remove(kind.clone(), id.clone(), cx);
                                                    })
                                                    .ok();
                                                },
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                        })
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(560.))
            .child(field_label("ADD ACCOUNTS TO YOUR PROFILE"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(LINKABLE.iter().map(|&(kind, name)| {
                        Button::new(kind)
                            .small()
                            .secondary()
                            .label(name)
                            .on_click(cx.listener(move |this, _, _, cx| this.link(kind, cx)))
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child("Linking opens the service's sign-in page in your browser."),
            )
            .child(list)
    }
}
