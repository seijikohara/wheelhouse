//! A search field above a list of commands and places.

use std::rc::Rc;

use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, IntoElement, KeyContext, Keystroke,
    ParentElement as _, Rems, Render, SharedString, Styled as _, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, IndexPath, Sizable as _, WindowExt as _,
        command::{Command, CommandGroup, CommandItem, CommandState},
        dialog::DialogEntrance,
        h_flex,
        kbd::Kbd,
    },
    div, px, rems,
};

use super::elements::{button_caption, caption};
use crate::{actions::WINDOW_CONTEXT, assets::IconName, theme::BODY};

/// The library measures every row of a palette. A search finds the other rows.
const VISIBLE_LIMIT: usize = 100;
const WIDTH: f32 = 600.;
/// Shows about 11 rows.
const LIST_HEIGHT: Rems = rems(27.);

/// The function that a row of the palette calls.
type Call = Rc<dyn Fn(&mut Window, &mut App)>;

/// What a row of the palette does.
#[derive(Clone)]
pub enum Run {
    /// Performs a command of the window.
    Action(Rc<dyn Action>),
    /// Calls a function.
    Call(Call),
}

/// A row of the palette.
#[derive(Clone)]
pub struct Entry {
    pub group: SharedString,
    pub icon: IconName,
    pub label: SharedString,
    /// The secondary information, such as the area of a setting.
    pub detail: SharedString,
    pub run: Run,
}

/// The content of the palette.
pub struct Palette {
    state: Entity<CommandState>,
    placeholder: SharedString,
    entries: Vec<Entry>,
    query: String,
    /// The positions of the visible entries.
    matches: Vec<usize>,
}

impl Entry {
    /// Creates a row for a command of the window.
    pub fn action(
        group: &'static str,
        icon: IconName,
        label: &'static str,
        action: impl Action,
    ) -> Self {
        Self {
            group: group.into(),
            icon,
            label: label.into(),
            detail: SharedString::default(),
            run: Run::Action(Rc::new(action)),
        }
    }

    /// Creates a row that calls a function.
    pub fn call(
        group: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            group: group.into(),
            icon,
            label: label.into(),
            detail: SharedString::default(),
            run: Run::Call(Rc::new(run)),
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = detail.into();
        self
    }
}

/// Opens the palette.
pub fn open(
    placeholder: impl Into<SharedString>,
    entries: Vec<Entry>,
    window: &mut Window,
    cx: &mut App,
) {
    let palette = cx.new(|cx| {
        let mut palette = Palette {
            state: cx.new(|cx| CommandState::new(window, cx)),
            placeholder: placeholder.into(),
            entries,
            query: String::new(),
            matches: Vec::new(),
        };
        palette.search();
        palette
    });
    window.open_dialog(cx, {
        let palette = palette.clone();
        move |dialog, _, _| {
            let palette = palette.clone();
            dialog
                .close_button(false)
                .entrance(DialogEntrance::Fade)
                .w(px(WIDTH))
                .p_0()
                .content(move |content, _, _| content.child(palette.clone()))
        }
    });
    let state = palette.read(cx).state.clone();
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        state.update(cx, |state, cx| state.focus(window, cx));
    });
}

