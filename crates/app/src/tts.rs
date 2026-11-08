//! Reads text-to-speech messages aloud with the system's own voice:
//! speech-dispatcher or eSpeak on Linux, `say` on macOS and the speech
//! synthesizer on Windows.

use std::io::{ErrorKind, Write as _};
use std::process::{Command, Stdio};

/// The longest message read out, like Discord's own cut-off.
const MAX_CHARS: usize = 300;

/// Speaks `text` in the background; if no speech program is installed it's
/// skipped with a warning.
pub fn speak(text: &str) {
    let text: String = text.chars().take(MAX_CHARS).collect();
    std::thread::spawn(move || {
        for mut command in commands(&text) {
            let program = command.get_program().to_string_lossy().into_owned();
            match command.stdin(Stdio::piped()).stdout(Stdio::null()).spawn() {
                Ok(mut child) => {
                    // Windows reads the text from standard input.
                    if let Some(mut stdin) = child.stdin.take() {
                        stdin.write_all(text.as_bytes()).ok();
                    }
                    child.wait().ok();
                    return;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    tracing::warn!("couldn't run {program}: {err}");
                    return;
                }
            }
        }
        tracing::warn!("no text-to-speech program found");
    });
}

/// The speech programs to try, best first. The text is passed as one
/// argument after `--`, never through a shell.
fn commands(text: &str) -> Vec<Command> {
    let with_text = |program: &str, args: &[&str]| {
        let mut command = Command::new(program);
        command.args(args).arg(text);
        command
    };
    if cfg!(target_os = "macos") {
        vec![with_text("say", &["--"])]
    } else if cfg!(windows) {
        let mut command = Command::new("powershell");
        command.args([
            "-NoProfile",
            "-Command",
            "Add-Type -AssemblyName System.Speech; \
             (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak([Console]::In.ReadToEnd())",
        ]);
        vec![command]
    } else {
        vec![
            with_text("spd-say", &["--wait", "--"]),
            with_text("espeak-ng", &["--"]),
            with_text("espeak", &["--"]),
        ]
    }
}

/// What's read for a message: "Name said hello".
pub fn utterance(author: &str, text: &str) -> String {
    format!("{author} said {text}")
}

#[cfg(test)]
mod tests {
    use super::{commands, utterance};

    #[test]
    fn the_text_is_one_argument_after_the_options() {
        let text = "--help; rm -rf ~";
        for command in commands(text) {
            let args: Vec<_> = command.get_args().collect();
            if cfg!(windows) {
                assert!(!args.iter().any(|a| *a == text));
            } else {
                assert_eq!(args.last().copied(), Some(std::ffi::OsStr::new(text)));
                assert!(args.contains(&std::ffi::OsStr::new("--")));
            }
        }
        assert_eq!(utterance("Ann", "hi"), "Ann said hi");
    }
}
