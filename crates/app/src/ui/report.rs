//! Reporting a message or a user to Discord: its own questions, walked
//! one page at a time, then sent.

use std::collections::HashMap;

use crabcord_api::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

/// What's being reported.
#[derive(Debug, Clone, Copy)]
pub enum Reported {
    Message {
        channel: Snowflake,
        message: Snowflake,
    },
    User(Snowflake),
}

impl Reported {
    fn kind(self) -> &'static str {
        match self {
            Self::Message { .. } => "message",
            Self::User(_) => "user",
        }
    }
}

/// Opens the report questions for `reported`.
pub fn open(session: Entity<Session>, reported: Reported, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ReportFlow::new(session, reported, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(480.)).title("Report").child(view.clone())
    });
}

struct ReportFlow {
    session: Entity<Session>,
    reported: Reported,
    /// None while loading.
    menu: Option<Result<Value, String>>,
    /// The pages walked, the current one last.
    path: Vec<i64>,
    /// Checkboxes ticked and dropdown choices, by element name.
    picked: HashMap<String, Vec<String>>,
    /// Free text boxes, by element name.
    texts: HashMap<String, Entity<InputState>>,
    sending: bool,
}

impl ReportFlow {
    fn new(session: Entity<Session>, reported: Reported, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let kind = reported.kind();
        cx.spawn(async move |this, cx| {
            let menu = on_tokio(async move { client.report_menu(kind).await }).await;
            this.update(cx, |this, cx| {
                if let Ok(menu) = &menu
                    && let Some(root) = menu["root_node_id"].as_i64()
                {
                    this.path = vec![root];
                }
                this.menu = Some(menu.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            session,
            reported,
            menu: None,
            path: Vec::new(),
            picked: HashMap::new(),
            texts: HashMap::new(),
            sending: false,
        }
    }

    fn node(&self, id: i64) -> Option<&Value> {
        let menu = self.menu.as_ref()?.as_ref().ok()?;
        Some(&menu["nodes"][id.to_string()]).filter(|n| !n.is_null())
    }

    fn go(&mut self, node: i64, cx: &mut Context<Self>) {
        self.path.push(node);
        // Some answers are the report: reaching them sends it.
        if self.node(node).is_some_and(|n| n["is_auto_submit"] == true) {
            self.submit(cx);
        }
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.path.len() > 1 {
            self.path.pop();
            cx.notify();
        }
    }

    /// Sends the report, then shows Discord's thanks (or its failure);
    /// an automatically sent one keeps its page on success.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(menu)) = &self.menu else {
            return;
        };
        let automatic = self
            .path
            .last()
            .and_then(|id| self.node(*id))
            .is_some_and(|n| n["is_auto_submit"] == true);
        let mut elements: HashMap<String, Vec<String>> = self.picked.clone();
        for (name, input) in &self.texts {
            let text = input.read(cx).value().trim().to_owned();
            if !text.is_empty() {
                elements.insert(name.clone(), vec![text]);
            }
        }
        let mut report = serde_json::json!({
            "version": menu["version"],
            "variant": menu["variant"],
            "name": menu["name"],
            "language": menu["language"].as_str().unwrap_or("en"),
            "breadcrumbs": self.path,
            "elements": elements,
        });
        match self.reported {
            Reported::Message { channel, message } => {
                report["channel_id"] = channel.to_string().into();
                report["message_id"] = message.to_string().into();
            }
            Reported::User(user) => report["reported_user_id"] = user.to_string().into(),
        }
        let success = menu["success_node_id"].as_i64().filter(|_| !automatic);
        let fail = menu["fail_node_id"].as_i64();
        let kind = self.reported.kind();
        let client = self.session.read(cx).client.clone();
        self.sending = true;
        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move { client.submit_report(kind, report).await }).await;
            this.update(cx, |this, cx| {
                this.sending = false;
                if let Err(err) = &sent {
                    tracing::warn!("couldn't send the report: {err}");
                }
                match if sent.is_ok() { success } else { fail } {
                    Some(node) => {
                        this.path.push(node);
                    }
                    None if automatic && sent.is_ok() => {}
                    None => {
                        let notice = if sent.is_ok() {
                            "Report sent"
                        } else {
                            "Couldn't send the report"
                        };
                        this.session
                            .update(cx, |_, cx| cx.emit(SessionEvent::Notice(notice.into())));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_element(
        &mut self,
        element: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = palette();
        let name = element["name"].as_str().unwrap_or_default().to_owned();
        let data = &element["data"];
        let small = |text: &str| {
            div()
                .text_sm()
                .text_color(palette.text_muted)
                .child(text.to_owned())
        };
        Some(match element["type"].as_str()? {
            "checkbox" => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(data.as_array()?.iter().filter_map(|option| {
                    let value = option[0].as_str()?.to_owned();
                    let label = option[1].as_str()?.to_owned();
                    let about = option[2].as_str().map(str::to_owned);
                    let ticked = self.picked.get(&name).is_some_and(|p| p.contains(&value));
                    let name = name.clone();
                    Some(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Checkbox::new(SharedString::from(format!("report-{name}-{value}")))
                                    .checked(ticked)
                                    .on_click(cx.listener(move |this, ticked: &bool, _, cx| {
                                        let picked = this.picked.entry(name.clone()).or_default();
                                        picked.retain(|v| *v != value);
                                        if *ticked {
                                            picked.push(value.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child(div().text_sm().child(label))
                                    .children(about.map(|a| small(&a))),
                            ),
                    )
                }))
                .into_any_element(),
            "dropdown" => {
                let chosen = self.picked.get(&name).and_then(|p| p.first()).cloned();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(data["title"].as_str().map(small))
                    .child(div().flex().flex_wrap().gap_1().children(
                        data["options"].as_array()?.iter().filter_map(|option| {
                            let value = option["value"].as_str()?.to_owned();
                            let label = option["label"].as_str()?.to_owned();
                            let selected = chosen.as_deref() == Some(value.as_str());
                            let name = name.clone();
                            Some(
                                Button::new(SharedString::from(format!("report-{name}-{value}")))
                                    .small()
                                    .label(label)
                                    .map(|b| if selected { b.primary() } else { b.secondary() })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.picked.insert(name.clone(), vec![value.clone()]);
                                        cx.notify();
                                    })),
                            )
                        }),
                    ))
                    .into_any_element()
            }
            "free_text" => {
                let placeholder = data["placeholder"].as_str().unwrap_or_default().to_owned();
                let input = self
                    .texts
                    .entry(name)
                    .or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
                    })
                    .clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(
                        data["title"]
                            .as_str()
                            .map(|t| div().text_sm().child(t.to_owned())),
                    )
                    .children(data["subtitle"].as_str().map(small))
                    .child(Input::new(&input))
                    .into_any_element()
            }
            "text" => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(
                    data["header"]
                        .as_str()
                        .map(|h| div().font_weight(FontWeight::SEMIBOLD).child(h.to_owned())),
                )
                .children(data["body"].as_str().map(small))
                .into_any_element(),
            "text_line_resource" => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(
                    data["title"]
                        .as_str()
                        .map(|h| div().font_weight(FontWeight::SEMIBOLD).child(h.to_owned())),
                )
                .children(data["body"].as_str().map(small))
                .children(
                    data["sms"]
                        .as_str()
                        .map(|sms| div().text_sm().child(format!("Text {sms}"))),
                )
                .into_any_element(),
            "external_link" => {
                let url = data["url"].as_str()?.to_owned();
                let label = data["link_text"].as_str().unwrap_or(&url).to_owned();
                div()
                    .id(SharedString::from(format!("report-link-{name}")))
                    .text_sm()
                    .text_color(palette.link)
                    .cursor_pointer()
                    .child(label)
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element()
            }
            "breadcrumbs" => {
                let trail: Vec<String> = self
                    .path
                    .iter()
                    .skip(1)
                    .filter_map(|id| self.node(*id)?["header"].as_str().map(str::to_owned))
                    .collect();
                if trail.is_empty() {
                    return None;
                }
                small(&trail.join(" › ")).into_any_element()
            }
            _ => return None,
        })
    }
}

impl Render for ReportFlow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let node = match &self.menu {
            None => return div().text_sm().child("Loading…"),
            Some(Err(err)) => {
                return div()
                    .text_sm()
                    .text_color(palette.danger)
                    .child(format!("Couldn't load the report form: {err}"));
            }
            Some(Ok(_)) => self.path.last().and_then(|id| self.node(*id)).cloned(),
        };
        let Some(node) = node else {
            return div().text_sm().child("This report form is empty.");
        };
        let elements: Vec<AnyElement> = node["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| self.render_element(e, window, cx))
            .collect();
        let children = node["children"].as_array().cloned().unwrap_or_default();
        let button = node["button"]["type"].as_str().map(str::to_owned);
        let target = node["button"]["target"].as_i64();
        let can_go_back = self.path.len() > 1 && !matches!(button.as_deref(), Some("done"));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(node["header"].as_str().map(|h| {
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(h.to_owned())
            }))
            .children(node["subheader"].as_str().map(|s| {
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child(s.to_owned())
            }))
            .children(
                node["info"]
                    .as_str()
                    .map(|s| div().text_sm().text_color(palette.idle).child(s.to_owned())),
            )
            .children(elements)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(children.iter().filter_map(|child| {
                        let label = child[0].as_str()?.to_owned();
                        let target = child[1].as_i64()?;
                        Some(
                            div()
                                .id(SharedString::from(format!("report-child-{target}")))
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(palette.panel)
                                .cursor_pointer()
                                .hover(|s| s.bg(palette.hover))
                                .text_sm()
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| this.go(target, cx))),
                        )
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().when(can_go_back, |s| {
                        s.child(
                            Button::new("report-back")
                                .ghost()
                                .label("Back")
                                .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                        )
                    }))
                    .children(button.and_then(|kind| {
                        let button = Button::new("report-button").primary();
                        Some(match kind.as_str() {
                            "next" => {
                                button
                                    .label("Next")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(target) = target {
                                            this.go(target, cx);
                                        }
                                    }))
                            }
                            "submit" => button
                                .label(if self.sending {
                                    "Sending…"
                                } else {
                                    "Submit Report"
                                })
                                .danger()
                                .loading(self.sending)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.sending {
                                        this.submit(cx);
                                    }
                                })),
                            "done" | "cancel" => button
                                .label(if kind == "done" { "Done" } else { "Cancel" })
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                            _ => return None,
                        })
                    })),
            )
    }
}
