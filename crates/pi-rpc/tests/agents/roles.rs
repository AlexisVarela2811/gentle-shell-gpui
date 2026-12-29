//! The definitions of the roles: one that can't be read as it was meant never
//! starts, neither with more tools nor as another one of its name.

use serde_json::json;

use crate::children::*;
use crate::claude::answers;
use crate::mcp::Mcp;
use crate::stand_in::*;

/// A session with a claude that answers, and what starts its roles.
fn started(test: impl FnOnce(&Folder, &Folder, &mut Mcp)) {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    test(&folder, &child, &mut mcp);
}

fn refused(mcp: &mut Mcp, role: &str, says: &[&str]) {
    let (said, failed) = mcp.run("run_agent", task(role, "x"));
    assert!(failed, "{role}: {said}");
    for part in says {
        assert!(said.contains(part), "{part:?} isn't in {said}");
    }
}

/// The tools claude starts with for `role`.
fn tools(mcp: &mut Mcp, child: &Folder, role: &str) -> Option<String> {
    let (said, failed) = mcp.run("run_agent", task(role, "x"));
    assert!(!failed, "{role}: {said}");
    after(&args(child, child.starts()), "--tools").map(String::from)
}

#[test]
fn no_role_starts_when_what_the_user_took_away_cannot_be_read() {
    started(|folder, child, mcp| {
        let config = folder.dir.join("gentle-ai");
        let drop_ins = config.join("agent-overlays.d");
        std::fs::create_dir_all(&drop_ins).unwrap();
        for file in [config.join("tools.json"), drop_ins.join("a.json")] {
            let name = file.display().to_string();
            for text in [
                "{not json",
                "",
                "[]",
                r#"{"worker": ["bash"]}"#,
                r#"{"worker": {"remove": "bash"}}"#,
                r#"{"worker": {"remove": [7]}}"#,
            ] {
                std::fs::write(&file, text).unwrap();
                // Also one it doesn't name.
                for role in ["worker", "explorer"] {
                    refused(mcp, role, &["No role can start", &name]);
                }
            }
            let id = mcp.ask("tools/list", json!({}));
            let about = mcp.answer(id)["result"]["tools"][0]["description"].take();
            assert!(about.as_str().unwrap().contains(&name), "{about}");
            std::fs::remove_file(&file).unwrap();
            // It is there, and can't be read.
            std::fs::create_dir(&file).unwrap();
            refused(mcp, "worker", &["No role can start", &name]);
            std::fs::remove_dir(&file).unwrap();
        }
        assert_eq!(child.starts(), 0);
        std::fs::write(config.join("tools.json"), "{}").unwrap();
        assert_eq!(
            tools(mcp, child, "explorer").as_deref(),
            Some("Read,Grep,Bash")
        );
    });
}

#[test]
fn a_definition_that_cannot_be_understood_does_not_get_every_tool() {
    started(|folder, child, mcp| {
        let file = |name: &str, text: &str| {
            folder.gentle_shell(&format!("agents/{name}.md"), text);
        };
        file("open", "---\nname: open\ntools: read\nYou read.");
        refused(mcp, "open", &["open.md", "isn't closed"]);
        for given in [
            "tools:",
            "tools: []",
            "tools: \"\"",
            "tools: ,",
            "tools: {read: true}",
            "tools:\n  read: true",
            "tools: [read",
        ] {
            role(folder, "odd", given);
            refused(mcp, "odd", &["odd.md", "\"tools\""]);
        }
        assert_eq!(child.starts(), 0);
        // Windows' editors put it there.
        file("marked", "\u{feff}---\r\ntools: read\r\n---\r\nYou read.");
        assert_eq!(tools(mcp, child, "marked").as_deref(), Some("Read"));
        // The user left it none.
        role(folder, "none", "# gentle-shell: local tools\ntools: []");
        assert_eq!(tools(mcp, child, "none").as_deref(), Some(""));
        // It says nothing of them: all.
        role(folder, "all", "description: any");
        assert_eq!(tools(mcp, child, "all"), None);
        file("plain", "You do it all.");
        assert_eq!(tools(mcp, child, "plain"), None);
    });
}

#[test]
fn the_definition_that_wins_counts_also_when_it_cannot_be_used() {
    started(|folder, child, mcp| {
        for text in [
            "---\nname: worker\nthinking: enormous\n---\nHi",
            "---\nname: worker\ntools: read\nHi",
        ] {
            folder.gentle_shell("subagents/other.md", text);
            refused(mcp, "worker", &["\"worker\"", "other.md"]);
        }
        assert_eq!(child.starts(), 0);
        // One before the one that counts is in nobody's way.
        folder.gentle_shell("agents/worker.md", "---\nthinking: enormous\n---\nHi");
        folder.gentle_shell(
            "subagents/other.md",
            "---\nname: worker\ntools: read\n---\nHi",
        );
        assert_eq!(tools(mcp, child, "worker").as_deref(), Some("Read"));
    });
}

