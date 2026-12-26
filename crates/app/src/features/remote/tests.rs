use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use gentle_core::remote_host::RemoteHost;
use gentle_core::remote_machines::ServerAddress;
use gpui_kit::TestAppContext;
use pi_rpc::remote::relay::{self as wire, HostSetting, Hosting, TailnetStatus};
use pi_rpc::remote::{Device, PairingRequest};
use serde_json::json;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use super::{
    KEY, decide, get, heard_from_this_machine, listening, load, set, test_notify,
    this_machine_lost, web_forward_url, web_proxy_from_text, web_public_url, web_serve_target,
};
use crate::shared::themes;

mod agents;
mod machines;
mod remote_tabs;

/// A fresh folder for one test's settings and host files, removed after.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "gentle-remote-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn settings(&self) -> PathBuf {
        self.0.join("settings.json")
    }

    fn start(&self, cx: &mut TestAppContext) {
        let (store, dir) = (self.settings(), self.0.join("remote"));
        cx.update(|cx| load(Some(store), Some(dir), false, cx));
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn free_port() -> u16 {
    super::test_port()
}

fn on(port: u16) -> RemoteHost {
    RemoteHost {
        enabled: true,
        listen: Ipv4Addr::LOCALHOST.into(),
        port,
        reach: "127.0.0.1".into(),
    }
}

fn local(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

/// This machine's server says `message`; whether the app took it as about
/// its host.
fn hear(message: serde_json::Value, cx: &mut TestAppContext) -> bool {
    cx.update(|cx| heard_from_this_machine(&message, cx))
}

/// The server says it listens as `setting` asks, or why not.
fn hosting(setting: &RemoteHost, error: Option<&str>) -> serde_json::Value {
    wire::hosting(&listening_as(setting, error))
}

fn listening_as(setting: &RemoteHost, error: Option<&str>) -> Hosting {
    Hosting {
        setting: HostSetting {
            enabled: setting.enabled,
            address: setting.listen,
            port: setting.port,
        },
        listening: (setting.enabled && error.is_none()).then(|| setting.socket_addr()),
        error: error.map(str::to_string),
        request: None,
        tailnet: None,
    }
}

#[test]
fn the_proxy_fields_become_settings_checked_like_the_server_will() {
    let proxy = web_proxy_from_text(
        " 192.168.1.10 ",
        "192.168.1.0/24, 10.0.0.5,, ",
        "Cf-Access-Authenticated-User-Email",
        "me@example.com",
        "Phone.Example.com",
    )
    .unwrap();
    assert_eq!(proxy.bind, Some("192.168.1.10".parse().unwrap()));
    let trusted: Vec<_> = proxy.trusted.iter().map(ToString::to_string).collect();
    assert_eq!(trusted, ["192.168.1.0/24", "10.0.0.5"]);
    assert_eq!(proxy.host.as_deref(), Some("phone.example.com"));
    // All fields empty is today's behavior.
    assert_eq!(
        web_proxy_from_text("", " ", "", "", ""),
        Ok(pi_rpc::remote::proxy::WebProxy::default())
    );
    // What the model refuses is told as it says it, and not sent.
    let refused = |bind, trusted, header, owner, host| {
        web_proxy_from_text(bind, trusted, header, owner, host).unwrap_err()
    };
    assert_eq!(
        refused("192.168.1.10", "", "", "", ""),
        "a bind address other than loopback needs at least one trusted proxy"
    );
    assert_eq!(
        refused("", "", "X-User", "", ""),
        "an identity header and an owner go together"
    );
    assert_eq!(
        refused("", "proxy.lan", "X-User", "me", ""),
        "proxy.lan: not an IP address or CIDR range"
    );
    assert_eq!(refused("lan", "", "", "", ""), "lan: not an IP address");
    assert_eq!(
        refused("", "", "X-User", "me", "https://phone.example.com"),
        "the public host must be a host name, without scheme or port"
    );
}

#[test]
fn the_proxy_is_told_where_to_forward_and_where_the_phone_opens() {
    let mut web = wire::WebStatus {
        on: true,
        port: 8123,
        error: None,
        prefix: "secret".into(),
        proxy: Default::default(),
    };
    assert_eq!(web_forward_url(&web), "http://127.0.0.1:8123/secret/");
    assert_eq!(web_public_url(&web), None);
    web.proxy = web_proxy_from_text(
        "192.168.1.10",
        "10.0.0.0/8",
        "X-User",
        "me",
        "Phone.Example.com",
    )
    .unwrap();
    assert_eq!(web_forward_url(&web), "http://192.168.1.10:8123/secret/");
    assert_eq!(
        web_public_url(&web).as_deref(),
        Some("https://phone.example.com/secret/")
    );
    web.proxy = web_proxy_from_text("fd00::5", "fd00::/8", "X-User", "me", "").unwrap();
    assert_eq!(web_forward_url(&web), "http://[fd00::5]:8123/secret/");
}

/// `tailscale serve` is told the bind address too, so it reaches the
/// listener wherever it listens: the address the proxy forwards to.
#[test]
fn tailscale_serve_targets_the_address_phone_access_listens_on() {
    let mut web = wire::WebStatus {
        on: true,
        port: 47472,
        error: None,
        prefix: "secret".into(),
        proxy: Default::default(),
    };
    assert_eq!(web_serve_target(&web), "http://127.0.0.1:47472/secret");
    web.proxy = web_proxy_from_text("192.168.1.10", "10.0.0.0/8", "X-User", "me", "").unwrap();
    assert_eq!(web_serve_target(&web), "http://192.168.1.10:47472/secret");
    web.proxy = web_proxy_from_text("::1", "", "", "", "").unwrap();
    assert_eq!(web_serve_target(&web), "http://[::1]:47472/secret");
    assert_eq!(
        web_forward_url(&web),
        format!("{}/", web_serve_target(&web))
    );
}

/// The relay tags the generative UI's events and routes their outcome by
/// the extension's own names, which it spells itself too.
#[test]
fn the_relay_knows_the_generative_ui_event_and_outcome_names() {
    let command = format!("/{}", gentle_core::genui::EVENT_COMMAND);
    assert_eq!(pi_rpc::remote::relay::UI_EVENT_COMMAND, command);
    assert_eq!(
        pi_rpc::remote::relay::UI_OUTCOME_WIDGET,
        gentle_core::genui::OUTCOME_WIDGET
    );
}

/// The variables a local tab's agent may be given through this machine's
/// server are the ones the app sets per tab, by the app's own names.
#[test]
fn the_server_allows_the_variables_a_tab_sets() {
    let mut allowed = pi_rpc::remote::relay::LAUNCH_ENV.to_vec();
    allowed.sort_unstable();
    let mut ours = vec![
        gentle_core::genui::mode::ENV,
        gentle_core::web_browsers::DESIGN_OPEN_BROWSER_ENV,
        crate::features::canvas::AGENT_ENV,
        crate::platform::instance::AGENT_ENV,
    ];
    ours.sort_unstable();
    assert_eq!(allowed, ours);
}

#[gpui_kit::test]
fn the_host_shows_what_this_machines_server_says(cx: &mut TestAppContext) {
    let scratch = Scratch::new("hosting");
    scratch.start(cx);
    let port = free_port();
    // On, before the server answers: it says the server isn't there.
    cx.update(|cx| set(on(port), cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert_eq!(remote.listening(), None);
        assert!(
            remote
                .error()
                .is_some_and(|e| e.contains("gentle-shell-server"))
        );
    });

    assert!(hear(hosting(&on(port), None), cx));
    cx.update(|cx| {
        assert_eq!(listening(cx), Some(local(port)));
        assert_eq!(get(cx).unwrap().error(), None);
    });
    assert!(hear(hosting(&on(port), Some("address in use")), cx));
    cx.update(|cx| {
        assert_eq!(listening(cx), None);
        assert_eq!(get(cx).unwrap().error(), Some("address in use"));
    });

    // Its device list replaces the one shown, and an error of its host
    // (no session, no id) shows above it until the next list.
    let device = Device {
        name: "Phone".into(),
        key: "ed25519:abc".into(),
        added: 1,
    };
    assert!(hear(wire::devices(std::slice::from_ref(&device)), cx));
    assert!(hear(
        json!({"type": "error", "message": "could not revoke"}),
        cx
    ));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert_eq!(remote.devices(), std::slice::from_ref(&device));
        assert_eq!(remote.devices_error(), Some("could not revoke"));
    });
    assert!(hear(wire::devices(&[]), cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert!(remote.devices().is_empty());
        assert_eq!(remote.devices_error(), None);
    });

    // A session's messages are not about the host.
    assert!(!hear(
        json!({"type": "error", "session": "s1", "message": "gone"}),
        cx
    ));
    assert!(!hear(json!({"type": "sessions", "sessions": []}), cx));
}

