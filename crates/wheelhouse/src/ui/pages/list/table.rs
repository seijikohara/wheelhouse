//! The columns and the order of a list, without its appearance.

use std::{
    cmp::{Ordering, Reverse},
    collections::HashMap,
    iter::Peekable,
    sync::Arc,
};

use gpui_kit::SharedString;
use jiff::Timestamp;
use wheelhouse_core::{Amounts, Cell, Column, ColumnKind, Row};
use wheelhouse_insight::{Health, Summary};

use crate::format;

/// The columns of the API server that the column with the state replaces.
const STATE_COLUMNS: [&str; 2] = ["Status", "Phase"];
/// The column with the text of an event.
const EVENT_TEXT: &str = "Message";
/// The number of rows that decide the width of a column.
const MEASURED_ROWS: usize = 200;
/// The width of a letter of the list in rem.
const LETTER: f32 = 0.45;
/// The space beside the text of a column in rem.
const SPACE: f32 = 1.75;
/// The limits of the width in rem.
const WIDTHS: (f32, f32) = (4., 15.);
/// The width of a column with a bar in rem.
const BAR_WIDTH: f32 = 6.75;
/// The limits of the width that the names need in rem.
const NAME_WIDTHS: (f32, f32) = (8., 16.);

/// A column of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct ListColumn {
    pub title: SharedString,
    pub explanation: SharedString,
    pub value: Value,
    /// The width in rem. `None` takes the remaining space.
    pub width: Option<f32>,
}

/// The content of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    Name,
    Namespace,
    /// The state in the words of the explanations.
    State,
    Cpu,
    Memory,
    Age,
    /// A cell of the API server.
    Cell(usize, bool),
}

impl Value {
    /// Returns whether the column shows amounts, which are easier to compare at the
    /// right side.
    pub fn is_number(self) -> bool {
        matches!(self, Self::Age | Self::Cell(_, true))
    }
}

/// A row of the list with everything that the app adds.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The namespace and the name, which identify the row in the table.
    pub id: SharedString,
    pub row: Arc<Row>,
    pub summary: Option<Summary>,
    pub load: Option<Load>,
}

/// The measured usage of a pod or a node with its limits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    pub used: Amounts,
    /// The amounts that the scheduler reserves.
    pub requests: Amounts,
    /// The highest amounts.
    pub limits: Amounts,
}

impl Entry {
    /// Creates the entry of a row. An unchanged row keeps its `id`, because a new text for
    /// each row takes time in a long list.
    pub fn new(
        row: Arc<Row>,
        id: Option<SharedString>,
        summary: Option<Summary>,
        load: Option<Load>,
    ) -> Self {
        let id = id.unwrap_or_else(|| {
            let namespace = row.key.namespace.as_deref().unwrap_or_default();
            format!("{namespace}/{}", row.key.name).into()
        });
        Self {
            id,
            row,
            summary,
            load,
        }
    }

    pub fn health(&self) -> Health {
        self.summary
            .as_ref()
            .map_or(Health::Unknown, |summary| summary.health)
    }

    /// Returns the text of a column.
    pub fn text(&self, value: Value, now: Timestamp) -> String {
        match value {
            Value::Name => self.row.key.name.clone(),
            Value::Namespace => self.row.key.namespace.clone().unwrap_or_default(),
            Value::State => self
                .summary
                .as_ref()
                .map(|summary| summary.text.clone())
                .unwrap_or_default(),
            Value::Cpu => self
                .load
                .and_then(|load| load.used.cpu_millis)
                .map(format::cpu)
                .unwrap_or_default(),
            Value::Memory => self
                .load
                .and_then(|load| load.used.memory_bytes)
                .map(format::bytes)
                .unwrap_or_default(),
            Value::Age => format::age(self.row.created_at, now),
            Value::Cell(index, _) => self
                .row
                .cells
                .get(index)
                .map(ToString::to_string)
                .unwrap_or_default(),
        }
    }

    fn compare(&self, other: &Self, value: Value) -> Ordering {
        let amount = |entry: &Self| {
            let used = entry.load.map(|load| load.used).unwrap_or_default();
            match value {
                Value::Cpu => used.cpu_millis,
                _ => used.memory_bytes,
            }
        };
        match value {
            Value::Name | Value::Namespace => {
                let now = Timestamp::UNIX_EPOCH;
                natural(&self.text(value, now), &other.text(value, now))
            }
            Value::State => {
                // The most urgent state is the first one.
                rank(self.health())
                    .cmp(&rank(other.health()))
                    .then_with(|| self.summary_text().cmp(other.summary_text()))
            }
            Value::Cpu | Value::Memory => amount(self).cmp(&amount(other)),
            // A younger object has a later time of the creation.
            Value::Age => other.row.created_at.cmp(&self.row.created_at),
            Value::Cell(index, _) => {
                compare_cells(self.row.cells.get(index), other.row.cells.get(index))
            }
        }
    }

