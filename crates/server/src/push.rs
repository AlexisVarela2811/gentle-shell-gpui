//! Web Push from the host to the phones that asked for it: when a session
//! needs its owner, stops with an error or finishes, each subscribed phone
//! gets a notification with the session's title and its state, nothing of
//! the conversation (the push service, Google's or Apple's, carries it).
//!
//! The server is its own application server (RFC 8292, VAPID): a P-256 key
//! made on first use, owner-only in `<state>/web-push-key.json`, whose
//! public half the phone subscribes with. Subscriptions live owner-only in
//! `<state>/web-push.json`; one the push service says is gone (404, 410) is
//! dropped. They are of whom phone access let in when they were made
//! ([`Identity`]), and only that one's are ever loaded or sent to. Each
//! message is encrypted for its phone as RFC 8291 says
//! (`aes128gcm`, one record), with `ring`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use ring::{aead, agreement, hkdf};
use serde_json::{Value, json};

use pi_rpc::remote::proxy::Identity;
use pi_rpc::remote::relay::NotifyChannel;

use crate::hub::Hub;

/// Who the push services may contact about this sender (RFC 8292 `sub`).
const CONTACT: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui";
/// How long a push service keeps a message for a phone that is offline.
const TTL_SECONDS: u64 = 6 * 60 * 60;
/// How long a VAPID token is good for (at most a day, RFC 8292).
const TOKEN_SECONDS: u64 = 12 * 60 * 60;
/// The most subscriptions kept: phones and browsers, re-subscribed ones
/// replacing their old endpoint.
const MAX_SUBSCRIPTIONS: usize = 16;

/// The record size every message declares; one record holds it all.
const RECORD_SIZE: u32 = 4096;

/// One phone's subscription, as its browser's `PushSubscription` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub endpoint: String,
    /// The phone's P-256 public key, uncompressed (65 bytes).
    pub p256dh: Vec<u8>,
    /// Its 16-byte authentication secret.
    pub auth: Vec<u8>,
}

impl Subscription {
    /// `{endpoint, keys: {p256dh, auth}}`, base64url, as `toJSON()` gives it.
    pub fn parse(value: &Value) -> Result<Self> {
        let endpoint = value["endpoint"]
            .as_str()
            .ok_or_else(|| anyhow!("no endpoint"))?;
        if !endpoint.starts_with("https://") || endpoint.len() > 2048 {
            return Err(anyhow!("the endpoint must be an https URL"));
        }
        let key = |name: &str| {
            let text = value["keys"][name]
                .as_str()
                .ok_or_else(|| anyhow!("no {name} key"))?;
            B64.decode(text.trim_end_matches('='))
                .map_err(|_| anyhow!("the {name} key is not base64url"))
        };
        let (p256dh, auth) = (key("p256dh")?, key("auth")?);
        if p256dh.len() != 65 || p256dh[0] != 4 || auth.len() != 16 {
            return Err(anyhow!("the subscription's keys have the wrong size"));
        }
        Ok(Self {
            endpoint: endpoint.to_string(),
            p256dh,
            auth,
        })
    }

    fn to_value(&self) -> Value {
        json!({"endpoint": self.endpoint, "keys": {"p256dh": B64.encode(&self.p256dh), "auth": B64.encode(&self.auth)}})
    }
}

/// `payload` encrypted for `subscription` (RFC 8291, `aes128gcm`), with this
/// message's own `salt` and ephemeral key: the body to POST.
pub fn encrypt(
    payload: &[u8],
    subscription: &Subscription,
    salt: [u8; 16],
    ephemeral: agreement::EphemeralPrivateKey,
) -> Result<Vec<u8>> {
    let ours = ephemeral
        .compute_public_key()
        .map_err(|_| anyhow!("no public key"))?;
    let ours = ours.as_ref().to_vec();
    let theirs = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &subscription.p256dh);
    let shared = agreement::agree_ephemeral(ephemeral, &theirs, |secret| secret.to_vec())
        .map_err(|_| anyhow!("the phone's key is not a P-256 point"))?;
    seal(payload, subscription, salt, &shared, &ours)
}