/// Notifications show as this machine's server says them: the phones Web
/// Push reaches, ntfy without its token, and how the last test went.
#[gpui_kit::test]
fn the_notification_channels_and_the_last_test_show_as_the_server_says(cx: &mut TestAppContext) {
    let scratch = Scratch::new("notify");
    scratch.start(cx);
    cx.update(|cx| assert!(get(cx).unwrap().notify().is_none()));
    let status = wire::NotifyStatus {
        ntfy: Some(wire::NtfyStatus {
            url: "https://ntfy.sh/gentle-x1".into(),
            token_set: true,
        }),
        push_phones: 2,
    };
    assert!(hear(wire::notify_status(&status), cx));
    cx.update(|cx| assert_eq!(get(cx).unwrap().notify(), Some(&status)));

    // No server to send it: the test says so at once.
    cx.update(|cx| test_notify(wire::NotifyChannel::Ntfy, cx));
    cx.update(|cx| {
        let (channel, outcome) = get(cx).unwrap().notify_test().cloned().unwrap();
        assert_eq!(channel, wire::NotifyChannel::Ntfy);
        assert!(
            outcome
                .unwrap()
                .unwrap_err()
                .contains("gentle-shell-server")
        );
    });
    let failed = Err("ntfy answered 403: forbidden".to_string());
    assert!(hear(
        wire::notify_tested(wire::NotifyChannel::Ntfy, &failed),
        cx
    ));
    cx.update(|cx| {
        assert_eq!(
            get(cx).unwrap().notify_test(),
            Some(&(wire::NotifyChannel::Ntfy, Some(failed.clone())))
        );
    });

    // The server gone, nothing of it is shown.
    cx.update(this_machine_lost);
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert!(remote.notify().is_none() && remote.notify_test().is_none());
    });
}