impl Palette {
    fn search(&mut self) {
        let query = self.query.trim().to_lowercase();
        let mut ranked: Vec<(u8, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((rank(entry, &query)?, index)))
            .collect();
        ranked.sort();
        ranked.truncate(VISIBLE_LIMIT);
        self.matches = ranked.into_iter().map(|(_, index)| index).collect();
        // The rows of a group are together. The best match decides the order of
        // the groups.
        let mut groups: Vec<&SharedString> = Vec::new();
        for &index in &self.matches {
            let group = &self.entries[index].group;
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        let position = |index: usize| {
            groups
                .iter()
                .position(|group| **group == self.entries[index].group)
        };
        let mut matches = self.matches.clone();
        matches.sort_by_key(|&index| position(index));
        self.matches = matches;
    }

    /// Returns the visible entries, one list for each group.
    fn groups(&self) -> Vec<Vec<usize>> {
        self.matches
            .chunk_by(|&first, &second| self.entries[first].group == self.entries[second].group)
            .map(<[usize]>::to_vec)
            .collect()
    }

    fn confirm(&mut self, path: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.groups();
        let index = groups
            .get(path.section)
            .and_then(|group| group.get(path.row));
        let Some(run) = index.map(|&index| self.entries[index].run.clone()) else {
            return;
        };
        window.close_dialog(cx);
        // The command needs the focus of the window that was below the palette.
        window.defer(cx, move |window, cx| match run {
            Run::Action(action) => window.dispatch_action(action.boxed_clone(), cx),
            Run::Call(run) => run(window, cx),
        });
    }
}

/// Returns how well a row matches the search. A lower number is better.
fn rank(entry: &Entry, query: &str) -> Option<u8> {
    let label = entry.label.to_lowercase();
    let starts_a_word = || {
        label
            .match_indices(query)
            .any(|(start, _)| !label[..start].ends_with(char::is_alphanumeric))
    };
    if label.starts_with(query) {
        Some(0)
    } else if starts_a_word() {
        Some(1)
    } else if label.contains(query) {
        Some(2)
    } else if entry.detail.to_lowercase().contains(query) {
        Some(3)
    } else {
        // Each word of the search can be in another part.
        let text = format!("{label} {}", entry.detail.to_lowercase());
        query
            .split_whitespace()
            .all(|word| text.contains(word))
            .then_some(4)
    }
}

/// Returns the keys of a command as the palette shows them.
fn shortcut(entry: &Entry, window: &Window) -> Option<SharedString> {
    let Run::Action(action) = &entry.run else {
        return None;
    };
    let context = KeyContext::parse(WINDOW_CONTEXT).ok()?;
    let binding = window.highest_precedence_binding_for_action_in_context(&**action, context)?;
    let keys = binding.keystrokes().iter().map(|key| {
        Kbd::format(&Keystroke {
            modifiers: *key.modifiers(),
            key: key.key().into(),
            key_char: None,
        })
    });
    Some(keys.collect::<Vec<_>>().join(" ").into())
}

fn row(entry: &Entry, shortcut: Option<SharedString>, cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2p5()
        .py_0p5()
        .text_size(BODY)
        .child(
            Icon::new(entry.icon)
                .small()
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .flex_none()
                .max_w_3_5()
                .truncate()
                .child(entry.label.clone()),
        )
        .child(
            button_caption(entry.detail.clone(), cx)
                .flex_1()
                .min_w_0()
                .truncate(),
        )
        .children(shortcut.map(Kbd::label))
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this: WeakEntity<Self> = cx.weak_entity();
        let groups = self.groups().into_iter().map(|group| {
            let label = self.entries[group[0]].group.clone();
            let items = group.into_iter().enumerate().map(|(position, index)| {
                let entry = self.entries[index].clone();
                let shortcut = shortcut(&entry, window);
                // VoiceOver reads only the label of a row. The title of the group has no node,
                // so the first row also names the group.
                let title = (position == 0).then_some(&entry.group);
                let texts = [
                    title,
                    Some(&entry.label),
                    Some(&entry.detail),
                    shortcut.as_ref(),
                ];
                let texts: Vec<_> = texts
                    .into_iter()
                    .flatten()
                    .map(SharedString::as_str)
                    .filter(|text| !text.is_empty())
                    .collect();
                CommandItem::new()
                    .label(texts.join(", "))
                    .child(move |_, cx| row(&entry, shortcut.clone(), cx))
            });
            CommandGroup::new().label(label).items(items)
        });
        groups
            .fold(Command::new(&self.state), Command::group)
            .large()
            .bordered(false)
            .rounded(cx.theme().radius_lg)
            .max_h(LIST_HEIGHT)
            .filterable(false)
            .placeholder(self.placeholder.clone())
            .aria_label(self.placeholder.clone())
            .empty(|_, _, cx| caption("Nothing matches the search", cx).py_6())
            .on_query({
                let this = this.clone();
                move |query, _, cx| {
                    let query = query.to_owned();
                    // The palette can be closed.
                    let _ = this.update(cx, |this, cx| {
                        this.query = query;
                        this.search();
                        cx.notify();
                    });
                }
            })
            .on_confirm(move |path, window, cx| {
                let _ = this.update(cx, |this, cx| this.confirm(path, window, cx));
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, detail: &str) -> Entry {
        Entry::call("Group", IconName::Check, label.to_owned(), |_, _| {}).detail(detail.to_owned())
    }

    #[test]
    fn the_start_of_a_word_is_the_best_match() {
        let rank = |label: &str, query: &str| rank(&entry(label, "Finder and desktop"), query);
        assert_eq!(rank("Pull", ""), Some(0));
        assert_eq!(rank("Pull", "pu"), Some(0));
        assert_eq!(rank("Dock: pull", "pu"), Some(1));
        assert_eq!(rank("Impulse", "pu"), Some(2));
        assert_eq!(rank("Pull", "finder"), Some(3));
        assert_eq!(rank("Pull", "finder pull"), Some(4));
        assert_eq!(rank("Pull", "push"), None);
    }
}
