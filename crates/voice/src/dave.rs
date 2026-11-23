//! DAVE (audio/video end-to-end encryption) state, driven by voice gateway
//! opcodes 21–31. The MLS and frame crypto live in the `davey` crate; this
//! module maps gateway messages onto it and produces the replies to send.

use std::collections::HashSet;
use std::num::NonZeroU16;

use davey::{Codec, DaveSession, MediaType, ProposalsOperationType};
use serde_json::{Value, json};

/// Highest DAVE protocol version this client implements.
pub const MAX_PROTOCOL_VERSION: u16 = 1;

pub mod op {
    pub const PREPARE_TRANSITION: u8 = 21;
    pub const EXECUTE_TRANSITION: u8 = 22;
    pub const TRANSITION_READY: u8 = 23;
    pub const PREPARE_EPOCH: u8 = 24;
    pub const EXTERNAL_SENDER: u8 = 25;
    pub const KEY_PACKAGE: u8 = 26;
    pub const PROPOSALS: u8 = 27;
    pub const COMMIT_WELCOME: u8 = 28;
    pub const ANNOUNCE_COMMIT: u8 = 29;
    pub const WELCOME: u8 = 30;
    pub const INVALID_COMMIT_WELCOME: u8 = 31;
}

/// A message to send on the voice gateway.
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    Json(Value),
    /// Opcode followed by payload.
    Binary(Vec<u8>),
}

fn binary(opcode: u8, payload: &[u8]) -> Outgoing {
    let mut frame = Vec::with_capacity(payload.len() + 1);
    frame.push(opcode);
    frame.extend_from_slice(payload);
    Outgoing::Binary(frame)
}

fn transition_ready(transition_id: u16) -> Outgoing {
    Outgoing::Json(json!({ "op": op::TRANSITION_READY, "d": { "transition_id": transition_id } }))
}

/// The acknowledgement a prepared transition expects. Transition 0 is
/// applied immediately and never acknowledged.
fn transition_ready_reply(transition_id: u16) -> Vec<Outgoing> {
    if transition_id == 0 {
        Vec::new()
    } else {
        vec![transition_ready(transition_id)]
    }
}

pub struct Dave {
    session: Option<DaveSession>,
    user_id: u64,
    channel_id: u64,
    protocol_version: u16,
    /// A prepared transition, as (transition id, protocol version), that
    /// takes effect when the voice server executes it.
    pending_transition: Option<(u16, u16)>,
    /// Users in the call, used to validate MLS proposals and welcomes.
    pub connected: HashSet<u64>,
}

impl Dave {
    pub fn new(user_id: u64, channel_id: u64) -> Self {
        let mut connected = HashSet::new();
        connected.insert(user_id);
        Self {
            session: None,
            user_id,
            channel_id,
            protocol_version: 0,
            pending_transition: None,
            connected,
        }
    }

    pub fn protocol_version(&self) -> u16 {
        self.protocol_version
    }

    /// The code users compare out of band to verify the call is private.
    pub fn privacy_code(&self) -> Option<String> {
        self.session
            .as_ref()?
            .voice_privacy_code()
            .map(str::to_owned)
    }

    fn expected_users(&self) -> Vec<u64> {
        self.connected.iter().copied().collect()
    }

    /// Called with the version from Session Description (op 4).
    pub fn start(&mut self, protocol_version: u16) -> Vec<Outgoing> {
        self.protocol_version = protocol_version;
        self.pending_transition = None;
        let Some(version) = NonZeroU16::new(protocol_version) else {
            return Vec::new();
        };
        match &mut self.session {
            Some(session) => {
                if let Err(err) = session.reinit(version, self.user_id, self.channel_id, None) {
                    tracing::warn!("DAVE reinit failed: {err}");
                }
            }
            None => match DaveSession::new(version, self.user_id, self.channel_id, None) {
                Ok(session) => self.session = Some(session),
                Err(err) => tracing::warn!("DAVE init failed: {err}"),
            },
        }
        Vec::new()
    }

