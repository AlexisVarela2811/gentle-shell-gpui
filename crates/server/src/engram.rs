//! `engram`: one of the five reads the app's Memory makes
//! (`pi_rpc::remote::relay::EngramRead`), asked of this machine's own Engram
//! for its owner, as the app asks its own: over HTTP at `ENGRAM_URL`, else
//! on loopback at `ENGRAM_PORT` (or Engram's 7437), with `ENGRAM_HTTP_TOKEN`
//! as a bearer token when set, straight there (never through a proxy the
//! environment names, which would get the token) and never following a
//! redirect. Only `GET`s of those five paths, and of `/health` before them
//! to refuse another user's Engram ([`pi_rpc::engram`]): nothing here writes.
//! The caller reads on a thread of its own: each `GET` blocks up to
//! [`wire::ENGRAM_TIMEOUT_MS`].

use std::time::Duration;

use pi_rpc::remote::relay::{self as wire, EngramAnswer, EngramRead};

/// The most of Engram's answer sent on: one exec stream's worth, which the
/// client's wait for an answer is made for.
const ANSWER_LIMIT: usize = wire::EXEC_OUTPUT_LIMIT;

/// Where this machine's Engram listens, from the server's environment.
fn base_url() -> String {
    if let Ok(url) = std::env::var("ENGRAM_URL")
        && !url.trim().is_empty()
    {
        return url.trim().trim_end_matches('/').to_string();
    }
    let port = std::env::var("ENGRAM_PORT")
        .ok()
        .filter(|p| p.parse::<u16>().is_ok())
        .unwrap_or_else(|| "7437".into());
    format!("http://127.0.0.1:{port}")
}

/// Ask this machine's Engram `read`, unless it is another user's: its status
/// and body, or why it couldn't be asked.
pub fn read(read: &EngramRead) -> Result<EngramAnswer, String> {
    if pi_rpc::engram::is_another_users(|| ask("/health", None).map(|answer| answer.body))? {
        return Err(
            "the Engram answering on this machine belongs to another user of it; setting a \
             different ENGRAM_PORT for one of the two solves it"
                .into(),
        );
    }
    let token = std::env::var("ENGRAM_HTTP_TOKEN").ok();
    ask(&read.path(), token.filter(|token| !token.is_empty()))
}

/// `GET` `path` of this machine's Engram: its status and body (`None` when
/// the body isn't JSON), or why it couldn't be asked.
fn ask(path: &str, token: Option<String>) -> Result<EngramAnswer, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_millis(wire::ENGRAM_TIMEOUT_MS)))
        .build()
        .into();
    let url = base_url();
    let secure = url.starts_with("https://");
    let mut request = agent.get(format!("{url}{path}"));
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().map_err(|error| why(&error, secure))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(ANSWER_LIMIT as u64)
        .read_to_string()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => format!(
                "Engram's answer is larger than {} MiB",
                ANSWER_LIMIT / (1024 * 1024)
            ),
            error => {
                eprintln!("engram read failed: {error}");
                "could not read Engram's answer".into()
            }
        })?;
    Ok(EngramAnswer {
        status,
        body: serde_json::from_str(&body).ok(),
    })
}

/// Why Engram couldn't be asked (over TLS when `secure`), for the client;
/// the cause itself goes to the server's log (not `ENGRAM_URL`'s text,
/// which may hold a password).
fn why(error: &ureq::Error, secure: bool) -> String {
    use std::io::ErrorKind;
    match error {
        ureq::Error::BadUri(_) => eprintln!("engram read failed: ENGRAM_URL is not a URL"),
        error => eprintln!("engram read failed: {error}"),
    }
    match error {
        ureq::Error::Io(error) if error.kind() == ErrorKind::ConnectionRefused => {
            "Engram is not running on this machine".into()
        }
        ureq::Error::Timeout(_) => format!(
            "Engram didn't answer in {} s",
            wire::ENGRAM_TIMEOUT_MS / 1000
        ),
        ureq::Error::BadUri(_) | ureq::Error::Http(_) | ureq::Error::HostNotFound => {
            "ENGRAM_URL on this machine is not an address Engram can be reached at".into()
        }
        ureq::Error::Tls(_) | ureq::Error::Pem(_) | ureq::Error::Rustls(_) => {
            "could not make a secure (TLS) connection to Engram on this machine".into()
        }
        // What isn't TLS where TLS was expected.
        ureq::Error::Io(error) if secure && error.kind() == ErrorKind::InvalidData => {
            "could not make a secure (TLS) connection to Engram on this machine".into()
        }
        _ => "could not reach Engram on this machine".into(),
    }
}
