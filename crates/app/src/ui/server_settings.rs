//! Server Settings: the window, its list of pages and the Overview page.
//! The other pages are in the modules below. Each needs the permission
//! Discord asks for it.

use std::collections::HashMap;
use std::rc::Rc;

use crabcord_api::models::{GuildBan, Invite};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::{Loading, field_label};
use crate::session::{Session, on_tokio};
use crate::theme::palette;

mod community;
mod expressions;
mod overview_extras;
mod pages;
mod people;
mod roles;

use pages::{EventDraft, OnAction, PageAction};
use people::Loaded;
use roles::RoleDraft;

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
    ServerTag,
    Template,
    CommunityOverview,
    Insights,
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
            Self::ServerTag => "Server Tag",
            Self::Template => "Server Template",
            Self::CommunityOverview => "Community Overview",
            Self::Insights => "Server Insights",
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
            Self::Onboarding
            | Self::Safety
            | Self::Boost
            | Self::Vanity
            | Self::ServerTag
            | Self::Template
            | Self::CommunityOverview
            | Self::Insights => Permissions::MANAGE_GUILD,
        }
    }
}

const SECTIONS: [Section; 22] = [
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
    Section::ServerTag,
    Section::CommunityOverview,
    Section::Insights,
    Section::Template,
    Section::WelcomeScreen,
    Section::Integrations,
    Section::Webhooks,
    Section::Events,
    Section::AutoMod,
    Section::AuditLog,
    Section::Invites,
    Section::Bans,
];

pub struct ServerSettingsView {
    session: Entity<Session>,
    guild: Snowflake,
    section: Section,
    name: Entity<InputState>,
    role: Option<RoleDraft>,
    invites: Option<Loaded<Invite>>,
    bans: Option<Loaded<GuildBan>>,
    /// What the other pages fetched; absent until opened, None while loading.
    /// Shared so rendering a page each frame doesn't copy what it fetched.
    pages: HashMap<Section, Loading<Rc<Value>>>,
    event_draft: EventDraft,
    welcome_description: Entity<InputState>,
    /// Whether the welcome description has been filled in from Discord.
    welcome_filled: bool,
    member_search: Entity<InputState>,
    vanity_code: Entity<InputState>,
    /// A new template's title and description.
    template: [Entity<InputState>; 2],
    /// Whether the vanity code has been filled in from Discord.
    vanity_filled: bool,
    /// The server tag's letters and badge colours, filled in from Discord
    /// once.
    tag: [Entity<InputState>; 3],
    tag_filled: bool,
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
            .map_or_default(|g| g.properties.name.clone());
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
            tag: [(); 3].map(|()| cx.new(|cx| InputState::new(window, cx))),
            template: [
                cx.new(|cx| InputState::new(window, cx).placeholder("Who is this for?")),
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder("What can people expect from it?")
                }),
            ],
            tag_filled: false,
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
        let guild = store.guilds.get(&self.guild);
        let has = |feature: &str| {
            guild.is_some_and(|g| g.properties.features.iter().any(|f| f == feature))
        };
        SECTIONS
            .into_iter()
            .filter(|s| permissions.contains(s.permission()))
            .filter(|s| match s {
                Section::Onboarding => has("COMMUNITY"),
                Section::Vanity => has("VANITY_URL"),
                Section::ServerTag => has("GUILD_TAGS"),
                Section::CommunityOverview | Section::Insights => has("COMMUNITY"),
                _ => true,
            })
            .collect()
    }

    /// Opens Events, where a new event is made.
    pub fn show_events(&mut self, cx: &mut Context<Self>) {
        self.open(Section::Events, cx);
        cx.notify();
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
            | Section::Boost
            | Section::CommunityOverview
            | Section::Insights => {}
            page if !self.pages.contains_key(&page) => self.load_page(page, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Fetches one of the pages in `pages`.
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
                    Section::ServerTag => client.guild_profile(guild).await,
                    Section::Template => client.guild_templates(guild).await,
                    _ => client.welcome_screen(guild).await,
                }
            })
            .await;
            this.update(cx, |this, cx| {
                this.pages.insert(
                    section,
                    Some(result.map(Rc::new).map_err(|e| e.to_string())),
                );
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

    /// One of the `pages` pages, once loaded.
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
            Section::AuditLog => pages::audit_log(&page),
            Section::AutoMod => pages::automod(&page, &on_action),
            Section::Webhooks => {
                let store = &self.session.read(cx).store;
                pages::webhooks(&page, store, self.guild, &on_action)
            }
            Section::Integrations => pages::integrations(&page, &on_action),
            Section::Events => pages::events(&page, &self.event_draft, &on_action, cx),
            Section::Onboarding => self.render_onboarding(&page, cx),
            Section::Vanity => self.render_vanity(&page, window, cx),
            Section::ServerTag => self.render_server_tag(&page, window, cx),
            Section::Template => self.render_template(&page, cx),
            _ => {
                if !self.welcome_filled {
                    self.welcome_filled = true;
                    let text = page["description"].as_str().unwrap_or_default().to_owned();
                    self.welcome_description
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                }
                pages::welcome_screen(&page, &self.welcome_description, &on_action)
            }
        }
    }

    /// Runs a server change, refreshing the open page when it succeeds.
    fn change<Fut>(
        &mut self,
        cx: &mut Context<Self>,
        request: impl FnOnce(crabcord_api::Client) -> Fut + Send + 'static,
    ) where
        Fut: Future<Output = crabcord_api::Result<()>> + Send + 'static,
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

    fn render_nav(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let name = self
            .session
            .read(cx)
            .store
            .guilds
            .get(&self.guild)
            .map_or_default(|g| g.properties.name.to_uppercase());
        div()
            .w(px(218.))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(field_label(name).px_2().pb_1().truncate())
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
            Section::CommunityOverview => self.render_community_overview(cx),
            Section::Insights => self.render_insights(cx),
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
