//! S51: what is written and wasn't sent is there after the app closes and
//! opens again, for who it was for, and goes to nobody by itself.

use std::path::{Path, PathBuf};

use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::{AppContext as _, WindowOptions};
use pi_rpc::remote::relay::{self, Activity};

use super::super::super::all_sessions::tests::{listed, serve};
use super::super::super::view::tests::isolated;
use super::super::super::{PaneKind, SessionKey};
use super::attaching::{FILE, LONG, images, png};
use super::refused::TOLD;
use super::*;

/// Runs the test in its own process, whose app folder is a temporary one.
macro_rules! in_its_own_app {
    ($name:literal) => {
        if isolated(concat!(
            "features::workspace::command_center::screen_tests::reopened::",
            $name
        )) {
            return;
        }
        crate::features::setup::mark_done();
    };
}

impl Home {
    /// [`Self::new`], saved as it changes, with no other app open that saves.
    fn saving(cx: &mut TestAppContext) -> Self {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        cx.run_until_parked();
        let mut home = Self::new(cx);
        act(&home.workspace, &mut home.cx, |ws, _, _| {
            ws.save_task = None
        });
        home
    }

    /// Time for what changed to be saved, and what the app's file says of the
    /// Command center.
    fn saved(&mut self) -> Value {
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.cx.run_until_parked();
        let file = crate::shared::data_dir::app().unwrap();
        let file = std::fs::read_to_string(file.join("workspaces.json")).unwrap();
        let mut file: Value = serde_json::from_str(&file).unwrap();
        file.get_mut("command_center")
            .map_or(Value::Null, Value::take)
    }

    /// The app closes, which saves, and opens again, in `folder` if any.
    fn reopens(mut self, folder: Option<&Path>) -> Self {
        act(&self.workspace, &mut self.cx, |ws, _, cx| ws.save_now(cx));
        self.opens_again(folder)
    }

    /// The same with what was saved before.
    fn opens_again(mut self, folder: Option<&Path>) -> Self {
        self.agents.clear();
        self.started.set(0);
        let folder = folder.map(Path::to_owned);
        let opening = self.cx.update(|_, cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace::new(folder, None, None, window, cx))
            })
        });
        let opened = self.cx.foreground_executor().block_test(opening);
        let (window, workspace) = opened.unwrap();
        self.cx.update(|window, _| window.remove_window());
        self.workspace = workspace;
        self.cx = VisualTestContext::from_window(window, &self.cx);
        self.cx.simulate_resize(size(px(1500.), px(1000.)));
        self.cx.update(|window, _| window.activate_window());
        self.cx.run_until_parked();
        // What is missing in the test's empty folders, asked over it.
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            if matches!(ws.overlay, Some((Overlay::Onboarding(_), _))) {
                ws.close_overlay(window, cx);
            }
        });
        self.redraw();
        self
    }

    /// Which tabs of each workspace are built.
    fn built(&self) -> Vec<Vec<bool>> {
        self.workspace.read_with(&self.cx, |ws, _| {
            let of = |tabs: &Vec<super::super::super::Tab>| {
                tabs.iter().map(|tab| tab.is_built()).collect()
            };
            ws.spaces.iter().map(|space| of(&space.tabs)).collect()
        })
    }
}

/// The images kept in the app's folder.
fn kept() -> Vec<PathBuf> {
    let app = crate::shared::data_dir::app().unwrap();
    let images = std::fs::read_dir(app.join("command-center"));
    let images = images.into_iter().flatten().map(|it| it.unwrap().path());
    images.collect()
}

/// As long as [`png`]'s, and no image: what is on disk is as long as it was.
const DAMAGED: &str = "damaged, no image";

/// One cut short, as a power loss leaves it, is written again.
#[gpui::test]
fn an_image_cut_short_is_written_again(cx: &mut TestAppContext) {
    in_its_own_app!("an_image_cut_short_is_written_again");
    let mut home = Home::saving(cx);
    home.pastes_image(1);
    home.saved();
    let path = kept().remove(0);
    assert_eq!(std::fs::read(&path).unwrap(), png(1));
    std::fs::write(&path, &png(1)[..9]).unwrap();
    home.types("look");
    home.saved();
    assert_eq!(std::fs::read(&path).unwrap(), png(1));
}

