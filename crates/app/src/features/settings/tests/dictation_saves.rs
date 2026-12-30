//! What Configuration › Devices › Dictation shows while its changes are on
//! their way to Gentle Shell, on a real tab whose channel is answered by hand.

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{VoiceMicrophoneUpdate, VoiceSettings};

use super::super::SettingsView;
use super::{Asked, Message, Test};
use crate::features::session::SessionView;
use crate::features::workspace::{isolate_test_homes, settings_capture_window};

/// Configuration over a tab that offers the dictation settings, with
/// `engram` saved.
fn dictation(
    cx: &mut TestAppContext,
) -> (Entity<SettingsView>, Entity<SessionView>, VisualTestContext) {
    let (settings, mut cx) = settings_capture_window(cx);
    let tab = cx.update(|window, cx| cx.new(|cx| SessionView::offering_dictation(window, cx)));
    settings.update(&mut cx, |this, _| {
        this.session = Some(tab.clone());
        this.dictation.state.settings = Some(VoiceSettings {
            installed: true,
            microphone: None,
            microphones: Some(Vec::new()),
            vocabulary: vec!["engram".into()],
            vocabulary_limit: 100,
        });
    });
    (settings, tab, cx)
}

fn add(settings: &Entity<SettingsView>, word: &str, cx: &mut VisualTestContext) {
    settings.update(cx, |this, cx| {
        let change = this.dictation.state.add(word);
        this.save_dictation(change, cx);
    });
}

/// Gentle Shell answers the oldest request with `saved`.
fn answer(
    settings: &Entity<SettingsView>,
    tab: &Entity<SessionView>,
    saved: &[&str],
    cx: &mut VisualTestContext,
) {
    tab.update(cx, |tab, _| tab.answer_dictation_settings(saved));
    settings.update(cx, |this, cx| this.dictation_changed(cx));
}

/// Gentle Shell went, and the page heard of it.
fn restart(settings: &Entity<SettingsView>, tab: &Entity<SessionView>, cx: &mut VisualTestContext) {
    tab.update(cx, |tab, _| tab.restart_desktop());
    settings.update(cx, |this, cx| this.dictation_changed(cx));
}

/// The new Gentle Shell answered the probe.
fn probed_again(
    settings: &Entity<SettingsView>,
    tab: &Entity<SessionView>,
    cx: &mut VisualTestContext,
) {
    tab.update(cx, |tab, _| tab.offer_dictation_settings());
    settings.update(cx, |this, cx| this.dictation_changed(cx));
}