/// The body for `payload` once the ECDH `shared` secret with the phone and
/// the sender's public key `ours` are known.
fn seal(
    payload: &[u8],
    subscription: &Subscription,
    salt: [u8; 16],
    shared: &[u8],
    ours: &[u8],
) -> Result<Vec<u8>> {
    // IKM = HKDF(auth, ECDH, "WebPush: info" || 0 || ua_public || as_public, 32)
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&subscription.p256dh);
    info.extend_from_slice(ours);
    let ikm = expand(&subscription.auth, shared, &info, 32)?;
    let cek = expand(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = expand(&salt, &ikm, b"Content-Encoding: nonce\0", 12)?;
    // One record: the payload, then the last record's delimiter.
    let mut record = payload.to_vec();
    record.push(2);
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek).map_err(|_| anyhow!("bad key"))?,
    );
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| anyhow!("bad nonce"))?;
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| anyhow!("could not encrypt"))?;
    if record.len() > RECORD_SIZE as usize {
        return Err(anyhow!("the message is too long for one record"));
    }
    // Header: salt, record size, the sender's public key as the key id.
    let mut body = salt.to_vec();
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(u8::try_from(ours.len()).map_err(|_| anyhow!("bad key"))?);
    body.extend_from_slice(ours);
    body.extend_from_slice(&record);
    Ok(body)
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// HKDF-SHA256: extract with `salt`, expand with `info` to `len` bytes.
fn expand(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut out = vec![0; len];
    prk.expand(&[info], Len(len))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| anyhow!("HKDF failed"))?;
    Ok(out)
}

/// This server's VAPID key.
pub struct Vapid {
    pair: EcdsaKeyPair,
}

impl Vapid {
    /// The key kept in `state`, made the first time.
    pub fn load(state: &Path) -> Result<Self> {
        let file = state.join("web-push-key.json");
        let rng = SystemRandom::new();
        let saved = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value["pkcs8"].as_str().and_then(|k| B64.decode(k).ok()));
        let pkcs8 = match saved {
            Some(pkcs8) => pkcs8,
            None => {
                let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
                    .map_err(|_| anyhow!("could not make a push key"))?;
                let pkcs8 = made.as_ref().to_vec();
                crate::saved::write_private(
                    &file,
                    &json!({"pkcs8": B64.encode(&pkcs8)}).to_string(),
                )
                .context("could not save the push key")?;
                pkcs8
            }
        };
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng)
            .map_err(|_| anyhow!("the saved push key is unreadable"))?;
        Ok(Self { pair })
    }

    /// The public key a phone subscribes with, base64url.
    pub fn public(&self) -> String {
        B64.encode(self.pair.public_key().as_ref())
    }

    /// `Authorization` for a message to `endpoint`, good until `now` + 12 h.
    pub fn authorization(&self, endpoint: &str, now: u64) -> Result<String> {
        let audience = origin(endpoint).ok_or_else(|| anyhow!("no origin in {endpoint}"))?;
        let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = B64.encode(
            json!({"aud": audience, "exp": now + TOKEN_SECONDS, "sub": CONTACT}).to_string(),
        );
        let signed = format!("{header}.{claims}");
        let signature = self
            .pair
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| anyhow!("could not sign"))?;
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            B64.encode(signature.as_ref()),
            self.public()
        ))
    }
}

/// `https://host[:port]` of `url`.
fn origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then(|| format!("https://{host}"))
}

/// The subscriptions kept in `state` for one identity. In the file, each
/// says whose it is (`"identity"`); one that doesn't, as an older server
/// wrote it, is the default identity's, Tailscale's owner.
pub struct Store {
    file: PathBuf,
    kept: Mutex<Kept>,
}

struct Kept {
    /// Whose `list` is; none while the saved settings can't be used.
    identity: Option<Identity>,
    list: Vec<Subscription>,
}

impl Store {
    /// Those of whom the settings saved in `state` let in.
    pub fn load(state: &Path) -> Self {
        Self::of(state, crate::web::saved_identity(state))
    }

