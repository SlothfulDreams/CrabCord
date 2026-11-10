//! Changing your email and turning two-factor authentication on or off,
//! with Discord's "confirm it's you" step when it asks for one.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crabcord_api::{Client, Error as ApiError, MfaChallenge};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

type Request<T> = Arc<
    dyn Fn(Client, Option<String>) -> Pin<Box<dyn Future<Output = crabcord_api::Result<T>> + Send>>
        + Send
        + Sync,
>;

/// Runs `request`; if Discord asks you to confirm it's you first, asks for
/// your password or a two-factor code, then runs it again with that
/// confirmation. `done` gets the final result.
pub fn with_mfa<T: Send + 'static>(
    session: &Entity<Session>,
    request: Request<T>,
    done: impl FnOnce(crabcord_api::Result<T>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let client = session.read(cx).client.clone();
    window
        .spawn(cx, async move |cx| {
            let first = {
                let (request, client) = (request.clone(), client.clone());
                on_tokio(async move { request(client, None).await }).await
            };
            cx.update(|window, cx| match first {
                Err(ApiError::MfaRequired(challenge)) => {
                    confirm_identity(client, challenge, request, done, window, cx)
                }
                result => done(result, window, cx),
            })
            .ok();
        })
        .detach();
}

/// The "confirm it's you" dialog: a two-factor code if you have it on,
/// otherwise your password.
fn confirm_identity<T: Send + 'static>(
    client: Client,
    challenge: MfaChallenge,
    request: Request<T>,
    done: impl FnOnce(crabcord_api::Result<T>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let method = mfa_method(&challenge.methods);
    let Some(method) = method else {
        done(Err(ApiError::MfaRequired(challenge)), window, cx);
        return;
    };
    let (label, placeholder) = if method == "password" {
        ("Enter your password to continue.", "Password")
    } else {
        (
            "Enter a code from your authenticator app (or a backup code) to continue.",
            "6-digit code",
        )
    };
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(method == "password")
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    let done = Arc::new(std::sync::Mutex::new(Some(done)));
    window.open_dialog(cx, move |dialog, _, _| {
        let (input, client, challenge, request, done) = (
            input.clone(),
            client.clone(),
            challenge.clone(),
            request.clone(),
            done.clone(),
        );
        dialog
            .w(px(400.))
            .title("Confirm it's you")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child(label))
                    .child(Input::new(&input)),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("mfa-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("mfa-confirm")
                            .primary()
                            .label("Confirm")
                            .on_click(move |_, window, cx| {
                                let data = input.read(cx).value().trim().to_owned();
                                if data.is_empty() {
                                    return;
                                }
                                window.close_dialog(cx);
                                let (client, ticket, request) =
                                    (client.clone(), challenge.ticket.clone(), request.clone());
                                // Backup codes are 8 characters; app codes 6.
                                let method = if method != "password" && data.len() == 8 {
                                    "backup"
                                } else {
                                    method
                                };
                                let done = done.clone();
                                window
                                    .spawn(cx, async move |cx| {
                                        let result = on_tokio(async move {
                                            let jwt =
                                                client.finish_mfa(&ticket, method, &data).await?;
                                            request(client, Some(jwt)).await
                                        })
                                        .await;
                                        cx.update(|window, cx| {
                                            if let Some(done) = done
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .take()
                                            {
                                                done(result, window, cx);
                                            }
                                        })
                                        .ok();
                                    })
                                    .detach();
                            }),
                    ),
            )
    });
}

/// The confirmation to ask for: an app code if allowed, else a password.
fn mfa_method(methods: &[String]) -> Option<&'static str> {
    ["totp", "password"]
        .into_iter()
        .find(|m| methods.iter().any(|offered| offered == m))
}

/// Saves the client's token (account changes replace it) and reports the
/// outcome of an account change.
fn finish(session: &Entity<Session>, outcome: Result<&str, String>, cx: &mut App) {
    session.update(cx, |session, cx| match outcome {
        Ok(notice) => {
            session.save_token();
            cx.emit(SessionEvent::Notice(notice.to_owned().into()));
        }
        Err(err) => cx.emit(SessionEvent::Error(err.into())),
    });
}

/// Changes your password, confirming it's you if Discord asks.
pub fn change_password(
    session: &Entity<Session>,
    current: String,
    new: String,
    window: &mut Window,
    cx: &mut App,
) {
    let request: Request<String> = Arc::new(move |client, mfa| {
        let (current, new) = (current.clone(), new.clone());
        Box::pin(async move { client.change_password(&current, &new, mfa.as_deref()).await })
    });
    let session = session.clone();
    with_mfa(
        &session.clone(),
        request,
        move |result, _, cx| {
            let outcome = result
                .map(|_| "Password changed")
                .map_err(|err| format!("Couldn't change your password: {err}"));
            finish(&session, outcome, cx);
        },
        window,
        cx,
    );
}

