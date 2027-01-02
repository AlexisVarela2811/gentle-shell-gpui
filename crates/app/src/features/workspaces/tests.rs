use std::path::PathBuf;

use super::store::{load_from, save_to};
use super::{
    Badge, BadgeColor, BadgeIcon, MachineItem, ProjectGroupStyle, SavedMachinePin,
    SavedMachineWorkspace, SavedPane, SavedState, SavedTab, SavedWorkspace, TabLayout, TabStamps,
    VERSION,
};
use crate::shared::pane::{PaneKind, PaneTree, SplitAxis};

fn sample() -> SavedState {
    let agent = SavedPane {
        kind: PaneKind::Agent,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: Some(PathBuf::from("/tmp/sessions/a.jsonl")),
        title: None,
        served: None,
        agent: None,
    };
    let terminal = SavedPane {
        kind: PaneKind::Terminal,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: None,
        title: None,
        served: None,
        agent: None,
    };
    let file = SavedPane {
        kind: PaneKind::File,
        cwd: PathBuf::from("/tmp/project"),
        path: Some(PathBuf::from("/tmp/project/README.md")),
        session: None,
        title: None,
        served: None,
        agent: None,
    };
    SavedState {
        version: VERSION,
        current: 1,
        workspaces: vec![
            SavedWorkspace {
                name: "Default".into(),
                root: PathBuf::from("/tmp"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    layout: PaneTree::Leaf(agent.clone()),
                    pinned: true,
                    focused: 0,
                }],
                active_tab: 0,
                last_active: 10,
                badge: Badge::default(),
                sidebar_expanded: true,
                project_group: None,
            },
            SavedWorkspace {
                name: "project".into(),
                root: PathBuf::from("/tmp/project"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    pinned: false,
                    layout: PaneTree::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.4,
                        first: Box::new(PaneTree::Leaf(agent)),
                        second: Box::new(PaneTree::Split {
                            axis: SplitAxis::Vertical,
                            ratio: 0.5,
                            first: Box::new(PaneTree::Leaf(terminal)),
                            second: Box::new(PaneTree::Leaf(file)),
                        }),
                    },
                    focused: 2,
                }],
                active_tab: 0,
                last_active: 20,
                sidebar_expanded: false,
                project_group: None,
                badge: Badge {
                    icon: Some(BadgeIcon::Rocket),
                    color: Some(BadgeColor::Teal),
                },
            },
        ],
        sidebar: false,
        tab_layout: TabLayout::Vertical,
        presentation: None,
        tabs_sidebar_width: 300.,
        files_sidebar_width: 350.,
        sidebar_compact: true,
        tabs_sidebar_hidden: true,
        recent_folders: vec![PathBuf::from("/tmp/deleted"), PathBuf::from("/tmp/project")],
        collapsed_project_groups: Vec::new(),
        project_groups: Vec::new(),
        machine_workspaces: Vec::new(),
        machine_pins: Vec::new(),
        folded_machines: Vec::new(),
        command_center: Vec::new(),
    }
}

/// Recent folders round-trip in order; a file from before them loads with
/// none, and an empty list stays out of the file.
#[test]
fn recent_folders_are_optional() {
    let state = sample();
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["recent_folders"],
        serde_json::json!(["/tmp/deleted", "/tmp/project"])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back.recent_folders, state.recent_folders);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("recent_folders");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.recent_folders.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(SavedState::default()).unwrap();
    assert!(empty.get("recent_folders").is_none());
}

/// Workspaces on another machine round-trip in order, each with its machine,
/// name, folder as that machine spells it, fold and badge; a file from before them
/// loads with none and keeps its workspaces, and an empty list stays out of
/// the file.
#[test]
fn machine_workspaces_are_optional() {
    let mut state = sample();
    state.machine_workspaces = vec![
        SavedMachineWorkspace {
            machine: "SHA256:wsl".into(),
            name: "app".into(),
            root: "/home/me/code/app".into(),
            sidebar_expanded: true,
            badge: Badge {
                icon: Some(BadgeIcon::Rocket),
                color: Some(BadgeColor::Teal),
            },
        },
        SavedMachineWorkspace {
            machine: "SHA256:box".into(),
            name: "site".into(),
            root: "C:/Work/Site".into(),
            sidebar_expanded: false,
            badge: Badge::default(),
        },
    ];
    let json = serde_json::to_value(&state).unwrap();
    // A badge left as its name picks it stays out of the file.
    assert_eq!(
        json["machine_workspaces"],
        serde_json::json!([
            {"machine": "SHA256:wsl", "name": "app", "root": "/home/me/code/app", "sidebar_expanded": true,
             "badge": {"icon": "rocket", "color": "teal"}},
            {"machine": "SHA256:box", "name": "site", "root": "C:/Work/Site", "sidebar_expanded": false},
        ])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);
    // A machine workspace saved without its fold shows expanded.
    let unfolded: SavedMachineWorkspace = serde_json::from_value(
        serde_json::json!({"machine": "SHA256:wsl", "name": "app", "root": "/a"}),
    )
    .unwrap();
    assert!(unfolded.sidebar_expanded);
    // One saved before badges reads with the badge its name picks.
    assert!(unfolded.badge.is_default());
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("machine_workspaces");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.machine_workspaces.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(sample()).unwrap();
    assert!(empty.get("machine_workspaces").is_none());
    assert!(SavedState::default().machine_workspaces.is_empty());
}

