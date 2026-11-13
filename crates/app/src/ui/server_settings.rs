//! Server Settings: the server's name and icon, roles and their
//! permissions, emoji, invites and bans. Each page needs the permission
//! Discord asks for it.

use crabcord_api::models::{GuildBan, Invite};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::Value;

use super::server_pages::{self, EventDraft, OnAction, PageAction};

mod more;
use crate::session::{Session, on_tokio};
use crate::settings::AppSettings;
use crate::theme::{hex, palette};

pub enum ServerSettingsEvent {
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Overview,
    Roles,
    Emoji,
    Invites,
    Bans,
    AuditLog,
    AutoMod,
    Webhooks,
    Integrations,
    Events,
    WelcomeScreen,
    Members,
    Stickers,
    Soundboard,
    Onboarding,
    Safety,
    Boost,
    Vanity,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Roles => "Roles",
            Self::Emoji => "Emoji",
            Self::Invites => "Invites",
            Self::Bans => "Bans",
            Self::AuditLog => "Audit Log",
            Self::AutoMod => "AutoMod",
            Self::Webhooks => "Webhooks",
            Self::Integrations => "Integrations",
            Self::Events => "Events",
            Self::WelcomeScreen => "Welcome Screen",
            Self::Members => "Members",
            Self::Stickers => "Stickers",
            Self::Soundboard => "Soundboard",
            Self::Onboarding => "Onboarding",
            Self::Safety => "Safety Setup",
            Self::Boost => "Server Boost",
            Self::Vanity => "Vanity URL",
        }
    }

    /// What Discord requires to open the page.
    fn permission(self) -> Permissions {
        match self {
            Self::Overview | Self::Invites => Permissions::MANAGE_GUILD,
            Self::Roles => Permissions::MANAGE_ROLES,
            Self::Emoji => Permissions::MANAGE_EXPRESSIONS,
            Self::Bans => Permissions::BAN_MEMBERS,
            Self::AuditLog => Permissions::VIEW_AUDIT_LOG,
            Self::AutoMod | Self::Integrations | Self::WelcomeScreen => Permissions::MANAGE_GUILD,
            Self::Webhooks => Permissions::MANAGE_WEBHOOKS,
            Self::Events => Permissions::MANAGE_EVENTS,
            Self::Members => Permissions::KICK_MEMBERS,
            Self::Stickers | Self::Soundboard => Permissions::MANAGE_EXPRESSIONS,
            Self::Onboarding | Self::Safety | Self::Boost | Self::Vanity => {
                Permissions::MANAGE_GUILD
            }
        }
    }
}

const SECTIONS: [Section; 18] = [
    Section::Overview,
    Section::Roles,
    Section::Emoji,
    Section::Stickers,
    Section::Soundboard,
    Section::Members,
    Section::Safety,
    Section::Onboarding,
    Section::Boost,
    Section::Vanity,
    Section::WelcomeScreen,
    Section::Integrations,
    Section::Webhooks,
    Section::Events,
    Section::AutoMod,
    Section::AuditLog,
    Section::Invites,
    Section::Bans,
];

/// A role being edited: its fields as they'll be saved.
struct RoleDraft {
    id: Snowflake,
    name: Entity<InputState>,
    color: Entity<InputState>,
    hoist: bool,
    mentionable: bool,
    permissions: Permissions,
}

/// A list fetched when its page opens.
enum Loaded<T> {
    Loading,
    Ready(Vec<T>),
    Failed(String),
}

pub struct ServerSettingsView {
    session: Entity<Session>,
    guild: Snowflake,
    section: Section,
    name: Entity<InputState>,
    role: Option<RoleDraft>,
    invites: Option<Loaded<Invite>>,
    bans: Option<Loaded<GuildBan>>,
    /// What the other pages fetched; absent until opened, None while loading.
    pages: HashMap<Section, Option<Result<Value, String>>>,
    event_draft: EventDraft,
    welcome_description: Entity<InputState>,
    /// Whether the welcome description has been filled in from Discord.
    welcome_filled: bool,
    member_search: Entity<InputState>,
    vanity_code: Entity<InputState>,
    /// Whether the vanity code has been filled in from Discord.
    vanity_filled: bool,
    focus_handle: FocusHandle,
    _session: Subscription,
}

impl EventEmitter<ServerSettingsEvent> for ServerSettingsView {}

