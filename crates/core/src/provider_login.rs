//! What a failed request says about the provider's stored login.

/// What a provider answers when it no longer accepts the stored refresh
/// token: OAuth's own code, then OpenAI's.
const REFUSED: [&str; 3] = [
    "invalid_grant",
    "refresh_token_invalidated",
    "invalid_refresh_token",
];

/// The provider whose OAuth login expired, when that is why the request
/// failed: the refresh token was refused ([`REFUSED`]), so only signing in
/// again helps. Any other refresh failure (network, server) is `None`.
pub fn expired_login(error: &str) -> Option<&str> {
    let (_, rest) = error.split_once("OAuth refresh failed for ")?;
    let (provider, reason) = rest.split_once(':')?;
    (!provider.is_empty() && REFUSED.iter().any(|code| reason.contains(code))).then_some(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_refresh_names_the_provider() {
        let error = "OAuth refresh failed for openai-codex: token refresh request failed. \
                     body={\"error\": \"invalid_grant\"}; stack=Error\n    at postJson (a.js:1:1)";
        assert_eq!(expired_login(error), Some("openai-codex"));
        assert_eq!(
            expired_login(&format!("Compaction failed: {error}")),
            Some("openai-codex")
        );
    }

    #[test]
    fn openai_s_refused_refresh_is_an_expired_login() {
        for code in ["refresh_token_invalidated", "invalid_refresh_token"] {
            let error = format!(
                "OAuth refresh failed for openai-codex: OpenAI Codex token refresh failed (401): \
                 {{\"error\": {{\"code\": \"{code}\"}}}}"
            );
            assert_eq!(expired_login(&error), Some("openai-codex"), "{code}");
        }
    }

    #[test]
    fn other_failures_are_not_an_expired_login() {
        for error in [
            "OAuth refresh failed for anthropic: fetch failed",
            "OAuth refresh failed for anthropic: HTTP request failed. status=503",
            "HTTP request failed. status=400; body={\"error\": \"invalid_grant\"}",
            "OAuth refresh failed for : invalid_grant",
        ] {
            assert_eq!(expired_login(error), None, "{error}");
        }
    }
}
