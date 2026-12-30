//! Phone access behind the owner's own reverse proxy, instead of
//! `tailscale serve`: where its listener binds, which peers are trusted to
//! forward to it, the header that names who is behind the proxy and the
//! login it must name, and the public host the proxy serves it as. Off by
//! default ([`WebProxy::default`]): loopback only, owner from Tailscale.
//!
//! The server reads it from `--web-*` options, `web.json` and the `web`
//! message, and tells it back in `hosting`'s `web` ([`super::relay::WebStatus`]);
//! the app edits it in Configuration → Remote access → Phone access.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use serde_json::{Value, json};

/// How phone access sits behind the owner's own proxy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebProxy {
    /// The one address it listens on; `None`: loopback (`127.0.0.1` and
    /// `::1`).
    pub bind: Option<IpAddr>,
    /// The peers, besides this machine, served: the proxies.
    pub trusted: Vec<Net>,
    /// The header the proxy names who is behind it with, instead of
    /// `Tailscale-User-Login`.
    pub identity_header: Option<String>,
    /// The login that header must name.
    pub owner: Option<String>,
    /// The name the proxy serves it as, let in as `Host` like the machine's
    /// own MagicDNS name; lowercase, without a port.
    pub host: Option<String>,
}

/// Whom phone access lets in: the login its header must name, or, without
/// either, this machine's owner as Tailscale says. Two are the same when
/// they let the same requests in: case and the spaces around don't count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    header: Option<String>,
    owner: Option<String>,
}

impl Identity {
    pub fn to_json(&self) -> Value {
        json!({"header": self.header, "owner": self.owner})
    }

    /// The identity `value` keeps ([`Self::to_json`]); none when it isn't one.
    pub fn from_json(value: &Value) -> Option<Self> {
        let text = |field: &str| match value.get(field)? {
            Value::Null => Some(None),
            Value::String(text) => Some(Some(text.clone())),
            _ => None,
        };
        Some(Self {
            header: text("header")?,
            owner: text("owner")?,
        })
    }
}

/// An IP address range: an address and how many leading bits count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Net {
    address: IpAddr,
    bits: u8,
}

impl Net {
    /// Whether `ip` is in this range; an IPv4-mapped IPv6 address counts as
    /// its IPv4 one. The range itself is canonical ([`FromStr`]).
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.address, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32u32.saturating_sub(u32::from(self.bits)))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128u32.saturating_sub(u32::from(self.bits)))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

impl FromStr for Net {
    type Err = String;

    /// `192.168.1.10`, `192.168.1.0/24`, `fd00::/8`; an IPv4-mapped IPv6
    /// range (`::ffff:192.168.1.0/120`) is its IPv4 one.
    fn from_str(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text}: not an IP address or CIDR range");
        let (address, bits) = match text.trim().split_once('/') {
            Some((address, bits)) => (address, Some(bits)),
            None => (text.trim(), None),
        };
        let address = address.parse::<IpAddr>().map_err(|_| wrong())?;
        let most = if address.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            None => most,
            Some(bits) if bits.bytes().all(|byte| byte.is_ascii_digit()) => bits
                .parse::<u8>()
                .ok()
                .filter(|bits| *bits <= most)
                .ok_or_else(wrong)?,
            Some(_) => return Err(wrong()),
        };
        match address.to_canonical() {
            IpAddr::V4(v4) if address.is_ipv6() => {
                let bits = bits.checked_sub(96).ok_or_else(wrong)?;
                Ok(Self {
                    address: IpAddr::V4(v4),
                    bits,
                })
            }
            _ => Ok(Self { address, bits }),
        }
    }
}

impl fmt::Display for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let most = if self.address.is_ipv4() { 32 } else { 128 };
        if self.bits == most {
            write!(f, "{}", self.address)
        } else {
            write!(f, "{}/{}", self.address, self.bits)
        }
    }
}

/// Headers HTTP or this server already give a meaning, and what the names of
/// more of them start with: the browser or the proxy sends them for that, so
/// they can't say who is behind the proxy. Lowercase.
const TAKEN_HEADERS: [&str; 33] = [
    "authorization",
    "cache-control",
    "connection",
    "cookie",
    "date",
    "expect",
    "forwarded",
    "from",
    "host",
    "keep-alive",
    "max-forwards",
    "origin",
    "pragma",
    "priority",
    "proxy-authorization",
    "proxy-connection",
    "range",
    "referer",
    "set-cookie",
    "tailscale-headers-info",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "upgrade-insecure-requests",
    "user-agent",
    "via",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-port",
    "x-forwarded-proto",
    "x-forwarded-server",
    "x-real-ip",
];
const TAKEN_PREFIXES: [&str; 5] = ["accept", "access-control-", "content-", "if-", "sec-"];