    fn summary_text(&self) -> &str {
        self.summary
            .as_ref()
            .map(|summary| summary.text.as_str())
            .unwrap_or_default()
    }

    /// Returns whether the row contains all words. A word such as `app=web` finds
    /// a label.
    fn matches(&self, words: &[String]) -> bool {
        let name = self.row.key.name.to_lowercase();
        words.iter().all(|word| match word.split_once('=') {
            Some((key, value)) => self.row.labels.iter().any(|(label, text)| {
                label.to_lowercase().ends_with(key) && text.to_lowercase().starts_with(value)
            }),
            None => {
                let namespace = self.row.key.namespace.as_deref().unwrap_or_default();
                name.contains(word)
                    || namespace.contains(word)
                    || self.summary_text().to_lowercase().contains(word)
            }
        })
    }
}

/// Returns the `id` of an unchanged row. The earlier entries and the rows of the successive
/// calls are in the order of the keys.
pub fn known_id(
    earlier: &mut Peekable<impl Iterator<Item = Entry>>,
    row: &Arc<Row>,
) -> Option<SharedString> {
    let is_same = |entry: &Entry| Arc::ptr_eq(&entry.row, row);
    if !earlier.peek().is_some_and(is_same) {
        while earlier.next_if(|entry| entry.row.key < row.key).is_some() {}
    }
    earlier.next_if(is_same).map(|entry| entry.id)
}

/// Returns the position of a state in the order of its urgency.
fn rank(health: Health) -> u8 {
    match health {
        Health::Bad => 0,
        Health::Pending => 1,
        Health::Good => 2,
        Health::Off => 3,
        Health::Unknown => 4,
    }
}

/// Compares texts as a person does, so `web-10` follows `web-9`.
fn natural(first: &str, second: &str) -> Ordering {
    let (mut first_rest, mut second_rest) = (first, second);
    loop {
        let (first_part, second_part) = (part(&mut first_rest), part(&mut second_rest));
        let order = match (first_part.parse::<u64>(), second_part.parse::<u64>()) {
            (Ok(first), Ok(second)) => first.cmp(&second),
            _ => first_part.cmp(second_part),
        };
        if order != Ordering::Equal || first_part.is_empty() {
            return order.then_with(|| first.cmp(second));
        }
    }
}

/// Removes the digits, or the letters, from the start of a text.
fn part<'a>(text: &mut &'a str) -> &'a str {
    let is_number = text.starts_with(|letter: char| letter.is_ascii_digit());
    let end = text
        .find(|letter: char| letter.is_ascii_digit() != is_number)
        .unwrap_or(text.len());
    let (start, rest) = text.split_at(end);
    *text = rest;
    start
}

fn compare_cells(first: Option<&Cell>, second: Option<&Cell>) -> Ordering {
    match (first, second) {
        (Some(Cell::Number(first)), Some(Cell::Number(second))) => first.total_cmp(second),
        (Some(Cell::Text(first)), Some(Cell::Text(second))) => natural(first, second),
        (first, second) => {
            let has_value = |cell: Option<&Cell>| cell.is_some_and(|cell| *cell != Cell::Empty);
            has_value(first).cmp(&has_value(second))
        }
    }
}

/// What the columns depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub has_wide: bool,
    pub has_namespace: bool,
    pub has_state: bool,
    pub has_load: bool,
    /// Whether the rows are events. Their names have no meaning for a person.
    pub is_event: bool,
}

