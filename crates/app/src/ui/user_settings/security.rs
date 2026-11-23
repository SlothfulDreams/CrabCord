//! Changing your password and email, and turning two-factor authentication
//! on or off, with Discord's "confirm it's you" step when it asks for one.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use crabcord_api::models::SecurityKey;
use crabcord_api::{Client, Error as ApiError, MfaChallenge};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;
use crate::ui::{Loading, loaded};

pub(crate) type Request<T> = Arc<
    dyn Fn(Client, Option<String>) -> Pin<Box<dyn Future<Output = crabcord_api::Result<T>> + Send>>
        + Send
        + Sync,
>;

/// Runs `request`; if Discord asks you to confirm it's you first, asks for
/// your password or a two-factor code, then runs it again with that
/// confirmation. `done` gets the final result.
pub fn with_mfa<T: Send + 'static>(
    client: Client,
    request: Request<T>,
    done: impl FnOnce(crabcord_api::Result<T>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    window
        .spawn(cx, async move |cx| {
            let first = on_tokio(request(client.clone(), None)).await;
            cx.update(|window, cx| match first {
                Err(ApiError::MfaRequired(challenge)) => {
                    confirm_identity(client, challenge, request, done, window, cx);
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
    let Some(method) = mfa_method(&challenge.methods) else {
        done(Err(ApiError::MfaRequired(challenge)), window, cx);
        return;
    };
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(if method == "password" {
                "Password"
            } else {
                "Code"
            })
            .masked(method == "password")
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    let done = Rc::new(Cell::new(Some(done)));
    // Switched to "sms", with the number it went to, once a code is texted.
    let method = Rc::new(RefCell::new((method, None::<String>)));
    let can_text = challenge.methods.iter().any(|offered| offered == "sms");
    window.open_dialog(cx, move |dialog, _, _| {
        let (input, client, challenge, request, done) = (
            input.clone(),
            client.clone(),
            challenge.clone(),
            request.clone(),
            done.clone(),
        );
        let current = method.borrow().0;
        let label: SharedString = match &*method.borrow() {
            ("password", _) => "Enter your password to continue.".into(),
            ("sms", Some(phone)) => format!("Enter the code texted to {phone}.").into(),
            _ => "Enter a code from your authenticator app (or a backup code) to continue.".into(),
        };
        let text_me = (can_text && current == "totp").then(|| {
            let (method, client, ticket) =
                (method.clone(), client.clone(), challenge.ticket.clone());
            Button::new("mfa-sms")
                .ghost()
                .label("Text me a code instead")
                .on_click(move |_, window, cx| {
                    let (method, client, ticket) = (method.clone(), client.clone(), ticket.clone());
                    window
                        .spawn(cx, async move |cx| {
                            let sent =
                                on_tokio(async move { client.send_mfa_sms(&ticket).await }).await;
                            cx.update(|window, cx| match sent {
                                Ok(phone) => {
                                    *method.borrow_mut() = ("sms", Some(phone));
                                    window.refresh();
                                }
                                Err(err) => {
                                    window.push_notification(
                                        format!("Couldn't text a code: {err}"),
                                        cx,
                                    );
                                }
                            })
                            .ok();
                        })
                        .detach();
                })
        });
        dialog
            .w(px(400.))
            .title("Confirm it's you")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child(label))
                    .child(Input::new(&input))
                    .children(text_me),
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
                                let method = match current {
                                    "totp" if data.len() == 8 => "backup",
                                    method => method,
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
                                            if let Some(done) = done.take() {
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
        session.read(cx).client.clone(),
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
            session.read(cx).client.clone(),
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

/// A QR code's modules, encoded once because the dialog redraws every frame.
struct QrModules {
    width: usize,
    dark: Rc<[bool]>,
}

impl QrModules {
    fn new(data: &str) -> Option<Self> {
        let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
        let dark = code
            .to_colors()
            .into_iter()
            .map(|c| c == qrcode::Color::Dark)
            .collect();
        Some(Self {
            width: code.width(),
            dark,
        })
    }

    /// The code drawn square by square.
    fn render(&self, side: Pixels) -> impl IntoElement + use<> {
        let (width, dark) = (self.width, self.dark.clone());
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                // A quiet zone of two modules all round.
                let module = bounds.size.width / (width + 4) as f32;
                window.paint_quad(fill(bounds, white()));
                for (index, _) in dark.iter().enumerate().filter(|(_, d)| **d) {
                    let (x, y) = ((index % width + 2) as f32, (index / width + 2) as f32);
                    let origin = bounds.origin + point(module * x, module * y);
                    window.paint_quad(fill(Bounds::new(origin, size(module, module)), black()));
                }
            },
        )
        .size(side)
    }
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
        .map_or_default(|me| me.user.username.clone());
    let qr = QrModules::new(&otpauth_url(&account, &secret));
    let grouped: SharedString = secret
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
        .into();
    let code = cx.new(|cx| InputState::new(window, cx).placeholder("6-digit code"));
    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette();
        let (session, secret, code) = (session.clone(), secret.clone(), code.clone());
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
                    .children(qr.as_ref().map(|qr| qr.render(px(180.))))
                    .child(div().text_sm().font_family("monospace").child(grouped.clone()))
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
                                session.read(cx).client.clone(),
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
    let all: SharedString = codes.join("\n").into();
    let codes: Vec<SharedString> = codes.into_iter().map(Into::into).collect();
    window.open_dialog(cx, move |dialog, _, _| {
        let all = all.clone();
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
                        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(all.to_string())),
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
        session.read(cx).client.clone(),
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

/// Turns texted codes on or off as a backup to the authenticator app,
/// after asking for your password (which Discord wants for it).
pub fn open_sms_backup(session: Entity<Session>, enable: bool, window: &mut Window, cx: &mut App) {
    let password = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Password")
            .masked(true)
    });
    password.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, password) = (session.clone(), password.clone());
        dialog
            .w(px(400.))
            .title(if enable {
                "Add SMS backup"
            } else {
                "Remove SMS backup"
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child(if enable {
                        "Codes texted to your phone will also confirm it's you. Enter your password to continue."
                    } else {
                        "Codes will no longer be texted to your phone. Enter your password to continue."
                    }))
                    .child(Input::new(&password)),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("sms-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("sms-confirm")
                            .primary()
                            .label("Continue")
                            .on_click(move |_, window, cx| {
                                let typed = password.read(cx).value().to_string();
                                if typed.is_empty() {
                                    return;
                                }
                                window.close_dialog(cx);
                                let request: Request<()> = Arc::new(move |client, mfa| {
                                    let typed = typed.clone();
                                    Box::pin(async move {
                                        client.set_sms_mfa(enable, &typed, mfa.as_deref()).await
                                    })
                                });
                                let session = session.clone();
                                with_mfa(
                                    session.read(cx).client.clone(),
                                    request,
                                    move |result, _, cx| {
                                        let outcome = result
                                            .map(|()| {
                                                if enable {
                                                    "Texted codes are on"
                                                } else {
                                                    "Texted codes are off"
                                                }
                                            })
                                            .map_err(|err| format!("Couldn't change SMS backup: {err}"));
                                        finish(&session, outcome, cx);
                                    },
                                    window,
                                    cx,
                                );
                            }),
                    ),
            )
    });
}

/// The security keys on your account, to remove any. Adding one needs the
/// browser's WebAuthn support, so that's done on discord.com.
pub fn open_security_keys(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| SecurityKeys::new(session, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(420.))
            .title("Security keys")
            .child(view.clone())
    });
}

struct SecurityKeys {
    session: Entity<Session>,
    /// None while loading.
    keys: Loading<Vec<SecurityKey>>,
}

impl SecurityKeys {
    fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            keys: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let keys = on_tokio(async move { client.security_keys().await }).await;
            this.update(cx, |this, cx| {
                this.keys = Some(keys.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, key: SecurityKey, window: &mut Window, cx: &mut Context<Self>) {
        let id = key.id.clone();
        let request: Request<()> = Arc::new(move |client, mfa| {
            let id = id.clone();
            Box::pin(async move { client.remove_security_key(&id, mfa.as_deref()).await })
        });
        let (session, this) = (self.session.clone(), cx.weak_entity());
        with_mfa(
            session.read(cx).client.clone(),
            request,
            move |result, _, cx| {
                let outcome = result
                    .map(|()| "Security key removed")
                    .map_err(|err| format!("Couldn't remove {}: {err}", key.name));
                finish(&session, outcome, cx);
                this.update(cx, |this, cx| this.load(cx)).ok();
            },
            window,
            cx,
        );
    }
}

impl Render for SecurityKeys {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let list = match loaded(&self.keys) {
            Err(status) => status,
            Ok(keys) if keys.is_empty() => div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("You haven't added any.")
                .into_any_element(),
            Ok(keys) => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(keys.iter().map(|key| {
                    let removing = key.clone();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(key.name.clone())
                        .child(
                            Button::new(SharedString::from(format!("remove-key-{}", key.id)))
                                .small()
                                .danger()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove(removing.clone(), window, cx);
                                })),
                        )
                }))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(list)
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_faint)
                    .child("Adding a key opens Discord in your browser, which can talk to it."),
            )
            .child(
                Button::new("add-key-web")
                    .secondary()
                    .label("Add a security key on discord.com")
                    .on_click(|_, _, cx| cx.open_url("https://discord.com/settings/account")),
            )
    }
}

