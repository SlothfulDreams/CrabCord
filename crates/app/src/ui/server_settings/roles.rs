//! Server Settings → Roles: the list, and editing one role's name, colour and
//! permissions.

use crate::ui::field_label;
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ServerSettingsView;
use crate::session::on_tokio;
use crate::theme::{hex, palette};

impl ServerSettingsView {
    fn edit_role(&mut self, role: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let store = &self.session.read(cx).store;
        let Some(found) = store
            .guilds
            .get(&self.guild)
            .and_then(|g| g.roles.get(&role))
            .cloned()
        else {
            return;
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(found.name));
        let color = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("#000000")
                .default_value(if found.color == 0 {
                    String::new()
                } else {
                    format!("#{:06x}", found.color)
                })
        });
        self.role = Some(RoleDraft {
            id: role,
            name,
            color,
            hoist: found.hoist,
            mentionable: found.mentionable,
            permissions: found.permissions,
        });
        cx.notify();
    }

    fn save_role(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.role else {
            return;
        };
        let color = parse_color(&draft.color.read(cx).value());
        let fields = serde_json::json!({
            "name": draft.name.read(cx).value().trim(),
            "color": color,
            "hoist": draft.hoist,
            "mentionable": draft.mentionable,
            "permissions": draft.permissions.bits().to_string(),
        });
        let (guild, role) = (self.guild, draft.id);
        self.change(cx, move |client| async move {
            client.update_role(guild, role, fields).await
        });
    }

    pub(super) fn render_roles(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let mut roles: Vec<_> = store
            .guilds
            .get(&guild)
            .into_iter()
            .flat_map(|g| g.roles.values())
            .filter(|r| r.id != guild)
            .collect();
        roles.sort_by_key(|r| std::cmp::Reverse(r.position));
        let list = div()
            .w(px(220.))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                Button::new("create-role")
                    .primary()
                    .label("Create Role")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let client = this.session.read(cx).client.clone();
                        cx.spawn(async move |this, cx| {
                            let created =
                                on_tokio(async move { client.create_role(guild).await }).await;
                            match created {
                                Ok(role) => {
                                    this.update_in(cx, |this, window, cx| {
                                        this.edit_role(role.id, window, cx);
                                    })
                                    .ok();
                                }
                                Err(err) => tracing::warn!("couldn't create a role: {err}"),
                            }
                        })
                        .detach();
                    })),
            )
            .children(roles.iter().map(|role| {
                let id = role.id;
                let selected = self.role.as_ref().is_some_and(|r| r.id == id);
                div()
                    .id(ElementId::Integer(id.0))
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(palette.selected))
                    .hover(|s| s.bg(palette.hover))
                    .child(div().size(px(12.)).rounded_full().bg(if role.color == 0 {
                        palette.text_faint
                    } else {
                        hex(role.color)
                    }))
                    .child(div().flex_1().truncate().child(role.name.clone()))
                    .when(role.managed, |s| {
                        s.child(
                            Icon::new(IconName::ShieldCheck)
                                .size_3()
                                .text_color(palette.text_faint),
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.edit_role(id, window, cx)),
                    )
            }));
        div()
            .flex()
            .gap_6()
            .child(list)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(self.render_role_editor(cx)),
            )
            .into_any_element()
    }

    fn render_role_editor(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = palette();
        let draft = self.role.as_ref()?;
        let (guild, role) = (self.guild, draft.id);
        let toggle = |id: String,
                      label: String,
                      on: bool,
                      flip: fn(&mut RoleDraft, Permissions),
                      flag: Permissions| {
            div()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(palette.divider)
                .child(div().text_sm().child(label))
                .child(
                    Switch::new(SharedString::from(id))
                        .checked(on)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(draft) = this.role.as_mut() {
                                flip(draft, flag);
                            }
                            cx.notify();
                        })),
                )
        };
        let permissions = Permissions::all().iter_names().map(|(name, flag)| {
            toggle(
                format!("perm-{name}"),
                title_case(name),
                draft.permissions.contains(flag),
                |d, f| d.permissions.toggle(f),
                flag,
            )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(field_label("ROLE NAME"))
                .child(Input::new(&draft.name))
                .child(field_label("ROLE COLOUR"))
                .child(div().w(px(160.)).child(Input::new(&draft.color)))
                .child(toggle(
                    "role-hoist".into(),
                    "Display role members separately".into(),
                    draft.hoist,
                    |d, _| d.hoist = !d.hoist,
                    Permissions::empty(),
                ))
                .child(toggle(
                    "role-mentionable".into(),
                    "Allow anyone to @mention this role".into(),
                    draft.mentionable,
                    |d, _| d.mentionable = !d.mentionable,
                    Permissions::empty(),
                ))
                .child(field_label("PERMISSIONS"))
                .children(permissions)
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("save-role")
                                .primary()
                                .label("Save Changes")
                                .on_click(cx.listener(|this, _, _, cx| this.save_role(cx))),
                        )
                        .child(
                            Button::new("delete-role")
                                .danger()
                                .label("Delete Role")
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    let view = cx.weak_entity();
                                    crate::ui::confirm_danger(
                                        "Delete Role",
                                        "This can't be undone.",
                                        "Delete",
                                        move |cx| {
                                            view.update(cx, |this, cx| {
                                                this.role = None;
                                                this.change(cx, move |client| async move {
                                                    client.delete_role(guild, role).await
                                                });
                                            })
                                            .ok();
                                        },
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// A role being edited: its fields as they'll be saved.
pub(super) struct RoleDraft {
    id: Snowflake,
    name: Entity<InputState>,
    color: Entity<InputState>,
    hoist: bool,
    mentionable: bool,
    permissions: Permissions,
}

/// A colour typed as `#rrggbb` (or empty for none) as Discord's integer.
fn parse_color(text: &str) -> u32 {
    u32::from_str_radix(text.trim().trim_start_matches('#'), 16).unwrap_or(0) & 0xff_ffff
}

/// `MANAGE_CHANNELS` as "Manage Channels".
fn title_case(flag: &str) -> String {
    flag.split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_string() + &chars.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{parse_color, title_case};

    #[test]
    fn colours_parse_with_or_without_the_hash() {
        assert_eq!(
            (
                parse_color("#ff8800"),
                parse_color("00ff00"),
                parse_color("")
            ),
            (0xff8800, 0x00ff00, 0)
        );
    }

    #[test]
    fn permission_names_read_as_title_case() {
        assert_eq!(title_case("MANAGE_CHANNELS"), "Manage Channels");
    }
}
