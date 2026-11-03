//! Interactions a user sends to an app: using a message component and
//! submitting a modal, shaped exactly as the web client sends them.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::Snowflake;

/// `POST /interactions` types.
mod kind {
    pub const MESSAGE_COMPONENT: u8 = 3;
    pub const MODAL_SUBMIT: u8 = 5;
}

/// Where an interaction happens and who it goes to.
#[derive(Debug, Clone, Copy)]
pub struct InteractionTarget<'a> {
    pub application_id: Snowflake,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    /// The gateway session, which Discord sends the result back on.
    pub session_id: &'a str,
    /// Matches the gateway's INTERACTION_* events to this request.
    pub nonce: Snowflake,
}

/// A button press or menu choice on a message.
#[derive(Debug, Clone)]
pub struct ComponentUse {
    pub component_type: u64,
    pub custom_id: String,
    /// The options picked, for select menus.
    pub values: Option<Vec<String>>,
}

/// The body for using a component on `message_id`.
pub fn component_interaction(
    target: InteractionTarget<'_>,
    message_id: Snowflake,
    message_flags: u64,
    used: &ComponentUse,
) -> Value {
    let mut data = json!({
        "component_type": used.component_type,
        "custom_id": used.custom_id,
    });
    if let Some(values) = &used.values {
        data["type"] = used.component_type.into();
        data["values"] = values.clone().into();
    }
    json!({
        "type": kind::MESSAGE_COMPONENT,
        "nonce": target.nonce.to_string(),
        "guild_id": target.guild_id.map(|g| g.to_string()),
        "channel_id": target.channel_id.to_string(),
        "message_flags": message_flags,
        "message_id": message_id.to_string(),
        "application_id": target.application_id.to_string(),
        "session_id": target.session_id,
        "data": data,
    })
}

/// The body for submitting modal `modal_id`. `components` mirrors the
/// modal's layout with each input's `value` filled in.
pub fn modal_submit(
    target: InteractionTarget<'_>,
    modal_id: Snowflake,
    custom_id: &str,
    components: Vec<Value>,
) -> Value {
    json!({
        "type": kind::MODAL_SUBMIT,
        "application_id": target.application_id.to_string(),
        "channel_id": target.channel_id.to_string(),
        "guild_id": target.guild_id.map(|g| g.to_string()),
        "data": {
            "id": modal_id.to_string(),
            "custom_id": custom_id,
            "components": components,
        },
        "session_id": target.session_id,
        "nonce": target.nonce.to_string(),
    })
}

/// A modal component as submitted: its layout, with each text input's
/// `value` filled in from `values` by custom ID.
pub fn modal_answer(component: &Value, values: &HashMap<String, String>) -> Value {
    const ACTION_ROW: u64 = 1;
    const TEXT_INPUT: u64 = 4;
    const TEXT_DISPLAY: u64 = 10;
    const LABEL: u64 = 18;
    let kind = component["type"].as_u64().unwrap_or_default();
    match kind {
        ACTION_ROW => json!({
            "type": kind,
            "components": component["components"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| modal_answer(c, values))
                .collect::<Vec<_>>(),
        }),
        LABEL => json!({
            "type": kind,
            "component": modal_answer(&component["component"], values),
        }),
        TEXT_INPUT => {
            let id = component["custom_id"].as_str().unwrap_or_default();
            json!({ "type": kind, "custom_id": id, "value": values.get(id) })
        }
        TEXT_DISPLAY => json!({ "type": kind }),
        _ => json!({ "type": kind, "custom_id": component["custom_id"] }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> InteractionTarget<'static> {
        InteractionTarget {
            application_id: Snowflake(1),
            channel_id: Snowflake(2),
            guild_id: Some(Snowflake(3)),
            session_id: "abc",
            nonce: Snowflake(4),
        }
    }

    #[test]
    fn button_presses_carry_only_type_and_custom_id() {
        let used = ComponentUse {
            component_type: 2,
            custom_id: "go".into(),
            values: None,
        };
        let body = component_interaction(target(), Snowflake(5), 0, &used);
        assert_eq!(
            body["data"],
            json!({ "component_type": 2, "custom_id": "go" })
        );
    }

    #[test]
    fn menu_choices_send_their_values() {
        let used = ComponentUse {
            component_type: 3,
            custom_id: "pick".into(),
            values: Some(vec!["a".into()]),
        };
        let body = component_interaction(target(), Snowflake(5), 64, &used);
        assert_eq!(
            (
                body["type"].clone(),
                body["data"]["values"].clone(),
                body["message_flags"].clone()
            ),
            (json!(3), json!(["a"]), json!(64))
        );
    }

    #[test]
    fn modal_submissions_name_the_modal() {
        let body = modal_submit(target(), Snowflake(9), "form", vec![]);
        assert_eq!(
            (body["type"].clone(), body["data"]["id"].clone()),
            (json!(5), json!("9"))
        );
    }

    fn values() -> HashMap<String, String> {
        HashMap::from([("name".to_owned(), "Crab".to_owned())])
    }

    #[test]
    fn modal_answers_fill_inputs_inside_rows() {
        let row = json!({ "type": 1, "components": [{ "type": 4, "custom_id": "name" }] });
        let expected = json!({ "type": 1, "components": [{ "type": 4, "custom_id": "name", "value": "Crab" }] });
        assert_eq!(modal_answer(&row, &values()), expected);
    }

    #[test]
    fn modal_answers_leave_unfilled_labelled_inputs_null() {
        let label =
            json!({ "type": 18, "label": "Why", "component": { "type": 4, "custom_id": "why" } });
        let expected =
            json!({ "type": 18, "component": { "type": 4, "custom_id": "why", "value": null } });
        assert_eq!(modal_answer(&label, &values()), expected);
    }
}
