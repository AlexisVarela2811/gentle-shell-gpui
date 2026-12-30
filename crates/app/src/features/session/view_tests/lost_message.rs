//! A message sent reaches the agent, or its text and attachments come back
//! to the composer with a notice: never lost, never sent twice. The other
//! machine's server is played by the test, as in `sleep`.

use std::sync::Arc;

use gentle_core::transcript::{Item, NoticeLevel};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use super::super::attach::Tile;
use super::super::attachments::{AttachedFile, Attachment, Loaded, PastedText};
use super::super::command_center::Refused;
use super::super::message::{Attached, Message};
use super::super::rpc::UNSEEN_TURN_CHECK;
use super::super::{InertTestBackend, SessionView};
use super::sleep::{Played, SESSION, attachment, listed, pair, tab};
use super::{JPEG, PNG, composer_text, composer_tokens, type_text, warnings};

/// Attach `loaded` as a drop would, an image's token typed at the cursor.
fn attach(view: &Entity<SessionView>, cx: &mut VisualTestContext, loaded: Loaded) {
    view.update_in(cx, |view, window, cx| {
        view.attach(vec![Ok(loaded)], window, cx)
    });
    cx.run_until_parked();
}

fn image(bytes: &[u8]) -> Attachment {
    Attachment::from_bytes("shot", bytes.to_vec()).unwrap()
}

/// Paste `text`, long enough to wait as a card.
fn paste(view: &Entity<SessionView>, cx: &mut VisualTestContext, text: &str) {
    view.update_in(cx, |view, window, cx| {
        let item = gpui_kit::ClipboardItem::new_string(text.to_string());
        assert!(view.paste_clipboard(&item, window, cx));
    });
    cx.run_until_parked();
}

/// Press Enter, and let what it sends reach the host.
fn send(view: &Entity<SessionView>, played: &mut Played, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| view.submit(window, cx));
    played.settle(view, cx);
}

/// Send `text`, typed.
fn send_text(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    text: &str,
) {
    type_text(view, cx, text);
    send(view, played, cx);
    assert_eq!(composer_text(view, cx), "");
}

/// The commands of `kind` the host received, each with its request's id.
fn commands(played: &Played, kind: &str) -> Vec<(String, Value)> {
    played
        .sent_of("request")
        .into_iter()
        .filter(|request| request["command"]["type"] == kind)
        .map(|request| {
            let id = request["id"].as_str().unwrap().to_string();
            (id, request["command"].clone())
        })
        .collect()
}

/// The host answers the last `kind` command with `record`.
fn answer(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    kind: &str,
    mut record: Value,
) {
    let (id, _) = commands(played, kind).pop().expect("a command to answer");
    record["type"] = "response".into();
    record["command"] = kind.into();
    played
        .session
        .deliver(&wire::response(SESSION, &id, record));
    played.settle(view, cx);
}

fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

/// Attach the tab's session again over a new connection, without its
/// snapshot yet.
fn reattach(played: &mut Played) {
    let (app, host) = pair();
    played.host = host.incoming();
    played._host = host;
    played.app = Arc::new(app);
    played.session.attach(played.app.clone());
}

/// The host's snapshot, whose conversation is `messages`.
fn snapshot(messages: Value) -> Value {
    wire::snapshot(SESSION, messages, json!({"isStreaming": false}), vec![])
}

/// The connection is lost, and comes back with `messages`.
fn lose_and_return(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    messages: Value,
) {
    played.session.lost();
    played.settle(view, cx);
    reattach(played);
    played.session.deliver(&snapshot(messages));
    played.settle(view, cx);
}

/// Whether a message sent shows as pending.
fn pending(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.live.pending.is_some())
}

fn images(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.attachments.len())
}

fn users(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| {
        let user = |item: &&Item| matches!(item, Item::User { .. });
        view.transcript.items.iter().filter(user).count()
    })
}

fn errors(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let error = |item: &Item| match item {
            Item::Notice {
                level: NoticeLevel::Error,
                text,
            } => Some(text.clone()),
            _ => None,
        };
        view.transcript.items.iter().filter_map(error).collect()
    })
}

#[gpui_kit::test]
fn a_message_lost_in_flight_returns_whole_once_the_conversation_is_back(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let path = std::env::temp_dir().join(format!("gs-lost-message-{}.txt", std::process::id()));
    std::fs::write(&path, "notes").unwrap();
    type_text(&view, cx, "look ");
    attach(&view, cx, Loaded::Image(image(PNG)));
    let pasted = "line\n".repeat(20);
    paste(&view, cx, &pasted);
    let file = AttachedFile {
        name: "notes.txt".into(),
        path: path.clone(),
        canonical: path.clone(),
        bytes: 5,
        remote: None,
    };
    attach(&view, cx, Loaded::File(file.clone()));
    let typed = composer_text(&view, cx);
    assert_eq!(typed, "[Image #1] [Pasted text #1] look ");

    send(&view, &mut played, cx);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(commands(&played, "prompt").len(), 1);
    assert_eq!(composer_text(&view, cx), "");
    played.session.lost();
    played.settle(&view, cx);
    assert!(pending(&view, cx), "it shows as pending meanwhile");
    assert_eq!(composer_text(&view, cx), "", "nothing is known yet");
    assert_eq!(warnings(cx), 0);

    reattach(&mut played);
    played.session.deliver(&snapshot(json!([user("hello")])));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), typed);
    assert_eq!(images(&view, cx), 1);
    view.read_with(cx, |view, _| {
        assert_eq!(view.pasted.len(), 1);
        assert_eq!(view.pasted[0].text, pasted);
        assert_eq!(view.files, vec![file]);
    });
    assert_eq!(composer_tokens(&view, cx).len(), 2, "chips again");
    assert!(!pending(&view, cx));
    assert_eq!(warnings(cx), 1);
    assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
}

