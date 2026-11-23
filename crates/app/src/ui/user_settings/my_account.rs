//! Settings → My Account: who you're signed in as, with the buttons to change
//! your password, email and two-factor settings.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::SettingsView;
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::avatar::avatar;
use crate::ui::field_label;

impl SettingsView {
    pub(super) fn render_account(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(me) = store.me.as_ref() else {
            return div().into_any_element();
        };
        let field = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(field_label(label))
                .child(div().child(value))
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
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(palette.rail)
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(avatar(me.user.avatar_url(160), px(80.), None))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(me.user.display_name().to_owned()),
                            )
                            .child(div().text_color(palette.text_muted).child(me.user.tag())),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(palette.rail)
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(field("DISPLAY NAME", me.user.display_name().to_owned()))
                    .child(field("USERNAME", me.user.username.clone()))
                    .child(field("EMAIL", email))
                    .child(field("PHONE NUMBER", phone))
                    .child(field(
                        "TWO-FACTOR AUTHENTICATION",
                        if me.mfa_enabled {
                            "Enabled".into()
                        } else {
                            "Disabled".into()
                        },
                    )),
            )
            .child({
                let (password, email, totp) = (
                    self.session.clone(),
                    self.session.clone(),
                    self.session.clone(),
                );
                let mfa_on = me.mfa_enabled;
                let (sms_on, has_phone) = (me.sms_mfa(), me.phone.is_some());
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("change-password")
                            .primary()
                            .label("Change Password")
                            .on_click(move |_, window, cx| {
                                super::security::open_change_password(password.clone(), window, cx);
                            }),
                    )
                    .child(
                        Button::new("change-email")
                            .secondary()
                            .label("Change Email")
                            .on_click(move |_, window, cx| {
                                super::security::open_change_email(email.clone(), window, cx);
                            }),
                    )
                    .when(mfa_on && (sms_on || has_phone), |s| {
                        let session = self.session.clone();
                        s.child(
                            Button::new("toggle-sms")
                                .secondary()
                                .label(if sms_on {
                                    "Remove SMS Backup"
                                } else {
                                    "Add SMS Backup"
                                })
                                .on_click(move |_, window, cx| {
                                    super::security::open_sms_backup(
                                        session.clone(),
                                        !sms_on,
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .when(mfa_on, |s| {
                        let session = self.session.clone();
                        s.child(
                            Button::new("security-keys")
                                .secondary()
                                .label("Security Keys")
                                .on_click(move |_, window, cx| {
                                    super::security::open_security_keys(
                                        session.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .child(
                        Button::new("toggle-totp")
                            .map(|b| if mfa_on { b.danger() } else { b.secondary() })
                            .label(if mfa_on {
                                "Remove Authenticator App"
                            } else {
                                "Enable Authenticator App"
                            })
                            .on_click(move |_, window, cx| {
                                if mfa_on {
                                    super::security::disable_totp(totp.clone(), window, cx);
                                } else {
                                    super::security::open_enable_totp(totp.clone(), window, cx);
                                }
                            }),
                    )
            })
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_faint)
                    .child("Changing your username opens Discord in your browser."),
            )
            .child(
                div().flex().gap_2().child(
                    Button::new("open-account-web")
                        .secondary()
                        .label("Manage account on discord.com")
                        .on_click(|_, _, cx| cx.open_url("https://discord.com/settings/account")),
                ),
            )
            .into_any_element()
    }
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
