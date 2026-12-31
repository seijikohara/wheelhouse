//! Explains a change before the app performs it. Every change of a cluster uses this
//! dialog.

mod checks;
mod outcome;
mod parts;
mod question;

use std::{mem, rc::Rc, sync::Arc, time::Duration};

use futures_util::StreamExt as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, ParentElement as _, ScrollHandle,
    Subscription, Task, Window,
    component::{
        Disableable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogEntrance, DialogFooter, DialogId},
        input::{InputEvent, InputState},
        v_flex,
    },
    px,
};
use jiff::Timestamp;
use wheelhouse_core::{Changed, Control, DrainProgress, Error, Object, ReviewedChange};

use outcome::{Failure, Outcome, is_unconfirmed, perform_each, possible_changes};
pub use question::Question;

use super::leave;
use crate::{
    model::{
        ClusterEvent, ClusterModel,
        proposal::{HelmChange, Proposal, Proposals, Undo, Work, has_same_content},
    },
    ui::{differences::Differences, held_keys, notices},
};

const WIDTH: f32 = 640.;
/// The app asks the cluster after the user paused for this time.
const PAUSE: Duration = Duration::from_millis(300);
/// The app reads the new state this time after a failure. A failure can arrive between the
/// two clicks of a double click, and the second click must not confirm an unseen change.
const PAUSE_AFTER_FAILURE: Duration = Duration::from_millis(600);

/// The answer of the cluster to a change that it did not perform.
enum Preview {
    /// The proposal has nothing that the cluster can check.
    Nothing,
    Waiting,
    /// The cluster accepts the changes, and the dialog shows their effect. The app
    /// performs exactly these values.
    Ready(Vec<ReviewedChange>),
    Failed(Error),
}

/// A request to the cluster for the dialog. The request ends when the dialog drops the
/// value, because the dialog does not need the answer any more.
struct Request {
    control: Control,
    _task: Task<()>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // The end of the task does not end its work in the background.
        self.control.cancel();
    }
}

/// The progress of the change.
enum State {
    Open,
    Working(Option<DrainProgress>),
    Failed(Failure),
}

/// The reaction to a successful change.
type Done = Rc<dyn Fn(&mut Window, &mut App)>;

struct ReviewDialog {
    model: Entity<ClusterModel>,
    question: Question,
    proposal: Option<Proposal>,
    preview: Preview,
    diff: Option<Differences>,
    /// The field for the name of a dangerous object.
    name: Entity<InputState>,
    on_done: Option<Done>,
    state: State,
    /// The changes of the present or the last attempt.
    attempt: Arc<[ReviewedChange]>,
    /// The number of the changes that the cluster performed before a failure.
    done: usize,
    /// The objects before and after these changes.
    changed: Vec<Changed>,
    /// The expected effects of the changes that failed, but that can be in effect. The next
    /// attempt finds these objects with their new content.
    possible: Vec<Changed>,
    /// The end of the sign-in during the next change by Helm. The user accepts the time with
    /// another click.
    sign_in_end: Option<Timestamp>,
    /// Disables the button for [`PAUSE_AFTER_FAILURE`].
    pause: Option<Task<()>>,
    /// Ends the work of the present change.
    control: Control,
    /// Whether the user stopped a change by Helm that did not end yet.
    is_stopping: bool,
    /// The question whether Helm can end without the state of the release.
    stop_question: Option<DialogId>,
    /// The dialog on the screen. `None` means that the user closed it.
    dialog: Option<DialogId>,
    /// The focus of the dialog itself. The library uses it if the focused element
    /// disappears.
    dialog_focus: Option<FocusHandle>,
    perform_focus: FocusHandle,
    cancel_focus: FocusHandle,
    /// The position in the list of the pods that a drain stops.
    pods: ScrollHandle,
    /// The position in the list of the pods that still run after a drain.
    remaining_pods: ScrollHandle,
    /// Reads the values of the question.
    load: Option<Request>,
    /// Asks for the effect of the change.
    check: Option<Request>,
    _subscriptions: Vec<Subscription>,
}