/// Asks for the current password and a new one twice, then changes it.
pub fn open_change_password(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let field = |placeholder: &'static str, window: &mut Window, cx: &mut App| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        })
    };
    let current = field("Current password", window, cx);
    let new = field("New password", window, cx);
    let again = field("Confirm new password", window, cx);
    current.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let (now, wanted, repeated) = (
            current.read(cx).value().to_string(),
            new.read(cx).value().to_string(),
            again.read(cx).value().to_string(),
        );
        let mismatch = !repeated.is_empty() && wanted != repeated;
        let ready = !now.is_empty() && !wanted.is_empty() && wanted == repeated;
        let session = session.clone();
        dialog
            .w(px(400.))
            .title("Change Your Password")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Input::new(&current))
                    .child(Input::new(&new))
                    .child(Input::new(&again))
                    .when(mismatch, |s| {
                        s.child(
                            div()
                                .text_sm()
                                .text_color(palette.danger)
                                .child("The new passwords don't match."),
                        )
                    }),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("password-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("password-save")
                            .primary()
                            .label("Done")
                            .on_click(move |_, window, cx| {
                                if !ready {
                                    return;
                                }
                                let (now, wanted) = (now.clone(), wanted.clone());
                                window.close_dialog(cx);
                                super::security::change_password(&session, now, wanted, window, cx);
                            }),
                    ),
            )
    });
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