#[gpui_kit::test]
fn a_message_the_agent_received_before_the_loss_does_not_return(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    type_text(&view, cx, "look ");
    attach(&view, cx, Loaded::Image(image(PNG)));
    send(&view, &mut played, cx);
    let sent = commands(&played, "prompt").pop().unwrap().1;
    let received = json!({"role": "user", "content": [
        {"type": "text", "text": sent["message"]}, sent["images"][0]]});
    lose_and_return(&view, &mut played, cx, json!([user("hello"), received]));
    assert_eq!(composer_text(&view, cx), "");
    assert_eq!(images(&view, cx), 0);
    assert!(!pending(&view, cx));
    assert_eq!(users(&view, cx), 2);
    assert_eq!(warnings(cx), 0);
    assert_eq!(commands(&played, "prompt").len(), 1);
}

/// What Pi writes under a message for an image it made smaller.
const SHRUNK: &str = "[Image: original 3000x2000, displayed at 2000x1333. \
    Multiply coordinates by 1.50 to map to original image.]";

/// Pi adds a note to the message for each image it makes smaller, or leaves
/// out: with them it is still the one that was sent, and the one before it is
/// still another one.
#[gpui_kit::test]
fn a_message_whose_images_pi_changed_does_not_return(cx: &mut TestAppContext) {
    let left_out = "[Image omitted: could not be resized below the inline image size limit.]";
    for (notes, kept) in [
        (format!("{SHRUNK}\n{SHRUNK}"), 2),
        (SHRUNK.to_string(), 2),
        (format!("{SHRUNK}\n{left_out}"), 1),
    ] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        let look = |played: &mut Played, cx: &mut VisualTestContext| {
            type_text(&view, cx, "look ");
            attach(&view, cx, Loaded::Image(image(PNG)));
            attach(&view, cx, Loaded::Image(image(JPEG)));
            send(&view, played, cx);
        };
        look(&mut played, cx);
        let sent = commands(&played, "prompt").pop().unwrap().1;
        let text = format!("{}\n\n{notes}", sent["message"].as_str().unwrap());
        let mut content = vec![json!({"type": "text", "text": text})];
        content.extend_from_slice(&sent["images"].as_array().unwrap()[..kept]);
        let conversation = json!([user("hello"), {"role": "user", "content": content}]);
        lose_and_return(&view, &mut played, cx, conversation.clone());
        assert_eq!(composer_text(&view, cx), "", "{notes}");
        assert_eq!((images(&view, cx), warnings(cx)), (0, 0));

        look(&mut played, cx);
        lose_and_return(&view, &mut played, cx, conversation);
        assert_eq!(composer_text(&view, cx), "[Image #1] [Image #2] look ");
        assert_eq!((images(&view, cx), warnings(cx)), (2, 1));
    }
}

/// In a message with no images those words are the user's.
#[gpui_kit::test]
fn the_words_of_a_note_without_images_are_text(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "look");
    let other = user(&format!("look\n\n{SHRUNK}"));
    lose_and_return(&view, &mut played, cx, json!([user("hello"), other]));
    assert_eq!(composer_text(&view, cx), "look");
    assert_eq!(warnings(cx), 1);
}

/// One the Command center gave the tab, which nobody knows whether it arrived,
/// is in its tab whole, as any other.
#[gpui_kit::test]
fn a_message_from_outside_lost_in_flight_returns_whole(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let pasted = "line\n".repeat(20);
    let attached = Attached {
        images: vec![image(PNG)],
        files: Vec::new(),
        pasted: vec![PastedText::new(pasted.clone())],
    };
    let message = Message::new("look [Image #1] [Pasted text #1]", attached);
    view.update_in(cx, |view, window, cx| {
        view.send_message(message, window, cx).unwrap();
    });
    played.settle(&view, cx);
    assert_eq!(commands(&played, "prompt").len(), 1);
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "look [Image #1] [Pasted text #1]");
    assert_eq!(images(&view, cx), 1);
    view.read_with(cx, |view, _| assert_eq!(view.pasted[0].text, pasted));
    assert_eq!(composer_tokens(&view, cx).len(), 2, "chips again");
    assert_eq!(warnings(cx), 1);
    assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
}

/// One that can't go, and that the Command center didn't write, is in its tab
/// with the reason.
#[gpui_kit::test]
fn a_message_from_outside_that_is_unfit_says_why(cx: &mut TestAppContext) {
    let (view, _played, cx) = tab(vec![listed(false)], cx);
    let why = Refused::Unfit("too large".into());
    view.update(cx, |view, cx| view.not_taken("look".into(), &why, cx));
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "look");
    assert_eq!(errors(&view, cx), vec!["too large"]);
    assert_eq!(warnings(cx), 1);
}

#[gpui_kit::test]
fn a_message_the_agent_refuses_returns_at_once(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    type_text(&view, cx, "look ");
    attach(&view, cx, Loaded::Image(image(PNG)));
    let typed = composer_text(&view, cx);
    send(&view, &mut played, cx);
    let refusal = json!({"success": false, "error": "no model selected"});
    answer(&view, &mut played, cx, "prompt", refusal);
    assert_eq!(composer_text(&view, cx), typed);
    assert_eq!(images(&view, cx), 1);
    assert!(!pending(&view, cx));
    assert_eq!(errors(&view, cx), vec!["no model selected"]);
    assert_eq!(warnings(cx), 1);
}

#[gpui_kit::test]
fn a_message_over_the_line_limit_is_not_sent_and_the_connection_goes_on(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let mut big = image(PNG);
    big.data = "A".repeat(pi_rpc::remote::LINE_LIMIT).into();
    type_text(&view, cx, "look ");
    attach(&view, cx, Loaded::Image(big));
    let typed = composer_text(&view, cx);
    send(&view, &mut played, cx);
    assert!(commands(&played, "prompt").is_empty());
    assert_eq!(composer_text(&view, cx), typed);
    assert_eq!(images(&view, cx), 1);
    assert!(!pending(&view, cx));
    assert_eq!(warnings(cx), 1);
    assert!(errors(&view, cx).is_empty(), "the notice says it");

    view.update_in(cx, |view, window, cx| {
        view.remove_tile(Tile::Image(0), window, cx)
    });
    send(&view, &mut played, cx);
    assert_eq!(commands(&played, "prompt").len(), 1, "still connected");
}

