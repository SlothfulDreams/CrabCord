//! A window running an activity (an embedded app), in a helper process
//! like the login window.
//!
//! Activities expect to sit in an iframe inside Discord and talk to it with
//! `postMessage`. Here the page is loaded on its own; a script run before
//! the page's own catches the messages it sends its "parent" and passes
//! them out over IPC, and replies come back in as `message` events from
//! Discord's origin. The helper relays both ways on stdout and stdin, one
//! JSON message per line.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, ChildStdin, Command, Stdio};

/// Command-line flag that turns the app binary into an activity window.
pub const ACTIVITY_FLAG: &str = "--activity-webview";

/// Runs before the activity's scripts.
const BRIDGE_SCRIPT: &str = r#"
(() => {
  const send = (message) => window.ipc.postMessage(JSON.stringify(message));
  const post = window.postMessage.bind(window);
  // With no parent frame, the SDK's "parent" is this window: its messages
  // to Discord go to CrabCord instead of back to the page.
  window.postMessage = function (message, targetOrigin, transfer) {
    if (Array.isArray(message) && typeof message[0] === "number") {
      send(message);
      return;
    }
    return post(message, targetOrigin, transfer);
  };
  window.__crabcordDeliver = (message) => {
    window.dispatchEvent(new MessageEvent("message", {
      data: message,
      origin: "https://discord.com",
      source: window,
    }));
  };
})();
"#;

/// The main app's handle on an activity window; closes it when dropped.
pub struct ActivityWindow {
    child: Child,
    stdin: ChildStdin,
}

impl ActivityWindow {
    /// Opens `url` in a window titled `title`. Each message the activity
    /// sends arrives on the receiver as a line of JSON; it closes when the
    /// window does.
    pub fn open(
        url: &str,
        title: &str,
    ) -> std::io::Result<(Self, std::sync::mpsc::Receiver<String>)> {
        let exe = std::env::current_exe()?;
        let mut child = Command::new(exe)
            .arg(ACTIVITY_FLAG)
            .arg(url)
            .arg(title)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("activity window has no stdout"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("activity window has no stdin"))?;
        let (lines, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("crabcord-activity-out".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if lines.send(line).is_err() {
                        break;
                    }
                }
            })?;
        Ok((Self { child, stdin }, receiver))
    }

    /// Sends the activity a message (one line of JSON).
    pub fn send(&mut self, message: &str) -> std::io::Result<()> {
        writeln!(self.stdin, "{message}")?;
        self.stdin.flush()
    }
}

impl Drop for ActivityWindow {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Relay {
    /// A message from the page, for the main app.
    Out(String),
    /// A message from the main app, for the page.
    In(String),
}

/// Entry point of the activity window process: `url` and `title` follow
/// the flag. Never returns.
pub fn run_activity_helper(url: &str, title: &str) -> ! {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;

    let fail = |what: &str, err: &dyn std::fmt::Display| -> ! {
        eprintln!("activity window: {what}: {err}");
        std::process::exit(1)
    };
    let event_loop = EventLoopBuilder::<Relay>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(tao::dpi::LogicalSize::new(1100.0, 720.0))
        .build(&event_loop)
        .unwrap_or_else(|err| fail("could not create the window", &err));

    let outgoing = event_loop.create_proxy();
    let incoming = event_loop.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if incoming.send_event(Relay::In(line)).is_err() {
                break;
            }
        }
    });

    let builder = wry::WebViewBuilder::new()
        .with_url(url)
        .with_user_agent(crabcord_api::properties::user_agent())
        .with_incognito(true)
        .with_initialization_script(BRIDGE_SCRIPT)
        .with_ipc_handler(move |request| {
            let _ = outgoing.send_event(Relay::Out(request.into_body()));
        })
        // Links go through OPEN_EXTERNAL_LINK, which CrabCord asks about.
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = builder.build(&window);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix as _;
        use wry::WebViewBuilderExtUnix as _;
        let Some(vbox) = window.default_vbox() else {
            fail("could not create the window", &"it has no GTK box")
        };
        builder.build_gtk(vbox)
    };
    let webview = webview.unwrap_or_else(|err| fail("could not create the web view", &err));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Relay::Out(message)) => {
                let mut stdout = std::io::stdout().lock();
                if writeln!(stdout, "{message}")
                    .and_then(|()| stdout.flush())
                    .is_err()
                {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(Relay::In(message)) => {
                // Only well-formed JSON is passed to the page.
                if serde_json::from_str::<serde_json::Value>(&message).is_ok()
                    && let Err(err) =
                        webview.evaluate_script(&format!("window.__crabcordDeliver({message})"))
                {
                    eprintln!("activity window: could not deliver a message: {err}");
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