/// Returns the columns of the list in their order.
pub fn columns(server: &[Column], entries: &[Entry], layout: Layout) -> Vec<ListColumn> {
    let now = Timestamp::now();
    let column = |title: &str, explanation: &str, value: Value| {
        let longest = entries
            .iter()
            .take(MEASURED_ROWS)
            .map(|entry| entry.text(value, now).chars().count())
            .max()
            .unwrap_or(0)
            .max(title.chars().count() + 1);
        let width = match value {
            Value::Name => None,
            Value::Cell(..) if layout.is_event && title == EVENT_TEXT => None,
            Value::Cpu | Value::Memory => Some(BAR_WIDTH),
            _ => Some((longest as f32 * LETTER + SPACE).clamp(WIDTHS.0, WIDTHS.1)),
        };
        ListColumn {
            title: title.to_owned().into(),
            explanation: explanation.to_owned().into(),
            value,
            width,
        }
    };
    let mut columns = Vec::new();
    if !layout.is_event {
        columns.push(column("Name", "The name of the object", Value::Name));
    }
    if layout.has_namespace {
        columns.push(column(
            "Namespace",
            "The namespace of the object",
            Value::Namespace,
        ));
    }
    if layout.has_state {
        columns.push(column(
            "State",
            "The state in the words of Wheelhouse",
            Value::State,
        ));
    }
    let mut age = None;
    for (index, server) in server.iter().enumerate() {
        let is_replaced = layout.has_state && STATE_COLUMNS.contains(&server.name.as_str());
        if server.is_wide && !layout.has_wide || is_replaced {
            continue;
        }
        let value = match server.kind {
            ColumnKind::Name => continue,
            ColumnKind::Age => {
                age = Some(column(&server.name, &server.description, Value::Age));
                continue;
            }
            ColumnKind::Number => Value::Cell(index, true),
            ColumnKind::Text => Value::Cell(index, false),
        };
        columns.push(column(&server.name, &server.description, value));
    }
    if layout.has_load {
        columns.push(column(
            "CPU",
            "The measured use of the processors",
            Value::Cpu,
        ));
        columns.push(column(
            "Memory",
            "The measured use of the memory",
            Value::Memory,
        ));
    }
    columns.extend(age);
    columns
}

/// Returns the columns that fit into a width in rem. Columns whose content is also in
/// the details disappear first.
pub fn fitting(columns: &[ListColumn], entries: &[Entry], width: f32) -> Vec<ListColumn> {
    let names = entries.iter().take(MEASURED_ROWS);
    let longest = names.map(|entry| entry.row.key.name.chars().count()).max();
    let name = (longest.unwrap_or(0) as f32 * LETTER + SPACE).clamp(NAME_WIDTHS.0, NAME_WIDTHS.1);
    let mut columns = columns.to_vec();
    let importance = |value: Value| match value {
        Value::Cell(_, false) => 0,
        Value::Cell(_, true) => 1,
        Value::Memory => 2,
        Value::Cpu => 3,
        Value::Age => 4,
        Value::Namespace => 5,
        Value::State => 6,
        Value::Name => 7,
    };
    fit(
        &mut columns,
        width,
        |column| column.width.unwrap_or(name),
        |column| column.width.map(|_| importance(column.value)),
    );
    columns
}

/// Removes the least important columns until the others fit into a width in rem. A column
/// without an importance always stays.
pub fn fit<T>(
    columns: &mut Vec<T>,
    width: f32,
    needed: impl Fn(&T) -> f32,
    importance: impl Fn(&T) -> Option<u8>,
) {
    while columns.iter().map(&needed).sum::<f32>() > width {
        // Of two equal columns, the right one disappears.
        let least = columns
            .iter()
            .enumerate()
            .filter_map(|(index, column)| Some((importance(column)?, Reverse(index))))
            .min();
        let Some((_, Reverse(index))) = least else {
            return;
        };
        columns.remove(index);
    }
}

/// The order of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub value: Value,
    pub is_descending: bool,
}

/// Returns the entries that match the search and the state, in their order.
pub fn arrange(
    entries: &[Entry],
    query: &str,
    health: Option<Health>,
    sort: Option<Sort>,
) -> Vec<Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut shown: Vec<Entry> = entries
        .iter()
        .filter(|entry| health.is_none_or(|health| entry.health() == health))
        .filter(|entry| entry.matches(&words))
        .cloned()
        .collect();
    if let Some(sort) = sort {
        shown.sort_by(|first, second| {
            let order = first.compare(second, sort.value);
            if sort.is_descending {
                order.reverse()
            } else {
                order
            }
        });
    }
    shown
}

/// Returns the new number of a position between the rows after an update. The position stays
/// below the closest row above it that still exists. Without rows, the number stays the same.
pub fn follow(position: usize, earlier: &[Entry], shown: &[Entry]) -> usize {
    if earlier.is_empty() || shown.is_empty() {
        return position;
    }
    let rows: HashMap<&str, usize> = shown
        .iter()
        .enumerate()
        .map(|(row, entry)| (entry.id.as_str(), row))
        .collect();
    let mut above = earlier.iter().take(position).rev();
    let row = above.find_map(|entry| rows.get(entry.id.as_str()));
    row.map_or(0, |row| row + 1)
}

