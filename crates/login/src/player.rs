//! The players Discord shows in link embeds (YouTube, Twitch, Spotify,
//! Vimeo, SoundCloud and others): the provider's own player, which is the
//! only way to play them. Discord draws it in an iframe in the message; a
//! GPUI window can't hold a web view, so here it opens in a small window of
//! its own, in a helper process like the login window.
//!
//! The window shows a tiny page holding the player's iframe, sandboxed as
//! Discord's is; the page can't navigate away, popups open in the browser,
//! and downloads are refused. Players check the page that embeds them
//! (YouTube refuses one with no https address), so the page is Discord's
//! `robots.txt` with its text replaced by the iframe, as for the captcha:
//! the players see discord.com embedding them, as they do in Discord.
//! It's incognito and never sees the account's token.

use std::process::{Child, Command, Stdio};

/// Command-line flag that turns the app binary into a player window,
/// followed by the player's address, the window title, width and height.
pub const PLAYER_FLAG: &str = "--player-webview";

/// The host the wrapper page is on, which Twitch wants named as its
/// `parent`.
pub const PARENT_HOST: &str = "discord.com";

const PAGE: &str = "https://discord.com/robots.txt";

/// The main app's handle on a player window; closes it when dropped.
pub struct PlayerWindow {
    child: Child,
}

impl PlayerWindow {
    /// Opens the player at `src` in a `width` by `height` window.
    pub fn open(src: &str, title: &str, width: u32, height: u32) -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let child = Command::new(exe)
            .arg(PLAYER_FLAG)
            .arg(src)
            .arg(title)
            .arg(width.to_string())
            .arg(height.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        Ok(Self { child })
    }

    /// Whether the window is still open.
    pub fn is_open(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for PlayerWindow {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The page script: replaces Discord's text page with the player filling
/// the window, with Discord's iframe permissions and sandbox.
fn script(src: &str) -> String {
    let src = serde_json::to_string(src).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  if (window.top !== window || location.hostname !== "discord.com") return;
  const start = () => {{
    document.documentElement.innerHTML =
      "<head><style>html,body{{margin:0;height:100%;background:#000;overflow:hidden}}" +
      "iframe{{position:absolute;border:0;inset:0;width:100vw;height:100vh}}</style></head><body></body>";
    const player = document.createElement("iframe");
    player.allow = "autoplay; fullscreen; encrypted-media; clipboard-write; picture-in-picture";
    player.allowFullscreen = true;
    player.setAttribute("sandbox", "allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-same-origin allow-scripts allow-presentation");
    player.src = {src};
    document.body.appendChild(player);
  }};
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
}})();"#
    )
}

/// Only http(s) players; anything else is refused.
pub fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Entry point of the player window process. Never returns.
pub fn run_player_helper(src: &str, title: &str, width: u32, height: u32) -> ! {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;

    let fail = |what: &str, err: &dyn std::fmt::Display| -> ! {
        eprintln!("player window: {what}: {err}");
        std::process::exit(1)
    };
    if !is_web(src) {
        fail("refused a player that isn't a web address", &src);
    }
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(tao::dpi::LogicalSize::new(width.max(200), height.max(80)))
        .build(&event_loop)
        .unwrap_or_else(|err| fail("could not create the window", &err));

    let builder = wry::WebViewBuilder::new()
        .with_url(PAGE)
        .with_initialization_script(script(src))
        .with_user_agent(crabcord_api::properties::user_agent())
        .with_incognito(true)
        .with_devtools(false)
        // The handler sees the player's own frame load too, so web pages
        // are let through; the iframe's sandbox (no top navigation) keeps
        // the player from replacing the page.
        .with_navigation_handler(|url| is_web(&url) || url == "about:blank")
        .with_new_window_req_handler(|url, _| {
            if is_web(&url) {
                let _ = open_in_browser(&url);
            }
            wry::NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false);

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
        let _keep_alive = &webview;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    })
}

/// Opens `url` in the default browser.
fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    command.arg(url).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::script;

    #[test]
    fn the_player_address_is_quoted_into_the_page() {
        let page = script("https://x.example/?a=\"); alert(1); (\"");
        assert!(page.contains(r#"player.src = "https://x.example/?a=\"); alert(1); (\"";"#));
    }
}
