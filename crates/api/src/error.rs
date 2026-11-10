use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] wreq::Error),
    #[error("discord returned {status}: {body}")]
    Api { status: u16, body: ApiErrorBody },
    #[error("unexpected response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("the token is invalid or expired")]
    Unauthorized,
    /// Discord wants you to confirm it's you (a password or two-factor
    /// code) before doing this; retry with [`crate::Client::finish_mfa`]'s
    /// token.
    #[error("{}", .0.message)]
    MfaRequired(MfaChallenge),
}

/// What a 401 with code 60003 asks for.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MfaChallenge {
    pub message: String,
    pub ticket: String,
    /// How you may confirm: "password", "totp", "backup", "sms", "webauthn".
    pub methods: Vec<String>,
}

impl MfaChallenge {
    /// Reads a 401's body; None unless it asks for MFA.
    pub fn parse(body: &[u8]) -> Option<Self> {
        let body: serde_json::Value = serde_json::from_slice(body).ok()?;
        if body["code"] != 60003 {
            return None;
        }
        Some(Self {
            message: body["message"].as_str().unwrap_or_default().to_owned(),
            ticket: body["mfa"]["ticket"].as_str()?.to_owned(),
            methods: body["mfa"]["methods"]
                .as_array()?
                .iter()
                .filter_map(|m| Some(m["type"].as_str()?.to_owned()))
                .collect(),
        })
    }
}

impl Error {
    pub fn code(&self) -> Option<u32> {
        match self {
            Self::Api { body, .. } => Some(body.code),
            _ => None,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Discord's JSON error envelope.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ApiErrorBody {
    pub code: u32,
    pub message: String,
    pub errors: Option<serde_json::Value>,
}

impl std::fmt::Display for ApiErrorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::MfaChallenge;

    #[test]
    fn reads_an_mfa_challenge_but_not_a_bad_token() {
        let body = br#"{"message":"Two factor is required for this operation","code":60003,
            "mfa":{"ticket":"abc","methods":[{"type":"totp","backup_codes_allowed":true},{"type":"password"}]}}"#;
        let challenge = MfaChallenge::parse(body).expect("a challenge");
        assert_eq!(challenge.ticket, "abc");
        assert_eq!(challenge.methods, ["totp", "password"]);
        assert!(MfaChallenge::parse(br#"{"message":"401: Unauthorized","code":0}"#).is_none());
    }
}