/// Returns the number of the entries with each state that needs a word.
pub fn healths(entries: &[Entry]) -> Vec<(Health, usize)> {
    let mut counts: HashMap<u8, (Health, usize)> = HashMap::new();
    for entry in entries {
        let health = entry.health();
        counts.entry(rank(health)).or_insert((health, 0)).1 += 1;
    }
    [Health::Bad, Health::Pending, Health::Good, Health::Off]
        .into_iter()
        .filter_map(|health| counts.get(&rank(health)).copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use wheelhouse_core::ObjectKey;

    use super::*;

    fn row(name: &str, cells: Vec<Cell>, labels: &[(&str, &str)]) -> Arc<Row> {
        Arc::new(Row {
            key: ObjectKey {
                namespace: Some("shop".to_owned()),
                name: name.to_owned(),
            },
            uid: name.to_owned(),
            version: "1".to_owned(),
            cells,
            labels: labels
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            owners: Vec::new(),
            created_at: None,
            is_deleting: false,
        })
    }

    fn entry(name: &str, health: Health) -> Entry {
        let labels = [("app.example.com/name", "web")];
        let summary = Summary {
            text: "Runs".to_owned(),
            health,
        };
        Entry::new(
            row(name, vec![Cell::Number(1.)], &labels),
            None,
            Some(summary),
            None,
        )
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        let names = entries.iter().map(|entry| entry.row.key.name.as_str());
        names.collect()
    }

    #[test]
    fn the_order_of_names_is_natural() {
        let entries = ["web-10", "web-9", "api"].map(|name| entry(name, Health::Good));
        let sort = |is_descending| {
            Some(Sort {
                value: Value::Name,
                is_descending,
            })
        };
        let shown = arrange(&entries, "", None, sort(false));
        assert_eq!(names(&shown), ["api", "web-9", "web-10"]);
        let shown = arrange(&entries, "", None, sort(true));
        assert_eq!(names(&shown), ["web-10", "web-9", "api"]);
    }

    #[test]
    fn the_most_urgent_state_is_the_first_one() {
        let entries = [
            entry("off", Health::Off),
            entry("good", Health::Good),
            entry("bad", Health::Bad),
        ];
        let sort = Sort {
            value: Value::State,
            is_descending: false,
        };
        let shown = arrange(&entries, "", None, Some(sort));
        assert_eq!(names(&shown), ["bad", "good", "off"]);
        assert_eq!(
            healths(&entries),
            [(Health::Bad, 1), (Health::Good, 1), (Health::Off, 1)]
        );
        let shown = arrange(&entries, "", Some(Health::Off), None);
        assert_eq!(names(&shown), ["off"]);
    }

    #[test]
    fn the_search_finds_names_states_and_labels() {
        let entries = [entry("web-1", Health::Good), entry("api-1", Health::Good)];
        let find = |query: &str| arrange(&entries, query, None, None).len();
        assert_eq!(find("WEB"), 1);
        assert_eq!(find("shop"), 2);
        assert_eq!(find("runs api"), 1);
        assert_eq!(find("name=web"), 2);
        assert_eq!(find("name=api"), 0);
    }

    #[test]
    fn a_narrow_list_keeps_the_important_columns() {
        let entries = [entry("web-1", Health::Good)];
        let layout = Layout {
            has_state: true,
            has_load: true,
            ..Layout::default()
        };
        let all = columns(&crate::testing::columns("Pod"), &entries, layout);
        assert_eq!(fitting(&all, &entries, 100.).len(), all.len());
        let values = |width| -> Vec<Value> {
            let columns = fitting(&all, &entries, width);
            columns.iter().map(|column| column.value).collect()
        };
        assert_eq!(
            values(32.),
            [
                Value::Name,
                Value::State,
                Value::Cpu,
                Value::Memory,
                Value::Age
            ]
        );
        assert_eq!(values(1.), [Value::Name]);
    }

    #[test]
    fn the_words_of_the_app_replace_the_status() {
        let server = crate::testing::columns("Pod");
        let titles = |layout| -> Vec<String> {
            columns(&server, &[], layout)
                .into_iter()
                .map(|column| column.title.to_string())
                .collect()
        };
        assert_eq!(
            titles(Layout::default()),
            ["Name", "Ready", "Status", "Restarts", "Age"]
        );
        let all = Layout {
            has_wide: true,
            has_namespace: true,
            has_state: true,
            has_load: true,
            is_event: false,
        };
        let expected = [
            "Name",
            "Namespace",
            "State",
            "Ready",
            "Restarts",
            "IP",
            "Node",
            "CPU",
            "Memory",
            "Age",
        ];
        assert_eq!(titles(all), expected);
    }
}