/// Where a machine's sessions and shells were dragged round-trips in
/// order: each with its machine, kind and id, and the workspace root it
/// lists under (none: the machine's own list). A file from before them
/// loads with none, an empty list stays out of the file, and one of a kind
/// this build doesn't know is skipped, keeping the rest of the file.
#[test]
fn folded_machines_are_saved_and_optional() {
    let mut state = sample();
    let open = serde_json::to_value(&state).unwrap();
    assert!(open.get("folded_machines").is_none());
    let read: SavedState = serde_json::from_value(open).unwrap();
    assert!(read.folded_machines.is_empty());
    state.folded_machines = vec!["box".into()];
    let json = serde_json::to_value(&state).unwrap();
    let read: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(read.folded_machines, ["box"]);
}

#[test]
fn machine_pins_are_optional() {
    let mut state = sample();
    state.machine_pins = vec![
        SavedMachinePin {
            machine: "SHA256:wsl".into(),
            item: MachineItem::Terminal("t1".into()),
            root: Some("/srv/app".into()),
        },
        SavedMachinePin {
            machine: "SHA256:wsl".into(),
            item: MachineItem::Session("s1".into()),
            root: None,
        },
    ];
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["machine_pins"],
        serde_json::json!([
            {"machine": "SHA256:wsl", "terminal": "t1", "root": "/srv/app"},
            {"machine": "SHA256:wsl", "session": "s1"},
        ])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);
    let mut newer = json.clone();
    newer["machine_pins"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"machine": "SHA256:wsl", "browser": "b1"}));
    let read: SavedState = serde_json::from_value(newer).unwrap();
    assert_eq!(read.machine_pins, state.machine_pins);
    assert_eq!(read.workspaces, state.workspaces);
    // A hand-edited null reads as none and keeps the rest of the file.
    let mut nulled = json.clone();
    nulled["machine_pins"] = serde_json::Value::Null;
    let read: SavedState = serde_json::from_value(nulled).unwrap();
    assert!(read.machine_pins.is_empty());
    assert_eq!(read.workspaces, state.workspaces);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("machine_pins");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.machine_pins.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(sample()).unwrap();
    assert!(empty.get("machine_pins").is_none());
}

/// An icon or color saved by a newer build reads as unset, keeping the rest
/// of the badge and the workspace.
#[test]
fn unknown_badge_values_read_as_unset() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["workspaces"][1]["badge"]["icon"] = "unicorn".into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(
        state.workspaces[1].badge,
        Badge {
            icon: None,
            color: Some(BadgeColor::Teal),
        }
    );
    // A workspace without a chosen badge doesn't write one.
    let plain = serde_json::to_value(&state.workspaces[0]).unwrap();
    assert!(plain.get("badge").is_none());
}

#[test]
fn restores_legacy_compact_rail_and_width() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [], "tab_layout": "vertical",
        "sidebar_compact": true, "sidebar_width": 340.
    }))
    .unwrap();
    assert!(state.sidebar_compact);
    assert_eq!(state.tabs_sidebar_width, 340.);
    assert_eq!(state.files_sidebar_width, 260.);
    // A legacy file never had an explicit hidden flag: the panel shows.
    assert!(!state.tabs_sidebar_hidden);
    let stored = serde_json::to_value(state).unwrap();
    assert_eq!(stored["sidebar_width"], 340.);
    assert!(stored.get("tabs_sidebar_width").is_none());
}

