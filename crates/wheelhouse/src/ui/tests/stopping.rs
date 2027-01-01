//! Tests of a stop of Helm, of the end of the sign-in, and of the end of the app during a
//! change by Helm.

use jiff::{SignedDuration, Timestamp};

use super::*;
use crate::format;

const ROLLBACK: &str = "helm rollback search 3";

impl TestApp<'_> {
    /// Starts a rollback. It ends when the test lets the work in the background run.
    fn start_rollback(&mut self) {
        self.open("staging");
        self.ask_to_roll_back();
        self.engine.staging.forget_calls();
        self.click_during_work("perform");
    }

    /// Starts an upgrade. It ends when the test lets the work in the background run.
    fn start_upgrade(&mut self) {
        self.open_upgrade("https://charts.example.com");
        self.click("review-upgrade");
        self.wait(Duration::from_secs(1));
        self.click_during_work("perform");
    }
}

#[gpui_kit::test]
fn a_rollback_stops_only_after_a_question(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_rollback();
    app.click_during_work("cancel-change");
    let reason = app.shown_in("leave-reason");
    assert!(reason.contains("pending-rollback"), "{reason}");
    assert!(reason.contains("another rollback"), "{reason}");
    // The first key does not stop Helm.
    assert!(app.has_focus("stay"));
    app.press_during_work("enter");
    assert!(!app.has("stopping"));

    app.click_during_work("cancel-change");
    app.click_during_work("leave");
    let text = app.shown_in("stopping");
    assert!(text.contains("pending-rollback"), "{text}");
    assert!(!text.contains("10 seconds"), "{text}");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("stopping"));
    assert!(app.has("review-error"));
}

#[gpui_kit::test]
fn a_removal_explains_what_its_stop_leaves(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-6");
    app.press("end");
    app.click("uninstall");
    app.click_during_work("perform");
    app.click_during_work("cancel-change");
    let reason = app.shown_in("leave-reason");
    assert!(reason.contains("uninstalling"), "{reason}");
    assert!(reason.contains("uninstall the release again"), "{reason}");
}

#[gpui_kit::test]
fn the_user_must_accept_the_end_of_the_sign_in(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let end = Timestamp::now() + SignedDuration::from_mins(10);
    app.engine.staging.end_sign_in_at(end);
    app.open("staging");
    app.ask_to_roll_back();
    app.engine.staging.forget_calls();
    app.click("perform");
    let text = app.shown_in("sign-in-end");
    let time = format::time_of_day(end);
    assert!(
        text.starts_with(&format!("The sign-in ends at {time}. ")),
        "{text}"
    );
    assert!(text.contains("pending-rollback"), "{text}");
    assert!(text.contains("click Roll back again"), "{text}");
    assert!(!app.has("review-error"));
    assert!(app.has_focus("cancel-change"));
    // The second click of a double click does not accept the time.
    app.click("perform");
    app.wait(Duration::from_millis(500));
    app.click("perform");
    assert!(app.calls().is_empty());
    app.wait(Duration::from_millis(200));
    app.click("perform");
    assert_eq!(app.calls(), [ROLLBACK]);
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn each_attempt_asks_about_an_earlier_end_of_the_sign_in(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let end = Timestamp::now() + SignedDuration::from_mins(10);
    app.engine.staging.end_sign_in_at(end);
    app.start_upgrade();
    app.wait(Duration::from_secs(1));
    let text = app.shown_in("sign-in-end");
    assert!(text.contains("pending-upgrade"), "{text}");
    let end = end - SignedDuration::from_mins(5);
    app.engine.staging.end_sign_in_at(end);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let text = app.shown_in("sign-in-end");
    assert!(text.contains(&format::time_of_day(end)), "{text}");
    assert!(app.calls().is_empty());
}

#[gpui_kit::test]
fn the_app_stays_open_for_the_end_of_the_sign_in(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let end = Timestamp::now() + SignedDuration::from_mins(10);
    app.engine.staging.end_sign_in_at(end);
    app.start_rollback();
    let question = app.quit_question();
    assert!(!question.can_quit());
    app.wait(Duration::from_secs(1));
    assert!(!app.is_closed() && !app.has("leave-reason"));
    assert!(app.has("sign-in-end"));
}

#[gpui_kit::test]
fn the_question_about_a_stop_ends_with_the_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_rollback();
    app.click_during_work("cancel-change");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), [ROLLBACK]);
    assert!(!app.has("leave-reason") && !app.has("perform"));
}

#[gpui_kit::test]
fn the_app_quits_after_the_end_of_a_rollback(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_rollback();
    let question = app.quit_question();
    assert!(!question.can_quit());
    assert!(!question.can_quit(), "the question stays open");
    let reason = app.shown_in("leave-reason");
    assert!(reason.contains("waits for Helm"), "{reason}");
    assert!(reason.contains("pending-rollback"), "{reason}");
    assert!(app.has_focus("stay"));
    app.cx.run_until_parked();
    assert!(app.is_closed());
    assert_eq!(app.calls(), [ROLLBACK]);
    assert!(question.can_quit());
}

#[gpui_kit::test]
fn the_user_can_keep_the_app_open_after_a_rollback(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_rollback();
    let question = app.quit_question();
    assert!(!question.can_quit());
    app.press_during_work("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), [ROLLBACK]);
    assert!(!app.is_closed() && !app.has("leave-reason"));
    assert!(question.can_quit());
}

#[gpui_kit::test]
fn a_failed_rollback_keeps_the_app_open(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine
        .staging
        .fail(ROLLBACK, Error::NotPossible("no revision".to_owned()));
    app.start_rollback();
    let question = app.quit_question();
    assert!(!question.can_quit());
    app.wait(Duration::from_secs(1));
    assert!(!app.is_closed() && !app.has("leave-reason"));
    let reason = app.shown_in("review-error");
    assert!(reason.contains("no revision"), "{reason}");
    // The next attempt to quit asks again if necessary.
    assert!(question.can_quit());
}

#[gpui_kit::test]
fn the_user_can_stop_a_rollback_and_quit(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_rollback();
    let question = app.quit_question();
    assert!(!question.can_quit());
    app.click_during_work("leave");
    assert!(app.is_closed());
    assert!(!question.can_quit(), "Helm did not end");
    app.cx.run_until_parked();
    assert!(question.can_quit());
    assert!(app.calls().is_empty(), "the change did not stop");
}

#[gpui_kit::test]
fn the_end_of_the_app_stops_an_upgrade_and_waits(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_upgrade();
    app.engine.staging.forget_calls();
    let question = app.quit_question();
    let mut restart = app.cx.expect_restart();
    // The app has a window, so macOS shows the window.
    question.start_again();
    assert!(!question.can_quit());
    let reason = app.shown_in("leave-reason");
    assert!(reason.contains("at most 10 seconds"), "{reason}");
    app.click_during_work("leave");
    assert!(app.is_closed());
    assert!(!question.can_quit(), "Helm did not end");
    app.cx.run_until_parked();
    assert!(question.can_quit());
    assert!(app.calls().is_empty(), "the change did not stop");
    assert_eq!(restart.try_recv().unwrap(), None);
}

#[gpui_kit::test]
fn the_app_starts_again_if_the_user_opens_it_during_the_wait(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.start_upgrade();
    let question = app.quit_question();
    let mut restart = app.cx.expect_restart();
    assert!(!question.can_quit());
    app.click_during_work("leave");
    question.start_again();
    assert_eq!(restart.try_recv().unwrap(), None, "Helm did not end");
    app.cx.run_until_parked();
    assert!(restart.try_recv().unwrap().is_some());
    assert!(question.can_quit());
}