/// One that can't be written leaves nothing half done beside it, and what is
/// written is saved all the same.
#[gpui::test]
fn an_image_that_can_not_be_written_leaves_nothing(cx: &mut TestAppContext) {
    in_its_own_app!("an_image_that_can_not_be_written_leaves_nothing");
    let mut home = Home::saving(cx);
    home.pastes_image(1);
    home.saved();
    let path = kept().remove(0);
    // A folder in its place: nothing can be renamed over it.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    home.types("look");
    let saved = home.saved();
    assert!(saved[0]["text"].as_str().unwrap().contains("look"));
    assert_eq!(kept(), [path]);
    let mut home = home.opens_again(None);
    assert_eq!(home.message().trim(), "look");
    home.says("An image of your message couldn't be read again");
}

/// One that can't be deleted yet is, with a later save; one already gone is
/// not looked for again.
#[gpui::test]
fn an_image_is_deleted_once_it_can_be(cx: &mut TestAppContext) {
    in_its_own_app!("an_image_is_deleted_once_it_can_be");
    let mut home = Home::saving(cx);
    for gone in [false, true] {
        home.pastes_image(1);
        home.saved();
        let path = kept().remove(0);
        std::fs::remove_file(&path).unwrap();
        if !gone {
            // A folder in its place: it can't be deleted as a file.
            std::fs::create_dir(&path).unwrap();
        }
        home.keys(SELECT_ALL);
        home.keys("backspace");
        home.saved();
        if !gone {
            std::fs::remove_dir(&path).unwrap();
        }
        std::fs::write(&path, png(1)).unwrap();
        home.types("look");
        home.saved();
        assert_eq!(kept().len(), usize::from(gone), "gone: {gone}");
        home.keys(SELECT_ALL);
        home.keys("backspace");
    }
}