#[gpui_kit::test]
fn what_was_written_meanwhile_stays_behind_the_returned_message(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let pastes = ["first\n".repeat(20), "second\n".repeat(20)];
    type_text(&view, cx, "one ");
    attach(&view, cx, Loaded::Image(image(PNG)));
    paste(&view, cx, &pastes[0]);
    send(&view, &mut played, cx);
    played.session.lost();
    played.settle(&view, cx);
    type_text(&view, cx, "two ");
    attach(&view, cx, Loaded::Image(image(JPEG)));
    paste(&view, cx, &pastes[1]);

    reattach(&mut played);
    played.session.deliver(&snapshot(json!([user("hello")])));
    played.settle(&view, cx);
    assert_eq!(
        composer_text(&view, cx),
        "[Image #1] [Pasted text #1] one \n\n[Image #2] [Pasted text #2] two "
    );
    assert_eq!(images(&view, cx), 2);
    view.read_with(cx, |view, _| {
        let texts: Vec<_> = view.pasted.iter().map(|p| p.text.clone()).collect();
        assert_eq!(texts, pastes);
        let data: Vec<_> = view.attachments.iter().map(|a| a.data.clone()).collect();
        assert_eq!(data, [image(PNG).data, image(JPEG).data]);
    });
}

#[gpui_kit::test]
fn an_accepted_message_leaves_the_composer_empty(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    let accepted = json!({"success": true, "data": {"disposition": "started"}});
    answer(&view, &mut played, cx, "prompt", accepted);
    assert!(pending(&view, cx), "until its turn shows");
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "", "the agent took it");
    assert_eq!(warnings(cx), 0);
    assert_eq!(commands(&played, "prompt").len(), 1);
}

#[gpui_kit::test]
fn a_steer_lost_in_flight_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let start = wire::event(SESSION, json!({"type": "agent_start"}));
    played.session.deliver(&start);
    played.settle(&view, cx);
    send_text(&view, &mut played, cx, "not that way");
    let sent = commands(&played, "prompt").pop().unwrap().1;
    assert_eq!(sent["streamingBehavior"], "steer");
    played.session.lost();
    played.settle(&view, cx);
    assert!(pending(&view, cx), "it shows as pending meanwhile");
    reattach(&mut played);
    played.session.deliver(&snapshot(json!([user("hello")])));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "not that way");
    assert!(!pending(&view, cx));
    assert_eq!(warnings(cx), 1);
}

/// The last prompt gets the answer Pi gives in a turn it has begun and not
/// told of yet: it queues one that may steer, and refuses any other.
fn answer_in_a_turn(view: &Entity<SessionView>, played: &mut Played, cx: &mut VisualTestContext) {
    let sent = commands(played, "prompt").pop().unwrap().1;
    if sent["streamingBehavior"] != "steer" {
        let why = "Agent is already processing. Specify streamingBehavior \
            ('steer' or 'followUp') to queue the message.";
        let refused = json!({"success": false, "error": why});
        return answer(view, played, cx, "prompt", refused);
    }
    let mut queue: Vec<String> = view.read_with(cx, |view, _| {
        let rows = view.activity.queue.iter();
        rows.map(|row| row.text.clone()).collect()
    });
    queue.push(sent["message"].as_str().unwrap().into());
    event(view, played, cx, queue_of(&queue));
    let queued = json!({"success": true, "data": {"disposition": "queued"}});
    answer(view, played, cx, "prompt", queued);
}

fn queue_of(steering: &[String]) -> Value {
    json!({"type": "queue_update", "steering": steering, "followUp": []})
}

fn event(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    event: Value,
) {
    played.session.deliver(&wire::event(SESSION, event));
    played.settle(view, cx);
}

/// Pi is in a turn from before it tells (it compacts first, an extension
/// prepares it): what is sent meanwhile steers that turn, once and in order.
#[gpui_kit::test]
fn messages_sent_in_a_turn_not_seen_yet_steer_it(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    type_text(&view, cx, "look ");
    attach(&view, cx, Loaded::Image(image(PNG)));
    send(&view, &mut played, cx);
    answer_in_a_turn(&view, &mut played, cx);
    assert_eq!(composer_text(&view, cx), "", "it does not come back");
    assert!(!pending(&view, cx), "its row in the queue shows it");
    send_text(&view, &mut played, cx, "and then");
    answer_in_a_turn(&view, &mut played, cx);
    let sent: Vec<Value> = commands(&played, "prompt")
        .into_iter()
        .map(|(_, command)| command)
        .collect();
    assert_eq!(sent.len(), 2, "each goes once");
    let texts: Vec<String> = sent
        .iter()
        .map(|it| it["message"].as_str().unwrap().into())
        .collect();
    assert_eq!(texts, ["[Image #1] look", "and then"]);
    assert_eq!(sent[0]["images"].as_array().unwrap().len(), 1);
    view.read_with(cx, |view, _| {
        let rows: Vec<_> = view.activity.queue.iter().map(|it| &it.text).collect();
        assert_eq!(rows, texts.iter().collect::<Vec<_>>());
    });

    event(&view, &mut played, cx, json!({"type": "agent_start"}));
    event(&view, &mut played, cx, queue_of(&[]));
    for text in &texts {
        let start = json!({"type": "message_start", "message": user(text)});
        event(&view, &mut played, cx, start);
    }
    event(&view, &mut played, cx, json!({"type": "agent_settled"}));
    assert_eq!(
        users(&view, cx),
        3,
        "the first of the conversation, and these"
    );
    assert_eq!(commands(&played, "prompt").len(), 2);
    assert_eq!(composer_text(&view, cx), "");
    assert_eq!((images(&view, cx), warnings(cx)), (0, 0));
    assert!(errors(&view, cx).is_empty());
}