/// Asks the user about a change, and performs it.
pub fn open(model: &Entity<ClusterModel>, proposal: Proposal, window: &mut Window, cx: &mut App) {
    ask(model, Question::Ready(Box::new(proposal)), window, cx);
}

/// Asks for the missing parts of a change first, and calls `on_done` after the change.
pub fn ask_then(
    model: &Entity<ClusterModel>,
    question: Question,
    on_done: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    show(model, question, Some(Rc::new(on_done)), window, cx);
}

/// Asks for the missing parts of a change first.
pub fn ask(model: &Entity<ClusterModel>, question: Question, window: &mut Window, cx: &mut App) {
    show(model, question, None, window, cx);
}

fn show(
    model: &Entity<ClusterModel>,
    question: Question,
    on_done: Option<Done>,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| ReviewDialog::new(model.clone(), question, on_done, window, cx));
    let dialog = window.open_dialog(cx, {
        let view = view.clone();
        move |dialog, _, cx| {
            let this = view.read(cx);
            let title = this.title();
            let (is_working, is_stopping) = (this.is_working(), this.is_stopping);
            let is_ready = this.is_ready(cx);
            let (is_dangerous, needs_button) = (this.is_dangerous(), this.needs_button());
            let label = this.proposal.as_ref().map_or_else(
                || this.question.button().to_owned(),
                |proposal| proposal.button.clone(),
            );
            let button = held_keys::ignore_in_button(Button::new("perform"))
                .label(label)
                .disabled(!is_ready)
                .loading(is_working)
                .track_focus(&this.perform_focus);
            let button = if is_dangerous {
                button.danger()
            } else {
                button.primary()
            };
            let cancel = Button::new("cancel-change")
                .outline()
                .label(match (is_working, is_stopping) {
                    (_, true) => "Stopping…",
                    (true, false) => "Stop",
                    (false, false) => "Cancel",
                })
                .loading(is_stopping)
                .track_focus(&this.cancel_focus);
            let (on_key, on_click) = (view.clone(), view.clone());
            let (on_cancel, on_close, on_leave) = (view.clone(), view.clone(), view.clone());
            dialog
                .title(title)
                .w(px(WIDTH))
                .entrance(DialogEntrance::FadeSlide)
                .close_button(!is_working)
                .child(held_keys::ignore_in_dialog(v_flex()).child(view.clone()))
                // The library calls this for the Return key while no button has the
                // focus. While the dialog itself has the focus, the key can repeat.
                .on_ok(move |_, window, cx| {
                    let focus = on_key.read(cx).dialog_focus.as_ref();
                    let can_repeat = focus.is_some_and(|focus| focus.is_focused(window));
                    if is_ready && !needs_button && !can_repeat {
                        ReviewDialog::perform(&on_key, window, cx);
                    }
                    false
                })
                // The library calls this for the Escape key and for a click beside the
                // dialog. No other place can stop a running change.
                .on_cancel(move |_, _, cx| !on_leave.read(cx).is_working())
                .on_close(move |_, window, cx| ReviewDialog::leave(&on_close, window, cx))
                // The buttons have their own handlers. The wrappers of the library
                // ignore the keyboard, so Return on Cancel would confirm.
                .footer(
                    DialogFooter::new()
                        .child(cancel.on_click(move |_, window, cx| {
                            if on_cancel.read(cx).is_working() {
                                ReviewDialog::ask_to_stop(&on_cancel, window, cx);
                            } else {
                                window.close_dialog(cx);
                                // The library reports only the end that it causes itself.
                                ReviewDialog::leave(&on_cancel, window, cx);
                            }
                        }))
                        .child(button.on_click(move |_, window, cx| {
                            ReviewDialog::perform(&on_click, window, cx);
                        })),
                )
        }
    });
    // The library gives the focus to the new dialog itself.
    let dialog_focus = window.focused(cx);
    view.update(cx, |this, _| {
        this.dialog = Some(dialog);
        this.dialog_focus = dialog_focus;
    });
    let this = view.read(cx);
    let first = if this.needs_button() {
        this.cancel_focus.clone()
    } else {
        this.perform_focus.clone()
    };
    let field = this.first_field(cx);
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        field.unwrap_or(first).focus(window, cx);
    });
}