#[test]
fn mixed_sidebar_width_keys_keep_workspaces_and_prefer_modern_width() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["sidebar_width"] = 371.0.into();
    json["tabs_sidebar_width"] = 333.0.into();
    json["files_sidebar_width"] = 302.0.into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(state.workspaces, sample().workspaces);
    assert_eq!(state.tabs_sidebar_width, 333.);
    assert_eq!(state.files_sidebar_width, 302.);
    assert_eq!(serde_json::to_value(&state).unwrap()["sidebar_width"], 333.);
}

#[test]
fn json_round_trip() {
    let state = sample();
    let json = serde_json::to_string(&state).unwrap();
    let back: SavedState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, state);
    // Optional fields stay out of the file and default back in.
    assert!(!json.contains("\"path\":null"));
    let minimal: SavedState =
        serde_json::from_str(r#"{"workspaces":[{"name":"x","root":"/x"}]}"#).unwrap();
    assert_eq!(minimal.workspaces[0].tabs.len(), 0);
    assert_eq!(minimal.current, 0);
    // A file from before the sidebar was saved keeps it showing.
    assert!(minimal.sidebar);
    assert!(minimal.workspaces[0].sidebar_expanded);
    assert!(minimal.workspaces[0].project_group.is_none());
    assert!(minimal.collapsed_project_groups.is_empty());
    assert!(!json.contains("project_group"));
    assert_eq!(minimal.tab_layout, TabLayout::Horizontal);
    assert!(!minimal.sidebar_compact);
    assert!(back.sidebar_compact);
    assert!(!minimal.tabs_sidebar_hidden);
    assert!(back.tabs_sidebar_hidden);
    assert!(minimal.workspaces[0].tabs.is_empty());
    assert!(back.workspaces[0].tabs[0].pinned);
    // Both sidebar widths round-trip and legacy files default to 260.
    assert_eq!(back.tabs_sidebar_width, 300.);
    assert_eq!(back.files_sidebar_width, 350.);
    assert_eq!(
        minimal.tabs_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );
    assert_eq!(
        minimal.files_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );

    // Data saved before this feature must still load without layout or pin fields.
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy.as_object_mut().unwrap().remove("tab_layout");
    legacy.as_object_mut().unwrap().remove("sidebar_width");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("files_sidebar_width");
    legacy["workspaces"][0]["tabs"][0]
        .as_object_mut()
        .unwrap()
        .remove("pinned");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert_eq!(old.tab_layout, TabLayout::Horizontal);
    assert!(!old.workspaces[0].tabs[0].pinned);
    assert_eq!(old.tabs_sidebar_width, 260.);
    assert_eq!(old.files_sidebar_width, 260.);
    assert_eq!(SavedState::default().sidebar, minimal.sidebar);
}

#[test]
fn project_groups_round_trip() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            { "name": "General", "root": "/general", "project_group": "Example" },
            { "name": "Portal", "root": "/portal", "project_group": "Example" },
            { "name": "Other", "root": "/other" }
        ],
        "collapsed_project_groups": ["Example"]
    }))
    .unwrap();
    let saved = serde_json::to_value(state).unwrap();
    assert_eq!(saved["workspaces"][0]["project_group"], "Example");
    assert_eq!(saved["workspaces"][1]["project_group"], "Example");
    assert!(saved["workspaces"][2].get("project_group").is_none());
    assert_eq!(
        saved["collapsed_project_groups"],
        serde_json::json!(["Example"])
    );
}

#[test]
fn project_group_styles_round_trip_and_default_to_none() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [{ "name": "General", "root": "/general", "project_group": "Example" }],
        "project_groups": [
            { "name": "Example", "badge": { "icon": "rocket", "color": "teal" } },
            { "name": "Logo", "logo": "abc.png" }
        ]
    }))
    .unwrap();
    assert_eq!(state.project_groups.len(), 2);
    assert_eq!(state.project_groups[1].logo.as_deref(), Some("abc.png"));
    let saved = serde_json::to_value(&state).unwrap();
    assert_eq!(saved["project_groups"][0]["badge"]["icon"], "rocket");
    assert!(saved["project_groups"][0].get("logo").is_none());
    assert!(saved["project_groups"][1].get("badge").is_none());
    let legacy: SavedState =
        serde_json::from_str(r#"{"workspaces":[{"name":"x","root":"/x"}]}"#).unwrap();
    assert!(legacy.project_groups.is_empty());
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("project_groups")
            .is_none()
    );
}