/// Stopped before its answer, a message queued in a turn not seen yet comes
/// out of the queue with the rest and waits in the composer.
#[gpui_kit::test]
fn a_stop_takes_back_a_message_sent_in_a_turn_not_seen_yet(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    view.update(cx, |view, cx| view.stop(cx));
    played.settle(&view, cx);
    answer_in_a_turn(&view, &mut played, cx);
    event(&view, &mut played, cx, queue_of(&[]));
    let out = json!({"success": true, "data": {"steering": ["go"], "followUp": []}});
    answer(&view, &mut played, cx, "clear_queue", out);
    answer(&view, &mut played, cx, "abort", json!({"success": true}));
    assert_eq!(composer_text(&view, cx), "go", "once");
    assert!(!pending(&view, cx));
    assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
    assert_eq!(warnings(cx), 0);
}

/// The turn the queued message waits for can be stopped before Pi tells of
/// it, from the button too, and the message comes back once.
#[gpui_kit::test]
fn a_turn_not_seen_yet_is_stopped_once_it_has_a_message(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    answer_in_a_turn(&view, &mut played, cx);
    assert!(!pending(&view, cx));
    assert!(busy(&view, cx));
    view.update(cx, |view, cx| view.stop(cx));
    played.settle(&view, cx);
    assert_eq!(commands(&played, "clear_queue").len(), 1);
    event(&view, &mut played, cx, queue_of(&[]));
    let out = json!({"success": true, "data": {"steering": ["go"], "followUp": []}});
    answer(&view, &mut played, cx, "clear_queue", out);
    assert!(busy(&view, cx), "until the stop is answered");
    answer(&view, &mut played, cx, "abort", json!({"success": true}));
    assert!(!busy(&view, cx));
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
}

/// A queued message is edited in a turn not seen yet as in any other: the
/// others stay queued, and a refused edit leaves them all.
#[gpui_kit::test]
fn an_edit_in_a_turn_not_seen_yet_keeps_the_others_queued(cx: &mut TestAppContext) {
    for refused in [false, true] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        for text in ["A", "B"] {
            send_text(&view, &mut played, cx, text);
            answer_in_a_turn(&view, &mut played, cx);
        }
        edit_first(&view, &mut played, cx);
        if refused {
            let no = json!({"success": false, "error": "no"});
            answer(&view, &mut played, cx, "clear_queue", no);
            assert_eq!(composer_text(&view, cx), "");
            let rows = view.read_with(cx, |view, _| view.activity.queue.len());
            assert_eq!(rows, 2, "still queued");
            continue;
        }
        event(&view, &mut played, cx, queue_of(&[]));
        let out = json!({"success": true, "data": {"steering": ["A", "B"], "followUp": []}});
        answer(&view, &mut played, cx, "clear_queue", out);
        assert_eq!(composer_text(&view, cx), "A");
        let again = commands(&played, "steer");
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].1["message"], "B");
    }
}

/// The backends started since [`InertTestBackend`] was set: each one ends the
/// one before, and what it had queued.
fn restarts(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| cx.global::<InertTestBackend>().0.get())
}

/// A restart asked for in a turn not seen yet waits for its end as in one
/// seen: the message queued for it is nowhere else. However it ends, the agent
/// restarts, once.
#[gpui_kit::test]
fn a_restart_waits_for_a_turn_not_seen_yet(cx: &mut TestAppContext) {
    for end in [
        "settled",
        "seen",
        "not streaming",
        "stopped",
        "exited",
        "switched",
    ] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        cx.update(|_, cx| cx.set_global(InertTestBackend(Default::default())));
        let settled = json!({"type": "agent_settled"});
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        view.update(cx, |view, cx| view.reload(cx));
        played.settle(&view, cx);
        assert_eq!(restarts(cx), 0, "{end}: it would lose the message");
        // Whatever else the agent says meanwhile.
        event(&view, &mut played, cx, json!({"type": "notice"}));
        assert_eq!(restarts(cx), 0, "{end}");
        match end {
            "settled" => event(&view, &mut played, cx, settled),
            "seen" => {
                event(&view, &mut played, cx, json!({"type": "agent_start"}));
                assert_eq!(restarts(cx), 0);
                event(&view, &mut played, cx, settled);
            }
            "not streaming" => {
                let idle = json!({"success": true, "data": {"isStreaming": false}});
                answer(&view, &mut played, cx, "get_state", idle);
                // Another machine's agent keeps its queue through this, so
                // the message leaves it first; it is held to come back.
                assert_eq!(commands(&played, "clear_queue").len(), 1);
                view.read_with(cx, |view, _| assert_eq!(view.held.len(), 1));
            }
            "stopped" => {
                view.update(cx, |view, cx| view.stop(cx));
                played.settle(&view, cx);
                give_back(&view, &mut played, cx, &["go"]);
                assert_eq!(restarts(cx), 0);
                answer(&view, &mut played, cx, "abort", json!({"success": true}));
                assert_eq!(composer_text(&view, cx), "go");
            }
            "exited" => view.update_in(cx, |view, window, cx| {
                view.handle_batch([Incoming::Exited(None)], window, cx);
            }),
            _ => {
                view.update(cx, |view, cx| {
                    view.reset_conversation();
                    view.sync_view(cx);
                });
                event(&view, &mut played, cx, json!({"type": "notice"}));
            }
        }
        cx.run_until_parked();
        assert_eq!(restarts(cx), 1, "{end}");
        cx.executor().advance_clock(UNSEEN_TURN_CHECK * 2);
        cx.run_until_parked();
        assert_eq!(restarts(cx), 1, "{end}: once");
        assert!(!busy(&view, cx), "{end}");
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
    }
}

/// The restarts for an update and for new models wait too, also in a
/// conversation with nothing said yet.
#[gpui_kit::test]
fn every_restart_waits_for_a_turn_not_seen_yet(cx: &mut TestAppContext) {
    for (update, empty) in [(true, false), (false, false), (false, true)] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        cx.update(|_, cx| cx.set_global(InertTestBackend(Default::default())));
        if empty {
            view.update(cx, |view, _| view.transcript = Default::default());
        }
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        assert!(view.read_with(cx, |view, _| view.has_conversation()));
        view.update_in(cx, |view, window, cx| match update {
            true => view.restart_for_update(window, cx),
            false => view.reload_models(window, cx),
        });
        cx.run_until_parked();
        assert_eq!(restarts(cx), 0, "update: {update}, empty: {empty}");
        event(&view, &mut played, cx, json!({"type": "agent_settled"}));
        assert_eq!(restarts(cx), 1, "update: {update}, empty: {empty}");
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
    }
}