impl ReviewDialog {
    fn new(
        model: Entity<ClusterModel>,
        question: Question,
        on_done: Option<Done>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions = vec![
            cx.observe(&name, |_, _, cx| cx.notify()),
            // The protection and the permissions can change.
            cx.observe(&model, |_, _, cx| cx.notify()),
        ];
        subscriptions.extend(question.inputs().into_iter().map(|input| {
            cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.answer(|_| {}, cx);
                }
            })
        }));
        if let Some(value) = question.text() {
            subscriptions.push(cx.subscribe(&value, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.answer(|_| {}, cx);
                }
            }));
        }
        let mut this = Self {
            model,
            question,
            proposal: None,
            preview: Preview::Nothing,
            diff: None,
            name,
            on_done,
            state: State::Open,
            attempt: Arc::default(),
            done: 0,
            changed: Vec::new(),
            possible: Vec::new(),
            sign_in_end: None,
            pause: None,
            control: Control::default(),
            is_stopping: false,
            stop_question: None,
            dialog: None,
            dialog_focus: None,
            perform_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            pods: ScrollHandle::new(),
            remaining_pods: ScrollHandle::new(),
            load: None,
            check: None,
            _subscriptions: subscriptions,
        };
        this.load(Duration::ZERO, cx);
        this.propose(cx);
        this
    }

    fn is_working(&self) -> bool {
        matches!(self.state, State::Working(_))
    }

    /// Returns the change if the program `helm` performs it.
    fn helm_change(&self) -> Option<HelmChange> {
        self.proposal.as_ref()?.work.helm_change()
    }

    /// Stops the present change. Asks first if Helm would not store the state of the release.
    fn ask_to_stop(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let helm = this.read(cx).helm_change();
        let Some(helm) = helm.filter(|helm| !helm.stores_state()) else {
            this.update(cx, Self::stop);
            return;
        };
        let view = this.clone();
        let question = leave::Question::stop(&helm).ask(
            move |_, cx| view.update(cx, |this, cx| this.stop(cx)),
            window,
            cx,
        );
        this.update(cx, |this, _| this.stop_question = Some(question));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.control.cancel();
        self.is_stopping = self.helm_change().is_some();
        cx.notify();
    }

    /// Forgets the dialog that the user closed. After a failure, only the dialog knows the
    /// content of the objects that are gone, so the app offers to create them again.
    fn leave(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let offer = this.update(cx, |this, _| {
            this.dialog = None;
            this.end_requests();
            Some((this.model.clone(), this.partial_deletion()?))
        });
        let Some((model, (title, deleted))) = offer else {
            return;
        };
        // The library still closes the dialog.
        window.defer(cx, move |window, cx| {
            offer_new_creation(&model, title, &deleted, window, cx);
        });
    }

    /// Returns the objects that a failed deletion removed or can have removed, and the
    /// message about them.
    fn partial_deletion(&self) -> Option<(String, Vec<Changed>)> {
        let State::Failed(failure) = &self.state else {
            return None;
        };
        let proposal = self.proposal.as_ref()?;
        if !matches!(proposal.undo, Undo::CreateAgain) {
            return None;
        }
        let mut deleted = self.changed.clone();
        for possible in &self.possible {
            if deleted.iter().all(|known| known.object != possible.object) {
                deleted.push(possible.clone());
            }
        }
        let unknown = deleted.len() - self.changed.len();
        let title = match (failure.total, unknown) {
            _ if deleted.is_empty() => return None,
            (1, _) => "The result of the deletion is unknown".to_owned(),
            (total, 0) => format!("Deleted {} of {total} objects", self.done),
            (total, unknown) => format!(
                "Deleted {} of {total} objects. The result for {unknown} more is unknown",
                self.done
            ),
        };
        Some((title, deleted))
    }

    fn title(&self) -> String {
        match &self.proposal {
            Some(proposal) => proposal.title.clone(),
            None => self.question.title(),
        }
    }

    fn is_dangerous(&self) -> bool {
        self.proposal
            .as_ref()
            .map_or(self.question.is_dangerous(), |proposal| {
                proposal.is_dangerous
            })
    }

    /// Returns whether only the button performs the change. A key that the user pressed
    /// too early then cancels a change that is dangerous or has no undo.
    fn needs_button(&self) -> bool {
        let proposal = self.proposal.as_ref();
        let has_no_undo = proposal.is_some_and(|this| matches!(this.undo, Undo::Impossible));
        self.is_dangerous() || has_no_undo
    }

    /// Returns the field that receives the first keys.
    fn first_field(&self, cx: &App) -> Option<FocusHandle> {
        let has_name = self
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.name.is_some());
        if has_name {
            return Some(gpui_kit::Focusable::focus_handle(self.name.read(cx), cx));
        }
        self.question.first_field(cx)
    }

    /// Ends the requests whose answers the dialog does not need any more.
    fn end_requests(&mut self) {
        self.load = None;
        self.check = None;
    }

    /// Reads the values that the question needs, after a pause.
    fn load(&mut self, pause: Duration, cx: &mut Context<Self>) {
        let Some(api) = self.model.read(cx).api() else {
            return;
        };
        let Some(work) = self.question.load(api) else {
            return;
        };
        let control = Control::default();
        let token = control.clone();
        let task = cx.spawn(async move |this, cx| {
            if !pause.is_zero() {
                cx.background_executor().timer(pause).await;
            }
            let answer = cx.background_spawn(async move { work(&token) }).await;
            // The dialog can be closed.
            let _ = this.update(cx, |this, cx| {
                if !this.is_working() {
                    this.question.receive(answer);
                    this.propose(cx);
                    this.load(Duration::ZERO, cx);
                }
            });
        });
        self.load = Some(Request {
            control,
            _task: task,
        });
    }

    /// Changes the answers. A running change keeps the answers that the user confirmed.
    fn answer(&mut self, change: impl FnOnce(&mut Question), cx: &mut Context<Self>) {
        if !self.is_working() {
            change(&mut self.question);
            // The node stays closed after a drain that stopped, so its message stays too.
            if !matches!(self.question, Question::Drain { .. }) {
                self.state = State::Open;
            }
            self.propose(cx);
        }
    }

    /// Creates the proposal again after a change of the answers.
    fn propose(&mut self, cx: &mut Context<Self>) {
        let proposal = {
            let model = self.model.read(cx);
            self.question.proposal(&Proposals::new(model), cx)
        };
        self.proposal = proposal;
        self.done = 0;
        self.changed.clear();
        self.possible.clear();
        let documents = match self.proposal.as_ref().map(|proposal| &proposal.work) {
            Some(Work::UpgradeRelease { documents, .. }) => Some(documents.clone()),
            _ => None,
        };
        self.diff = documents.map(|documents| Differences::new(&documents, cx));
        self.check(cx);
        cx.notify();
    }

    /// Asks the cluster for the effect of the change, without performing it.
    fn check(&mut self, cx: &mut Context<Self>) {
        self.check = None;
        self.preview = Preview::Nothing;
        let api = self.model.read(cx).api();
        let (Some(api), Some(Proposal { work, .. })) = (api, &self.proposal) else {
            return;
        };
        let Work::Changes(changes) = work else {
            return;
        };
        let changes = changes.clone();
        self.preview = Preview::Waiting;
        // The first check starts at once. Later ones wait for the end of the typing.
        let pause = if self.question.is_typing(cx) {
            PAUSE
        } else {
            Duration::ZERO
        };
        let control = Control::default();
        let token = control.clone();
        let task = cx.spawn(async move |this, cx| {
            if !pause.is_zero() {
                cx.background_executor().timer(pause).await;
            }
            let work = cx.background_spawn(async move { api.preview(&changes, &token) });
            let result = work.await;
            let result = result.and_then(|reviewed| reviewed.into_iter().collect());
            let _ = this.update(cx, |this, cx| this.show_preview(result, cx));
        });
        self.check = Some(Request {
            control,
            _task: task,
        });
    }

    fn show_preview(&mut self, result: Result<Vec<ReviewedChange>, Error>, cx: &mut Context<Self>) {
        self.diff = None;
        self.preview = match result {
            Ok(reviewed) => {
                let effect = || reviewed.iter().flat_map(ReviewedChange::effect);
                if self.question.follow(effect()) {
                    let model = self.model.read(cx);
                    self.proposal = self.question.proposal(&Proposals::new(model), cx);
                }
                // The state changed since the review, or the reason of a failure can be in
                // the object. The user must see what another attempt does.
                let has_failed = matches!(self.state, State::Failed(_));
                let proposal = self.proposal.as_ref();
                let has_diff = proposal.is_some_and(|this| has_failed || this.has_diff);
                self.diff = has_diff.then(|| parts::differences(effect(), cx));
                Preview::Ready(reviewed)
            }
            Err(error) => Preview::Failed(error),
        };
        cx.notify();
    }

    /// Reads the objects again after a failure, because another attempt needs their
    /// present state. The user must see the new effect before the next attempt.
    fn check_again(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let (api, work) = {
            let this = this.read(cx);
            let work = this.proposal.as_ref().map(|proposal| proposal.work.clone());
            (this.model.read(cx).api(), work)
        };
        let (Some(api), Some(Work::Changes(changes))) = (api, work) else {
            this.update(cx, Self::ask_again);
            return;
        };
        let view = this.downgrade();
        let control = Control::default();
        let token = control.clone();
        let task = window.spawn(cx, async move |cx| {
            cx.background_executor().timer(PAUSE_AFTER_FAILURE).await;
            let count = changes.len();
            let work = cx.background_spawn(async move { api.preview(&changes, &token) });
            let result = work.await;
            let reviewed = result.unwrap_or_else(|error| vec![Err(error); count]);
            // The window and the dialog can be closed.
            let _ = cx.update(|window, cx| {
                let Some(view) = view.upgrade() else { return };
                if view.update(cx, |this, cx| this.settle(reviewed, cx)) {
                    complete(&view, window, cx);
                }
            });
        });
        this.update(cx, |this, cx| {
            this.preview = Preview::Waiting;
            this.diff = None;
            this.check = Some(Request {
                control,
                _task: task,
            });
            cx.notify();
        });
    }

    /// Asks the question again after a failure, if its answers depend on the state of the
    /// cluster.
    fn ask_again(&mut self, cx: &mut Context<Self>) {
        if self.question.forget() {
            self.propose(cx);
            self.load(PAUSE_AFTER_FAILURE, cx);
        }
    }

    /// Shows the state after a failure. An object that does not exist any more needs no
    /// deletion. Returns whether no change is left.
    fn settle(
        &mut self,
        reviewed: Vec<Result<ReviewedChange, Error>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(proposal) = &self.proposal else {
            return false;
        };
        let mut left = Vec::new();
        let mut results = Vec::new();
        for (index, result) in reviewed.into_iter().enumerate() {
            let deletion = proposal.deletion(index);
            if let (Err(Error::NotFound(_)), Some(object)) = (&result, deletion) {
                self.done += 1;
                let mut possible = self.possible.iter();
                // Without an entry, another person deleted the object.
                if let Some(position) = possible.position(|deleted| deleted.object == *object) {
                    self.changed.push(self.possible.remove(position));
                }
                continue;
            }
            // An object that the cluster still has, and does not delete, was never deleted.
            for present in result.iter().flat_map(ReviewedChange::effect) {
                self.possible.retain(|possible| {
                    possible.after.is_some() || !is_untouched(possible, present)
                });
            }
            left.push(index);
            results.push(result);
        }
        if left.is_empty() {
            return true;
        }
        self.proposal = Some(proposal.remaining(&left));
        if let State::Failed(failure) = &mut self.state {
            failure.done = self.done;
        }
        self.show_preview(results.into_iter().collect(), cx);
        false
    }

    /// Shows the end of the sign-in after an attempt that changed nothing.
    fn ask_about_sign_in(&mut self, end: Timestamp, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Open;
        self.sign_in_end = Some(end);
        // The user did not see the time at the first click.
        self.pause = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE_AFTER_FAILURE).await;
            // The dialog can be closed.
            let _ = this.update(cx, |this, cx| {
                this.pause = None;
                cx.notify();
            });
        }));
        self.cancel_focus.focus(window, cx);
        cx.notify();
    }

    /// Keeps the changes that are left, so the user can try them again.
    fn fail(&mut self, outcome: Outcome<Vec<Changed>>, cx: &mut Context<Self>) {
        let Some(proposal) = self.proposal.take() else {
            return;
        };
        self.done += proposal.count() - outcome.left.len();
        self.changed.extend(outcome.results.into_iter().flatten());
        for (index, error) in &outcome.errors {
            let effect = self.attempt.get(*index).map(ReviewedChange::effect);
            let effect = effect.into_iter().flatten().take(possible_changes(error));
            self.possible
                .extend(effect.filter(|changed| has_effect(changed)).cloned());
        }
        let errors = outcome.errors.into_iter();
        self.state = State::Failed(Failure {
            done: self.done,
            total: self.done + outcome.left.len(),
            errors: errors
                .map(|(index, error)| (proposal.target(index), error))
                .collect(),
        });
        self.proposal = Some(proposal.remaining(&outcome.left));
        cx.notify();
    }

    /// Returns the objects before and after all attempts. The last attempt has no effect on
    /// an object that an earlier one changed.
    fn all_changed(&self) -> Vec<Changed> {
        let changed = self.changed.iter().map(|changed| {
            let mut earlier = self.possible.iter().rev();
            let earlier = earlier.find(|earlier| earlier.object == changed.object);
            match earlier {
                Some(earlier) if !has_effect(changed) => earlier.clone(),
                _ => changed.clone(),
            }
        });
        changed.collect()
    }

    /// Returns the reason why the user cannot perform the change now.
    fn obstacle(&self, cx: &App) -> Option<String> {
        let model = self.model.read(cx);
        let name = &model.context().name;
        if model.api().is_none() {
            return Some(format!(
                "{name} is not connected. Close this dialog, and connect again first."
            ));
        }
        model.is_protected(cx).then(|| {
            format!("{name} is protected. Close this dialog, and allow changes at the top first.")
        })
    }

    fn is_ready(&self, cx: &App) -> bool {
        let Some(proposal) = &self.proposal else {
            return false;
        };
        let has_name = proposal
            .name
            .as_ref()
            .is_none_or(|name| self.name.read(cx).value().trim() == name);
        let is_reviewed = match (&proposal.work, &self.preview) {
            // Only a change with a visible effect can run.
            (Work::Changes(changes), Preview::Ready(reviewed)) => changes.len() == reviewed.len(),
            (Work::Changes(_), _) => false,
            (_, preview) => matches!(preview, Preview::Nothing),
        };
        has_name
            && is_reviewed
            && self.obstacle(cx).is_none()
            && self.question.is_complete()
            && self.pause.is_none()
            && matches!(self.state, State::Open | State::Failed(_))
    }

    /// Replaces the dialog of a stopped drain with the one that opens the node again.
    fn uncordon(&self, node: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (model, node, dialog) = (self.model.clone(), node.to_owned(), self.dialog);
        // The content of the dialog cannot close it.
        window.defer(cx, move |window, cx| {
            if let Some(dialog) = dialog {
                window.close_dialog_by_id(dialog, cx);
            }
            let proposal = Proposals::new(model.read(cx)).set_schedulable(&node, true);
            open(&model, proposal, window, cx);
        });
    }

    /// Performs the change. The dialog stays open until the work ends.
    fn perform(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if !this.read(cx).is_ready(cx) {
            return;
        }
        let (model, proposal) = {
            let this = this.read(cx);
            (this.model.clone(), this.proposal.clone())
        };
        let api = model.update(cx, ClusterModel::api_for_change);
        let (Some(api), Some(proposal)) = (api, proposal) else {
            return;
        };
        let helm = proposal.work.helm_change();
        let changes_release = helm.is_some();
        let control = Control::default();
        let running = model.update(cx, |model, cx| {
            model.begin_change(helm, control.clone(), cx)
        });
        let (reviewed, accepted_end) = this.update(cx, |this, cx| {
            this.end_requests();
            this.control = control.clone();
            this.state = State::Working(None);
            cx.notify();
            // Another attempt needs a new preview.
            this.attempt = match mem::replace(&mut this.preview, Preview::Nothing) {
                Preview::Ready(reviewed) => reviewed.into(),
                Preview::Nothing | Preview::Waiting | Preview::Failed(_) => Arc::default(),
            };
            (this.attempt.clone(), this.sign_in_end.take())
        });
        let (sender, mut reports) = futures_channel::mpsc::unbounded();
        let work = cx.background_spawn(async move {
            match &proposal.work {
                Work::Changes(_) => perform_each(&reviewed, |change| api.perform(change, &control)),
                Work::Drain { plan, options } => {
                    Outcome::of(api.drain(plan, options, &control, &mut |progress| {
                        // The window can be closed.
                        let _ = sender.unbounded_send(progress);
                    }))
                }
                Work::RollBackRelease(release) => {
                    Outcome::of(api.roll_back_release(release, accepted_end, &control))
                }
                Work::UninstallRelease(release) => {
                    Outcome::of(api.uninstall_release(release, accepted_end, &control))
                }
                Work::UpgradeRelease { reviewed, .. } => {
                    Outcome::of(api.upgrade_release(reviewed, accepted_end, &control))
                }
            }
        });
        let view = this.clone();
        window
            .spawn(cx, async move |cx| {
                while let Some(progress) = reports.next().await {
                    view.update(cx, |this, cx| {
                        this.state = State::Working(Some(progress));
                        cx.notify();
                    });
                }
                let outcome = work.await;
                running.finish(outcome.left.is_empty());
                let question = view.update(cx, |this, _| {
                    this.is_stopping = false;
                    this.stop_question.take()
                });
                if changes_release {
                    // A failure can leave a new revision too.
                    model.update(cx, |_, cx| cx.emit(ClusterEvent::ReleasesChanged));
                }
                // The window can be closed.
                let _ = cx.update(|window, cx| {
                    if let Some(question) = question {
                        window.close_dialog_by_id(question, cx);
                    }
                    finish(&view, outcome, window, cx);
                });
            })
            .detach();
    }
}