#[gpui_kit::test]
fn only_the_code_asked_for_last_shows(cx: &mut TestAppContext) {
    let scratch = Scratch::new("codes");
    scratch.start(cx);
    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    hear(hosting(&on(port), None), cx);
    let link = "gentle-shell://pair?v=1&host=127.0.0.1&port=1&code=c&fp=f";
    // Nothing asked for: an answer is not this app's.
    assert!(!hear(wire::pairing("pair-1", link), cx));
    cx.update(|cx| assert!(get(cx).unwrap().pairing().is_none()));

    // Asked for (unanswered without a server), then answered.
    cx.update(|cx| {
        let remote = cx.global_mut::<super::Remote>();
        remote.pairing_id = Some("pair-7".into());
    });
    assert!(!hear(wire::pairing("pair-6", link), cx));
    assert!(hear(wire::pairing("pair-7", link), cx));
    cx.update(|cx| match get(cx).unwrap().pairing() {
        Some(Ok(pairing)) => assert_eq!(pairing.link, link),
        other => panic!("no code: {:?}", other.map(|p| p.as_ref().err())),
    });

    // A new setting takes it off the screen; the server retires it.
    cx.update(|cx| {
        set(
            RemoteHost {
                reach: "studio".into(),
                ..on(port)
            },
            cx,
        )
    });
    cx.update(|cx| assert!(get(cx).unwrap().pairing().is_none()));

    // Refused, it says why.
    cx.update(|cx| cx.global_mut::<super::Remote>().pairing_id = Some("pair-8".into()));
    assert!(hear(
        json!({"type": "error", "id": "pair-8", "message": "the pairing host isn't listening"}),
        cx
    ));
    cx.update(|cx| match get(cx).unwrap().pairing() {
        Some(Err(why)) => assert_eq!(why, "the pairing host isn't listening"),
        _ => panic!("no reason shown"),
    });
}