#[test]
fn choosing_a_glyph_replaces_a_group_logo_and_keeps_its_color() {
    let mut style = ProjectGroupStyle {
        name: "Example".into(),
        badge: Badge {
            icon: None,
            color: Some(BadgeColor::Teal),
        },
        logo: Some("abc.png".into()),
    };
    style.choose_glyph(Some(BadgeIcon::Rocket));
    assert_eq!(style.logo, None);
    assert_eq!(style.badge.icon, Some(BadgeIcon::Rocket));
    assert_eq!(style.badge.color, Some(BadgeColor::Teal));
    style.logo = Some("abc.png".into());
    style.choose_glyph(None);
    assert_eq!(style.logo, None);
    assert_eq!(style.badge.icon, None);
    assert_eq!(style.badge.color, Some(BadgeColor::Teal));
}

#[test]
fn file_round_trip() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-test-{}", std::process::id()));
    let path = dir.join("nested").join("workspaces.json");
    let state = sample();
    save_to(&path, &state).unwrap();
    assert_eq!(load_from(&path), Some(state));
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(load_from(&path), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// A newer build saved a pane kind this one doesn't know (as the History
/// pane was for older builds): the file still loads with every workspace,
/// and only that pane goes.
#[test]
fn unknown_pane_kinds_drop_only_those_panes() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unknown-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    let mut json = serde_json::to_value(sample()).unwrap();
    // Workspace 1: the file pane (second of the inner split) becomes unknown.
    json["workspaces"][1]["tabs"][0]["layout"]["split"]["second"]["split"]["second"]["leaf"]["kind"] =
        "from_a_newer_build".into();
    // Workspace 0: its only tab is unknown and goes; a second tab stays.
    json["workspaces"][0]["tabs"][0]["layout"]["leaf"]["kind"] = "from_a_newer_build".into();
    let kept = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
    json["workspaces"][0]["tabs"]
        .as_array_mut()
        .unwrap()
        .push(kept);
    json["workspaces"][0]["active_tab"] = 1.into();
    std::fs::write(&path, json.to_string()).unwrap();

    let state = load_from(&path).expect("loads despite the unknown panes");
    assert_eq!(state.workspaces.len(), 2);
    assert_eq!(state.workspaces[0].tabs.len(), 1);
    assert_eq!(state.workspaces[0].active_tab, 0);
    let tab = &state.workspaces[1].tabs[0];
    let kinds: Vec<PaneKind> = tab.layout.leaves().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [PaneKind::Agent, PaneKind::Terminal]);
    // The focused pane was the dropped one: focus falls back to the first.
    assert_eq!(tab.focused, 0);
    assert!(!dir.join("workspaces.json.unreadable").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// A file that doesn't read at all is kept aside before the next save
/// replaces it.
#[test]
fn an_unreadable_file_is_copied_aside() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unreadable-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(load_from(&path), None);
    assert_eq!(
        std::fs::read_to_string(dir.join("workspaces.json.unreadable")).unwrap(),
        "{ not json"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_folder_reached_another_way_keys_the_same_workspace() {
    let base = std::env::temp_dir().join(format!("ws-key-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    // The explorer builds `dir.join(name)`; `gsd` passes a canonical path.
    assert_eq!(
        super::root_key(base.join("a").join("..").join("a")),
        canonical
    );
    assert_eq!(super::root_key(canonical.clone()), canonical);
    // A folder that can't be resolved keeps its path.
    let missing = base.join("missing");
    assert_eq!(super::root_key(missing.clone()), missing);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_workspace_saved_with_a_non_canonical_root_is_still_found() {
    let base = std::env::temp_dir().join(format!("ws-find-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    std::fs::create_dir_all(base.join("b")).unwrap();
    // Saved before roots were canonical: `a/../a`.
    let roots = [base.join("b"), base.join("a").join("..").join("a")];
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    assert_eq!(super::find_root(roots.iter(), &canonical), Some(1));
    assert_eq!(super::find_root(roots.iter(), &base.join("missing")), None);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A workspace a build before #199 saved inside gentle-ai's managed install
/// comes back at the profile, with its panes; a folder that is merely missing
/// elsewhere stays, to say so. Windows paths, compared as Windows does.
#[test]
fn folders_saved_inside_the_managed_install_come_back_at_the_profile() {
    let install = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\install");
    let profile = PathBuf::from(r"C:\Users\devel");
    let housed = PathBuf::from(
        r"C:\Users\devel\AppData\Local\gentle-shell\install\home\AppData\Local\Programs\Gentle Shell",
    );
    let gone = PathBuf::from(r"C:\Users\devel\projects\gone");
    let installer = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\installer");
    let mut state = sample();
    state.workspaces[0].root = housed.clone();
    state.workspaces[1].root = gone.clone();
    let mut folders = [housed.clone(), gone.clone(), installer.clone()].into_iter();
    for tab in &mut state.workspaces[1].tabs {
        tab.layout
            .for_each_leaf_mut(&mut |pane| pane.cwd = folders.next().unwrap());
    }
    state.recent_folders = vec![
        PathBuf::from(r"c:\users\devel\appdata\local\gentle-shell\install\home"),
        gone.clone(),
    ];

    super::heal_installed_roots(&mut state, &install, &profile, true);

    assert_eq!(state.workspaces[0].root, profile);
    assert_eq!(state.workspaces[1].root, gone);
    let cwds: Vec<PathBuf> = state.workspaces[1].tabs[0]
        .layout
        .leaves()
        .into_iter()
        .map(|pane| pane.cwd)
        .collect();
    assert_eq!(cwds, [profile, gone.clone(), installer]);
    assert_eq!(state.recent_folders, [gone]);
}

/// A tab's stamps round-trip; a tab without them (an older file, or never
/// stamped) writes none and loads unset.
#[test]
fn tab_stamps_round_trip_and_are_optional() {
    let mut state = sample();
    state.workspaces[0].tabs[0].stamps = TabStamps {
        opened: 5,
        active: 9,
    };
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["workspaces"][0]["tabs"][0]["stamps"],
        serde_json::json!({"opened": 5, "active": 9})
    );
    assert!(json["workspaces"][1]["tabs"][0].get("stamps").is_none());
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(back.workspaces, state.workspaces);
    assert!(back.workspaces[1].tabs[0].stamps.is_unset());
}

/// What is written in the Command center round-trips. A file from before it
/// loads with none, and a value that doesn't read, whole or in part, leaves
/// the rest of the state as it was.
#[test]
fn a_damaged_command_center_message_keeps_the_rest() {
    use serde_json::{Value, json};
    let state = serde_json::to_value(sample()).unwrap();
    assert!(state.get("command_center").is_none());
    let old: SavedState = serde_json::from_value(state.clone()).unwrap();
    assert_eq!(old, sample());
    let far = json!({"text": "go on", "name": "far",
        "to": {"session": {"machine": "SHA256:box", "session": "s1"}}});
    let new = json!({"text": "fix it", "why": "No key", "to": "new"});
    let odd = json!({"text": "x", "to": {"someone": 3}});
    for (saved, read) in [
        (json!([far, new]), json!([far, new])),
        (json!([far, odd]), json!([far])),
        (json!([far, 7]), json!([far])),
        (json!(null), Value::Null),
        (json!("damaged"), Value::Null),
        (json!({"text": 3}), Value::Null),
    ] {
        let mut file = state.clone();
        file["command_center"] = saved.clone();
        let read_state: SavedState = serde_json::from_value(file).unwrap();
        assert_eq!(read_state.workspaces, sample().workspaces, "{saved}");
        let again = serde_json::to_value(&read_state).unwrap();
        let kept = again.get("command_center").unwrap_or(&Value::Null);
        assert_eq!(*kept, read, "{saved}");
    }
}

/// S7: a tab says its agent only when it isn't Gentle Shell, so the file is
/// the one there was; an older app reads past it. One this app doesn't know
/// takes only its own pane away: it never comes back as Gentle Shell.
#[test]
fn a_tab_says_its_agent_only_when_it_is_not_gentle_shell() {
    use pi_rpc::remote::relay::Agent;
    let leaf = |state: &SavedState| {
        let json = serde_json::to_value(state).unwrap();
        json["workspaces"][0]["tabs"][0]["layout"]["leaf"].clone()
    };
    let mut state = sample();
    assert!(leaf(&state).get("agent").is_none());
    for (agent, name) in [
        (Agent::Claude, "claude"),
        (Agent::Antigravity, "antigravity"),
    ] {
        let PaneTree::Leaf(pane) = &mut state.workspaces[0].tabs[0].layout else {
            panic!("the sample's first tab is one pane");
        };
        pane.agent = Some(agent);
        assert_eq!(leaf(&state)["agent"], name);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SavedState>(&json).unwrap(), state);
    }
    let dir = crate::TestDir::new();
    let path = dir.0.join("workspaces.json");
    let mut json = serde_json::to_value(&state).unwrap();
    json["workspaces"][0]["tabs"][0]["layout"]["leaf"]["agent"] = "from_a_newer_build".into();
    std::fs::write(&path, json.to_string()).unwrap();
    let read = load_from(&path).expect("the file still loads");
    assert_eq!(read.workspaces.len(), state.workspaces.len());
    assert!(read.workspaces[0].tabs.is_empty());
}
