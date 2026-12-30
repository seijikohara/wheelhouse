//! The log of an object with its search.

mod rows;
mod tools;

use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    sync::Arc,
};

use futures_util::StreamExt as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FollowMode,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Render,
    Role, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{InputEvent, InputState},
        scroll::Scrollbar,
        v_flex,
    },
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use jiff::{SignedDuration, Timestamp};
use wheelhouse_core::{Error, LogQuery, LogSource, LogUpdate, ObjectRef};

use super::elements::{Placeholder, banner, caption, plain, reading};
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterModel,
        log::{LogBuffer, matches},
    },
    settings::Settings,
};

/// The number of lines of each container that the view reads at first.
const FIRST_LINES: u32 = 2_000;
/// The most memory for the lines of one log, in bytes. A line can have 1 MiB, so the
/// number of the lines alone is no limit.
const MOST_BYTES: usize = 64 << 20;
/// The height outside of the visible area for which rows exist.
const OVERDRAW: f32 = 300.;

/// The part of a log that the view reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Period {
    #[default]
    Latest,
    Minutes,
    Hour,
    Day,
    Everything,
}

impl Period {
    pub const ALL: [Self; 5] = [
        Self::Latest,
        Self::Minutes,
        Self::Hour,
        Self::Day,
        Self::Everything,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Latest => "Latest lines",
            Self::Minutes => "Last 5 minutes",
            Self::Hour => "Last hour",
            Self::Day => "Last 24 hours",
            Self::Everything => "All lines",
        }
    }

    fn length(self) -> Option<SignedDuration> {
        match self {
            Self::Latest | Self::Everything => None,
            Self::Minutes => Some(SignedDuration::from_mins(5)),
            Self::Hour => Some(SignedDuration::from_hours(1)),
            Self::Day => Some(SignedDuration::from_hours(24)),
        }
    }
}

/// Something that the owner does for the view.
#[derive(Clone, Copy, Debug)]
pub enum LogEvent {
    /// Moves the log to the area at the bottom of the window.
    Keep,
}