#[gpui_kit::test]
fn a_device_asking_to_pair_shows_with_its_code_until_answered(cx: &mut TestAppContext) {
    let scratch = Scratch::new("asking");
    scratch.start(cx);
    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    let request = PairingRequest {
        name: "Phone".into(),
        key: "phone-key".into(),
        code: "123 456".into(),
    };
    assert!(hear(
        wire::hosting(&Hosting {
            request: Some(request.clone()),
            ..listening_as(&on(port), None)
        }),
        cx
    ));
    cx.update(|cx| assert_eq!(get(cx).unwrap().pairing_request(), Some(&request)));

    // Answering needs this machine's server; without it, it says so.
    cx.update(|cx| decide(&request.key, true, cx));
    cx.update(|cx| {
        assert!(
            get(cx)
                .unwrap()
                .devices_error()
                .is_some_and(|e| e.contains("gentle-shell-server")),
        )
    });

    // Answered (here or anywhere on this machine), it goes.
    assert!(hear(hosting(&on(port), None), cx));
    cx.update(|cx| assert_eq!(get(cx).unwrap().pairing_request(), None));
}

#[gpui_kit::test]
fn the_tailnet_address_shows_as_a_qr_and_adds_as_a_server(cx: &mut TestAppContext) {
    let scratch = Scratch::new("tailnet-qr");
    scratch.start(cx);
    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    cx.update(|cx| assert!(get(cx).unwrap().tailnet().is_none()));
    let address = "tailscale://box.tail1234.ts.net:47471";
    assert!(hear(
        wire::hosting(&Hosting {
            tailnet: Some(TailnetStatus {
                address: Some(address.into()),
                error: None,
            }),
            ..listening_as(&on(port), None)
        }),
        cx
    ));
    // Only the address: no code, no key.
    let shown = cx.update(|cx| get(cx).unwrap().tailnet().map(|t| t.address.clone()));
    assert_eq!(shown.as_deref(), Some(address));

    // What the other device scans is what Machines adds.
    let added = ServerAddress::parse(address).unwrap().machine();
    assert_eq!(added.tailnet().unwrap().to_url(), address);

    // Something that isn't a tailnet address shows nothing.
    assert!(hear(
        wire::hosting(&Hosting {
            tailnet: Some(TailnetStatus {
                address: Some("https://box".into()),
                error: None,
            }),
            ..listening_as(&on(port), None)
        }),
        cx
    ));
    cx.update(|cx| assert!(get(cx).unwrap().tailnet().is_none()));
}

#[gpui_kit::test]
fn a_failed_save_is_kept_and_the_choice_still_applies(cx: &mut TestAppContext) {
    let scratch = Scratch::new("unsaved");
    // A folder where the settings file should be: it can't be written.
    std::fs::create_dir_all(scratch.settings()).unwrap();
    scratch.start(cx);
    cx.update(|cx| assert_eq!(get(cx).unwrap().save_error(), None));

    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    cx.update(|cx| {
        let remote = get(cx).unwrap();
        assert!(remote.save_error().is_some_and(|e| !e.is_empty()));
        assert_eq!(remote.setting(), &on(port));
    });
}

#[gpui_kit::test]
fn a_save_error_clears_after_a_later_save(cx: &mut TestAppContext) {
    let scratch = Scratch::new("save-clears");
    std::fs::create_dir_all(scratch.settings()).unwrap();
    scratch.start(cx);
    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    cx.update(|cx| assert!(get(cx).unwrap().save_error().is_some()));
    std::fs::remove_dir(scratch.settings()).unwrap();
    cx.update(|cx| {
        set(
            RemoteHost {
                enabled: false,
                ..on(port)
            },
            cx,
        )
    });
    cx.update(|cx| assert_eq!(get(cx).unwrap().save_error(), None));
    assert_eq!(
        themes::read_key(&scratch.settings(), KEY).unwrap()["enabled"],
        false
    );
}

/// A `tailscale://host` without a port dials where `--tailnet` listens.
#[test]
fn a_tailnet_address_defaults_to_the_servers_tailnet_port() {
    assert_eq!(
        gentle_core::remote_machines::TAILNET_PORT,
        pi_rpc::remote::tailnet::DEFAULT_PORT
    );
}