    fn key_package(&mut self) -> Vec<Outgoing> {
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        match session.create_key_package() {
            Ok(package) => vec![binary(op::KEY_PACKAGE, &package)],
            Err(err) => {
                tracing::warn!("DAVE key package failed: {err}");
                Vec::new()
            }
        }
    }

    /// Resets after an unprocessable commit or welcome so the server re-adds us.
    fn recover(&mut self, transition_id: u16) -> Vec<Outgoing> {
        let mut out = vec![Outgoing::Json(json!({
            "op": op::INVALID_COMMIT_WELCOME,
            "d": { "transition_id": transition_id },
        }))];
        out.extend(self.start(self.protocol_version));
        out.extend(self.key_package());
        out
    }

    /// Handles a JSON DAVE opcode.
    pub fn handle_json(&mut self, opcode: u8, data: &Value) -> Vec<Outgoing> {
        let transition_id = data["transition_id"].as_u64().unwrap_or(0) as u16;
        match opcode {
            op::PREPARE_TRANSITION => {
                let version = data["protocol_version"].as_u64().unwrap_or(0) as u16;
                if let Some(session) = &mut self.session
                    && let Err(err) = session.prepare_transition(transition_id, version)
                {
                    tracing::warn!("DAVE prepare transition failed: {err}");
                }
                if version == 0 {
                    // Downgrade: keep accepting unencrypted media.
                    if let Some(session) = &mut self.session {
                        session.set_passthrough_mode(true, None);
                    }
                }
                // Media stays encrypted until the transition executes;
                // transition 0 (the initial one) applies straight away.
                if transition_id == 0 {
                    self.protocol_version = version;
                } else {
                    self.pending_transition = Some((transition_id, version));
                }
                transition_ready_reply(transition_id)
            }
            op::EXECUTE_TRANSITION => {
                if let Some(session) = &mut self.session
                    && let Err(err) = session.execute_transition(transition_id)
                {
                    tracing::warn!("DAVE execute transition failed: {err}");
                }
                if let Some((id, version)) = self.pending_transition
                    && id == transition_id
                {
                    self.pending_transition = None;
                    self.protocol_version = version;
                }
                Vec::new()
            }
            op::PREPARE_EPOCH => {
                let epoch = data["epoch"].as_u64().unwrap_or(0);
                let version = data["protocol_version"].as_u64().unwrap_or(0) as u16;
                if epoch == 1 {
                    // A new group is being formed: start over and apply.
                    let mut out = self.start(version);
                    out.extend(self.key_package());
                    out
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    /// Handles a binary DAVE opcode (payload excludes sequence and opcode).
    pub fn handle_binary(&mut self, opcode: u8, payload: &[u8]) -> Vec<Outgoing> {
        let expected = self.expected_users();
        match opcode {
            op::EXTERNAL_SENDER => {
                let Some(session) = &mut self.session else {
                    return Vec::new();
                };
                if let Err(err) = session.set_external_sender(payload) {
                    tracing::warn!("DAVE external sender rejected: {err}");
                    return Vec::new();
                }
                self.key_package()
            }
            op::PROPOSALS => {
                let (Some(session), Some((&kind, proposals))) =
                    (&mut self.session, payload.split_first())
                else {
                    return Vec::new();
                };
                let operation = if kind == 1 {
                    ProposalsOperationType::REVOKE
                } else {
                    ProposalsOperationType::APPEND
                };
                match session.process_proposals(operation, proposals, Some(&expected)) {
                    Ok(Some(commit)) => {
                        let mut message = commit.commit;
                        if let Some(welcome) = commit.welcome {
                            message.extend_from_slice(&welcome);
                        }
                        vec![binary(op::COMMIT_WELCOME, &message)]
                    }
                    Ok(None) => Vec::new(),
                    Err(err) => {
                        tracing::warn!("DAVE proposals failed: {err}");
                        Vec::new()
                    }
                }
            }
            op::ANNOUNCE_COMMIT | op::WELCOME => {
                let Some((transition_id, body)) = payload.split_first_chunk::<2>() else {
                    return Vec::new();
                };
                let transition_id = u16::from_be_bytes(*transition_id);
                let version = self.protocol_version;
                let Some(session) = &mut self.session else {
                    return Vec::new();
                };
                let processed = if opcode == op::ANNOUNCE_COMMIT {
                    session.process_commit(body).map_err(|e| e.to_string())
                } else {
                    session
                        .process_welcome(body, Some(&expected))
                        .map(|()| true)
                        .map_err(|e| e.to_string())
                };
                match processed {
                    Ok(true) => {
                        if let Err(err) = session.prepare_transition(transition_id, version) {
                            tracing::warn!("DAVE transition prepare failed: {err}");
                        }
                        transition_ready_reply(transition_id)
                    }
                    Ok(false) => Vec::new(),
                    Err(err) => {
                        tracing::warn!("DAVE commit/welcome rejected: {err}");
                        self.recover(transition_id)
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// Encrypts an outgoing Opus frame (or passes it through without DAVE).
    pub fn encrypt_opus(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        match &mut self.session {
            Some(session) if self.protocol_version > 0 => {
                if !session.can_encrypt() {
                    // Media can't be sent until the group is ready.
                    return None;
                }
                session.encrypt_opus(frame).ok().map(|f| f.into_owned())
            }
            _ => Some(frame.to_vec()),
        }
    }

    /// Encrypts an outgoing H.264 access unit.
    pub fn encrypt_video(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        match &mut self.session {
            Some(session) if self.protocol_version > 0 => {
                if !session.can_encrypt() {
                    return None;
                }
                session
                    .encrypt(MediaType::VIDEO, Codec::H264, frame)
                    .ok()
                    .map(|f| f.into_owned())
            }
            _ => Some(frame.to_vec()),
        }
    }

    /// Decrypts an incoming H.264 access unit from `user`.
    pub fn decrypt_video(&mut self, user: u64, frame: &[u8]) -> Option<Vec<u8>> {
        self.decrypt(user, MediaType::VIDEO, frame)
    }

    /// Decrypts an incoming Opus frame from `user`.
    pub fn decrypt_opus(&mut self, user: u64, frame: &[u8]) -> Option<Vec<u8>> {
        self.decrypt(user, MediaType::AUDIO, frame)
    }

    /// Decrypts an incoming frame (or passes it through without DAVE).
    fn decrypt(&mut self, user: u64, media: MediaType, frame: &[u8]) -> Option<Vec<u8>> {
        match &mut self.session {
            Some(session) if self.protocol_version > 0 => session.decrypt(user, media, frame).ok(),
            _ => Some(frame.to_vec()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_only_calls_pass_through() {
        let mut dave = Dave::new(1, 2);
        assert!(dave.start(0).is_empty());
        assert_eq!(dave.encrypt_opus(b"frame").as_deref(), Some(&b"frame"[..]));
        assert_eq!(
            dave.decrypt_opus(5, b"frame").as_deref(),
            Some(&b"frame"[..])
        );
    }

    #[test]
    fn downgrade_acknowledges_transition() {
        let mut dave = Dave::new(1, 2);
        dave.start(1);
        let out = dave.handle_json(
            op::PREPARE_TRANSITION,
            &json!({ "transition_id": 7, "protocol_version": 0 }),
        );
        assert_eq!(out, vec![transition_ready(7)]);
        // Still encrypting until the server executes the transition.
        assert_eq!(dave.protocol_version(), 1);
        dave.handle_json(op::EXECUTE_TRANSITION, &json!({ "transition_id": 7 }));
        assert_eq!(dave.protocol_version(), 0);
    }

    #[test]
    fn new_epoch_sends_key_package() {
        let mut dave = Dave::new(1, 2);
        let out = dave.handle_json(
            op::PREPARE_EPOCH,
            &json!({ "transition_id": 0, "epoch": 1, "protocol_version": 1 }),
        );
        // No external sender yet, but a key package is still produced.
        assert!(matches!(out.as_slice(), [Outgoing::Binary(frame)] if frame[0] == op::KEY_PACKAGE));
        // Until the group is established, nothing can be encrypted.
        assert_eq!(dave.encrypt_opus(b"frame"), None);
    }
}