fn is_taken(header: &str) -> bool {
    let header = header.to_ascii_lowercase();
    TAKEN_HEADERS.contains(&header.as_str())
        || TAKEN_PREFIXES
            .iter()
            .any(|prefix| header.starts_with(prefix))
}

impl WebProxy {
    /// Whom these settings let in.
    pub fn identity(&self) -> Identity {
        let same = |text: &String| text.trim().to_ascii_lowercase();
        Identity {
            header: self.identity_header.as_ref().map(same),
            owner: self.owner.as_ref().map(same),
        }
    }

    /// Why these settings can't be used together; none when they can.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(bind) = self.bind {
            if bind.to_canonical().is_unspecified() {
                return Err(
                    "the bind address can't be a wildcard (0.0.0.0 or ::); name one address".into(),
                );
            }
            if !bind.to_canonical().is_loopback() && self.trusted.is_empty() {
                return Err(
                    "a bind address other than loopback needs at least one trusted proxy".into(),
                );
            }
        }
        if let Some(header) = &self.identity_header
            && (header.is_empty()
                || !header
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
        {
            return Err("the identity header must be a header name (letters, digits and -)".into());
        }
        if let Some(header) = &self.identity_header
            && is_taken(header)
        {
            return Err(format!(
                "the identity header can't be {header}: it already has a meaning"
            ));
        }
        if self
            .owner
            .as_ref()
            .is_some_and(|owner| owner.trim().is_empty())
        {
            return Err("the owner can't be empty".into());
        }
        if self.identity_header.is_some() != self.owner.is_some() {
            return Err("an identity header and an owner go together".into());
        }
        if !self.trusted.is_empty() && self.identity_header.is_none() {
            return Err("trusted proxies need an identity header and an owner".into());
        }
        if let Some(host) = &self.host
            && !is_host_name(host)
        {
            return Err("the public host must be a host name, without scheme or port".into());
        }
        Ok(())
    }

    /// Whether `peer` is one of the trusted proxies.
    pub fn trusts(&self, peer: IpAddr) -> bool {
        self.trusted.iter().any(|net| net.contains(peer))
    }

    /// As `web.json`, the `web` message and `hosting`'s `web` carry it.
    pub fn to_json(&self) -> Value {
        json!({
            "bind": self.bind.map(|bind| bind.to_string()),
            "trustedProxies": self.trusted.iter().map(Net::to_string).collect::<Vec<_>>(),
            "identityHeader": self.identity_header,
            "owner": self.owner,
            "host": self.host,
        })
    }

    /// Settings from `value` ([`Self::to_json`]), checked
    /// ([`Self::validate`]); a missing or `null` field is its default, and
    /// an empty string is no value.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        if !value.is_object() {
            return Err("proxy must be an object".into());
        }
        let text = |field: &str| -> Result<Option<String>, String> {
            match &value[field] {
                Value::Null => Ok(None),
                Value::String(text) if text.trim().is_empty() => Ok(None),
                Value::String(text) => Ok(Some(text.trim().to_string())),
                _ => Err(format!("{field} must be text")),
            }
        };
        let bind = text("bind")?
            .map(|bind| {
                bind.parse::<IpAddr>()
                    .map_err(|_| format!("{bind}: not an IP address"))
            })
            .transpose()?;
        let trusted = match &value["trustedProxies"] {
            Value::Null => Vec::new(),
            Value::Array(list) => list
                .iter()
                .map(|net| {
                    net.as_str()
                        .ok_or_else(|| "trustedProxies must be a list of text".to_string())?
                        .parse::<Net>()
                })
                .collect::<Result<_, _>>()?,
            _ => return Err("trustedProxies must be a list of text".into()),
        };
        let proxy = Self {
            bind,
            trusted,
            identity_header: text("identityHeader")?,
            owner: text("owner")?,
            host: text("host")?.map(|host| host.to_ascii_lowercase()),
        };
        proxy.validate()?;
        Ok(proxy)
    }
}

