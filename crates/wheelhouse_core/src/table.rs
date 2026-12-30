//! The tables that the API server prepares. They have the same columns as
//! `kubectl get --output wide`, also for types that the app does not know.

use std::{collections::BTreeMap, fmt};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    object::read_time,
    resource::{ObjectKey, Owner},
};

/// The form of a table in the content negotiation.
pub(crate) const ACCEPT_TABLE: &str =
    "application/json;as=Table;v=v1;g=meta.k8s.io,application/json";
/// The column with the time since the creation. The API server writes the time as
/// a text, so the text is right only for a moment.
const AGE_COLUMN: &str = "Age";

/// A column of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// The title.
    pub name: String,
    /// The explanation.
    pub description: String,
    /// The content.
    pub kind: ColumnKind,
    /// Whether `kubectl` shows the column only in the wide form.
    pub is_wide: bool,
}

/// The content of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnKind {
    /// The name of the object.
    Name,
    /// The time since the creation. Use [`Row::created_at`], because the cell
    /// does not change with the time.
    Age,
    /// A number.
    Number,
    /// Any other text.
    Text,
}

/// A cell of a table.
#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub enum Cell {
    /// The cell has no value.
    Empty,
    /// A number.
    Number(f64),
    /// A text.
    Text(String),
}

impl fmt::Display for Cell {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => Ok(()),
            Self::Number(number) => write!(formatter, "{number}"),
            Self::Text(text) => formatter.write_str(text),
        }
    }
}

/// An object in a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The name.
    pub key: ObjectKey,
    /// The identifier.
    pub uid: String,
    /// The version of the content. The text is empty for measured values.
    pub version: String,
    /// The cells in the order of the columns. Read a cell with `get`, because the
    /// API server sends a different number of cells for a few types.
    pub cells: Vec<Cell>,
    /// The labels.
    pub labels: BTreeMap<String, String>,
    /// The objects that the object belongs to.
    pub owners: Vec<Owner>,
    /// The time of the creation.
    pub created_at: Option<Timestamp>,
    /// Whether the cluster removes the object at the moment.
    pub is_deleting: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawTable {
    #[serde(default)]
    pub metadata: ListMetadata,
    column_definitions: Option<Vec<RawColumn>>,
    rows: Option<Vec<RawRow>>,
}

/// The metadata of a list.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListMetadata {
    #[serde(default)]
    pub resource_version: String,
    #[serde(default, rename = "continue")]
    pub next: String,
}

#[derive(Deserialize)]
struct RawColumn {
    name: String,
    #[serde(rename = "type", default)]
    data_type: String,
    #[serde(default)]
    format: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    priority: i32,
}

#[derive(Deserialize)]
struct RawRow {
    cells: Vec<Value>,
    object: RawObject,
}

#[derive(Deserialize)]
struct RawObject {
    #[serde(default)]
    metadata: RawMetadata,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMetadata {
    #[serde(default)]
    name: String,
    namespace: Option<String>,
    #[serde(default)]
    uid: String,
    #[serde(default)]
    resource_version: String,
    creation_timestamp: Option<Value>,
    deletion_timestamp: Option<Value>,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    owner_references: Option<Value>,
}

impl RawTable {
    /// Returns the columns. The events of a watch have them only once.
    pub fn columns(&mut self) -> Option<Vec<Column>> {
        let columns = self.column_definitions.take()?;
        Some(columns.into_iter().map(Column::from).collect())
    }

    /// Returns the rows.
    pub fn rows(self) -> impl Iterator<Item = Row> {
        self.rows.into_iter().flatten().map(Row::from)
    }
}

impl From<RawColumn> for Column {
    fn from(column: RawColumn) -> Self {
        let kind = match (&*column.name, &*column.format, &*column.data_type) {
            (_, "name", _) => ColumnKind::Name,
            (AGE_COLUMN, ..) => ColumnKind::Age,
            (.., "integer" | "number") => ColumnKind::Number,
            _ => ColumnKind::Text,
        };
        Self {
            kind,
            name: column.name,
            description: column.description,
            is_wide: column.priority > 0,
        }
    }
}

impl From<RawRow> for Row {
    fn from(row: RawRow) -> Self {
        let RawMetadata {
            name,
            namespace,
            uid,
            resource_version,
            creation_timestamp,
            deletion_timestamp,
            labels,
            owner_references,
        } = row.object.metadata;
        let owners = owner_references.map_or_else(Vec::new, |owners| {
            Owner::read_all(&serde_json::json!({"ownerReferences": owners}))
        });
        Self {
            key: ObjectKey { namespace, name },
            uid,
            version: resource_version,
            cells: row.cells.into_iter().map(Cell::from).collect(),
            labels: labels.unwrap_or_default(),
            owners,
            created_at: creation_timestamp.as_ref().and_then(read_time),
            is_deleting: deletion_timestamp.is_some_and(|time| !time.is_null()),
        }
    }
}

impl From<Value> for Cell {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Empty,
            Value::Number(number) => number.as_f64().map_or(Self::Empty, Self::Number),
            Value::String(text) => Self::Text(text),
            // A custom column can select a list or an object.
            other => Self::Text(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_the_table_of_the_api_server() {
        let mut table: RawTable = serde_json::from_value(json!({
            "kind": "Table",
            "metadata": {"resourceVersion": "42", "continue": "next"},
            "columnDefinitions": [
                {"name": "Name", "type": "string", "format": "name", "priority": 0},
                {"name": "Desired", "type": "integer", "format": "", "priority": 0},
                {"name": "Age", "type": "string", "format": "", "priority": 0},
                {"name": "Images", "type": "string", "format": "", "priority": 1},
            ],
            "rows": [{
                "cells": ["web", 3, "5d", null],
                "object": {"metadata": {
                    "name": "web", "namespace": "shop", "uid": "u", "resourceVersion": "41",
                    "creationTimestamp": "2026-01-02T03:04:05Z",
                    "deletionTimestamp": "2026-01-02T03:05:05Z",
                    "labels": {"app": "web"},
                    "ownerReferences": [
                        {"apiVersion": "apps/v1", "kind": "Deployment", "name": "web",
                         "uid": "d", "controller": true},
                    ],
                }},
            }],
        }))
        .unwrap();
        assert_eq!(table.metadata.next, "next");
        let columns = table.columns().unwrap();
        let kinds: Vec<_> = columns.iter().map(|column| column.kind).collect();
        assert_eq!(
            kinds,
            [
                ColumnKind::Name,
                ColumnKind::Number,
                ColumnKind::Age,
                ColumnKind::Text
            ]
        );
        assert!(columns[3].is_wide && !columns[2].is_wide);
        let row = table.rows().next().unwrap();
        let texts: Vec<_> = row.cells.iter().map(Cell::to_string).collect();
        assert_eq!(texts, ["web", "3", "5d", ""]);
        assert_eq!(row.owners[0].api_version, "apps/v1");
        assert_eq!(row.created_at.unwrap().to_string(), "2026-01-02T03:04:05Z");
        assert!(row.is_deleting);
    }

    #[test]
    fn a_table_can_be_empty() {
        // The API server returns null instead of empty lists for some types.
        let empty = json!({"metadata": {}, "columnDefinitions": null, "rows": null});
        let mut table: RawTable = serde_json::from_value(empty).unwrap();
        assert_eq!(table.columns(), None);
        assert_eq!(table.rows().count(), 0);
    }
}