/// Nobody else on this computer reads them.
#[cfg(unix)]
#[gpui::test]
fn kept_images_are_private(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    in_its_own_app!("kept_images_are_private");
    let mut home = Home::saving(cx);
    home.pastes_image(1);
    home.saved();
    let mode = std::fs::metadata(&kept()[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// One that couldn't be read as the app opened stays on disk, whatever is
/// saved after.
#[gpui::test]
fn an_image_that_could_not_be_read_stays(cx: &mut TestAppContext) {
    in_its_own_app!("an_image_that_could_not_be_read_stays");
    let mut home = Home::saving(cx);
    home.pastes_image(1);
    home.saved();
    std::fs::write(&kept()[0], DAMAGED).unwrap();
    let mut home = home.opens_again(None);
    home.says("An image of your message couldn't be read again");
    let unread = kept();
    assert_eq!(unread.len(), 1);
    home.pastes_image(2);
    home.saved();
    assert_eq!(kept().len(), 2);
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.saved();
    assert_eq!(
        kept(),
        unread,
        "only the other one is known not to be needed"
    );
}

/// The list can't be read as the app opens: the images it names stay, also one
/// that is attached again and removed.
#[gpui::test]
fn the_images_of_an_unreadable_list_stay(cx: &mut TestAppContext) {
    in_its_own_app!("the_images_of_an_unreadable_list_stay");
    let mut home = Home::saving(cx);
    home.pastes_image(1);
    home.saved();
    let list = crate::shared::data_dir::app().unwrap();
    std::fs::write(list.join("workspaces.json"), "{ not json").unwrap();
    let mut home = home.opens_again(None);
    assert_eq!(home.message(), "");
    home.types("look");
    home.saved();
    assert_eq!(kept().len(), 1, "its .unreadable copy names it");
    home.pastes_image(1);
    home.saved();
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.saved();
    assert_eq!(kept().len(), 1);
}

/// A file whose path is no text can't be in the list, which is saved with all
/// the rest.
#[cfg(unix)]
#[gpui::test]
fn a_file_that_can_not_be_saved_stops_nothing(cx: &mut TestAppContext) {
    use std::os::unix::ffi::OsStrExt as _;

    use crate::features::workspaces::{SavedFile, SavedMessage, SavedRecipient};
    in_its_own_app!("a_file_that_can_not_be_saved_stops_nothing");
    let mut home = Home::saving(cx);
    let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/caf\xe9/notes.txt"));
    let fine = PathBuf::from("/cafe/notes.txt");
    let file = |path: &PathBuf, canonical: &PathBuf| SavedFile {
        path: path.clone(),
        canonical: canonical.clone(),
        bytes: 1,
    };
    let message = SavedMessage {
        text: "read them".into(),
        to: SavedRecipient::New,
        name: String::new(),
        subagent: None,
        why: None,
        images: Vec::new(),
        files: vec![file(&odd, &odd), file(&fine, &odd), file(&fine, &fine)],
        pasted: Vec::new(),
    };
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.restore_unsent(vec![message], window, cx);
        ws.schedule_save(cx);
    });
    let saved = home.saved();
    assert_eq!(saved[0]["text"], "read them");
    let files = saved[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{saved}");
    assert_eq!(files[0]["canonical"], "/cafe/notes.txt");
}

/// For a session, one of its subagents or a new one in another workspace: it
/// is there for the same one, told apart from another called the same. No
/// agent starts and no tab is built until it is sent, to that one.
#[gpui::test]
fn what_is_written_is_kept_with_its_recipient(cx: &mut TestAppContext) {
    in_its_own_app!("what_is_written_is_kept_with_its_recipient");
    let mut home = Home::saving(cx);
    // Two sessions called the same.
    let two = home.agents[TWO].clone();
    home.cx
        .update(|_, cx| two.update(cx, |two, cx| two.set_restored_title(Some("One".into()), cx)));
    home.redraw();
    home.target("command-center-target-1");
    home.types("go on\nñ 🌹");
    let mut home = home.reopens(None);
    assert_eq!(home.message(), "go on\nñ 🌹");
    assert!(home.talks_to().starts_with("One"), "{}", home.talks_to());
    home.nothing_opened();
    home.keys("enter");
    assert_eq!(home.built(), [vec![false, true], vec![false]]);
    assert_eq!((home.started.get(), home.message()), (1, String::new()));

    let mut home = Home::saving(cx);
    home.subagents(ONE, &[("a", "Look around", "running")]);
    home.click("command-center-agent-0-0");
    home.redraw();
    home.types("look twice");
    let to = home.talks_to();
    assert!(to.contains("One ↳ Explore"), "{to}");
    let mut home = home.reopens(None);
    assert_eq!((home.message(), home.talks_to()), ("look twice".into(), to));
    assert!(home.shows("command-center-open"));
    assert!(
        !home.shows("command-center-close-session"),
        "it is its session's"
    );
    home.nothing_opened();

    let mut home = Home::saving(cx);
    home.types("fix the build");
    home.target("command-center-target-new-1");
    home.redraw();
    let mut home = home.reopens(None);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("fix the build".into(), "New session in B".into())
    );
    home.nothing_opened();
}

/// What goes with it is there too, in the field and in what came back, and
/// goes with it. Its images are kept in the app's folder only while it needs
/// them, and one that can't be read any more is told.
#[gpui::test]
fn what_is_attached_is_kept(cx: &mut TestAppContext) {
    in_its_own_app!("what_is_attached_is_kept");
    let mut home = Home::saving(cx);
    home.answering(ONE, "look at");
    home.holds(ONE, true);
    home.target("command-center-target-0");
    home.types("look at");
    home.pastes_image(1);
    home.keys("enter");
    home.pastes_image(2);
    home.pastes_text(LONG);
    let file = home.attaches("notes.txt");
    home.holds(ONE, false);
    home.comes_to_say("One: Its agent didn't take your message");
    home.saved();
    assert_eq!(kept().len(), 2);
    let mut home = home.reopens(None);
    home.nothing_opened();
    assert_eq!(home.message(), "[Image #1] [Pasted text #1] ");
    assert!(home.shows(FILE));
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        home.message(),
        "[Image #1] [Pasted text #1] \nlook at [Image #2]"
    );
    home.keys("enter");
    let agent = home.workspace.read_with(&home.cx, |ws, _| {
        ws.panes.values().find_map(|pane| pane.session.clone())
    });
    home.agents.push(agent.unwrap());
    home.back(0);
    // After the one it refused before the app closed.
    let sent = home.prompts(0, 2);
    let says = format!("[Image #1] {LONG} \nlook at [Image #2]\n\nAttached files:\n- {file}");
    assert_eq!(sent[1]["message"], says);
    assert_eq!(images(&sent[1]), ["#2", "#1"]);
    home.saved();
    assert!(kept().is_empty(), "nothing needs them");

    home.pastes_image(3);
    home.types("look");
    home.saved();
    std::fs::write(&kept()[0], DAMAGED).unwrap();
    let mut home = home.opens_again(None);
    assert_eq!(home.message(), "look");
    home.says("An image of your message couldn't be read again");
    // Attached again, the damaged copy is no longer what is kept.
    home.pastes_image(3);
    home.saved();
    assert_ne!(std::fs::read(&kept()[0]).unwrap(), DAMAGED.as_bytes());
}