/// Change Email: a code goes to your current address, then you give the
/// new one and your password.
pub fn open_change_email(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| EmailChange::new(session, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(420.))
            .title("Change your email")
            .child(view.clone())
    });
}

enum EmailStep {
    SendCode,
    EnterCode,
    NewEmail { email_token: String },
}

struct EmailChange {
    session: Entity<Session>,
    step: EmailStep,
    code: Entity<InputState>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    busy: bool,
    error: Option<String>,
}

impl EmailChange {
    fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str,
                     masked: bool,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
            })
        };
        Self {
            session,
            step: EmailStep::SendCode,
            code: input("Verification code", false, window, cx),
            email: input("New email", false, window, cx),
            password: input("Current password", true, window, cx),
            busy: false,
            error: None,
        }
    }

    /// Runs one step's request, then moves on with its result.
    fn run<T: Send + 'static>(
        &mut self,
        request: impl Future<Output = crabcord_api::Result<T>> + Send + 'static,
        next: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = on_tokio(request).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => next(this, value, cx),
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn send_code(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        self.run(
            async move { client.send_email_code().await },
            |this, (), _| this.step = EmailStep::EnterCode,
            cx,
        );
    }

    fn verify(&mut self, cx: &mut Context<Self>) {
        let code = self.code.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        let client = self.session.read(cx).client.clone();
        self.run(
            async move { client.verify_email_code(&code).await },
            |this, email_token, _| this.step = EmailStep::NewEmail { email_token },
            cx,
        );
    }

    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let EmailStep::NewEmail { email_token } = &self.step else {
            return;
        };
        let email = self.email.read(cx).value().trim().to_owned();
        let password = self.password.read(cx).value().to_string();
        if email.is_empty() || password.is_empty() {
            return;
        }
        let email_token = email_token.clone();
        let request: Request<String> = Arc::new(move |client, mfa| {
            let (email, email_token, password) =
                (email.clone(), email_token.clone(), password.clone());
            Box::pin(async move {
                client
                    .change_email(&email, &email_token, &password, mfa.as_deref())
                    .await
            })
        });
        let session = self.session.clone();
        self.busy = true;
        let this = cx.weak_entity();
        with_mfa(
            &session.clone(),
            request,
            move |result, window, cx| match result {
                Ok(_) => {
                    finish(
                        &session,
                        Ok("Email changed; check your inbox to verify it"),
                        cx,
                    );
                    window.close_dialog(cx);
                }
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.busy = false;
                        this.error = Some(err.to_string());
                        cx.notify();
                    })
                    .ok();
                }
            },
            window,
            cx,
        );
        cx.notify();
    }
}

impl Render for EmailChange {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let text = |s: &'static str| div().text_sm().text_color(palette.text_muted).child(s);
        let body = match &self.step {
            EmailStep::SendCode => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text(
                    "First, we'll send a verification code to your current email.",
                ))
                .child(
                    Button::new("email-send-code")
                        .primary()
                        .label("Send Verification Code")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.send_code(cx))),
                ),
            EmailStep::EnterCode => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text("Enter the code we emailed you."))
                .child(Input::new(&self.code))
                .child(
                    Button::new("email-verify")
                        .primary()
                        .label("Next")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.verify(cx))),
                ),
            EmailStep::NewEmail { .. } => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text("Enter a new email address and your current password."))
                .child(Input::new(&self.email))
                .child(Input::new(&self.password))
                .child(
                    Button::new("email-change")
                        .primary()
                        .label("Done")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.change(window, cx))),
                ),
        };
        body.when_some(self.error.clone(), |s, err| {
            s.child(div().text_sm().text_color(palette.danger).child(err))
        })
    }
}

/// A new authenticator secret: 20 random bytes in base32, as apps expect.
fn new_secret() -> String {
    base32(&rand::random::<[u8; 20]>())
}

/// RFC 4648 base32 without padding.
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// The link authenticator apps read from the QR code.
fn otpauth_url(account: &str, secret: &str) -> String {
    let account: String = account
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c.to_string()
            } else {
                format!("%{:02X}", c as u32 & 0xff)
            }
        })
        .collect();
    format!("otpauth://totp/Discord:{account}?secret={secret}&issuer=Discord")
}