    /// Those of `identity`; the file's others are left out, and dropped
    /// from it when this store is next saved.
    pub fn of(state: &Path, identity: Option<Identity>) -> Self {
        let file = state.join("web-push.json");
        let list = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter(|value| {
                let whose = match value.get("identity") {
                    None => Some(Identity::default()),
                    Some(whose) => Identity::from_json(whose),
                };
                whose == identity
            })
            .filter_map(|value| Subscription::parse(value).ok())
            .collect();
        Self {
            file,
            kept: Mutex::new(Kept { identity, list }),
        }
    }

    pub fn list(&self) -> Vec<Subscription> {
        self.kept.lock().unwrap().list.clone()
    }

    pub fn has(&self, endpoint: &str) -> bool {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .any(|s| s.endpoint == endpoint)
    }

    /// Keep `subscription`, asked for by a request let in as `from`, newest
    /// last; the oldest go past the limit. `false`: this store is another
    /// identity's by now ([`Self::hand_over`]), so it isn't kept.
    pub fn add_from(&self, from: Option<&Identity>, subscription: Subscription) -> Result<bool> {
        let mut kept = self.kept.lock().unwrap();
        if kept.identity.as_ref() != from {
            return Ok(false);
        }
        let list = &mut kept.list;
        list.retain(|s| s.endpoint != subscription.endpoint);
        list.push(subscription);
        let extra = list.len().saturating_sub(MAX_SUBSCRIPTIONS);
        list.drain(..extra);
        self.save(&kept)?;
        Ok(true)
    }

    /// Keep `subscription` as this store's own identity.
    #[cfg(test)]
    pub fn add(&self, subscription: Subscription) -> Result<()> {
        let own = self.kept.lock().unwrap().identity.clone();
        self.add_from(own.as_ref(), subscription).map(|_| ())
    }

    pub fn remove(&self, endpoint: &str) -> Result<()> {
        let mut kept = self.kept.lock().unwrap();
        let before = kept.list.len();
        kept.list.retain(|s| s.endpoint != endpoint);
        if kept.list.len() == before {
            return Ok(());
        }
        self.save(&kept)
    }

    /// Be `identity`'s from now on: what another one subscribed goes, and a
    /// request let in as another subscribes nothing more. One that can't be
    /// dropped from the file still says there whose it is, so it is never
    /// loaded for `identity`.
    pub fn hand_over(&self, identity: Identity) {
        let mut kept = self.kept.lock().unwrap();
        if kept.identity.as_ref() == Some(&identity) {
            return;
        }
        let dropped = !std::mem::take(&mut kept.list).is_empty();
        kept.identity = Some(identity);
        if dropped && let Err(error) = self.save(&kept) {
            eprintln!("could not drop the previous owner's push subscriptions: {error:#}");
        }
    }

    /// Drop every subscription: the list goes empty in memory and in the
    /// file, which is replaced with an empty one, atomically and owner
    /// only. When the saved owner changes, the phones enrolled for the old
    /// one hear no more. A save that cannot land changes nothing: the list
    /// stays as it was and the error says so — the revocation counts only
    /// once it is durable, so a restart can never reload what it could not
    /// drop.
    pub fn clear(&self) -> Result<()> {
        let mut kept = self.kept.lock().unwrap();
        let before = std::mem::take(&mut kept.list);
        if let Err(error) = self.save(&kept) {
            kept.list = before;
            return Err(error);
        }
        Ok(())
    }

    fn save(&self, kept: &Kept) -> Result<()> {
        let entry = |subscription: &Subscription| {
            let mut value = subscription.to_value();
            if kept.identity != Some(Identity::default()) {
                value["identity"] = json!(kept.identity.as_ref().map(Identity::to_json));
            }
            value
        };
        let value = Value::Array(kept.list.iter().map(entry).collect());
        crate::saved::write_private(&self.file, &value.to_string())
    }
}

/// What a session became that its owner hears of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    NeedsYou,
    Failed,
    TurnFailed,
    Finished,
}