/// A DNS name: labels of letters, digits and `-`, split by dots.
fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(text: &str) -> Net {
        text.parse().unwrap()
    }

    fn behind_proxy() -> WebProxy {
        WebProxy {
            bind: Some("192.168.1.10".parse().unwrap()),
            trusted: vec![net("192.168.1.0/24")],
            identity_header: Some("Cf-Access-Authenticated-User-Email".into()),
            owner: Some("me@example.com".into()),
            host: Some("phone.example.com".into()),
        }
    }

    #[test]
    fn a_range_holds_the_addresses_its_leading_bits_name() {
        let lan = net("192.168.1.0/24");
        assert!(lan.contains("192.168.1.77".parse().unwrap()));
        assert!(!lan.contains("192.168.2.1".parse().unwrap()));
        // A proxy reaching an IPv6 listener over IPv4 is still itself.
        assert!(lan.contains("::ffff:192.168.1.5".parse().unwrap()));
        let one = net("10.0.0.5");
        assert!(one.contains("10.0.0.5".parse().unwrap()));
        assert!(!one.contains("10.0.0.6".parse().unwrap()));
        assert!(net("0.0.0.0/0").contains("8.8.8.8".parse().unwrap()));
        assert!(net("fd00::/8").contains("fd12::1".parse().unwrap()));
        assert!(!net("fd00::/8").contains("fe80::1".parse().unwrap()));
        assert!(!lan.contains("fd12::1".parse().unwrap()));
        assert_eq!(lan.to_string(), "192.168.1.0/24");
        assert_eq!(one.to_string(), "10.0.0.5");
        for wrong in [
            "192.168.1.0/33",
            "fd00::/129",
            "proxy.lan",
            "10.0.0.1/x",
            "10.0.0.1/",
        ] {
            assert_eq!(
                wrong.parse::<Net>(),
                Err(format!("{wrong}: not an IP address or CIDR range"))
            );
        }
    }

    #[test]
    fn a_range_written_as_ipv4_mapped_ipv6_is_its_ipv4_range() {
        let one = net("::ffff:192.168.1.5");
        assert!(one.contains("192.168.1.5".parse().unwrap()));
        assert!(one.contains("::ffff:192.168.1.5".parse().unwrap()));
        assert!(!one.contains("8.8.8.8".parse().unwrap()));
        assert!(!one.contains("192.168.1.6".parse().unwrap()));
        assert_eq!(one.to_string(), "192.168.1.5");
        assert_eq!(net(&one.to_string()), one);
        let all = net("::ffff:0:0/96");
        assert!(all.contains("8.8.8.8".parse().unwrap()));
        assert!(all.contains("::ffff:10.0.0.1".parse().unwrap()));
        assert!(!all.contains("fd12::1".parse().unwrap()));
        assert_eq!(all.to_string(), "0.0.0.0/0");
        assert_eq!(net(&all.to_string()), all);
        let lan = net("::ffff:192.168.1.0/120");
        assert_eq!(lan, net("192.168.1.0/24"));
        assert!(!lan.contains("192.168.2.1".parse().unwrap()));
        assert_eq!(
            "::ffff:0:0/95".parse::<Net>(),
            Err("::ffff:0:0/95: not an IP address or CIDR range".to_string())
        );
    }

    #[test]
    fn only_settings_that_keep_the_owner_alone_go_together() {
        assert_eq!(WebProxy::default().validate(), Ok(()));
        assert_eq!(behind_proxy().validate(), Ok(()));
        // A proxy on this machine needs no bind or trusted proxy.
        let local = WebProxy {
            identity_header: Some("X-Auth-Request-Email".into()),
            owner: Some("me@example.com".into()),
            ..WebProxy::default()
        };
        assert_eq!(local.validate(), Ok(()));
        let wrong = |change: fn(&mut WebProxy)| {
            let mut proxy = behind_proxy();
            change(&mut proxy);
            proxy.validate().unwrap_err()
        };
        assert_eq!(
            wrong(|proxy| proxy.bind = Some("0.0.0.0".parse().unwrap())),
            "the bind address can't be a wildcard (0.0.0.0 or ::); name one address"
        );
        assert_eq!(
            wrong(|proxy| proxy.bind = Some("::".parse().unwrap())),
            "the bind address can't be a wildcard (0.0.0.0 or ::); name one address"
        );
        assert_eq!(
            wrong(|proxy| proxy.bind = Some("::ffff:0.0.0.0".parse().unwrap())),
            "the bind address can't be a wildcard (0.0.0.0 or ::); name one address"
        );
        assert_eq!(
            wrong(|proxy| proxy.trusted.clear()),
            "a bind address other than loopback needs at least one trusted proxy"
        );
        assert_eq!(
            wrong(|proxy| {
                proxy.identity_header = None;
                proxy.owner = None;
            }),
            "trusted proxies need an identity header and an owner"
        );
        assert_eq!(
            wrong(|proxy| proxy.owner = None),
            "an identity header and an owner go together"
        );
        assert_eq!(
            wrong(|proxy| proxy.identity_header = None),
            "an identity header and an owner go together"
        );
        assert_eq!(
            wrong(|proxy| proxy.identity_header = Some("X Email:".into())),
            "the identity header must be a header name (letters, digits and -)"
        );
        assert_eq!(
            wrong(|proxy| proxy.owner = Some(" ".into())),
            "the owner can't be empty"
        );
        for host in [
            "https://phone.example.com",
            "phone.example.com:443",
            "",
            "a..b",
        ] {
            let mut proxy = behind_proxy();
            proxy.host = Some(host.into());
            assert_eq!(
                proxy.validate(),
                Err("the public host must be a host name, without scheme or port".into()),
                "{host}"
            );
        }
        // Loopback named explicitly needs no trusted proxy.
        let loopback = WebProxy {
            bind: Some("::1".parse().unwrap()),
            ..WebProxy::default()
        };
        assert_eq!(loopback.validate(), Ok(()));
    }

    #[test]
    fn a_header_that_already_means_something_names_nobody() {
        let named = |header: &str| WebProxy {
            identity_header: Some(header.into()),
            owner: Some("me@example.com".into()),
            ..WebProxy::default()
        };
        for header in [
            "Host",
            "host",
            "Origin",
            "Cookie",
            "Authorization",
            "Connection",
            "Transfer-Encoding",
            "Content-Type",
            "content-length",
            "Sec-Fetch-Site",
            "Accept-Language",
            "If-Match",
            "User-Agent",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Port",
            "X-Forwarded-Proto",
            "X-Forwarded-Server",
            "X-Real-Ip",
            "Tailscale-Headers-Info",
        ] {
            let why = format!("the identity header can't be {header}: it already has a meaning");
            assert_eq!(named(header).validate(), Err(why.clone()));
            assert_eq!(WebProxy::from_json(&named(header).to_json()), Err(why));
        }
        for header in [
            "Tailscale-User-Login",
            "X-Auth-Request-Email",
            "Cf-Access-Authenticated-User-Email",
            "X-Forwarded-User",
            "X-Forwarded-Email",
            "Remote-User",
        ] {
            assert_eq!(named(header).validate(), Ok(()), "{header}");
        }
    }

    #[test]
    fn proxy_settings_go_to_json_and_back() {
        let proxy = behind_proxy();
        let value = proxy.to_json();
        assert_eq!(
            value,
            json!({
                "bind": "192.168.1.10",
                "trustedProxies": ["192.168.1.0/24"],
                "identityHeader": "Cf-Access-Authenticated-User-Email",
                "owner": "me@example.com",
                "host": "phone.example.com",
            })
        );
        assert_eq!(WebProxy::from_json(&value), Ok(proxy));
        assert_eq!(
            WebProxy::from_json(&WebProxy::default().to_json()),
            Ok(WebProxy::default())
        );
        // Empty fields are no value; the host is lowercase.
        let typed = json!({"bind": "", "owner": " ", "host": "Phone.Example.COM"});
        assert_eq!(
            WebProxy::from_json(&typed).map(|proxy| proxy.host),
            Ok(Some("phone.example.com".into()))
        );
        assert_eq!(WebProxy::from_json(&json!({})), Ok(WebProxy::default()));
        for (wrong, why) in [
            (json!("x"), "proxy must be an object"),
            (json!({"bind": "lan"}), "lan: not an IP address"),
            (json!({"bind": 3}), "bind must be text"),
            (
                json!({"trustedProxies": "10.0.0.1"}),
                "trustedProxies must be a list of text",
            ),
            (
                json!({"trustedProxies": ["10.0.0.1"]}),
                "trusted proxies need an identity header and an owner",
            ),
        ] {
            assert_eq!(WebProxy::from_json(&wrong), Err(why.to_string()), "{wrong}");
        }
    }

    #[test]
    fn only_the_trusted_peers_are_proxies() {
        let proxy = behind_proxy();
        assert!(proxy.trusts("192.168.1.2".parse().unwrap()));
        assert!(!proxy.trusts("10.0.0.2".parse().unwrap()));
        assert!(!WebProxy::default().trusts("192.168.1.2".parse().unwrap()));
    }
}