impl ServerSettingsView {
    pub fn new(
        session: Entity<Session>,
        guild: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = session
            .read(cx)
            .store
            .guilds
            .get(&guild)
            .map(|g| g.properties.name.clone())
            .unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let event_draft = EventDraft::new(window, cx);
        let welcome_description =
            cx.new(|cx| InputState::new(window, cx).placeholder("What's this server about?"));
        let mut this = Self {
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            guild,
            section: Section::Overview,
            name,
            role: None,
            invites: None,
            bans: None,
            pages: HashMap::new(),
            event_draft,
            welcome_description,
            welcome_filled: false,
            member_search: cx.new(|cx| InputState::new(window, cx).placeholder("Search members")),
            vanity_code: cx.new(|cx| InputState::new(window, cx).placeholder("your-server")),
            vanity_filled: false,
            focus_handle,
        };
        // Through `open`, so a first page that loads its data (Invites or
        // Bans, for those who may only manage those) starts loading.
        if let Some(&first) = this.sections(cx).first() {
            this.open(first, cx);
        }
        this
    }

    fn sections(&self, cx: &App) -> Vec<Section> {
        let store = &self.session.read(cx).store;
        let permissions = store.guild_permissions(self.guild);
        let features = store
            .guilds
            .get(&self.guild)
            .map(|g| g.properties.features.clone())
            .unwrap_or_default();
        let has = |feature: &str| features.iter().any(|f| f == feature);
        SECTIONS
            .into_iter()
            .filter(|s| permissions.contains(s.permission()))
            .filter(|s| match s {
                Section::Onboarding => has("COMMUNITY"),
                Section::Vanity => has("VANITY_URL"),
                _ => true,
            })
            .collect()
    }

