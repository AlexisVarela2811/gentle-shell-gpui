//! Shared HTTP client configuration for every outbound request the app makes.

/// Agent config builder that verifies TLS against the operating system's
/// certificate store, so corporate TLS-inspecting proxies whose root CA is
/// installed in the OS are trusted (the bundled webpki roots would reject them).
pub fn config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder().tls_config(
        ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    )
}

/// Where GitHub's pages are.
pub const GITHUB: &str = "https://github.com";

/// The tag of `repo`'s latest release, from where its public page redirects.
/// GitHub's API allows few requests without an account, shared by everyone on
/// the same network, and answers 403 once they are spent; the page doesn't.
/// `github` is [`GITHUB`] except in tests.
pub fn latest_release_tag(github: &str, repo: &str) -> Option<String> {
    let agent: ureq::Agent = config()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    let response = agent
        .head(format!("{github}/{repo}/releases/latest"))
        .call()
        .ok()?;
    let location = response.headers().get("location")?.to_str().ok()?;
    let (_, tag) = location.split_once("/releases/tag/")?;
    (!tag.is_empty()).then(|| tag.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};

    /// Answers one request with `answer`; the request line it got.
    fn serve(answer: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
            stream.write_all(answer.as_bytes()).unwrap();
            request
        });
        (url, server)
    }

    #[test]
    fn the_latest_tag_comes_from_the_redirect_of_the_public_page() {
        let (url, server) = serve(
            "HTTP/1.1 302 Found\r\nLocation: https://github.com/o/r/releases/tag/v3.9.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(latest_release_tag(&url, "o/r").as_deref(), Some("v3.9.0"));
        assert_eq!(server.join().unwrap(), "HEAD /o/r/releases/latest HTTP/1.1");
    }

    #[test]
    fn a_page_that_names_no_release_gives_no_tag() {
        for answer in [
            "HTTP/1.1 302 Found\r\nLocation: https://github.com/o/r/releases\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ] {
            let (url, server) = serve(answer);
            assert_eq!(latest_release_tag(&url, "o/r"), None);
            server.join().unwrap();
        }
    }
}
