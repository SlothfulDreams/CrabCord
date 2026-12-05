//! Discord's captcha ("Wait! Are you human?"), solved by the person in
//! hCaptcha's own widget. CrabCord never solves anything itself; it only
//! carries the widget's answer back to Discord with the request it refused.
//!
//! Like the login window, the widget runs in a web view in a helper
//! process. The page is Discord's `robots.txt` with its content replaced by
//! the widget, so the widget runs on discord.com, the site its key belongs
//! to; it's incognito and never sees the account's token.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// Command-line flag that turns the app binary into the captcha helper,
/// followed by the site key and, if any, the challenge's rqdata.
pub const CAPTCHA_FLAG: &str = "--captcha-webview";

const PAGE: &str = "https://discord.com/robots.txt";

#[derive(Debug, Serialize, Deserialize)]
struct Solved {
    answer: String,
}

/// Opens the captcha window and blocks until it's solved (Some answer) or
/// closed (None). Call from a background thread.
pub fn solve(sitekey: &str, rqdata: Option<&str>) -> std::io::Result<Option<String>> {
    let exe = std::env::current_exe()?;
    let mut child = Command::new(exe)
        .arg(CAPTCHA_FLAG)
        .arg(sitekey)
        .args(rqdata)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("captcha helper has no stdout"))?;
    let mut answer = None;
    for line in BufReader::new(stdout).lines() {
        if let Ok(solved) = serde_json::from_str::<Solved>(&line?) {
            answer = Some(solved.answer);
            break;
        }
    }
    child.wait()?;
    Ok(answer)
}

/// Only Discord's page and hCaptcha's own may load.
fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return url == "about:blank";
    };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    host == "discord.com" || host == "hcaptcha.com" || host.ends_with(".hcaptcha.com")
}

/// The page script: replaces Discord's text page with the widget, dark as
/// Discord draws it, and posts its answer.
fn script(sitekey: &str, rqdata: Option<&str>) -> String {
    let sitekey = serde_json::to_string(sitekey).unwrap_or_else(|_| "\"\"".into());
    let rqdata = serde_json::to_string(&rqdata).unwrap_or_else(|_| "null".into());
    format!(
        r#"(() => {{
  if (window.top !== window || location.hostname !== "discord.com") return;
  const start = () => {{
    document.documentElement.innerHTML =
      "<head><meta name='viewport' content='width=device-width'></head>" +
      "<body style='margin:0;background:#313338;color:#dbdee1;font:16px sans-serif;display:flex;flex-direction:column;align-items:center;justify-content:center;min-height:100vh;gap:8px'>" +
      "<h2 style='margin:0;color:#f2f3f5'>Wait! Are you human?</h2>" +
      "<p style='margin:0 0 16px'>Please confirm you're not a robot.</p><div id='c'>Loading…</div></body>";
    window.__crabcordCaptcha = () => {{
      document.getElementById("c").textContent = "";
      const id = hcaptcha.render("c", {{
        sitekey: {sitekey},
        theme: "dark",
        callback: (answer) => window.ipc.postMessage(JSON.stringify({{ answer }})),
      }});
      const rqdata = {rqdata};
      if (rqdata) hcaptcha.setData(id, {{ rqdata }});
    }};
    const widget = document.createElement("script");
    widget.src = "https://js.hcaptcha.com/1/api.js?render=explicit&onload=__crabcordCaptcha";
    widget.onerror = () => {{
      document.getElementById("c").textContent = "The captcha couldn't load. Check your connection and try again.";
    }};
    document.head.appendChild(widget);
  }};
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
}})();"#
    )
}

fn fail(what: &str, err: impl std::fmt::Display) -> ! {
    eprintln!("captcha helper: {what}: {err}");
    std::process::exit(1)
}

/// Entry point of the helper process. Never returns.
pub fn run_captcha_helper(sitekey: &str, rqdata: Option<&str>) -> ! {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Wait! Are you human? — CrabCord")
        .with_inner_size(tao::dpi::LogicalSize::new(440.0, 620.0))
        .build(&event_loop)
        .unwrap_or_else(|err| fail("could not create the window", err));

    let builder = wry::WebViewBuilder::new()
        .with_url(PAGE)
        .with_user_agent(crabcord_api::properties::user_agent())
        .with_incognito(true)
        .with_devtools(false)
        .with_initialization_script(script(sitekey, rqdata))
        .with_navigation_handler(|url| allowed(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_ipc_handler(move |request| {
            // Only answers from the page on discord.com, and nothing huge.
            if allowed(&request.uri().to_string()) && request.body().len() <= 32_768 {
                let _ = proxy.send_event(request.into_body());
            }
        });

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = builder.build(&window);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix as _;
        use wry::WebViewBuilderExtUnix as _;
        let Some(vbox) = window.default_vbox() else {
            fail("could not create the window", "it has no GTK box")
        };
        builder.build_gtk(vbox)
    };
    let webview = webview.unwrap_or_else(|err| fail("could not create the web view", err));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep_alive = &webview;
        match event {
            Event::UserEvent(message) => {
                if serde_json::from_str::<Solved>(&message).is_ok() {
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

#[cfg(test)]
mod tests {
    use super::{allowed, script};

    #[test]
    fn only_discord_and_hcaptcha_load() {
        assert!(allowed("https://discord.com/robots.txt"));
        assert!(allowed("https://newassets.hcaptcha.com/captcha/v1/x"));
        assert!(!allowed("https://evil.example/hcaptcha.com"));
        assert!(!allowed("http://discord.com/"));
        assert!(!allowed("https://discord.com.evil.example/"));
    }

    #[test]
    fn the_site_key_is_quoted_into_the_page() {
        let page = script("key\"); alert(1); (\"", None);
        assert!(page.contains(r#""key\"); alert(1); (\"""#));
    }
}