/// Shows the result. A failure stays in the dialog, so the user can try again.
fn finish(
    view: &Entity<ReviewDialog>,
    outcome: Outcome<Vec<Changed>>,
    window: &mut Window,
    cx: &mut App,
) {
    if outcome.left.is_empty() {
        let changed = outcome.results.into_iter().flatten();
        view.update(cx, |this, _| this.changed.extend(changed));
        complete(view, window, cx);
        return;
    }
    if let [(_, Error::SignInEnds(end))] = *outcome.errors
        && view.read(cx).dialog.is_some()
    {
        view.update(cx, |this, cx| this.ask_about_sign_in(end, window, cx));
        return;
    }
    let mut errors = outcome.errors.iter().map(|(_, error)| error);
    let moved = errors.find(|error| matches!(error, Error::ServerChanged { .. }));
    if let Some(error) = moved.cloned() {
        // The user never selected the new server, so no work for the context can continue.
        let model = view.read(cx).model.clone();
        model.update(cx, |model, cx| model.leave(error, cx));
    }
    view.update(cx, |this, cx| this.fail(outcome, cx));
    let this = view.read(cx);
    if this.dialog.is_some() {
        ReviewDialog::check_again(view, window, cx);
        return;
    }
    let State::Failed(failure) = &this.state else {
        return;
    };
    let error = failure.errors.first().map(|(_, error)| error);
    let Some(error) = error.filter(|error| **error != Error::Canceled) else {
        return;
    };
    let title = if is_unconfirmed(error) {
        "The result is unknown"
    } else if matches!(error, Error::DrainStopped { .. }) {
        "The drain stopped"
    } else {
        "The change failed"
    };
    let mut reason = parts::explain(error);
    if let Some(progress) = failure.progress() {
        reason = format!("{progress}. {reason}");
    }
    notices::warn(title, reason, window, cx);
}

