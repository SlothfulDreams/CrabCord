//! Reads messages aloud with the system's own voice, one at a time:
//! speech-dispatcher or eSpeak on Linux, `say` on macOS and the speech
//! synthesizer on Windows.

use std::io::{ErrorKind, Write as _};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, TrySendError};

/// The longest message read out, like Discord's own cut-off.
const MAX_CHARS: usize = 300;

/// How many messages wait their turn to be read; more than that, while
/// a busy channel outpaces the voice, are skipped.
const MAX_WAITING: usize = 5;

/// Speaks `text` in the background, after whatever is being read already;
/// if no speech program is installed it's skipped with a warning.
pub fn speak(text: &str) {
    static READER: OnceLock<Option<SyncSender<String>>> = OnceLock::new();
    let reader = READER.get_or_init(|| {
        let (sender, texts) = std::sync::mpsc::sync_channel::<String>(MAX_WAITING);
        std::thread::Builder::new()
            .name("crabcord-tts".into())
            .spawn(move || texts.into_iter().for_each(|text| say(&text)))
            .inspect_err(|err| tracing::warn!("couldn't start text-to-speech: {err}"))
            .ok()
            .map(|_| sender)
    });
    let text: String = text.chars().take(MAX_CHARS).collect();
    if let Some(Err(TrySendError::Full(_))) = reader.as_ref().map(|r| r.try_send(text)) {
        tracing::debug!("too many messages to read aloud; skipping one");
    }
}

/// Reads `text` aloud and returns once it has been.
fn say(text: &str) {
    for mut command in commands(text) {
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

/// Whether a speech program is installed; on Linux one has to be
/// (speech-dispatcher or eSpeak).
pub fn available() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    commands("").iter().any(|command| {
        std::env::split_paths(&path).any(|dir| dir.join(command.get_program()).is_file())
    })
}

/// Said when nothing can read aloud.
pub const MISSING: &str = "Install speech-dispatcher or espeak-ng to have messages read aloud.";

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