    fn open(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        match section {
            Section::Invites if self.invites.is_none() => self.load_invites(cx),
            Section::Bans if self.bans.is_none() => self.load_bans(cx),
            Section::Overview
            | Section::Roles
            | Section::Emoji
            | Section::Invites
            | Section::Bans
            | Section::Members
            | Section::Stickers
            | Section::Soundboard
            | Section::Safety
            | Section::Boost => {}
            page if !self.pages.contains_key(&page) => self.load_page(page, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Fetches one of the pages in `server_pages`.
    fn load_page(&mut self, section: Section, cx: &mut Context<Self>) {
        self.pages.insert(section, None);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let list = |items: Vec<Value>| Value::Array(items);
                match section {
                    Section::AuditLog => client.audit_log(guild).await,
                    Section::AutoMod => client.automod_rules(guild).await.map(list),
                    Section::Webhooks => client.guild_webhooks(guild).await.map(list),
                    Section::Integrations => client.guild_integrations(guild).await.map(list),
                    Section::Events => client.scheduled_events(guild).await.map(list),
                    Section::Onboarding => client.onboarding(guild).await,
                    Section::Vanity => client.vanity_url(guild).await,
                    _ => client.welcome_screen(guild).await,
                }
            })
            .await;
            this.update(cx, |this, cx| {
                this.pages
                    .insert(section, Some(result.map_err(|e| e.to_string())));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Carries out a page's action, then reloads the page.
    fn act(&mut self, action: PageAction, cx: &mut Context<Self>) {
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        let section = self.section;
        let welcome = match &action {
            PageAction::SetWelcomeEnabled(_) | PageAction::SaveWelcome => {
                let current = self
                    .pages
                    .get(&Section::WelcomeScreen)
                    .and_then(|p| p.as_ref())
                    .and_then(|p| p.as_ref().ok())
                    .cloned()
                    .unwrap_or_default();
                let enabled = match action {
                    PageAction::SetWelcomeEnabled(on) => on,
                    _ => current["enabled"].as_bool().unwrap_or(false),
                };
                Some(serde_json::json!({
                    "description": self.welcome_description.read(cx).value().to_string(),
                    "welcome_channels": current["welcome_channels"].clone(),
                    "enabled": enabled,
                }))
            }
            _ => None,
        };
        let event = match action {
            PageAction::CreateEvent => self.event_draft.request(cx),
            _ => None,
        };
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                match action {
                    PageAction::SetRuleEnabled(rule, on) => {
                        client.set_automod_rule_enabled(guild, rule, on).await
                    }
                    PageAction::DeleteRule(rule) => client.delete_automod_rule(guild, rule).await,
                    PageAction::CreateWebhook(channel) => client.create_webhook(channel).await,
                    PageAction::DeleteWebhook(hook) => client.delete_webhook(hook).await,
                    PageAction::RemoveIntegration(id) => client.delete_integration(guild, id).await,
                    PageAction::DeleteEvent(id) => client.delete_scheduled_event(guild, id).await,
                    PageAction::CreateEvent => match event {
                        Some(event) => client.create_scheduled_event(guild, event).await,
                        None => Ok(()),
                    },
                    PageAction::SetWelcomeEnabled(_) | PageAction::SaveWelcome => match welcome {
                        Some(screen) => client.update_welcome_screen(guild, screen).await,
                        None => Ok(()),
                    },
                }
            })
            .await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.session.update(cx, |_, cx| {
                        cx.emit(crate::session::SessionEvent::Error(err.to_string().into()));
                    });
                }
                this.load_page(section, cx);
            })
            .ok();
        })
        .detach();
    }

    /// One of the `server_pages` pages, once loaded.
    fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = palette();
        let Some(Some(page)) = self.pages.get(&self.section) else {
            return div()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element();
        };
        let page = match page {
            Ok(page) => page.clone(),
            Err(err) => {
                return div()
                    .text_color(palette.danger)
                    .child(err.clone())
                    .into_any_element();
            }
        };
        let this = cx.weak_entity();
        let on_action: OnAction = Rc::new(move |action, cx| {
            this.update(cx, |this, cx| this.act(action, cx)).ok();
        });
        match self.section {
            Section::AuditLog => server_pages::audit_log(&page),
            Section::AutoMod => server_pages::automod(&page, &on_action),
            Section::Webhooks => {
                let store = &self.session.read(cx).store;
                server_pages::webhooks(&page, store, self.guild, &on_action)
            }
            Section::Integrations => server_pages::integrations(&page, &on_action),
            Section::Events => server_pages::events(&page, &self.event_draft, &on_action, cx),
            Section::Onboarding => self.render_onboarding(&page, cx),
            Section::Vanity => self.render_vanity(&page, window, cx),
            _ => {
                if !self.welcome_filled {
                    self.welcome_filled = true;
                    let text = page["description"].as_str().unwrap_or_default().to_owned();
                    self.welcome_description
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                }
                server_pages::welcome_screen(&page, &self.welcome_description, &on_action)
            }
        }
    }

    fn load_invites(&mut self, cx: &mut Context<Self>) {
        self.invites = Some(Loaded::Loading);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.guild_invites(guild).await }).await;
            this.update(cx, |this, cx| {
                this.invites = Some(match result {
                    Ok(invites) => Loaded::Ready(invites),
                    Err(err) => Loaded::Failed(err.to_string()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_bans(&mut self, cx: &mut Context<Self>) {
        self.bans = Some(Loaded::Loading);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.guild_bans(guild).await }).await;
            this.update(cx, |this, cx| {
                this.bans = Some(match result {
                    Ok(bans) => Loaded::Ready(bans),
                    Err(err) => Loaded::Failed(err.to_string()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a server change, refreshing `then` when it succeeds.
    fn change<Fut>(
        &mut self,
        cx: &mut Context<Self>,
        request: impl FnOnce(crabcord_api::Client) -> Fut + Send + 'static,
    ) where
        Fut: std::future::Future<Output = crabcord_api::Result<()>> + Send + 'static,
    {
        let client = self.session.read(cx).client.clone();
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { request(client).await }).await;
            this.update(cx, |this, cx| {
                match result {
                    // Invites and bans aren't pushed over the gateway.
                    Ok(()) => match this.section {
                        Section::Invites => this.load_invites(cx),
                        Section::Bans => this.load_bans(cx),
                        // Pages fetched when opened show what was changed.
                        section if this.pages.contains_key(&section) => {
                            this.load_page(section, cx);
                        }
                        _ => {}
                    },
                    Err(err) => session.update(cx, |_, cx| {
                        cx.emit(crate::session::SessionEvent::Error(err.to_string().into()));
                    }),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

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
        let name = cx.new(|cx| InputState::new(window, cx).default_value(found.name.clone()));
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

    fn render_nav(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let name = self
            .session
            .read(cx)
            .store
            .guilds
            .get(&self.guild)
            .map(|g| g.properties.name.to_uppercase())
            .unwrap_or_default();
        div()
            .w(px(218.))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(name),
            )
            .children(self.sections(cx).into_iter().map(|section| {
                let selected = section == self.section;
                div()
                    .id(section.label())
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(if selected {
                        palette.text
                    } else {
                        palette.text_muted
                    })
                    .when(selected, |s| s.bg(palette.selected))
                    .hover(|s| s.bg(palette.hover).text_color(palette.text))
                    .child(section.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.open(section, cx)))
            }))
    }

    fn render_overview(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(field_label("SERVER NAME"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(320.)).child(Input::new(&self.name)))
                    .child(
                        Button::new("save-name")
                            .primary()
                            .label("Save")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let name = this.name.read(cx).value().trim().to_owned();
                                if name.is_empty() {
                                    return;
                                }
                                this.change(cx, move |client| async move {
                                    client
                                        .update_guild(guild, serde_json::json!({ "name": name }))
                                        .await
                                });
                            })),
                    ),
            )
            .child(field_label("SERVER ICON"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child("PNG, JPEG or GIF, at least 128×128."),
                    )
                    .child(
                        Button::new("upload-icon")
                            .secondary()
                            .label("Upload Image")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick_image(cx, move |this, image, _, cx| {
                                    this.change(cx, move |client| async move {
                                        client
                                            .update_guild(
                                                guild,
                                                serde_json::json!({ "icon": image }),
                                            )
                                            .await
                                    });
                                });
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Asks for an image file and hands it over as a data URI, with the
    /// file's name.
    fn pick_image(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, String, String, &mut Context<Self>) + 'static,
    ) {
        let picked = super::pick_image(cx);
        cx.spawn(async move |this, cx| {
            if let Some((image, name)) = picked.await {
                this.update(cx, |this, cx| then(this, image, name, cx)).ok();
            }
        })
        .detach();
    }

    fn render_roles(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let mut roles: Vec<_> = store
            .guilds
            .get(&guild)
            .into_iter()
            .flat_map(|g| g.roles.values())
            .filter(|r| r.id != guild)
            .cloned()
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
                            if let Ok(role) = created {
                                this.update_in(cx, |this, window, cx| {
                                    this.edit_role(role.id, window, cx);
                                })
                                .ok();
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
                                    window.open_alert_dialog(cx, move |dialog, _, _| {
                                        let view = view.clone();
                                        dialog
                                            .title("Delete Role")
                                            .description("This can't be undone.")
                                            .ok_text("Delete")
                                            .ok_variant(ButtonVariant::Danger)
                                            .show_cancel(true)
                                            .on_ok(move |_, _, cx| {
                                                view.update(cx, |this, cx| {
                                                    this.role = None;
                                                    this.change(cx, move |client| async move {
                                                        client.delete_role(guild, role).await
                                                    });
                                                })
                                                .ok();
                                                true
                                            })
                                    });
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_emoji(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let emojis = store
            .guilds
            .get(&guild)
            .map(|g| g.emojis.clone())
            .unwrap_or_default();
        div()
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
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(format!("{} emoji", emojis.len())),
                    )
                    .child(
                        Button::new("upload-emoji")
                            .primary()
                            .label("Upload Emoji")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick_image(cx, move |this, image, name, cx| {
                                    let name: String = name
                                        .chars()
                                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                                        .take(32)
                                        .collect();
                                    let name = if name.len() < 2 {
                                        "emoji".to_owned()
                                    } else {
                                        name
                                    };
                                    this.change(cx, move |client| async move {
                                        client.create_emoji(guild, &name, &image).await
                                    });
                                });
                            })),
                    ),
            )
            .children(emojis.into_iter().filter_map(|emoji| {
                let id = emoji.id?;
                let name = emoji.name.clone().unwrap_or_default();
                Some(
                    div()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(palette.divider)
                        .child(img(crabcord_api::cdn::emoji(id, emoji.animated, 64)).size(px(32.)))
                        .child(div().flex_1().child(format!(":{name}:")))
                        .child(
                            Button::new(ElementId::Name(format!("delete-emoji-{id}").into()))
                                .ghost()
                                .small()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(cx, move |client| async move {
                                        client.delete_emoji(guild, id).await
                                    });
                                })),
                        ),
                )
            }))
            .into_any_element()
    }

    fn render_invites(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let invites = match &self.invites {
            None | Some(Loaded::Loading) => return status("Loading invites…"),
            Some(Loaded::Failed(err)) => return status(err.clone()),
            Some(Loaded::Ready(invites)) if invites.is_empty() => {
                return status("No invites yet.");
            }
            Some(Loaded::Ready(invites)) => invites,
        };
        let hidden = AppSettings::get(cx).hide_invite_links();
        div()
            .flex()
            .flex_col()
            .children(invites.iter().map(|invite| {
                let code = invite.code.clone();
                let shown = if hidden {
                    "••••••••".into()
                } else {
                    code.clone()
                };
                let inviter = invite
                    .inviter
                    .as_ref()
                    .map(|u| u.display_name().to_owned())
                    .unwrap_or_default();
                let uses = match invite.max_uses.filter(|m| *m > 0) {
                    Some(max) => format!("{}/{max} uses", invite.uses.unwrap_or(0)),
                    None => format!("{} uses", invite.uses.unwrap_or(0)),
                };
                let channel = invite
                    .channel
                    .as_ref()
                    .and_then(|c| c.name.clone())
                    .map(|n| format!("#{n}"))
                    .unwrap_or_default();
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_4()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(div().w(px(140.)).child(shown))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(format!("{inviter} · {channel} · {uses}")),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("revoke-{code}").into()))
                            .danger()
                            .small()
                            .label("Revoke")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let code = code.clone();
                                this.change(cx, move |client| async move {
                                    client.revoke_invite(&code).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }

    fn render_bans(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let bans = match &self.bans {
            None | Some(Loaded::Loading) => return status("Loading bans…"),
            Some(Loaded::Failed(err)) => return status(err.clone()),
            Some(Loaded::Ready(bans)) if bans.is_empty() => return status("Nobody is banned."),
            Some(Loaded::Ready(bans)) => bans,
        };
        div()
            .flex()
            .flex_col()
            .children(bans.iter().map(|ban| {
                let user = ban.user.id;
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(super::avatar::avatar(
                        ban.user.avatar_url(64),
                        px(32.),
                        None,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(ban.user.display_name().to_owned())
                            .children(ban.reason.clone().map(|reason| {
                                div().text_sm().text_color(palette.text_muted).child(reason)
                            })),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("unban-{user}").into()))
                            .secondary()
                            .small()
                            .label("Revoke Ban")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(cx, move |client| async move {
                                    client.unban(guild, user).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }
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

fn field_label(text: &'static str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette().text_muted)
        .child(text)
}

fn status(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_color(palette().text_muted)
        .child(text.into())
        .into_any_element()
}

impl Focusable for ServerSettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ServerSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let content = match self.section {
            Section::Overview => self.render_overview(cx),
            Section::Roles => self.render_roles(cx),
            Section::Emoji => self.render_emoji(cx),
            Section::Invites => self.render_invites(cx),
            Section::Bans => self.render_bans(cx),
            Section::Members => self.render_members(cx),
            Section::Stickers => self.render_stickers(cx),
            Section::Soundboard => self.render_soundboard(cx),
            Section::Safety => self.render_safety(cx),
            Section::Boost => self.render_boost(cx),
            _ => self.render_page(window, cx),
        };
        div()
            .size_full()
            .flex()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(ServerSettingsEvent::Close);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .bg(palette.sidebar)
                    .flex()
                    .justify_end()
                    .pt_16()
                    .pr_2()
                    .child(self.render_nav(cx)),
            )
            .child(
                div()
                    .id("server-settings-content")
                    .flex_1()
                    .min_w(px(560.))
                    .h_full()
                    .bg(palette.chat)
                    .overflow_y_scroll()
                    .pt_16()
                    .px_10()
                    .pb_10()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(740.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.section.label()),
                            )
                            .child(content),
                    )
                    .child(
                        div()
                            .id("close-server-settings")
                            .flex_none()
                            .size(px(36.))
                            .rounded_full()
                            .border_2()
                            .border_color(palette.text_faint)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text).border_color(palette.text))
                            .child(Icon::new(IconName::Close).size_4())
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(ServerSettingsEvent::Close)),
                            ),
                    ),
            )
    }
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
