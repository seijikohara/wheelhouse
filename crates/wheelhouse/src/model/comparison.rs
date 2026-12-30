//! The differences between the objects of two places.

use std::collections::BTreeMap;

use serde_json::Value;
use wheelhouse_core::Object;
use wheelhouse_insight::{Difference, Side, compare};

use super::diff::diff;

/// The differences between the objects of two places. Objects with the same name belong
/// together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comparison {
    /// The objects with their different fields, in the order of their names.
    pub different: Vec<(String, Vec<Difference>)>,
    pub only_left: Vec<String>,
    pub only_right: Vec<String>,
    /// The number of the objects without a difference.
    pub equal: usize,
}

impl Comparison {
    pub fn new(left: &[Object], right: &[Object]) -> Self {
        let mut others: BTreeMap<&str, &Object> =
            right.iter().map(|object| (object.name(), object)).collect();
        let objects: BTreeMap<&str, &Object> =
            left.iter().map(|object| (object.name(), object)).collect();
        let mut result = Self::default();
        for (name, object) in objects {
            let Some(other) = others.remove(name) else {
                result.only_left.push(name.to_owned());
                continue;
            };
            let differences = compare(object.json(), other.json());
            if differences.is_empty() {
                result.equal += 1;
            } else {
                result.different.push((name.to_owned(), differences));
            }
        }
        result.only_right = others.into_keys().map(str::to_owned).collect();
        result
    }

    /// Returns whether neither place has an object.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns the number of the different fields.
    pub fn field_count(&self) -> usize {
        self.different.iter().map(|(_, fields)| fields.len()).sum()
    }
}

/// Returns a value as a person reads it. Returns `None` for a missing value.
pub fn side_text(side: &Side) -> Option<String> {
    match side {
        Side::Absent => None,
        Side::Hidden => Some("Hidden value".to_owned()),
        Side::Value(Value::String(text)) if text.is_empty() => Some("\"\"".to_owned()),
        Side::Value(Value::String(text)) => Some(text.trim_end().to_owned()),
        Side::Value(value @ (Value::Object(_) | Value::Array(_))) => {
            Some(serde_json::to_string_pretty(value).unwrap_or_default())
        }
        Side::Value(value) => Some(value.to_string()),
    }
}

/// Returns the different lines of two long texts, with some lines around them. A line
/// starts with `-` for the left side, with `+` for the right side, or with a space.
pub fn different_lines(difference: &Difference) -> Option<Vec<String>> {
    let (Side::Value(Value::String(left)), Side::Value(Value::String(right))) =
        (&difference.left, &difference.right)
    else {
        return None;
    };
    if left.lines().count().max(right.lines().count()) < 2 {
        return None;
    }
    let patch = diff("value", left, right)?;
    // The first two lines contain the names of the files.
    let lines = patch.text.lines().skip(2);
    let lines = lines.map(|line| match line.starts_with("@@ ") {
        true => String::new(),
        false => line.to_owned(),
    });
    // The first block needs no line before it.
    Some(lines.skip(1).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(name: &str, data: Value) -> Object {
        Object::new(json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": name, "namespace": "shop"},
            "data": data,
        }))
        .unwrap()
    }

    #[test]
    fn objects_with_the_same_name_belong_together() {
        let left = [
            object("equal", json!({"a": "1"})),
            object("left", json!({})),
            object("other", json!({"a": "1"})),
        ];
        let right = [
            object("other", json!({"a": "2"})),
            object("right", json!({})),
            object("equal", json!({"a": "1"})),
        ];
        let result = Comparison::new(&left, &right);
        assert_eq!(result.only_left, ["left"]);
        assert_eq!(result.only_right, ["right"]);
        assert_eq!(result.equal, 1);
        assert_eq!(result.field_count(), 1);
        let (name, fields) = &result.different[0];
        assert_eq!(name, "other");
        assert_eq!(fields[0].path.to_string(), "data.a");
        assert_eq!(side_text(&fields[0].left).as_deref(), Some("1"));
    }

    #[test]
    fn a_long_text_shows_only_its_different_lines() {
        let text = |last: &str| format!("one\ntwo\nthree\nfour\nfive\n{last}\n");
        let left = object("a", json!({"file": text("left")}));
        let right = object("a", json!({"file": text("right")}));
        let result = Comparison::new(&[left], &[right]);
        let lines = different_lines(&result.different[0].1[0]).unwrap();
        assert_eq!(lines, [" three", " four", " five", "-left", "+right"]);
    }

    #[test]
    fn a_missing_value_has_no_text() {
        assert_eq!(side_text(&Side::Absent), None);
        assert_eq!(side_text(&Side::Value(json!(""))).as_deref(), Some("\"\""));
        assert_eq!(side_text(&Side::Value(json!(3))).as_deref(), Some("3"));
    }
}