/// A QR code drawn square by square.
fn qr_code(data: &str, side: Pixels) -> Option<impl IntoElement + use<>> {
    let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let dark: Vec<bool> = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                // A quiet zone of two modules all round.
                let module = bounds.size.width / (width + 4) as f32;
                window.paint_quad(fill(bounds, gpui_kit::white()));
                for (index, _) in dark.iter().enumerate().filter(|(_, d)| **d) {
                    let (x, y) = ((index % width + 2) as f32, (index / width + 2) as f32);
                    let origin = bounds.origin + point(module * x, module * y);
                    window.paint_quad(fill(
                        Bounds::new(origin, size(module, module)),
                        gpui_kit::black(),
                    ));
                }
            },
        )
        .size(side),
    )
}

/// Enable two-factor: scan the QR code (or type the secret) into an
/// authenticator app, then enter a code from it.
pub fn open_enable_totp(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let secret = new_secret();
    let account = session
        .read(cx)
        .store
        .me
        .as_ref()
        .map(|me| me.user.username.clone())
        .unwrap_or_default();
    let url = otpauth_url(&account, &secret);
    let code = cx.new(|cx| InputState::new(window, cx).placeholder("6-digit code"));
    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette();
        let (session, secret, code) = (session.clone(), secret.clone(), code.clone());
        let grouped = secret
            .as_bytes()
            .chunks(4)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        dialog
            .w(px(440.))
            .title("Enable Authenticator App")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().text_sm().text_color(palette.text_muted).child(
                        "Scan this with an authenticator app (or enter the key below), then type the 6-digit code it shows.",
                    ))
                    .children(qr_code(&url, px(180.)))
                    .child(div().text_sm().font_family("monospace").child(grouped))
                    .child(Input::new(&code)),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("totp-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("totp-activate").primary().label("Activate").on_click(
                        move |_, window, cx| {
                            let entered: String = code
                                .read(cx)
                                .value()
                                .chars()
                                .filter(char::is_ascii_digit)
                                .collect();
                            if entered.len() != 6 {
                                return;
                            }
                            window.close_dialog(cx);
                            let secret = secret.clone();
                            let request: Request<Vec<String>> = Arc::new(move |client, mfa| {
                                let (secret, entered) = (secret.clone(), entered.clone());
                                Box::pin(async move {
                                    client.enable_totp(&secret, &entered, mfa.as_deref()).await
                                })
                            });
                            let session = session.clone();
                            with_mfa(
                                &session.clone(),
                                request,
                                move |result, window, cx| match result {
                                    Ok(codes) => {
                                        finish(&session, Ok("Two-factor authentication is on"), cx);
                                        show_backup_codes(codes, window, cx);
                                    }
                                    Err(err) => finish(
                                        &session,
                                        Err(format!("Couldn't enable two-factor: {err}")),
                                        cx,
                                    ),
                                },
                                window,
                                cx,
                            );
                        },
                    )),
            )
    });
}

/// The backup codes from turning two-factor on, to save somewhere.
fn show_backup_codes(codes: Vec<String>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        let all = codes.join("\n");
        dialog
            .w(px(380.))
            .title("Save your backup codes")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child(
                        "Each code signs you in once if you lose your authenticator app. Keep them somewhere safe.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .font_family("monospace")
                            .children(codes.iter().map(|c| div().w(px(150.)).child(c.clone()))),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("codes-copy").ghost().label("Copy").on_click(
                        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(all.clone())),
                    ))
                    .child(
                        Button::new("codes-done")
                            .primary()
                            .label("Done")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

/// Turns two-factor off, after Discord asks for a code.
pub fn disable_totp(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let request: Request<()> =
        Arc::new(|client, mfa| Box::pin(async move { client.disable_totp(mfa.as_deref()).await }));
    with_mfa(
        &session.clone(),
        request,
        move |result, _, cx| {
            let outcome = result
                .map(|()| "Two-factor authentication is off")
                .map_err(|err| format!("Couldn't turn off two-factor: {err}"));
            finish(&session, outcome, cx);
        },
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::{base32, mfa_method, otpauth_url};

    #[test]
    fn base32_matches_rfc_4648() {
        assert_eq!(base32(b""), "");
        assert_eq!(base32(b"f"), "MY");
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(&[0u8; 20]).len(), 32);
    }

    #[test]
    fn authenticator_links_and_confirmation_choice() {
        assert_eq!(
            otpauth_url("ann.b", "ABC"),
            "otpauth://totp/Discord:ann.b?secret=ABC&issuer=Discord"
        );
        let offered = |m: &[&str]| m.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            mfa_method(&offered(&["webauthn", "totp", "password"])),
            Some("totp")
        );
        assert_eq!(mfa_method(&offered(&["password"])), Some("password"));
        assert_eq!(mfa_method(&offered(&["webauthn"])), None);
    }
}