/// Pi answers `clear_queue` with `texts`, telling first that none is left.
fn give_back(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    texts: &[&str],
) {
    event(view, played, cx, queue_of(&[]));
    let out = json!({"success": true, "data": {"steering": texts, "followUp": []}});
    answer(view, played, cx, "clear_queue", out);
}

fn rows(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.activity.queue.len())
}

/// Pi keeps what was queued in a turn that never began, and would send it
/// behind the next message: it comes back.
#[gpui_kit::test]
fn a_message_queued_in_a_turn_that_never_began_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    answer_in_a_turn(&view, &mut played, cx);
    let idle = json!({"success": true, "data": {"isStreaming": false}});
    answer(&view, &mut played, cx, "get_state", idle);
    assert_eq!(commands(&played, "clear_queue").len(), 1);
    // Another client queued one just before the queue was taken out.
    give_back(&view, &mut played, cx, &["go", "theirs"]);
    assert_eq!(composer_text(&view, cx), "go\n\ntheirs");
    assert_eq!((rows(&view, cx), warnings(cx)), (0, 1));
    assert!(!busy(&view, cx));
    assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
}

/// A `get_state` that fails says nothing of the turn: it goes on, and so does
/// the wait for its end.
#[gpui_kit::test]
fn a_state_not_known_does_not_end_a_turn_not_seen_yet(cx: &mut TestAppContext) {
    // The snapshot after the connection comes back: still in the turn, over
    // with the message left or delivered, or compacted meanwhile.
    for (after, streaming, messages, left) in [
        ("still in it", true, json!([user("hello")]), vec![]),
        ("never began", false, json!([user("hello")]), vec!["go"]),
        (
            "delivered",
            false,
            json!([user("hello"), user("go")]),
            vec![],
        ),
        ("compacted", false, json!([user("summary")]), vec!["go"]),
    ] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        cx.update(|_, cx| cx.set_global(InertTestBackend(Default::default())));
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        view.update(cx, |view, cx| view.reload(cx));
        let no = json!({"success": false, "error": "no"});
        answer(&view, &mut played, cx, "get_state", no);
        assert!(busy(&view, cx), "{after}");
        let asked = commands(&played, "get_state").len();
        cx.executor().advance_clock(UNSEEN_TURN_CHECK);
        played.settle(&view, cx);
        assert_eq!(commands(&played, "get_state").len(), asked + 1, "{after}");
        played.session.lost();
        played.settle(&view, cx);
        assert!(busy(&view, cx), "{after}");
        assert_eq!(restarts(cx), 0, "{after}");

        view.update(cx, |view, _| view.backend.restart_pending = false);
        reattach(&mut played);
        let state = json!({"isStreaming": streaming});
        played
            .session
            .deliver(&wire::snapshot(SESSION, messages, state, vec![]));
        played.settle(&view, cx);
        assert_eq!(busy(&view, cx), streaming, "{after}");
        // One the snapshot shows is not in the queue any more.
        let cleared = commands(&played, "clear_queue").len();
        assert_eq!(cleared, left.len(), "{after}");
        if cleared == 1 {
            give_back(&view, &mut played, cx, &left);
        }
        assert_eq!(rows(&view, cx), usize::from(streaming), "{after}");
        assert_eq!(composer_text(&view, cx), left.concat(), "{after}");
        assert_eq!(commands(&played, "prompt").len(), 1, "{after}");
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
    }
}

/// The session may be on another conversation when the connection is back: an
/// equal message there is another one, and its queue is not the one it was in.
#[gpui_kit::test]
fn a_message_left_in_another_conversation_returns(cx: &mut TestAppContext) {
    for (now, streaming, left) in [("a", false, ""), ("b", false, "go"), ("b", true, "go")] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        let shows = |id: &str, streaming: bool, messages: Value| {
            let state = json!({"isStreaming": streaming, "sessionId": id});
            wire::snapshot(SESSION, messages, state, vec![])
        };
        reattach(&mut played);
        let first = shows("a", false, json!([user("hello")]));
        played.session.deliver(&first);
        played.settle(&view, cx);
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        played.session.lost();
        played.settle(&view, cx);
        reattach(&mut played);
        let then = shows(now, streaming, json!([user("hello"), user("go")]));
        played.session.deliver(&then);
        played.settle(&view, cx);
        assert_eq!(composer_text(&view, cx), left, "{now} {streaming}");
        assert_eq!(warnings(cx), usize::from(!left.is_empty()));
        assert_eq!(rows(&view, cx), 0);
        assert_eq!(busy(&view, cx), streaming);
        assert!(commands(&played, "clear_queue").is_empty(), "not its queue");
        assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
    }
}

/// An equal message from before is new to the tab when what it showed was not
/// the live end of the conversation, whole from where the snapshot starts: it
/// is not taken for the one left in the queue.
#[gpui_kit::test]
fn an_older_message_is_not_taken_for_the_one_left(cx: &mut TestAppContext) {
    for shown in ["older pages", "not read yet", "a later start"] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        let from = |omitted: u64, messages: Value| {
            let mut snapshot = snapshot(messages);
            snapshot["omittedMessages"] = json!(omitted);
            snapshot
        };
        if shown == "a later start" {
            reattach(&mut played);
            played.session.deliver(&from(1, json!([user("hello")])));
            played.settle(&view, cx);
        }
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        view.update(cx, |view, _| match shown {
            "older pages" => view.history.detach(&mut view.transcript),
            "not read yet" => {
                view.transcript = Default::default();
                view.conversation_read = false;
            }
            _ => {}
        });
        played.session.lost();
        played.settle(&view, cx);
        reattach(&mut played);
        let earlier = json!([user("go"), user("hello")]);
        played.session.deliver(&from(0, earlier));
        played.settle(&view, cx);
        assert_eq!(commands(&played, "clear_queue").len(), 1, "{shown}");
        give_back(&view, &mut played, cx, &["go"]);
        assert_eq!(composer_text(&view, cx), "go", "{shown}");
        assert_eq!(warnings(cx), 1, "{shown}");
        assert_eq!(commands(&played, "prompt").len(), 1, "never sent again");
    }
}