fn words(settings: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Vec<String> {
    settings.read_with(cx, |this, _| {
        let settings = this.dictation.state.settings.as_ref();
        settings.expect("settings").vocabulary.clone()
    })
}

#[gpui::test]
fn the_answer_to_one_word_keeps_the_next_one_on_its_way(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::the_answer_to_one_word_keeps_the_next_one_on_its_way",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    add(&settings, "one", &mut cx);
    add(&settings, "two", &mut cx);
    answer(&settings, &tab, &["engram", "one"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram", "one", "two"]);
    answer(&settings, &tab, &["engram", "one", "two"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram", "one", "two"]);
}

#[gpui::test]
fn a_word_not_sent_leaves_once_the_tab_answers_again(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_word_not_sent_leaves_once_the_tab_answers_again",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    // Added before the page heard that Gentle Shell went.
    tab.update(&mut cx, |tab, _| tab.restart_desktop());
    add(&settings, "lost", &mut cx);
    settings.update(&mut cx, |this, cx| this.dictation_changed(cx));
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["engram"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram"]);
    settings.read_with(&cx, |this, _| {
        assert!(matches!(
            this.dictation.state.message,
            Some(Message::Failed(_))
        ));
    });
}

#[gpui::test]
fn a_word_whose_save_was_dropped_is_not_said_to_be_added(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_word_whose_save_was_dropped_is_not_said_to_be_added",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    add(&settings, "lost", &mut cx);
    restart(&settings, &tab, &mut cx);
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["engram"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram"]);
    settings.read_with(&cx, |this, _| {
        assert!(matches!(
            this.dictation.state.message,
            Some(Message::Failed(_))
        ));
    });
}

#[gpui::test]
fn a_word_added_after_a_restart_joins_what_the_new_one_has(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_word_added_after_a_restart_joins_what_the_new_one_has",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    restart(&settings, &tab, &mut cx);
    probed_again(&settings, &tab, &mut cx);
    // Until the new settings are read there is no list to add to.
    add(&settings, "mine", &mut cx);
    settings.read_with(&cx, |this, _| assert!(!this.dictation.asked(Asked::Save)));
    answer(&settings, &tab, &["engram", "elsewhere"], &mut cx);
    add(&settings, "mine", &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram", "elsewhere", "mine"]);
    settings.read_with(&cx, |this, _| assert!(this.dictation.asked(Asked::Save)));
}

#[gpui::test]
fn an_answer_from_before_a_restart_is_not_the_new_ones(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::an_answer_from_before_a_restart_is_not_the_new_ones",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    add(&settings, "one", &mut cx);
    // Both happen before the page hears of either.
    tab.update(&mut cx, |tab, _| {
        tab.answer_dictation_settings(&["engram", "one"]);
        tab.restart_desktop();
    });
    settings.update(&mut cx, |this, cx| {
        this.dictation_changed(cx);
        assert_eq!(this.dictation.state.settings, None);
    });
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["elsewhere"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["elsewhere"]);
}

#[gpui::test]
fn a_refusal_from_before_a_restart_waits_for_the_new_one(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_refusal_from_before_a_restart_waits_for_the_new_one",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    add(&settings, "lost", &mut cx);
    tab.update(&mut cx, |tab, _| {
        tab.refuse_dictation_request();
        tab.restart_desktop();
    });
    settings.update(&mut cx, |this, cx| {
        this.dictation_changed(cx);
        assert_eq!(this.dictation.state.error, None);
        assert!(matches!(
            this.dictation.state.message,
            Some(Message::Failed(_))
        ));
    });
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["engram"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram"]);
}

#[gpui::test]
fn a_restart_right_after_the_first_answer_reads_again(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_restart_right_after_the_first_answer_reads_again",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, cx| {
        this.dictation.state.settings = None;
        this.ask_dictation(cx);
    });
    // Both happen before the page hears of either.
    tab.update(&mut cx, |tab, _| {
        tab.answer_dictation_settings(&["engram"]);
        tab.restart_desktop();
    });
    settings.update(&mut cx, |this, cx| this.dictation_changed(cx));
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["elsewhere"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["elsewhere"]);
}

#[gpui::test]
fn a_restart_after_a_failed_first_read_reads_again(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_restart_after_a_failed_first_read_reads_again",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, cx| {
        this.dictation.state.settings = None;
        this.ask_dictation(cx);
    });
    tab.update(&mut cx, |tab, _| tab.refuse_dictation_request());
    settings.update(&mut cx, |this, cx| {
        this.dictation_changed(cx);
        assert!(this.dictation.state.error.is_some());
    });
    restart(&settings, &tab, &mut cx);
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["elsewhere"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["elsewhere"]);
}

const OPEN: Test = Test::Open {
    level: 4,
    heard: true,
    quiet: false,
};

#[gpui::test]
fn a_restart_ends_the_microphone_test_and_reads_again(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_restart_ends_the_microphone_test_and_reads_again",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, _| this.dictation.state.test = OPEN);
    restart(&settings, &tab, &mut cx);
    settings.read_with(&cx, |this, _| {
        assert_eq!(this.dictation.state.test, Test::Off);
    });
    probed_again(&settings, &tab, &mut cx);
    answer(&settings, &tab, &["engram", "elsewhere"], &mut cx);
    assert_eq!(words(&settings, &mut cx), ["engram", "elsewhere"]);
}

#[gpui::test]
fn a_stop_that_failed_leaves_the_next_microphone_test(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_stop_that_failed_leaves_the_next_microphone_test",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, cx| {
        this.dictation.state.test = OPEN;
        this.stop_microphone_test(cx);
        this.start_microphone_test(cx);
    });
    tab.update(&mut cx, |tab, _| tab.refuse_dictation_request());
    settings.update(&mut cx, |this, cx| {
        this.dictation_changed(cx);
        let mut update = VoiceMicrophoneUpdate {
            microphones: None,
            testing: false,
            level: 0,
            error: None,
        };
        // The list can answer while the next test is still opening.
        this.dictation.state.follow(update.clone());
        (update.testing, update.level) = (true, 4);
        this.dictation.state.follow(update);
        assert_eq!(this.dictation.state.test, OPEN);
    });
}

/// The user stops the test and starts another.
fn test_again(settings: &Entity<SettingsView>, cx: &mut VisualTestContext) {
    settings.update(cx, |this, cx| {
        this.stop_microphone_test(cx);
        this.start_microphone_test(cx);
    });
}

fn test_now(settings: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Test {
    settings.update(cx, |this, cx| {
        this.dictation_changed(cx);
        this.dictation.state.test
    })
}

#[gpui::test]
fn a_start_that_failed_leaves_the_next_microphone_test(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::a_start_that_failed_leaves_the_next_microphone_test",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, cx| this.start_microphone_test(cx));
    test_again(&settings, &mut cx);
    tab.update(&mut cx, |tab, _| tab.refuse_dictation_request());
    assert_eq!(test_now(&settings, &mut cx), Test::Opening);
    settings.read_with(&cx, |this, _| assert_eq!(this.dictation.state.error, None));
    // The stop, and the start of the test on the page, which can fail too.
    tab.update(&mut cx, |tab, _| tab.accept_dictation_request());
    assert_eq!(test_now(&settings, &mut cx), Test::Opening);
    tab.update(&mut cx, |tab, _| tab.refuse_dictation_request());
    assert_eq!(test_now(&settings, &mut cx), Test::Off);
    settings.read_with(&cx, |this, _| assert!(this.dictation.state.error.is_some()));
}

#[gpui::test]
fn the_last_level_of_a_test_is_not_the_next_ones(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::dictation::saves_tests::the_last_level_of_a_test_is_not_the_next_ones",
    ) {
        return;
    }
    let (settings, tab, mut cx) = dictation(cx);
    settings.update(&mut cx, |this, _| this.dictation.state.test = OPEN);
    test_again(&settings, &mut cx);
    tab.update(&mut cx, |tab, _| tab.hear_microphone(2, true, 7));
    assert_eq!(test_now(&settings, &mut cx), Test::Opening);
    tab.update(&mut cx, |tab, _| tab.hear_microphone(3, false, 0));
    assert_eq!(test_now(&settings, &mut cx), Test::Opening);
    for _ in ["stop", "start"] {
        tab.update(&mut cx, |tab, _| tab.accept_dictation_request());
        assert_eq!(test_now(&settings, &mut cx), Test::Opening);
    }
    tab.update(&mut cx, |tab, _| tab.hear_microphone(4, true, 4));
    assert_eq!(test_now(&settings, &mut cx), OPEN);
}
