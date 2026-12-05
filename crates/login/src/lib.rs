//! Login through Discord's own web login page.
//!
//! Handling captchas, MFA, passkeys and new-location verification natively
//! would mean chasing every change Discord makes to its login flow. Instead,
//! the app re-launches itself with [`HELPER_FLAG`] to open a small webview
//! window on `discord.com/login`. An initialization script watches the page's
//! own API requests for the `Authorization` header and posts the token back,
//! and the helper prints it on stdout and exits.
//!
//! Running the webview in its own process keeps WebKitGTK's GTK main loop out
//! of the GPUI app and lets the main window stay on native Wayland.

#![warn(missing_docs)]

pub mod activity;
pub mod captcha;
pub mod player;

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// Command-line flag that turns the app binary into the login helper.
pub const HELPER_FLAG: &str = "--login-webview";

const LOGIN_URL: &str = "https://discord.com/login";

/// Runs before any page script. Discord removes `localStorage` from `window`
/// once it boots, so the hooks are installed on the prototypes up front.
const CAPTURE_SCRIPT: &str = r#"
(() => {
  let sent = false;
  const send = (token) => {
    if (sent || typeof token !== "string") return;
    token = token.replace(/^"|"$/g, "");
    if (!token || token.startsWith("Bot ") || token.startsWith("Bearer ")) return;
    sent = true;
    window.ipc.postMessage(JSON.stringify({ token }));
  };
  const setHeader = XMLHttpRequest.prototype.setRequestHeader;
  XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
    if (String(name).toLowerCase() === "authorization") send(value);
    return setHeader.apply(this, arguments);
  };
  const fetch = window.fetch;
  window.fetch = function (input, init) {
    try {
      const headers = new Headers((init && init.headers) || (input instanceof Request ? input.headers : undefined));
      const auth = headers.get("authorization");
      if (auth) send(auth);
    } catch (_) {}
    return fetch.apply(this, arguments);
  };
  const setItem = Storage.prototype.setItem;
  Storage.prototype.setItem = function (key, value) {
    if (key === "token") send(value);
    return setItem.apply(this, arguments);
  };
})();
"#;

#[derive(Debug, Serialize, Deserialize)]
struct Captured {
    token: String,
}

/// Why [`request_token`] returned without a token.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// The helper process could not be started or read from.
    #[error("could not start the login window: {0}")]
    Spawn(#[from] std::io::Error),
    /// The user closed the window before logging in.
    #[error("the login window was closed")]
    Cancelled,
    /// The helper started but could not open its window or web view; its
    /// reason is on stderr.
    #[error("the login window could not be opened")]
    WindowFailed,
}

/// Opens the login window and blocks until the user logs in or closes it.
/// Call from a background thread.
pub fn request_token() -> Result<String, LoginError> {
    let exe = std::env::current_exe()?;
    let mut child = Command::new(exe)
        .arg(HELPER_FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("login helper has no stdout"))?;
    let mut token = None;
    for line in BufReader::new(stdout).lines() {
        if let Ok(captured) = serde_json::from_str::<Captured>(&line?) {
            token = Some(captured.token);
            break;
        }
    }
    let status = child.wait()?;
    match token {
        Some(token) => Ok(token),
        None if status.success() => Err(LoginError::Cancelled),
        None => Err(LoginError::WindowFailed),
    }
}

/// Ends the helper process after a setup failure, which
/// [`request_token`] reports as [`LoginError::WindowFailed`].
fn fail(what: &str, err: impl std::fmt::Display) -> ! {
    eprintln!("login helper: {what}: {err}");
    std::process::exit(1)
}

/// Entry point of the helper process. Never returns.
pub fn run_helper() -> ! {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Log in to Discord — CrabCord")
        .with_inner_size(tao::dpi::LogicalSize::new(960.0, 760.0))
        .build(&event_loop)
        .unwrap_or_else(|err| fail("could not create the login window", err));

    let builder = wry::WebViewBuilder::new()
        .with_url(LOGIN_URL)
        .with_user_agent(crabcord_api::properties::user_agent())
        .with_incognito(true)
        .with_initialization_script(CAPTURE_SCRIPT)
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(request.into_body());
        })
        // Keep the user inside the login flow; external links are not needed.
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = builder.build(&window);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix as _;
        use wry::WebViewBuilderExtUnix as _;
        let Some(vbox) = window.default_vbox() else {
            fail("could not create the login window", "it has no GTK box")
        };
        builder.build_gtk(vbox)
    };
    let webview = webview.unwrap_or_else(|err| fail("could not create the login web view", err));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep_alive = &webview;
        match event {
            Event::UserEvent(message) => {
                // Pass on only messages that really carry a token.
                if serde_json::from_str::<Captured>(&message).is_ok() {
                    println!("{message}");
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    })
}