/// Closes the dialog after all changes, and offers the way back.
fn complete(view: &Entity<ReviewDialog>, window: &mut Window, cx: &mut App) {
    let (model, dialog, proposal, changed) = {
        let this = view.read(cx);
        let proposal = this.proposal.clone();
        let changed = this.all_changed();
        (this.model.clone(), this.dialog, proposal, changed)
    };
    // Another dialog can be in front of this one.
    if let Some(dialog) = dialog {
        window.close_dialog_by_id(dialog, cx);
    }
    if let Some(on_done) = view.read(cx).on_done.clone() {
        on_done(window, cx);
    }
    let Some(proposal) = proposal else { return };
    let undo = match proposal.undo {
        Undo::CreateAgain => {
            offer_new_creation(&model, proposal.done, &changed, window, cx);
            return;
        }
        Undo::Impossible => None,
        Undo::Opposite(opposite) => Some(*opposite),
        Undo::Restore => restoration(&model, &changed, cx),
    };
    match undo {
        None => notices::inform(proposal.done, window, cx),
        Some(undo) => notices::offer_undo(
            proposal.done,
            move |window, cx| open(&model, undo.clone(), window, cx),
            window,
            cx,
        ),
    }
}

/// Offers to create the deleted objects again. Only the message keeps their content.
fn offer_new_creation(
    model: &Entity<ClusterModel>,
    title: String,
    changed: &[Changed],
    window: &mut Window,
    cx: &mut App,
) {
    let deleted = changed.iter().filter(|changed| changed.after.is_none());
    let deleted: Vec<Object> = deleted
        .filter_map(|changed| changed.before.clone())
        .collect();
    // Another person deleted the objects first.
    if deleted.is_empty() {
        notices::inform(title, window, cx);
        return;
    }
    let model = model.clone();
    let create = move |_: &mut Window, cx: &mut App| {
        let deleted = deleted.clone();
        model.update(cx, |_, cx| cx.emit(ClusterEvent::CreateAgain(deleted)));
    };
    notices::offer_new_creation(title, create, window, cx);
}