pub struct LogView {
    model: Entity<ClusterModel>,
    object: ObjectRef,
    containers: Vec<String>,
    /// The selected container. `None` shows all containers.
    container: Option<String>,
    is_previous: bool,
    period: Period,
    /// Whether the view is in the area at the bottom.
    is_kept: bool,
    buffer: LogBuffer,
    /// The numbers of the lines in the list.
    shown: VecDeque<u64>,
    /// The numbers of the lines that contain the searched text.
    found: VecDeque<u64>,
    /// The line with the selected match.
    current: Option<u64>,
    /// Whether the list contains only the lines with the searched text.
    is_filtered: bool,
    expanded: HashSet<u64>,
    /// The containers whose log is not readable.
    problems: Vec<(Option<Arc<LogSource>>, Error)>,
    is_ended: bool,
    list: ListState,
    search: Entity<InputState>,
    needle: String,
    focus: FocusHandle,
    _reading: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LogEvent> for LogView {}

impl Focusable for LogView {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl LogView {
    /// Shows the log of an object. `crashed` names the container whose log before its
    /// last restart appears first.
    pub fn new(
        model: Entity<ClusterModel>,
        object: ObjectRef,
        containers: Vec<String>,
        crashed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search the log"));
        let subscriptions = vec![
            cx.subscribe(
                &search,
                |this, search, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        let needle = search.read(cx).value().to_string();
                        this.set_needle(needle, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_match(if *shift { -1 } else { 1 }, cx);
                    }
                    _ => {}
                },
            ),
            cx.observe_global::<Settings>(|this, cx| {
                this.list.remeasure();
                cx.notify();
            }),
        ];
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            // The button for the newest line depends on the position.
            let _ = view.update(cx, |_, cx| cx.notify());
        });
        let mut this = Self {
            model,
            object,
            containers,
            is_previous: crashed.is_some(),
            container: crashed,
            period: Period::default(),
            is_kept: false,
            buffer: LogBuffer::default(),
            shown: VecDeque::new(),
            found: VecDeque::new(),
            current: None,
            is_filtered: false,
            expanded: HashSet::new(),
            problems: Vec::new(),
            is_ended: false,
            list,
            search,
            needle: String::new(),
            focus: cx.focus_handle(),
            _reading: None,
            _subscriptions: subscriptions,
        };
        this.read(cx);
        this
    }

    pub fn object(&self) -> &ObjectRef {
        &self.object
    }

    /// Returns the position of the selected match, the number of the matches, and the
    /// number of the lines in the list.
    #[cfg(test)]
    pub fn search_state(&self) -> (Option<usize>, usize, usize) {
        (self.position(), self.found.len(), self.shown.len())
    }

    /// Tells the view that it is in the area at the bottom of the window.
    pub fn set_kept(&mut self) {
        self.is_kept = true;
    }

    /// Shows the log of a container before its last restart.
    pub fn show_crash(&mut self, container: &str, cx: &mut Context<Self>) {
        self.container = Some(container.to_owned());
        self.is_previous = true;
        self.read(cx);
    }

    fn select(&mut self, container: Option<String>, cx: &mut Context<Self>) {
        self.container = container;
        self.read(cx);
    }

    fn set_previous(&mut self, is_previous: bool, cx: &mut Context<Self>) {
        self.is_previous = is_previous;
        self.read(cx);
    }

    fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        self.period = period;
        self.read(cx);
    }

    /// Reads the log from the start of the selected part.
    fn read(&mut self, cx: &mut Context<Self>) {
        let limit = Settings::get(cx).log_lines;
        let query = LogQuery {
            container: self.container.clone(),
            is_previous: self.is_previous,
            since: self.period.length().map(|length| Timestamp::now() - length),
            until: None,
            tail: Some(match self.period {
                Period::Latest => FIRST_LINES.min(limit),
                _ => limit,
            }),
            // A container that ended writes no new lines.
            is_following: !self.is_previous,
        };
        self.buffer = LogBuffer::default();
        self.shown.clear();
        self.found.clear();
        self.current = None;
        self.expanded.clear();
        self.problems.clear();
        self.is_ended = false;
        self.list.reset(0);
        self.list.set_follow_mode(FollowMode::Tail);
        let Some(api) = self.model.read(cx).api() else {
            return;
        };
        let mut updates = api.logs(&self.object, &query);
        self._reading = Some(cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                let updated = this.update(cx, |this, cx| {
                    match update {
                        LogUpdate::Lines(lines) => {
                            let new = this.buffer.extend(lines);
                            this.add(new, cx);
                        }
                        LogUpdate::Failed { source, error } => {
                            this.problems.retain(|(known, _)| *known != source);
                            this.problems.push((source, error));
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.is_ended = true;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn contains_needle(&self, number: u64) -> bool {
        let line = self.buffer.line(number);
        line.is_some_and(|line| !matches(&line.text, &self.needle).is_empty())
    }

    /// Adds new lines to the list, and removes the oldest ones above the limit.
    fn add(&mut self, new: Range<u64>, cx: &mut Context<Self>) {
        let before = self.shown.len();
        for number in new {
            let is_found = !self.needle.is_empty() && self.contains_needle(number);
            if is_found {
                self.found.push_back(number);
            }
            if is_found || !self.is_filtered || self.needle.is_empty() {
                self.shown.push_back(number);
            }
        }
        self.list.splice(before..before, self.shown.len() - before);
        let limit = Settings::get(cx).log_lines as usize;
        let first = self.buffer.trim(limit, MOST_BYTES);
        let removed = self.shown.partition_point(|number| *number < first);
        self.shown.drain(..removed);
        self.list.splice(0..removed, 0);
        let removed = self.found.partition_point(|number| *number < first);
        self.found.drain(..removed);
        self.expanded.retain(|number| *number >= first);
    }

    fn set_needle(&mut self, needle: String, cx: &mut Context<Self>) {
        if needle == self.needle {
            return;
        }
        self.needle = needle;
        self.current = None;
        self.arrange(cx);
        self.step_match(-1, cx);
    }

    fn set_filtered(&mut self, is_filtered: bool, cx: &mut Context<Self>) {
        self.is_filtered = is_filtered;
        self.arrange(cx);
        self.reveal(cx);
    }

    /// Finds the lines again after a change of the search.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let is_searching = !self.needle.is_empty();
        self.found = if is_searching {
            let numbers = self.buffer.numbers();
            numbers
                .filter(|number| self.contains_needle(*number))
                .collect()
        } else {
            VecDeque::new()
        };
        let shown = if is_searching && self.is_filtered {
            self.found.clone()
        } else {
            self.buffer.numbers().collect()
        };
        if shown != self.shown {
            let is_following = self.list.is_following_tail();
            self.shown = shown;
            self.list.reset(self.shown.len());
            if is_following {
                self.list.set_follow_mode(FollowMode::Tail);
            }
        }
        cx.notify();
    }

    /// Selects the next or the previous line with the searched text. The first match
    /// is the newest one.
    pub fn step_match(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.found.len();
        if count == 0 {
            return;
        }
        let next = match self.position() {
            Some(position) => (position as isize + step).rem_euclid(count as isize) as usize,
            None => count - 1,
        };
        self.current = Some(self.found[next]);
        self.reveal(cx);
    }

    /// Returns the position of the selected match.
    fn position(&self) -> Option<usize> {
        self.found.binary_search(&self.current?).ok()
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        let index = self
            .current
            .and_then(|line| self.shown.binary_search(&line).ok());
        if let Some(index) = index {
            self.list.pause_following_tail();
            self.list.scroll_to_reveal_item(index);
        }
        cx.notify();
    }

    pub fn find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Removes the search. Returns whether there was one.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.needle.is_empty() {
            return false;
        }
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.set_needle(String::new(), cx);
        self.focus.focus(window, cx);
        true
    }

    /// Shows all of a long line, and each value of a JSON object in its own line.
    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(number) = self.shown.get(index).copied() else {
            return;
        };
        if !self.expanded.remove(&number) {
            self.expanded.insert(number);
        }
        self.list.pause_following_tail();
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    /// Returns the lines in the list as text.
    fn text(&self) -> String {
        let mut text = String::new();
        for line in self
            .shown
            .iter()
            .filter_map(|number| self.buffer.line(*number))
        {
            if let Some(time) = line.time {
                text.push_str(&time.to_string());
                text.push(' ');
            }
            if self.buffer.sources().len() > 1 {
                let source = &self.buffer.sources()[line.source];
                text.push_str(&format!("{}/{} ", source.pod, source.container));
            }
            text.push_str(&line.text);
            text.push('\n');
        }
        text
    }

    fn render_problems(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (source, error) = self.problems.last()?;
        let name = source.as_ref().map(|source| format!("{}: ", source.pod));
        let more = self.problems.len() - 1;
        let more = (more > 0).then(|| format!(" ({more} other containers have problems too.)"));
        let text = format!(
            "{}{}{}",
            name.unwrap_or_default(),
            plain(error),
            more.unwrap_or_default()
        );
        let content = banner(IconName::TriangleAlert, cx.theme().yellow, text, cx);
        Some(div().px_2().pb_2().child(content).into_any_element())
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.is_previous && !self.problems.is_empty() {
            return Placeholder::new(IconName::ScrollText, "No log before a restart")
                .explanation("The container did not restart, or the node removed its earlier log.")
                .render(cx)
                .into_any_element();
        }
        if let Some((_, error)) = self.problems.last() {
            return Placeholder::new(IconName::Ban, "Cannot read the log")
                .explanation(plain(error))
                .action(
                    Button::new("retry-log")
                        .outline()
                        .small()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.read(cx))),
                )
                .render(cx)
                .into_any_element();
        }
        if !self.buffer.is_empty() {
            return Placeholder::new(IconName::Search, "No line contains the text")
                .explanation("The search covers only the lines in this view.")
                .render(cx)
                .into_any_element();
        }
        if self.is_ended {
            return Placeholder::new(IconName::ScrollText, "The log has no lines")
                .explanation("The program wrote nothing in the selected time.")
                .render(cx)
                .into_any_element();
        }
        reading("Waiting for the first line…", cx).into_any_element()
    }
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tools = self.render_tools(window, cx);
        let content = if self.shown.is_empty() {
            self.render_empty(cx)
        } else {
            let is_following = self.list.is_following_tail();
            div()
                .relative()
                .size_full()
                .pl_2()
                .child(list(self.list.clone(), cx.processor(Self::render_line)).size_full())
                .child(Scrollbar::vertical(&self.list))
                .when(!is_following && !self.is_previous, |this| {
                    let newest = Button::new("newest-line")
                        .primary()
                        .small()
                        .icon(IconName::ArrowDown)
                        .label("Newest line")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list.set_follow_mode(FollowMode::Tail);
                            cx.notify();
                        }));
                    this.child(div().absolute().bottom_3().right_5().child(newest))
                })
                .into_any_element()
        };
        let problems = (!self.shown.is_empty())
            .then(|| self.render_problems(cx))
            .flatten();
        let missing = self.buffer.is_shortened().then(|| {
            let lines = format::digits(Settings::get(cx).log_lines as usize);
            let bytes = format::bytes(MOST_BYTES as u64);
            let text = format!(
                "Older lines are missing. Wheelhouse keeps at most {lines} lines and {bytes} of a log."
            );
            div()
                .id("missing-lines")
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .px_4()
                .pb_1()
                .child(caption(text, cx))
        });
        v_flex()
            .id("log")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .child(tools)
            .children(problems)
            .children(missing)
            .child(div().flex_1().min_h_0().child(content))
    }
}