/// A message that waited for the connection goes after the queue is taken out:
/// before, its turn would deliver what comes back too.
#[gpui_kit::test]
fn what_was_left_is_taken_out_before_a_waiting_message_goes(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    answer_in_a_turn(&view, &mut played, cx);
    played.session.lost();
    played.settle(&view, cx);
    view.update(cx, |view, _| {
        view.backend.pending_prompt = Some("next".into());
        view.backend.prompt_for = view.conversation();
    });
    reattach(&mut played);
    played.session.deliver(&snapshot(json!([user("hello")])));
    played.settle(&view, cx);
    let sent = played.sent_of("request").into_iter().filter_map(|request| {
        let kind = request["command"]["type"].as_str()?.to_string();
        matches!(kind.as_str(), "prompt" | "clear_queue").then_some(kind)
    });
    let sent: Vec<String> = sent.collect();
    assert_eq!(sent, ["prompt", "clear_queue", "prompt"]);
}

/// An agent that goes takes its queue along, and so does its conversation:
/// what it had in a turn not seen yet comes back.
#[gpui_kit::test]
fn a_message_in_a_turn_not_seen_yet_returns_when_its_queue_goes(cx: &mut TestAppContext) {
    for switched in [false, true] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        view.update_in(cx, |view, window, cx| match switched {
            true => view.new_session(window, cx),
            false => view.handle_batch([Incoming::Exited(None)], window, cx),
        });
        played.settle(&view, cx);
        if switched {
            let done = json!({"success": true, "data": {"cancelled": false}});
            answer(&view, &mut played, cx, "new_session", done);
        }
        assert_eq!(composer_text(&view, cx), "go", "switched: {switched}");
        assert_eq!((rows(&view, cx), warnings(cx)), (0, 1));
        assert!(!busy(&view, cx));
        assert!(commands(&played, "clear_queue").is_empty());
    }
}

/// Send now with a restart waiting for the turn: the restart would end the
/// new turn, so the text comes back instead of being sent and ended.
#[gpui_kit::test]
fn send_now_does_not_send_into_a_restart(cx: &mut TestAppContext) {
    for seen in [true, false] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        cx.update(|_, cx| cx.set_global(InertTestBackend(Default::default())));
        send_text(&view, &mut played, cx, "go");
        answer_in_a_turn(&view, &mut played, cx);
        if seen {
            event(&view, &mut played, cx, json!({"type": "agent_start"}));
        }
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.stop_and_send_queued(cx);
        });
        played.settle(&view, cx);
        give_back(&view, &mut played, cx, &["go"]);
        if seen {
            // Pi tells the end of the turn before it answers.
            let end = json!({"type": "agent_settled", "aborted": true});
            event(&view, &mut played, cx, end);
            view.read_with(cx, |view, _| assert_eq!(view.held.len(), 1));
        } else {
            answer(&view, &mut played, cx, "abort", json!({"success": true}));
            assert_eq!(composer_text(&view, cx), "go");
        }
        assert_eq!(commands(&played, "prompt").len(), 1, "seen: {seen}");
        assert_eq!(restarts(cx), 1, "seen: {seen}");
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
    }
}

/// However a turn not seen yet goes on, the tab is not left working.
#[gpui_kit::test]
fn a_turn_not_seen_yet_never_leaves_the_tab_busy(cx: &mut TestAppContext) {
    for end in [
        "seen",
        "settled unseen",
        "never began",
        "ended before the answer",
        "exited",
        "switched",
        "reattached",
    ] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        let settled = json!({"type": "agent_settled"});
        let state = |streams: bool| json!({"success": true, "data": {"isStreaming": streams}});
        send_text(&view, &mut played, cx, "go");
        if end == "ended before the answer" {
            event(&view, &mut played, cx, json!({"type": "agent_start"}));
            event(&view, &mut played, cx, settled.clone());
        }
        answer_in_a_turn(&view, &mut played, cx);
        assert!(busy(&view, cx), "{end}");
        match end {
            "seen" => {
                event(&view, &mut played, cx, json!({"type": "agent_start"}));
                assert!(busy(&view, cx));
                event(&view, &mut played, cx, settled);
            }
            "settled unseen" => event(&view, &mut played, cx, settled),
            "never began" => {
                // Pi prepares it for a while, and gives up without a word.
                answer(&view, &mut played, cx, "get_state", state(true));
                assert!(busy(&view, cx), "Pi is still in it");
                let asked = commands(&played, "get_state").len();
                cx.executor().advance_clock(UNSEEN_TURN_CHECK);
                played.settle(&view, cx);
                assert_eq!(commands(&played, "get_state").len(), asked + 1);
                answer(&view, &mut played, cx, "get_state", state(false));
            }
            "ended before the answer" => {
                answer(&view, &mut played, cx, "get_state", state(false));
            }
            "exited" => view.update_in(cx, |view, window, cx| {
                view.handle_batch([Incoming::Exited(None)], window, cx);
            }),
            "switched" => view.update(cx, |view, cx| {
                view.reset_conversation();
                view.sync_view(cx);
            }),
            _ => lose_and_return(&view, &mut played, cx, json!([user("hello"), user("go")])),
        }
        assert!(!busy(&view, cx), "{end}");
        let asked = commands(&played, "get_state").len();
        cx.executor().advance_clock(UNSEEN_TURN_CHECK * 2);
        played.settle(&view, cx);
        assert_eq!(commands(&played, "get_state").len(), asked, "{end}");
    }
}

fn busy(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.busy() && view.stoppable())
}