/// Returns whether an object of a deletion without an answer is still there. `present` is
/// a later look at an object.
fn is_untouched(deleted: &Changed, present: &Changed) -> bool {
    let (Some(before), Some(now)) = (&deleted.before, &present.before) else {
        return false;
    };
    let is_ending = now.json()["metadata"]["deletionTimestamp"].is_string();
    deleted.object == present.object && before.uid() == now.uid() && !is_ending
}

/// Returns whether a change has an effect that an undo can remove.
fn has_effect(changed: &Changed) -> bool {
    match (&changed.before, &changed.after) {
        (Some(before), Some(after)) => !has_same_content(before, after),
        _ => true,
    }
}

/// Returns the change that restores all objects. Returns `None` if there is nothing to
/// restore, or if an object is new.
fn restoration(model: &Entity<ClusterModel>, changed: &[Changed], cx: &App) -> Option<Proposal> {
    let model = model.read(cx);
    let proposals = Proposals::new(model);
    let mut all: Option<Proposal> = None;
    for changed in changed.iter().filter(|changed| has_effect(changed)) {
        // A new object has no earlier content.
        let (before, after) = (changed.before.as_ref()?, changed.after.as_ref()?);
        let next = proposals.restore(&changed.object, before, after)?;
        all = Some(match all {
            None => next,
            Some(mut all) => {
                if let (Work::Changes(changes), Work::Changes(more)) = (&mut all.work, next.work) {
                    changes.extend(more);
                }
                all.commands.extend(next.commands);
                all.title = "Undo the changes?".to_owned();
                all.done = "The objects have their earlier content".to_owned();
                all
            }
        });
    }
    all
}