/// The sessions' states in a `machines` list: (machine, session) → (state,
/// title, machine name, whether its last turn failed).
pub type States = std::collections::HashMap<(String, String), (String, String, String, bool)>;

pub fn states(machines: &Value) -> States {
    let mut out = States::new();
    for machine in machines.as_array().into_iter().flatten() {
        let (id, name) = (
            machine["id"].as_str().unwrap_or_default(),
            machine["name"].as_str().unwrap_or_default(),
        );
        // A machine out of reach says nothing new of its sessions.
        if machine["status"] != "connected" {
            continue;
        }
        for session in machine["sessions"].as_array().into_iter().flatten() {
            let state = session["state"].as_str().unwrap_or_default();
            let failed = session["failed"].is_string();
            let title = session["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let cwd = session["cwd"].as_str().unwrap_or_default();
                    cwd.rsplit(['/', '\\'])
                        .find(|p| !p.is_empty())
                        .unwrap_or("Session")
                        .to_string()
                });
            out.insert(
                (
                    id.to_string(),
                    session["id"].as_str().unwrap_or_default().to_string(),
                ),
                (state.to_string(), title, name.to_string(), failed),
            );
        }
    }
    out
}

/// What changed between `before` and `after` that is worth a notification:
/// a session now waiting for its owner, stopped with an error, failed its
/// turn, or done working. A session first seen says nothing.
pub fn changes(before: &States, after: &States) -> Vec<((String, String), Change)> {
    let mut out = Vec::new();
    for (key, (state, _, _, failed)) in after {
        let Some((was, ..)) = before.get(key) else {
            continue;
        };
        let change = match (was.as_str(), state.as_str()) {
            (was, "waiting") if was != "waiting" => Change::NeedsYou,
            (was, "error") if was != "error" => Change::Failed,
            ("working", "idle") if *failed => Change::TurnFailed,
            ("working", "idle") => Change::Finished,
            _ => continue,
        };
        out.push((key.clone(), change));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The notification for `change` of a session: its title and state only.
pub fn message(
    (machine, session): &(String, String),
    (title, machine_name): (&str, &str),
    change: &Change,
    question: Option<&str>,
) -> Value {
    let state = match change {
        Change::NeedsYou => "Needs you",
        Change::Failed => "Stopped with an error",
        Change::TurnFailed => "Failed",
        Change::Finished => "Finished",
    };
    json!({
        "title": title,
        "body": format!("{state} · {machine_name}"),
        "state": match change { Change::NeedsYou => "waiting", Change::Failed | Change::TurnFailed => "error", Change::Finished => "idle" },
        "machine": machine,
        "session": session,
        // The yes/no question Approve and Deny answer, that one alone.
        "confirm": question.is_some(),
        "question": question,
    })
}

/// Sends to every subscription, dropping the ones the service says are gone.
pub struct Sender {
    pub vapid: Vapid,
    pub store: Store,
    agent: ureq::Agent,
}

/// The HTTPS client notifications go out with: the platform's roots, 20 s
/// at most, a status that isn't 2xx answered rather than failed.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

impl Sender {
    pub fn new(state: &Path) -> Result<Self> {
        Ok(Self {
            vapid: Vapid::load(state)?,
            store: Store::load(state),
            agent: agent(),
        })
    }

    /// `message` to every phone; how many took it.
    pub fn send_all(&self, message: &Value, urgent: bool) -> usize {
        let payload = message.to_string();
        let mut sent = 0;
        for subscription in self.store.list() {
            match self.send(&subscription, payload.as_bytes(), urgent) {
                Delivery::Delivered => sent += 1,
                Delivery::Gone => {
                    eprintln!("phone access: a push subscription is gone; dropped");
                    let _ = self.store.remove(&subscription.endpoint);
                }
                Delivery::Failed(why) => eprintln!("phone access: could not push: {why}"),
            }
        }
        sent
    }

    /// `message` to the subscription at `endpoint` alone: a phone's test.
    pub fn send_to(&self, endpoint: &str, message: &Value) -> Result<(), String> {
        let subscription = self
            .store
            .list()
            .into_iter()
            .find(|s| s.endpoint == endpoint)
            .ok_or("this phone isn't subscribed")?;
        match self.send(&subscription, message.to_string().as_bytes(), false) {
            Delivery::Delivered => Ok(()),
            Delivery::Gone => {
                let _ = self.store.remove(endpoint);
                Err("the push service says this subscription is gone; turn notifications off and on".into())
            }
            Delivery::Failed(why) => Err(why),
        }
    }

    fn send(&self, subscription: &Subscription, payload: &[u8], urgent: bool) -> Delivery {
        let attempt = || -> Result<u16> {
            let rng = SystemRandom::new();
            let mut salt = [0u8; 16];
            rng.fill(&mut salt).map_err(|_| anyhow!("no randomness"))?;
            let ephemeral = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
                .map_err(|_| anyhow!("no key"))?;
            let body = encrypt(payload, subscription, salt, ephemeral)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let response = self
                .agent
                .post(&subscription.endpoint)
                .header(
                    "Authorization",
                    self.vapid.authorization(&subscription.endpoint, now)?,
                )
                .header("TTL", TTL_SECONDS.to_string())
                .header("Urgency", if urgent { "high" } else { "normal" })
                .header("Content-Encoding", "aes128gcm")
                .header("Content-Type", "application/octet-stream")
                .send(&body[..])?;
            Ok(response.status().as_u16())
        };
        match attempt() {
            Ok(200..=299) => Delivery::Delivered,
            Ok(404 | 410) => Delivery::Gone,
            Ok(status) => Delivery::Failed(format!("the push service answered {status}")),
            Err(error) => Delivery::Failed(format!("{error:#}")),
        }
    }
}

/// What became of one message.
enum Delivery {
    Delivered,
    /// The push service says this subscription no longer exists.
    Gone,
    Failed(String),
}

/// Watch `hub` and notify every phone, and every channel `state` keeps
/// (`notify.rs`), of what needs its owner, until the hub stops.
pub fn notify(hub: Arc<Hub>, sender: Arc<Sender>, state: PathBuf) {
    let changes_seen = hub.watch();
    let mut before = states(&hub.machines());
    while changes_seen.recv().is_ok() {
        let after = states(&hub.machines());
        let found = changes(&before, &after);
        // Read as they are now: the owner may have changed them.
        let channels = crate::notify::Channels::load(&state);
        let targets = channels.targets(!sender.store.list().is_empty());
        if !found.is_empty() && !targets.is_empty() {
            // For ntfy's link to the session; read once for them all.
            let tailnet = channels
                .ntfy
                .as_ref()
                .and_then(|_| crate::notify::tailnet_name());
            for (key, change) in found {
                let (_, title, machine_name, _) = &after[&key];
                // Approve and Deny on the notification for a yes/no question.
                let question = (change == Change::NeedsYou)
                    .then(|| hub.confirm_question(&key.0, &key.1))
                    .flatten();
                let message = message(&key, (title, machine_name), &change, question.as_deref());
                let urgent = change == Change::NeedsYou;
                crate::notify::fan_out(&targets, |channel| match channel {
                    NotifyChannel::Push => {
                        sender.send_all(&message, urgent);
                        Ok(())
                    }
                    NotifyChannel::Ntfy => match &channels.ntfy {
                        Some(ntfy) => crate::notify::send(
                            &sender.agent,
                            &crate::notify::ntfy_post(ntfy, &message, tailnet.as_deref()),
                        ),
                        None => Ok(()),
                    },
                });
            }
        }
        before = after;
    }
}

/// Run [`notify`] on its own thread.
pub fn start(
    hub: Arc<Hub>,
    sender: Arc<Sender>,
    state: PathBuf,
) -> Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("web-push".into())
        .spawn(move || notify(hub, sender, state))
        .context("could not start notifications")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machines(state: &str) -> Value {
        json!([{"id": "mac", "name": "mac", "status": "connected", "sessions": [
            {"id": "s1", "title": "", "cwd": "/Users/me/work/gentle-pi", "state": state},
        ]}])
    }

    fn failed_machines(state: &str, why: &str) -> Value {
        let mut value = machines(state);
        value[0]["sessions"][0]["failed"] = json!(why);
        value
    }

    #[test]
    fn a_session_that_needs_you_fails_or_finishes_is_worth_a_notification() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state| states(&machines(state));
        assert_eq!(
            changes(&at("working"), &at("waiting")),
            vec![(key.clone(), Change::NeedsYou)]
        );
        assert_eq!(
            changes(&at("waiting"), &at("error")),
            vec![(key.clone(), Change::Failed)]
        );
        assert_eq!(
            changes(&at("working"), &at("idle")),
            vec![(key.clone(), Change::Finished)]
        );
        assert_eq!(changes(&at("waiting"), &at("working")), vec![]);
        assert_eq!(changes(&at("idle"), &at("idle")), vec![]);
        assert_eq!(
            changes(&States::new(), &at("waiting")),
            vec![],
            "first seen"
        );
        // Its title is its folder's name when it has none; title and state only.
        let after = at("waiting");
        let (_, title, name, _) = &after[&key];
        let message = message(&key, (title, name), &Change::NeedsYou, Some("q1"));
        assert_eq!(message["title"], "gentle-pi");
        assert_eq!(message["body"], "Needs you · mac");
        assert_eq!(
            (&message["confirm"], &message["question"]),
            (&json!(true), &json!("q1"))
        );
        // An unreachable machine says nothing of its sessions.
        let mut gone = machines("waiting");
        gone[0]["status"] = json!("unreachable");
        assert_eq!(changes(&at("working"), &states(&gone)), vec![]);
    }

    #[test]
    fn a_turn_that_failed_says_so_and_a_good_turn_still_finishes() {
        let body = |from: &Value, to: &Value| {
            let (before, after) = (states(from), states(to));
            let found = changes(&before, &after);
            assert_eq!(found.len(), 1);
            let (key, change) = &found[0];
            let (_, title, name, _) = &after[key];
            message(key, (title, name), change, None)["body"]
                .as_str()
                .unwrap()
                .to_string()
        };
        // An idle session that carries a failure reason failed its turn.
        assert_eq!(
            body(
                &machines("working"),
                &failed_machines("idle", "The provider returned an error")
            ),
            "Failed · mac"
        );
        // A good turn still finishes, and what needs you or died is unchanged.
        assert_eq!(
            body(&machines("working"), &machines("idle")),
            "Finished · mac"
        );
        assert_eq!(
            body(&machines("waiting"), &machines("error")),
            "Stopped with an error · mac"
        );
        assert_eq!(
            body(&machines("working"), &machines("waiting")),
            "Needs you · mac"
        );
    }

    #[test]
    fn clearing_drops_every_subscription_in_memory_and_in_the_file() {
        let dir = std::env::temp_dir().join(format!("gss-push-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::load(&dir);
        let phone = |n: u8| Subscription {
            endpoint: format!("https://push.invalid/send/{n}"),
            p256dh: vec![4u8; 65],
            auth: vec![7u8; 16],
        };
        store.add(phone(1)).unwrap();
        store.add(phone(2)).unwrap();
        assert_eq!(store.list().len(), 2);
        assert!(store.has("https://push.invalid/send/1"));
        store.clear().unwrap();
        assert!(store.list().is_empty());
        assert!(!store.has("https://push.invalid/send/1"));
        // The file is empty too, and a store loaded from it has none.
        assert_eq!(
            std::fs::read_to_string(dir.join("web-push.json")).unwrap(),
            "[]"
        );
        assert!(Store::load(&dir).list().is_empty());
        // And it takes new subscriptions again.
        store.add(phone(3)).unwrap();
        assert_eq!(Store::load(&dir).list().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn handing_over_drops_what_the_previous_owner_subscribed_and_refuses_more() {
        let dir = std::env::temp_dir().join(format!("gss-push-over-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let phone = |n: u8| Subscription {
            endpoint: format!("https://push.invalid/send/{n}"),
            p256dh: vec![4u8; 65],
            auth: vec![7u8; 16],
        };
        let old = Identity::default();
        let new = Identity::from_json(&json!({"header": "x-auth-email", "owner": "b@x"})).unwrap();
        let store = Store::of(&dir, Some(old.clone()));
        store.add(phone(1)).unwrap();
        // The same owner's stay.
        store.hand_over(old.clone());
        assert_eq!(store.list(), [phone(1)]);
        store.hand_over(new.clone());
        assert_eq!(store.list(), []);
        assert_eq!(Store::of(&dir, Some(old.clone())).list(), []);
        assert!(!store.add_from(Some(&old), phone(2)).unwrap());
        assert!(store.add_from(Some(&new), phone(3)).unwrap());
        assert_eq!(Store::of(&dir, Some(new)).list(), [phone(3)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_clearing_that_cannot_be_persisted_leaves_the_store_as_it_was() {
        let dir = std::env::temp_dir().join(format!("gss-push-clear-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::load(&dir);
        store
            .add(Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        // A directory stands where the subscriptions are saved: the
        // atomic replace of the file cannot land.
        let file = dir.join("web-push.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(
            store.clear().is_err(),
            "a clearing that cannot be saved is not a clearing"
        );
        assert_eq!(
            store.list().len(),
            1,
            "nothing changes until the clearing is durable"
        );
        // Once the file can be written again, the clearing lands.
        std::fs::remove_dir(&file).unwrap();
        store.clear().unwrap();
        assert!(store.list().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_subscription_is_read_as_the_browser_gives_it() {
        let rng = SystemRandom::new();
        let phone = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let key = phone.compute_public_key().unwrap();
        let value = json!({"endpoint": "https://fcm.googleapis.com/fcm/send/abc", "keys": {"p256dh": B64.encode(key.as_ref()), "auth": B64.encode([7u8; 16])}});
        let parsed = Subscription::parse(&value).unwrap();
        assert_eq!(parsed.to_value(), value);
        let mut plain = value.clone();
        plain["endpoint"] = json!("http://example.com/x");
        assert!(Subscription::parse(&plain).is_err());
        let mut short = value;
        short["keys"]["auth"] = json!(B64.encode([1u8; 8]));
        assert!(Subscription::parse(&short).is_err());
    }

    // RFC 8291 §5: the example's secret, keys, salt and message give its body.
    #[test]
    fn a_message_is_encrypted_as_rfc_8291_says() {
        let d = |text: &str| B64.decode(text).unwrap();
        let subscription = Subscription {
            endpoint: "https://push.example.net/x".into(),
            p256dh: d(
                "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            ),
            auth: d("BTBZMqHH6r4Tts7J_aSIgg"),
        };
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let shared = d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
        let ours = d(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let body = seal(
            b"When I grow up, I want to be a watermelon",
            &subscription,
            salt,
            &shared,
            &ours,
        )
        .unwrap();
        assert_eq!(
            B64.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn a_vapid_token_names_the_push_service_and_is_signed_by_our_key() {
        let state = std::env::temp_dir().join(format!("gss-push-{}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        let vapid = Vapid::load(&state).unwrap();
        // The same key the next time.
        assert_eq!(Vapid::load(&state).unwrap().public(), vapid.public());
        let header = vapid
            .authorization("https://fcm.googleapis.com/fcm/send/abc", 1000)
            .unwrap();
        let token = header
            .strip_prefix("vapid t=")
            .unwrap()
            .split(", k=")
            .next()
            .unwrap();
        let parts: Vec<_> = token.split('.').collect();
        let claims: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert_eq!(claims["exp"], 1000 + TOKEN_SECONDS);
        let public = B64.decode(vapid.public()).unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, public)
            .verify(
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &B64.decode(parts[2]).unwrap(),
            )
            .unwrap();
        let _ = std::fs::remove_dir_all(state);
    }
}
