use std::path::PathBuf;

use super::{SessionView, composer_text, drawn, type_in_composer};
use gentle_core::transcript::{Block, Item};
use gpui_kit::{AppContext as _, Entity, Keystroke, TestAppContext, VisualTestContext};

// A real local match, but no backend, host, or system open/reveal action.
fn conversation<'a>(
    cx: &'a mut TestAppContext,
    label: &str,
    remote: bool,
) -> (PathBuf, Entity<SessionView>, &'a mut VisualTestContext) {
    let dir = std::env::temp_dir().join(format!(
        "conversation-{label}-{remote}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/fixture.rs"), "").unwrap();
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let mut tab = if remote {
                let at = crate::features::remote::SessionRef {
                    machine: "unknown".into(),
                    machine_name: "studio".into(),
                    session: "7".into(),
                    title: "agent".into(),
                };
                SessionView::new_remote(dir.clone(), at, window, cx)
            } else {
                SessionView::new(dir.clone(), None, window, cx, false)
            };
            tab.backend.started = true;
            tab
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    (dir, built.unwrap(), cx)
}

#[gpui::test]
fn answer_paths_belong_only_to_local_transcripts(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for remote in [false, true] {
        let (dir, tab, cx) = conversation(cx, "answer", remote);
        for source in ["`src/fixture.rs`", "`src/fixture.rs`\n\n```text\nx\n```"] {
            tab.update(cx, |tab, cx| {
                tab.transcript.items = vec![Item::Assistant {
                    blocks: vec![Block::Text(source.into())],
                    streaming: false,
                    error: None,
                }];
                tab.sync_view(cx);
                cx.notify();
            });
            assert_eq!(
                drawn(cx, "answer-path-0"),
                !remote,
                "{source}, remote={remote}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The versions of a surface that show nothing leave no gap either.
#[gpui::test]
fn older_versions_of_a_surface_leave_no_gap(cx: &mut TestAppContext) {
    use gentle_core::transcript::ToolStatus;
    use serde_json::json;

    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (dir, tab, cx) = conversation(cx, "versions", false);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(3000.)));
    let spec = json!({"files": [{"path": "src/auth.ts", "hunks": [{"id": "sig", "oldStart": 1,
        "newStart": 1, "lines": ["-login", "+signIn"]}]}]});
    let mut live_card_at = |versions: u64| {
        let shown = |version: u64| Item::Tool {
            call_id: format!("c{version}"),
            name: "gentle_ui".into(),
            args: json!({"action": "show", "kind": "review"}),
            status: ToolStatus::Done,
            output: String::new(),
            images: Vec::new(),
            details: json!({"id": "rv", "version": version, "kind": "review", "title": "Rename",
                "spec": spec}),
            duration_ms: None,
        };
        tab.update(cx, |tab, cx| {
            tab.transcript.items = (1..=versions).map(shown).collect();
            tab.transcript.touch_all();
            tab.sync_view(cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.debug_bounds("genui-hunk-bar-sig").unwrap().origin.y
    };
    let (one, two, four) = (live_card_at(1), live_card_at(2), live_card_at(4));
    assert!(two > one, "the first says it is updated below");
    assert_eq!(four, two);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn genui_refs_only_open_on_the_issuing_machine(cx: &mut TestAppContext) {
    use crate::features::genui::{DiagramEvent, Surface};
    use crate::features::session::SessionEvent;
    use gentle_core::genui::refs::CodeRef;
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    if crate::features::workspace::isolate_test_homes(
        "features::session::view_tests::conversation_only::genui_refs_only_open_on_the_issuing_machine",
    ) {
        return;
    }
    cx.update(gpui_kit::init);
    for remote in [false, true] {
        let (dir, tab, cx) = conversation(cx, "genui-ref", remote);
        let code_ref = json!({"path": "src/fixture.rs", "line": 3});
        let panel = tab.update(cx, |tab, cx| {
            tab.transcript.load_messages(&[json!({
                "role": "custom", "customType": gentle_core::genui::EVENT_MESSAGE,
                "content": [{"type": "text", "text": "Checklist"}],
                "details": {"inserted": true, "id": "list", "version": 1, "kind": "checklist",
                    "spec": {"items": [{"id": "a", "label": "Fixture", "ref": code_ref}]}}
            })]);
            tab.sync_view(cx);
            tab.genui.set_expanded(Some("list".into()), cx);
            cx.notify();
            let Some(Surface::Panel(panel)) = tab.genui.expanded() else {
                panic!("expected a checklist")
            };
            panel
        });
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        let _subscription = cx.cx.update(|cx| {
            cx.subscribe(&tab, move |_, event, _| {
                if let SessionEvent::OpenFile { path, line } = event {
                    seen.borrow_mut().push((path.clone(), *line));
                }
            })
        });
        let clicks = Rc::new(std::cell::Cell::new(0));
        let requested = clicks.clone();
        let _clicks = cx.cx.update(|cx| {
            cx.subscribe(&panel, move |_, event, _| {
                if matches!(event, DiagramEvent::OpenRef(_)) {
                    requested.set(requested.get() + 1);
                }
            })
        });
        assert!(drawn(cx, "genui-item-ref-a"));
        super::click(cx, "genui-item-ref-a");
        assert_eq!(clicks.get(), usize::from(!remote));
        // Even a surface that directly emits OpenRef cannot bypass its session.
        let before = super::warnings(cx);
        panel.update(cx, |_, cx| {
            cx.emit(DiagramEvent::OpenRef(CodeRef::parse(&code_ref).unwrap()));
        });
        assert_eq!(super::warnings(cx), before + usize::from(remote));
        let expected = vec![(dir.join("src/fixture.rs"), Some(3)); if remote { 0 } else { 2 }];
        assert_eq!(*opened.borrow(), expected);
        // Blocking local files doesn't block ordinary surface actions.
        panel.update(cx, |_, cx| {
            cx.emit(DiagramEvent::Ask("Explain the list".into()))
        });
        assert_eq!(composer_text(&tab, cx), "Explain the list");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Exercise the correlated response and the pre-RPC picker with isolated client homes.
#[gpui::test]
fn legacy_permission_fallback_stays_on_its_own_machine(cx: &mut TestAppContext) {
    use gentle_core::gentle_state::PermissionMode::{Auto, Normal};
    use pi_rpc::desktop_rpc::{Capabilities, SCHEMA};
    use serde_json::json;

    if crate::features::workspace::isolate_test_homes(
        "features::session::view_tests::conversation_only::legacy_permission_fallback_stays_on_its_own_machine",
    ) {
        return;
    }
    let config = pi_rpc::resolve_homes().config;
    assert_eq!(config, std::env::temp_dir().join("GENTLE_PI_CONFIG_HOME"));
    crate::shared::gentle_state::save_default_mode(&config, Auto).unwrap();
    cx.update(gpui_kit::init);
    let (dir, tab, remote_cx) = conversation(cx, "permission", true);
    tab.update_in(remote_cx, |tab, window, cx| {
        tab.permission.set_capabilities(Capabilities {
            methods: vec!["set_permission_mode".into()],
            events: vec![],
            schema: None,
            command: None,
            widget: None,
        });
        tab.transcript.running = true;
        // A successful host response still updates the picker without writing the client.
        for supported in [true, false] {
            let mode = if supported { Auto } else { Normal };
            let sent = tab.permission.set_permission_mode(
                tab.desktop.session(),
                super::super::to_desktop_mode(mode),
                Some(true),
            );
            let id = sent.sends[0].request.request_id();
            let record = if supported {
                super::response(
                    id,
                    json!({
                        "mode": "auto", "default_mode": "auto", "persisted": true, "changed": true,
                    }),
                )
            } else {
                super::widget(json!({
                    "schema": SCHEMA, "kind": "response", "requestId": id, "ok": false,
                    "error": {"code": "unsupported_method", "message": "not supported"},
                }))
            };
            tab.handle_batch(vec![pi_rpc::Incoming::Ui(record)], window, cx);
            assert_eq!(tab.mode, Some(Auto));
            assert_eq!(tab.default_mode, Some(Auto));
            assert!(!tab.backend.restart_pending);
            assert!(tab.permission.requested().is_none());
        }
        tab.permission.without_desktop();
        tab.choose_mode(Normal, window, cx);
        assert_eq!(tab.default_mode, Some(Auto));
        assert!(!tab.backend.restart_pending);
    });
    assert_eq!(
        crate::shared::gentle_state::read_default_mode(&config),
        Some(Auto)
    );
    std::fs::remove_dir_all(dir).unwrap();

    // A local turn still schedules the restart and writes the chosen default.
    let (tab, local_cx) = super::rooted_tab(cx);
    tab.update_in(local_cx, |tab, window, cx| {
        tab.permission.without_desktop();
        tab.note("Fixture turn".into(), cx);
        tab.transcript.running = true;
        tab.choose_mode(Normal, window, cx);
        assert!(tab.backend.restart_pending);
    });
    assert_eq!(
        crate::shared::gentle_state::read_default_mode(&config),
        Some(Normal)
    );
}

#[gpui::test]
fn a_remote_reference_is_plain_prompt_text(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (dir, tab, cx) = conversation(cx, "mention", true);
    let query = "see @src/fi";
    type_in_composer(&tab, cx, query);
    assert!(!drawn(cx, "path-menu"));
    for key in ["tab", "enter"] {
        let stroke =
            cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
        assert!(!tab.update_in(cx, |tab, window, cx| tab.path_menu_key(&stroke, window, cx)));
    }
    cx.run_until_parked();
    assert_eq!(composer_text(&tab, cx), query);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn export_does_not_choose_or_reveal_a_local_path_for_a_remote_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for remote in [false, true] {
        let (dir, tab, cx) = conversation(cx, "export", remote);
        tab.update(cx, |tab, cx| tab.run_prompt("/export".into(), cx));
        cx.run_until_parked();
        assert_eq!(cx.did_prompt_for_new_path(), !remote);
        if remote {
            let target = dir.join("out.html");
            tab.update(cx, |tab, cx| {
                tab.run_prompt(format!("/export {}", target.display()), cx)
            });
            let reason = crate::features::remote::conversation_only("studio");
            tab.read_with(cx, |tab, _| {
                assert_eq!(
                    tab.transcript
                        .items
                        .iter()
                        .filter(|item| matches!(item, Item::Notice { text, .. } if text == &reason))
                        .count(),
                    2
                );
            });
            assert!(!target.exists());
        } else {
            cx.simulate_new_path_selection(|_| None);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[gpui::test]
fn a_docs_request_from_a_surface_notices_without_crashing_the_conversation(
    cx: &mut TestAppContext,
) {
    use crate::features::genui::{DiagramEvent, Surface};
    use serde_json::json;

    if crate::features::workspace::isolate_test_homes(
        "features::session::view_tests::conversation_only::a_docs_request_from_a_surface_notices_without_crashing_the_conversation",
    ) {
        return;
    }
    cx.update(gpui_kit::init);
    let (dir, tab, cx) = conversation(cx, "genui-docs", false);
    let spec = json!({"nodes": [{"id": "api", "label": "API"}], "edges": []});
    let view = tab.update(cx, |tab, cx| {
        tab.transcript.load_messages(&[json!({
            "role": "custom", "customType": gentle_core::genui::EVENT_MESSAGE,
            "content": [{"type": "text", "text": "Flow"}],
            "details": {"inserted": true, "id": "flow", "version": 1, "kind": "diagram",
                "spec": spec}
        })]);
        tab.sync_view(cx);
        tab.genui.set_expanded(Some("flow".into()), cx);
        cx.notify();
        let Some(Surface::Diagram(view)) = tab.genui.expanded() else {
            panic!("expected a diagram")
        };
        view
    });
    assert!(drawn(cx, "genui-pin"), "the expanded diagram draws");
    let command = gentle_core::genui::export::docs_command("flow", "diagram", "Flow", &spec)
        .expect("a diagram has a docs command");
    let before = super::warnings(cx);
    view.update(cx, |_, cx| cx.emit(DiagramEvent::Request(command)));
    cx.run_until_parked();
    assert_eq!(
        super::warnings(cx),
        before + 1,
        "the tab stays alive and notices the request"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// The path the 0.1.37 crash reports decode to (#1418, #1439, #1663): the
/// backend's answer to a surface's docs request lands inside the tab's own
/// update, where the notice used to update the tab again.
#[cfg(unix)]
#[gpui::test]
fn a_docs_request_answered_by_the_backend_notices_without_crashing_the_conversation(
    cx: &mut TestAppContext,
) {
    use crate::features::genui::{DiagramEvent, Surface};
    use serde_json::json;

    // Not isolated like the test above: the fake backend's shell needs the
    // system PATH. Settling it runs until nothing is left: no animation frames.
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (dir, tab, cx) = conversation(cx, "genui-docs-answered", false);
    let backend = super::Backend::start(&tab, cx);
    let spec = json!({"nodes": [{"id": "api", "label": "API"}], "edges": []});
    let view = tab.update(cx, |tab, cx| {
        tab.transcript.load_messages(&[json!({
            "role": "custom", "customType": gentle_core::genui::EVENT_MESSAGE,
            "content": [{"type": "text", "text": "Flow"}],
            "details": {"inserted": true, "id": "flow", "version": 1, "kind": "diagram",
                "spec": spec}
        })]);
        tab.sync_view(cx);
        tab.genui.set_expanded(Some("flow".into()), cx);
        cx.notify();
        let Some(Surface::Diagram(view)) = tab.genui.expanded() else {
            panic!("expected a diagram")
        };
        view
    });
    let command = gentle_core::genui::export::docs_command("flow", "diagram", "Flow", &spec)
        .expect("a diagram has a docs command");
    let before = super::warnings(cx);
    view.update(cx, |_, cx| cx.emit(DiagramEvent::Request(command)));
    // The fake backend answers the prompt without `handled`: a warning.
    backend.settle(&tab, cx, |read| {
        read.iter().any(|command| command == "prompt")
    });
    assert_eq!(
        super::warnings(cx),
        before + 1,
        "the tab stays alive and notices the answer"
    );
    backend.stop(&tab, cx);
    std::fs::remove_dir_all(dir).unwrap();
}