/// It may be any role, narrower than an earlier one.
#[test]
fn no_role_starts_when_a_definition_cannot_be_read() {
    started(|folder, child, mcp| {
        let odd = folder.gentle_shell("subagents/odd.md", "");
        let utf16: Vec<u8> = "---\nname: worker\ntools: read\n---\nHi"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&odd, [&[0xff, 0xfe], &*utf16].concat()).unwrap();
        for role in ["worker", "explorer"] {
            refused(mcp, role, &["No role can start", "odd.md"]);
        }
        std::fs::remove_file(&odd).unwrap();
        std::fs::create_dir(&odd).unwrap();
        refused(mcp, "worker", &["No role can start", "odd.md"]);
        std::fs::remove_dir(&odd).unwrap();
        assert_eq!(child.starts(), 0);
        assert!(tools(mcp, child, "explorer").is_some());
    });
}

/// It is there, whatever it was.
#[cfg(unix)]
#[test]
fn a_link_to_nothing_is_not_a_missing_file() {
    started(|folder, child, mcp| {
        let config = folder.dir.join("gentle-ai");
        std::fs::create_dir_all(&config).unwrap();
        let agent = folder.dir.join("gentle-shell");
        for link in [
            config.join("tools.json"),
            config.join("agent-overlays.d"),
            agent.join("subagents"),
        ] {
            std::os::unix::fs::symlink(folder.dir.join("gone"), &link).unwrap();
            let name = link.display().to_string();
            refused(mcp, "worker", &["No role can start", &name]);
            std::fs::remove_file(&link).unwrap();
        }
        assert_eq!(child.starts(), 0);
        assert!(tools(mcp, child, "explorer").is_some());
    });
}

/// Nor is what is under one.
#[cfg(unix)]
#[test]
fn a_file_under_a_link_to_nothing_is_not_missing() {
    started(|folder, child, mcp| {
        let config = folder.dir.join("gentle-ai");
        assert!(!config.exists());
        std::os::unix::fs::symlink(folder.dir.join("gone"), &config).unwrap();
        let name = config.display().to_string();
        refused(mcp, "worker", &["No role can start", &name]);
        assert_eq!(child.starts(), 0);
        // One to a folder that has none of them takes nothing from the roles.
        std::fs::create_dir(folder.dir.join("gone")).unwrap();
        assert!(tools(mcp, child, "explorer").is_some());
    });
}

/// What Windows' editors begin a file with.
#[test]
fn what_the_user_took_away_counts_after_a_bom() {
    started(|folder, child, mcp| {
        let config = folder.dir.join("gentle-ai");
        let drop_ins = config.join("agent-overlays.d");
        std::fs::create_dir_all(&drop_ins).unwrap();
        for file in [config.join("tools.json"), drop_ins.join("a.json")] {
            let text = "\u{feff}{\"explorer\": {\"remove\": [\"bash\"]}}";
            std::fs::write(&file, text).unwrap();
            let got = tools(mcp, child, "explorer");
            assert_eq!(got.as_deref(), Some("Read,Grep"));
            std::fs::remove_file(&file).unwrap();
        }
    });
}

/// Claude has the servers of the harness: which of their tools a role may use
/// is up to us.
#[test]
fn a_name_never_gives_the_tools_that_only_begin_like_it() {
    for (given, tool, may) in [
        ("mcp__git", "mcp__github__push", false),
        ("mcp__git", "mcp__git__status", true),
        (
            "mcp__engram__mem_save",
            "mcp__engram__mem_save_prompt",
            false,
        ),
        ("mcp__engram__mem_save", "mcp__engram__mem_save", true),
    ] {
        let child = Folder::of("claude");
        let mut steps = Vec::new();
        asks(&mut steps, tool, json!({}));
        child.script(0, &steps);
        let folder = session("claude", &[&child]);
        role(&folder, "one", &format!("tools: {given}"));
        let mut pi = folder.start_with(&["--wait-ms", LONG]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        let call = mcp.call("run_agent", task("one", "x"));
        // Its question, or its end.
        let next = loop {
            let shown = pi.until(json!({"type": "extension_ui_request"}));
            let over = shown["widgetLines"][0].to_string().contains("completed");
            if over || shown["method"] == "select" {
                break shown;
            }
        };
        assert_eq!(next["method"] == "select", may, "{given} and {tool}");
        if may {
            answer(&mut pi, &next, "Allow once");
        }
        let said = mcp.result(call).0;
        assert!(
            said.ends_with(if may { "\n\nallow" } else { "\n\ndeny" }),
            "{said}"
        );
    }
}