/// An equal message from before is not the one sent.
#[gpui_kit::test]
fn a_repeated_message_is_told_from_the_earlier_one(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "hello");
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "hello");
    send(&view, &mut played, cx);
    let twice = json!([user("hello"), user("hello")]);
    lose_and_return(&view, &mut played, cx, twice);
    assert_eq!(composer_text(&view, cx), "", "the second one arrived");
}

/// One accepted that the conversation does not show yet is not it either.
#[gpui_kit::test]
fn a_repeated_message_is_told_from_one_accepted_just_before(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    let accepted = json!({"success": true, "data": {"disposition": "started"}});
    answer(&view, &mut played, cx, "prompt", accepted);
    send_text(&view, &mut played, cx, "go");
    let once = json!([user("hello"), user("go")]);
    lose_and_return(&view, &mut played, cx, once);
    assert_eq!(composer_text(&view, cx), "go");
}

/// Sent before the tab knows the conversation, an equal message in it may be
/// an old one: the text returns rather than being taken for delivered.
#[gpui_kit::test]
fn a_message_sent_before_the_snapshot_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    played.session.lost();
    reattach(&mut played);
    played.settle(&view, cx);
    send_text(&view, &mut played, cx, "go");
    assert_eq!(commands(&played, "prompt").len(), 1);
    let elsewhere = json!([user("hello"), user("go")]);
    lose_and_return(&view, &mut played, cx, elsewhere);
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(warnings(cx), 1);
}

/// The snapshot is applied before the request's failure reaches the tab.
#[gpui_kit::test]
fn a_snapshot_that_comes_before_the_failure_settles_it_too(cx: &mut TestAppContext) {
    for (arrived, left) in [(false, "go"), (true, "")] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        send_text(&view, &mut played, cx, "go");
        played.session.lost();
        reattach(&mut played);
        let mut messages = vec![user("hello")];
        messages.extend(arrived.then(|| user("go")));
        played.session.deliver(&snapshot(messages.into()));
        let items: Vec<_> = std::iter::from_fn(|| played.items.try_recv().ok()).collect();
        assert_eq!(items.len(), 2, "reconnecting and the snapshot");
        view.update_in(cx, |view, window, cx| {
            view.handle_batch(items, window, cx);
            assert!(!view.reconnecting());
            assert_eq!(view.held.len(), 1, "not settled yet");
            // One the conversation shows, with no turn, is no longer pending.
            assert_eq!(view.live.pending.is_some(), !arrived);
        });
        played.settle(&view, cx);
        assert_eq!(composer_text(&view, cx), left);
        assert!(!pending(&view, cx));
        assert_eq!(warnings(cx), usize::from(!arrived));
    }
}

#[gpui_kit::test]
fn messages_lost_together_return_in_the_order_sent(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "one");
    send_text(&view, &mut played, cx, "two");
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "one\n\ntwo");
    assert_eq!(warnings(cx), 1);
}

/// The tab attaches anew (a restart), so the request's answer never comes.
#[gpui_kit::test]
fn a_message_in_flight_through_a_restart_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    view.update_in(cx, |view, window, cx| view.restart_for_update(window, cx));
    played.settle(&view, cx);
    attachment(&view, cx).deliver(&snapshot(json!([user("hello")])));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(warnings(cx), 1);
}

/// Nothing reconnects to a session that ended.
#[gpui_kit::test]
fn a_message_in_flight_when_the_session_ends_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    send_text(&view, &mut played, cx, "go");
    played.session.end("The session's agent stopped.".into());
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(warnings(cx), 1);
}

/// A message can wake the session, whose new agent gives no snapshot: that
/// agent has it, so it neither comes back nor goes again, and its answer or
/// its loss still settles it.
#[gpui_kit::test]
fn a_message_that_woke_an_agent_without_a_snapshot_waits_for_its_answer(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    let replaced = wire::agent_replaced(SESSION);
    send_text(&view, &mut played, cx, "go");
    played.session.deliver(&replaced);
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "");
    assert!(pending(&view, cx));
    let refusal = json!({"success": false, "error": "no model selected"});
    answer(&view, &mut played, cx, "prompt", refusal);
    assert_eq!(composer_text(&view, cx), "go", "refused by the new agent");
    assert_eq!(warnings(cx), 1);

    send(&view, &mut played, cx);
    played.session.deliver(&replaced);
    played.settle(&view, cx);
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "go", "lost with the connection");
    assert_eq!(warnings(cx), 2);
    assert_eq!(
        commands(&played, "prompt").len(),
        2,
        "never sent on its own"
    );
}

/// An agent of the tab's own, with no server between, that exits with the
/// message unanswered.
#[cfg(unix)]
#[gpui_kit::test]
fn a_message_in_flight_when_the_process_exits_returns(cx: &mut TestAppContext) {
    let (view, cx) = super::rooted_tab(cx);
    cx.executor().allow_parking();
    let spec = pi_rpc::LaunchSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "read -r line; exit 3".into()],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        launcher: "/bin/sh".into(),
        bundled: None,
    };
    view.update_in(cx, |view, window, cx| {
        view.start_stand_in(&spec, window, cx)
    });
    type_text(&view, cx, "go");
    view.update_in(cx, |view, window, cx| view.submit(window, cx));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while view.read_with(cx, |view, _| view.backend_up()) {
        assert!(std::time::Instant::now() < deadline, "it never exited");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(warnings(cx), 1);
}

/// `texts` queued behind a running turn, as the tab shows them.
fn queued(
    view: &Entity<SessionView>,
    played: &mut Played,
    cx: &mut VisualTestContext,
    texts: &[&str],
) {
    for event in [
        json!({"type": "agent_start"}),
        json!({"type": "queue_update", "steering": texts}),
    ] {
        played.session.deliver(&wire::event(SESSION, event));
    }
    played.settle(view, cx);
}

/// Edit the first queued message.
fn edit_first(view: &Entity<SessionView>, played: &mut Played, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let queue = &view.activity.queue;
        let first = gentle_core::message_queue::EditTarget::at(queue, 0).unwrap();
        view.edit_queued(first, cx);
    });
    played.settle(view, cx);
}

