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
    /// Discord wants a captcha solved before doing this; retry with the
    /// answer (see [`CaptchaAnswer`]).
    #[error("Discord wants you to solve a captcha first")]
    CaptchaRequired(CaptchaChallenge),
}

/// An hCaptcha Discord demands, from a 400 reply's `captcha_*` fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptchaChallenge {
    pub sitekey: String,
    pub rqdata: Option<String>,
    pub rqtoken: Option<String>,
    pub session_id: Option<String>,
}

impl CaptchaChallenge {
    /// Reads a reply's body; None unless it asks for an hCaptcha. The site
    /// key goes into a web page, so only the characters one is made of are
    /// taken.
    pub fn parse(body: &[u8]) -> Option<Self> {
        let body: serde_json::Value = serde_json::from_slice(body).ok()?;
        body.get("captcha_key")?;
        if body["captcha_service"]
            .as_str()
            .is_some_and(|service| service != "hcaptcha")
        {
            return None;
        }
        let sitekey = body["captcha_sitekey"].as_str()?.to_owned();
        let sane = !sitekey.is_empty()
            && sitekey.len() <= 64
            && sitekey
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !sane {
            return None;
        }
        let text = |key: &str| body[key].as_str().map(str::to_owned);
        Some(Self {
            sitekey,
            rqdata: text("captcha_rqdata"),
            rqtoken: text("captcha_rqtoken"),
            session_id: text("captcha_session_id"),
        })
    }

    /// The answer to send back once the widget gives `key`.
    pub fn answer(&self, key: String) -> CaptchaAnswer {
        CaptchaAnswer {
            key,
            rqtoken: self.rqtoken.clone(),
            session_id: self.session_id.clone(),
        }
    }
}

/// A solved captcha, sent as headers on the request Discord refused, as
/// its web client does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptchaAnswer {
    pub key: String,
    pub rqtoken: Option<String>,
    pub session_id: Option<String>,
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
    use super::{CaptchaChallenge, MfaChallenge};

    #[test]
    fn reads_an_hcaptcha_challenge_only() {
        let body = br#"{"captcha_key":["captcha-required"],"captcha_sitekey":"a9b5fb07-92ff-493f-86fe-352a2803b3df","captcha_service":"hcaptcha","captcha_session_id":"sess","captcha_rqdata":"data","captcha_rqtoken":"tok"}"#;
        let challenge = CaptchaChallenge::parse(body).unwrap();
        assert_eq!(challenge.sitekey, "a9b5fb07-92ff-493f-86fe-352a2803b3df");
        assert_eq!(challenge.rqdata.as_deref(), Some("data"));
        let answer = challenge.answer("key".into());
        assert_eq!(answer.rqtoken.as_deref(), Some("tok"));
        assert_eq!(answer.session_id.as_deref(), Some("sess"));
        assert!(
            CaptchaChallenge::parse(br#"{"code":50035,"message":"Invalid Form Body"}"#).is_none()
        );
        assert!(
            CaptchaChallenge::parse(br#"{"captcha_key":["x"],"captcha_sitekey":"<script>"}"#)
                .is_none()
        );
        assert!(
            CaptchaChallenge::parse(
                br#"{"captcha_key":["x"],"captcha_sitekey":"abc","captcha_service":"recaptcha"}"#
            )
            .is_none()
        );
    }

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