/// What is still being dictated isn't written yet: only the user's own words
/// are kept, and all of it once it was heard.
#[gpui::test]
fn what_is_being_dictated_is_not_kept(cx: &mut TestAppContext) {
    in_its_own_app!("what_is_being_dictated_is_not_kept");
    let mut home = Home::saving(cx);
    home.offers_voice(ONE, true);
    home.types("note: ");
    home.records(ONE, 3);
    home.partial(ONE, 4, "hello wor");
    assert_eq!(home.message(), "note: hello wor");
    let saved = home.saved().to_string();
    assert!(saved.contains(r#""note: ""#), "{saved}");
    home.click("voice-button");
    home.takes_voice(ONE, "voice_stop");
    home.whole(ONE, 5, "hello world");
    let saved = home.saved().to_string();
    assert!(saved.contains(r#""note: hello world""#), "{saved}");
}

/// One its agent refused is kept, in the field or, with something else
/// written there, in its own line with the reason: for the session that
/// refused it, also one it was the first message of.
#[gpui::test]
fn a_refused_message_is_kept(cx: &mut TestAppContext) {
    in_its_own_app!("a_refused_message_is_kept");
    let mut home = Home::saving(cx);
    home.types("fix the build");
    home.keys("enter");
    let new = home.newest();
    home.answering(new, "fix the build");
    home.comes_to_say(TOLD);
    let mut home = home.reopens(None);
    assert_eq!(home.message(), "fix the build");
    home.nothing_opened();
    home.keys("enter");
    assert_eq!(home.built(), [vec![false, false, true], vec![false]]);
    assert_eq!(home.message(), "");

    let mut home = Home::saving(cx);
    home.answering(TWO, "go on");
    home.holds(TWO, true);
    home.target("command-center-target-1");
    home.types("go on");
    home.keys("enter");
    home.target("command-center-target-0");
    home.types("something else");
    home.holds(TWO, false);
    home.comes_to_say(&format!("Two: {TOLD} go on"));
    let mut home = home.reopens(None);
    assert_eq!(
        (home.message(), home.talks_to()),
        ("something else".into(), "One".into())
    );
    home.says(&format!("Two: {TOLD} go on"));
    home.nothing_opened();
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "Two".into())
    );
    home.nothing_opened();
}

/// Sent or emptied, nothing is kept. Neither is a message its agent has and
/// didn't answer when the app closes: it may have arrived.
#[gpui::test]
fn what_was_sent_or_emptied_is_not_kept(cx: &mut TestAppContext) {
    in_its_own_app!("what_was_sent_or_emptied_is_not_kept");
    for how in ["sent", "emptied", "on its way"] {
        let mut home = Home::saving(cx);
        home.answering(ONE, "nothing at all");
        if how == "on its way" {
            home.holds(ONE, true);
        }
        home.target("command-center-target-0");
        home.types("go on");
        assert!(home.saved().to_string().contains("go on"), "{how}");
        if how == "emptied" {
            home.keys(SELECT_ALL);
            home.keys("backspace");
        } else {
            home.keys("enter");
            match how {
                "sent" => home.settles(),
                _ => home.has_read(ONE, "go on"),
            }
        }
        assert_eq!(home.saved(), Value::Null, "{how}");
        let mut home = home.reopens(None);
        assert_eq!(home.message(), "", "{how}");
        home.quiet_about("go on");
        home.nothing_opened();
    }
}

/// Its session closed, or its tab went on to another conversation: the text
/// stays, sent it goes to nobody, and it is still there the next time.
#[gpui::test]
fn with_its_recipient_gone_it_goes_to_nobody(cx: &mut TestAppContext) {
    in_its_own_app!("with_its_recipient_gone_it_goes_to_nobody");
    for closed in [true, false] {
        let mut home = Home::saving(cx);
        home.attached(ONE, "one", "One", false);
        home.target("command-center-target-0");
        home.types("go on");
        if closed {
            home.agents.remove(ONE);
            act(&home.workspace, &mut home.cx, |ws, window, cx| {
                ws.close_tab_now(0, window, cx);
                ws.show_command_center(window, cx);
            });
        } else {
            home.attached(ONE, "other", "Other", false);
        }
        let tabs = home.tabs();
        let mut home = home.reopens(None);
        for _ in 0..2 {
            assert_eq!(
                (home.message(), home.talks_to()),
                ("go on".into(), "One".into())
            );
            home.keys("enter");
            home.redraw();
            home.says("This session closed.");
            assert_eq!((home.message(), home.tabs()), ("go on".into(), tabs));
            home.nothing_opened();
            home = home.reopens(None);
        }
    }
}

/// Written for a session of this computer that no tab had, and that one has
/// when the app opens again: it is for that one, which didn't close.
#[gpui::test]
fn one_whose_session_has_a_tab_again_is_for_it(cx: &mut TestAppContext) {
    in_its_own_app!("one_whose_session_has_a_tab_again_is_for_it");
    let mut home = Home::saving(cx);
    let two = home.agents[TWO].clone();
    home.cx
        .update(|_, cx| two.update(cx, |two, _| two.follow_served(Some("kept".into()))));
    home.types("go on");
    act(&home.workspace, &mut home.cx, |ws, _, cx| ws.save_now(cx));
    let file = crate::shared::data_dir::app().unwrap();
    let file = file.join("workspaces.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    saved["command_center"][0]["to"] =
        json!({"session": {"machine": THIS_MACHINE, "session": "kept"}});
    std::fs::write(&file, saved.to_string()).unwrap();

    let mut home = home.opens_again(None);
    assert_eq!(home.message(), "go on");
    assert!(home.talks_to().starts_with("Two"), "{}", home.talks_to());
    home.nothing_opened();
    home.keys("enter");
    assert_eq!(home.built(), [vec![false, true], vec![false]]);
    assert_eq!((home.started.get(), home.message()), (1, String::new()));
}

/// A session of another machine, with a tab here or without one, waits for
/// that machine: until it is connected nobody gets the text, and then it does.
#[gpui::test]
fn one_on_another_machine_waits_for_it(cx: &mut TestAppContext) {
    in_its_own_app!("one_on_another_machine_waits_for_it");
    for in_a_tab in [false, true] {
        let mut home = Home::saving(cx);
        let far = || listed("far", Activity::Idle, Some("/srv/app"));
        let served = serve(Vec::new(), vec![far()], &mut home.cx);
        let machine = served.1.fingerprint.clone();
        if in_a_tab {
            let key = SessionKey::Detached {
                machine: machine.clone(),
                session: "far".into(),
            };
            super::super::super::all_sessions::tests::opened(&key, &home.workspace, &mut home.cx);
        }
        home.redraw();
        // A tab's is listed with its workspace's.
        home.target(match in_a_tab {
            true => "command-center-target-2",
            false => "command-center-target-3",
        });
        assert_eq!(home.talks_to(), "far");
        home.types("go on");
        home.saved();
        // As a launch finds it: known, not connected, nothing listed yet.
        let _served = serve(Vec::new(), Vec::new(), &mut home.cx);
        home.drops(&machine);
        let mut home = home.reopens(None);
        let tabs = home.tabs();
        home.keys("enter");
        home.redraw();
        home.says("Its machine is out of reach. Your message is still here.");
        assert_eq!(
            (home.message(), home.talks_to()),
            ("go on".into(), "far".into())
        );
        home.nothing_opened();
        assert!(home.saved().to_string().contains("go on"));

        let _end = home.answers(&machine, None, &[far()]);
        assert_eq!(
            (home.message(), home.talks_to()),
            ("go on".into(), "far".into())
        );
        home.nothing_opened();
        home.keys("enter");
        assert_eq!((home.tabs(), home.message()), (tabs + 1, String::new()));
        let there = home.workspace.read_with(&home.cx, |ws, cx| {
            assert_eq!(ws.panes.len(), 1, "only its tab");
            let pane = ws.panes.values().next().unwrap();
            assert!(pane.item.kind == PaneKind::Agent);
            let agent = pane.session.as_ref().unwrap().read(cx);
            let at = agent.remote_session().unwrap();
            (at.machine.clone(), at.session.clone())
        });
        assert_eq!(there, (machine, "far".into()));
    }

    // The same for a new session there.
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    home.redraw();
    home.types("fix the build");
    home.target("command-center-target-new-on-0");
    home.redraw();
    let to = home.talks_to();
    assert_eq!(to, "New session on box, in a folder you choose");
    home.drops(&served.1.fingerprint);
    let mut home = home.reopens(None);
    home.keys("enter");
    home.redraw();
    home.says("Its machine is out of reach. Your message is still here.");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("fix the build".into(), to)
    );
    home.nothing_opened();
}

/// A message that waits for its session to start on another machine is the
/// user's until that one has it: closed meanwhile, the app has it again, to be
/// sent by the user or not. What was written since for another session, with
/// the same words, is kept as that one's.
#[gpui::test]
fn one_that_waits_for_its_session_to_start_is_kept(cx: &mut TestAppContext) {
    in_its_own_app!("one_that_waits_for_its_session_to_start_is_kept");
    let on_box = "New session on box, in a folder you choose";
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let machine = served.1.fingerprint.clone();
    let end = home.answers(&machine, None, &[]);
    let open = home.sends_there(&end, "deploy");
    assert!(home.saved().to_string().contains("deploy"));
    home.target("command-center-target-0");
    home.keys(SELECT_ALL);
    home.types("deploy");
    let kept = home.saved().to_string();
    assert_eq!(kept.matches("deploy").count(), 2, "{kept}");

    let mut home = home.reopens(None);
    home.nothing_opened();
    assert!(home.asked_all(&end, "open", 0).is_empty(), "sent by itself");
    assert_eq!(
        (home.message(), home.talks_to()),
        ("deploy".into(), "One".into())
    );
    home.says("before it said whether the session started");
    home.keys(SELECT_ALL);
    home.keys("backspace");
    home.click("command-center-put-back");
    home.redraw();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("deploy".into(), on_box.into())
    );
    home.nothing_opened();
    drop(open);

    // Given to its session, it isn't any more: it may have arrived.
    let mut home = Home::saving(cx);
    let served = serve(Vec::new(), Vec::new(), &mut home.cx);
    let end = home.answers(&served.1.fingerprint, None, &[]);
    let open = home.sends_there(&end, "deploy");
    assert!(home.saved().to_string().contains("deploy"));
    let new = listed("new", Activity::Idle, Some("/srv/app"));
    end.send(&relay::sessions(&[new])).unwrap();
    end.send(&relay::opened(open["id"].as_str().unwrap(), "new"))
        .unwrap();
    home.comes_to_say("Sent to a new session on box");
    assert_eq!(home.saved(), Value::Null);
}

/// The user's sessions are all in the map as soon as the app opens, none of
/// them loaded. Choosing one after another moves and takes away no card, and
/// starts no agent.
#[gpui::test]
fn every_session_has_its_card_before_it_loads(cx: &mut TestAppContext) {
    in_its_own_app!("every_session_has_its_card_before_it_loads");
    let mut home = Home::saving(cx);
    home.quiet(4);
    let mut home = home.reopens(None);
    let names = [
        "One, not opened yet, A",
        "Quiet 0, not opened yet, A",
        "Quiet 1, not opened yet, A",
        "Quiet 2, not opened yet, A",
        "Quiet 3, not opened yet, A",
        "Three, not opened yet, B",
        "Two, not opened yet, A",
    ];
    assert_eq!(home.labels("command-center-card"), names);
    let cards = [
        "command-center-card-0",
        "command-center-card-1",
        "command-center-card-2",
        "command-center-card-3",
        "command-center-card-4",
        "command-center-card-5",
        "command-center-card-6",
    ];
    let places = cards.map(|card| home.bounds(card));
    for (card, name) in [(cards[1], "Two"), (cards[4], "Quiet 2")] {
        home.click(card);
        // With the pointer on it, and once it left.
        for _ in 0..2 {
            home.redraw();
            assert_eq!(home.talks_to(), name);
            assert_eq!(home.labels("command-center-card"), names, "{name}");
            assert_eq!(cards.map(|card| home.bounds(card)), places, "{name}");
            home.point_at("command-center-message");
        }
    }
    home.nothing_opened();
}

/// Opened in a folder, the app shows a tab and not the Command center: the
/// text is kept meanwhile, and follows its session if that is the tab.
#[gpui::test]
fn it_is_kept_while_the_command_center_does_not_show(cx: &mut TestAppContext) {
    in_its_own_app!("it_is_kept_while_the_command_center_does_not_show");
    let folder = crate::TestDir::new();
    let mut home = Home::saving(cx);
    act(&home.workspace, &mut home.cx, |ws, _, _| {
        ws.spaces[1].root = folder.0.clone()
    });
    home.target("command-center-target-2");
    home.types("go on");
    let mut home = home.reopens(Some(&folder.0));
    assert!(!at_home(&home.workspace, &mut home.cx));
    assert_eq!(home.built(), [vec![false, false], vec![true]]);
    let mut home = home.reopens(Some(&folder.0));
    home.back_home();
    assert_eq!(
        (home.message(), home.talks_to()),
        ("go on".into(), "Three".into())
    );
}