/// A message queued again behind an edited one goes by the conversation too.
#[gpui_kit::test]
fn a_message_queued_again_and_lost_returns_only_if_it_did_not_arrive(cx: &mut TestAppContext) {
    for (arrived, left) in [(false, "B\n\nA"), (true, "A")] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        queued(&view, &mut played, cx, &["A", "B"]);
        edit_first(&view, &mut played, cx);
        let cleared = json!({"success": true, "data": {"steering": ["A", "B"]}});
        answer(&view, &mut played, cx, "clear_queue", cleared);
        assert_eq!(commands(&played, "steer").len(), 1);
        assert_eq!(composer_text(&view, cx), "A");
        let mut messages = vec![user("hello")];
        messages.extend(arrived.then(|| user("B")));
        lose_and_return(&view, &mut played, cx, messages.into());
        assert_eq!(composer_text(&view, cx), left);
        assert_eq!(warnings(cx), usize::from(!arrived));
    }
}

/// Taken out of the queue by a stop, the texts are only the tab's. The end
/// of the session is applied before the `abort` in flight fails.
#[gpui_kit::test]
fn queued_messages_a_stop_took_out_return_when_the_session_ends(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    queued(&view, &mut played, cx, &["A", "B"]);
    view.update(cx, |view, cx| view.stop(cx));
    played.settle(&view, cx);
    let cleared = json!({"success": true, "data": {"steering": ["A", "B"]}});
    answer(&view, &mut played, cx, "clear_queue", cleared);
    assert_eq!(commands(&played, "abort").len(), 1);
    played.session.end("The session's agent stopped.".into());
    let items: Vec<_> = std::iter::from_fn(|| played.items.try_recv().ok()).collect();
    view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "A\n\nB");
}

/// With nothing queued, a stop has nothing to give back.
#[gpui_kit::test]
fn a_stop_with_nothing_queued_gives_nothing_back(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    queued(&view, &mut played, cx, &[]);
    view.update(cx, |view, cx| view.stop(cx));
    played.settle(&view, cx);
    let cleared = json!({"success": true, "data": {"steering": []}});
    answer(&view, &mut played, cx, "clear_queue", cleared);
    played.session.end("The session's agent stopped.".into());
    let items: Vec<_> = std::iter::from_fn(|| played.items.try_recv().ok()).collect();
    view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
    played.settle(&view, cx);
    assert_eq!(warnings(cx), 0);
}

/// The answer with the texts taken out of the queue is what got lost.
#[gpui_kit::test]
fn queued_messages_whose_way_out_is_lost_return(cx: &mut TestAppContext) {
    for editing in [false, true] {
        let (view, mut played, cx) = tab(vec![listed(false)], cx);
        queued(&view, &mut played, cx, &["A", "B"]);
        if editing {
            edit_first(&view, &mut played, cx);
        } else {
            view.update(cx, |view, cx| view.stop(cx));
            played.settle(&view, cx);
        }
        assert_eq!(commands(&played, "clear_queue").len(), 1);
        lose_and_return(&view, &mut played, cx, json!([user("hello")]));
        assert_eq!(composer_text(&view, cx), "A\n\nB", "editing: {editing}");
        assert_eq!(warnings(cx), 1);
    }
}

/// What the agent took from the queue before the loss does not return.
#[gpui_kit::test]
fn queued_messages_that_arrived_before_the_loss_do_not_return(cx: &mut TestAppContext) {
    for editing in [false, true] {
        for (messages, left) in [
            (json!([user("hello"), user("A"), user("B")]), ""),
            (json!([user("hello"), user("A")]), "B"),
        ] {
            let (view, mut played, cx) = tab(vec![listed(false)], cx);
            queued(&view, &mut played, cx, &["A", "B"]);
            if editing {
                edit_first(&view, &mut played, cx);
            } else {
                view.update(cx, |view, cx| view.stop(cx));
                played.settle(&view, cx);
            }
            lose_and_return(&view, &mut played, cx, messages);
            assert_eq!(composer_text(&view, cx), left, "editing: {editing}");
            assert_eq!(warnings(cx), usize::from(!left.is_empty()));
            assert!(!pending(&view, cx));
        }
    }
}

#[gpui_kit::test]
fn queued_messages_lost_by_two_stops_return_once(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    queued(&view, &mut played, cx, &["A", "A"]);
    for _ in 0..2 {
        view.update(cx, |view, cx| view.stop(cx));
        played.settle(&view, cx);
    }
    assert_eq!(commands(&played, "clear_queue").len(), 2);
    lose_and_return(&view, &mut played, cx, json!([user("hello")]));
    assert_eq!(composer_text(&view, cx), "A\n\nA");
    assert_eq!(warnings(cx), 1);
}

/// The end of the session is applied before the `clear_queue` in flight
/// fails.
#[gpui_kit::test]
fn queued_messages_being_taken_out_return_when_the_session_ends(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    queued(&view, &mut played, cx, &["A", "B"]);
    view.update(cx, |view, cx| view.stop(cx));
    played.settle(&view, cx);
    played.session.end("The session's agent stopped.".into());
    let items: Vec<_> = std::iter::from_fn(|| played.items.try_recv().ok()).collect();
    view.update_in(cx, |view, window, cx| view.handle_batch(items, window, cx));
    played.settle(&view, cx);
    assert_eq!(composer_text(&view, cx), "A\n\nB");
    assert_eq!(warnings(cx), 1);
}

/// Sent after a switch and before the other conversation is read, an equal
/// message in it may be an old one.
#[gpui_kit::test]
fn a_message_sent_before_a_switched_conversation_is_read_returns(cx: &mut TestAppContext) {
    let (view, mut played, cx) = tab(vec![listed(false)], cx);
    view.update(cx, |view, cx| {
        view.reset_conversation();
        view.refresh_state(cx);
    });
    played.settle(&view, cx);
    send_text(&view, &mut played, cx, "go");
    lose_and_return(&view, &mut played, cx, json!([user("hello"), user("go")]));
    assert_eq!(composer_text(&view, cx), "go");
    assert_eq!(warnings(cx), 1);
}
