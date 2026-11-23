//! Settings → My Account: who you're signed in as, with the buttons to change
//! your password, email and two-factor settings.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::SettingsView;
use crate::settings::AppSettings;
use crate::theme::palette;

impl SettingsView {
    pub(super) fn render_account(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(me) = store.me.as_ref() else {
            return div().into_any_element();
        };
        let hidden = AppSettings::get(cx).hide_personal_info();
        let email = match me.email.as_deref() {
            _ if hidden => "Hidden by Streamer Mode".to_owned(),
            Some(email) => redact_email(email),
            None => "Not set".to_owned(),
        };
        let phone = match me.phone.as_deref() {
            _ if hidden => "Hidden by Streamer Mode".to_owned(),
            Some(phone) => redact_phone(phone),
            None => "Not set".to_owned(),
        };
        let mfa_on = me.mfa_enabled;
        let (sms_on, has_phone) = (me.sms_mfa(), me.phone.is_some());
        let session = self.session.clone();
        let edit = |id: &'static str| Button::new(id).secondary().h_10().w(px(100.)).label("Edit");
        div()
            .flex()
            .flex_col()
            .child(super::section_title("Account Info"))
            .child(row(
                "Username",
                me.user.tag(),
                edit("edit-username")
                    .on_click(|_, _, cx| cx.open_url("https://discord.com/settings/account")),
            ))
            .child(row("Email", email, {
                let session = session.clone();
                edit("edit-email").on_click(move |_, window, cx| {
                    super::security::open_change_email(session.clone(), window, cx);
                })
            }))
            .child(row(
                "Phone Number",
                phone,
                edit("edit-phone")
                    .on_click(|_, _, cx| cx.open_url("https://discord.com/settings/account")),
            ))
            .child(div().my_6().h(px(1.)).bg(palette.chip))
            .child(super::section_title("Password & Security"))
            .child(row("Password", String::new(), {
                let session = session.clone();
                edit("edit-password").on_click(move |_, window, cx| {
                    super::security::open_change_password(session.clone(), window, cx);
                })
            }))
            .child(row(
                "Multi-Factor Authentication",
                if mfa_on { "On" } else { "Off" }.to_owned(),
                Button::new("toggle-totp")
                    .map(|b| if mfa_on { b.danger() } else { b.secondary() })
                    .h_10()
                    .px_4()
                    .label(if mfa_on {
                        "Remove Authenticator App"
                    } else {
                        "Set up"
                    })
                    .on_click({
                        let session = session.clone();
                        move |_, window, cx| {
                            if mfa_on {
                                super::security::disable_totp(session.clone(), window, cx);
                            } else {
                                super::security::open_enable_totp(session.clone(), window, cx);
                            }
                        }
                    }),
            ))
            .when(mfa_on && (sms_on || has_phone), |s| {
                let session = session.clone();
                s.child(row(
                    "SMS Backup",
                    if sms_on { "On" } else { "Off" }.to_owned(),
                    Button::new("toggle-sms")
                        .secondary()
                        .h_10()
                        .px_4()
                        .label(if sms_on { "Remove" } else { "Add" })
                        .on_click(move |_, window, cx| {
                            super::security::open_sms_backup(session.clone(), !sms_on, window, cx);
                        }),
                ))
            })
            .when(mfa_on, |s| {
                let session = session.clone();
                s.child(row(
                    "Security Keys",
                    String::new(),
                    Button::new("security-keys")
                        .secondary()
                        .h_10()
                        .px_4()
                        .label("View")
                        .on_click(move |_, window, cx| {
                            super::security::open_security_keys(session.clone(), window, cx);
                        }),
                ))
            })
            .child(row(
                "Logged-in Devices",
                String::new(),
                Button::new("open-devices")
                    .secondary()
                    .h_10()
                    .px_4()
                    .label("View")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.section = super::Section::Devices;
                        cx.notify();
                    })),
            ))
            .into_any_element()
    }
}

/// One of Discord's settings rows: a label, its value at the right, and a
/// button.
fn row(label: &'static str, value: String, button: Button) -> Div {
    let palette = palette();
    div()
        .min_h(px(56.))
        .py_2()
        .flex()
        .items_center()
        .gap_4()
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.strong)
                .child(label),
        )
        .child(div().text_color(palette.strong).child(value))
        .child(button)
}

fn redact_email(email: &str) -> String {
    match email.split_once('@') {
        Some((_, domain)) => format!("**********@{domain}"),
        None => email.to_owned(),
    }
}

/// Keeps only the last four characters of a phone number.
fn redact_phone(phone: &str) -> String {
    let hidden = phone.chars().count().saturating_sub(4);
    let last_four: String = phone.chars().skip(hidden).collect();
    format!("******{last_four}")
}

#[cfg(test)]
mod tests {
    use super::{redact_email, redact_phone};

    #[test]
    fn redact_email_keeps_only_the_domain() {
        assert_eq!(redact_email("crab@example.com"), "**********@example.com");
    }

    #[test]
    fn redact_email_leaves_an_address_without_a_domain_alone() {
        assert_eq!(redact_email("crab"), "crab");
    }

    #[test]
    fn redact_phone_keeps_the_last_four_characters() {
        assert_eq!(redact_phone("+15551234567"), "******4567");
    }

    #[test]
    fn redact_phone_keeps_a_short_number_whole() {
        assert_eq!(redact_phone("123"), "******123");
    }
}
