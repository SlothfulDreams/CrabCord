//! Forms apps show in answer to an interaction (INTERACTION_MODAL_CREATE):
//! text blocks and text inputs, submitted back to the app.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crabcord_gateway::InteractionModal;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::Session;
use crate::theme::palette;

mod kind {
    pub const ACTION_ROW: u64 = 1;
    pub const TEXT_INPUT: u64 = 4;
    pub const TEXT_DISPLAY: u64 = 10;
    pub const LABEL: u64 = 18;
}

/// Text input style 2 is a multi-line paragraph.
const PARAGRAPH: u64 = 2;

enum Editor {
    Short(Entity<InputState>),
    Paragraph(Entity<TextareaState>),
}

impl Editor {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::Short(state) => state.read(cx).value().to_string(),
            Self::Paragraph(state) => state.read(cx).value().to_string(),
        }
    }
}

struct Field {
    custom_id: String,
    label: String,
    required: bool,
    editor: Editor,
}

/// What the form shows, top to bottom.
enum Part {
    Text(String),
    Field(usize),
}

pub fn open_app_modal(
    session: Entity<Session>,
    modal: Arc<InteractionModal>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut fields = Vec::new();
    let mut parts = Vec::new();
    for component in &modal.components {
        collect(component, None, &mut fields, &mut parts, window, cx);
    }
    let fields = Rc::new(fields);
    let parts = Rc::new(parts);
    let focus_once = Rc::new(Cell::new(true));
    window.open_dialog(cx, move |dialog, window, cx| {
        let palette = palette();
        if focus_once.replace(false)
            && let Some(field) = fields.first()
        {
            match &field.editor {
                Editor::Short(state) => state.read(cx).focus_handle(cx).focus(window, cx),
                Editor::Paragraph(state) => state.read(cx).focus_handle(cx).focus(window, cx),
            }
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .children(parts.iter().map(|part| {
                match part {
                    Part::Text(text) => div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(text.clone())
                        .into_any_element(),
                    Part::Field(index) => {
                        let field = &fields[*index];
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_muted)
                                    .child(field.label.to_uppercase())
                                    .when(field.required, |s| {
                                        s.child(div().text_color(palette.danger).child(" *"))
                                    }),
                            )
                            .child(match &field.editor {
                                Editor::Short(state) => Input::new(state).into_any_element(),
                                Editor::Paragraph(state) => Textarea::new(state).into_any_element(),
                            })
                            .into_any_element()
                    }
                }
            }));
        let (session, modal, fields) = (session.clone(), modal.clone(), fields.clone());
        let ready = fields
            .iter()
            .all(|f| !f.required || !f.editor.value(cx).trim().is_empty());
        dialog
            .title(modal.title.clone())
            .w(px(440.))
            .child(body)
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("modal-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("modal-submit")
                            .primary()
                            .label("Submit")
                            .disabled(!ready)
                            .on_click(move |_, window, cx| {
                                let values: HashMap<String, String> = fields
                                    .iter()
                                    .map(|f| (f.custom_id.clone(), f.editor.value(cx)))
                                    .collect();
                                session.update(cx, |s, cx| s.submit_modal(&modal, &values, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// Walks the modal's layout, making an editor for each text input.
fn collect(
    component: &Value,
    label: Option<(&str, Option<&str>)>,
    fields: &mut Vec<Field>,
    parts: &mut Vec<Part>,
    window: &mut Window,
    cx: &mut App,
) {
    match component["type"].as_u64() {
        Some(kind::ACTION_ROW) => {
            for child in component["components"].as_array().into_iter().flatten() {
                collect(child, None, fields, parts, window, cx);
            }
        }
        Some(kind::LABEL) => {
            let label = component["label"].as_str().unwrap_or_default();
            let description = component["description"].as_str();
            collect(
                &component["component"],
                Some((label, description)),
                fields,
                parts,
                window,
                cx,
            );
        }
        Some(kind::TEXT_DISPLAY) => {
            if let Some(text) = component["content"].as_str() {
                parts.push(Part::Text(text.to_owned()));
            }
        }
        Some(kind::TEXT_INPUT) => {
            let (label, description) =
                label.unwrap_or_else(|| (component["label"].as_str().unwrap_or_default(), None));
            if let Some(description) = description {
                parts.push(Part::Text(description.to_owned()));
            }
            let placeholder = component["placeholder"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let value = component["value"].as_str().unwrap_or_default().to_owned();
            let editor = if component["style"].as_u64() == Some(PARAGRAPH) {
                Editor::Paragraph(cx.new(|cx| {
                    let mut state = TextareaState::new(window, cx)
                        .auto_grow(3, 8)
                        .placeholder(placeholder);
                    state.set_value(value, window, cx);
                    state
                }))
            } else {
                Editor::Short(cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                }))
            };
            parts.push(Part::Field(fields.len()));
            fields.push(Field {
                custom_id: component["custom_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                label: label.to_owned(),
                required: component["required"].as_bool().unwrap_or(true),
                editor,
            });
        }
        _ => {}
    }
}
