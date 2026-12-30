//! Label selectors.

use serde_json::Value;

use crate::object::{items, text, text_entries};

/// Decides which labels belong together.
#[derive(Clone, Debug, Default)]
pub(crate) struct Selector<'a> {
    /// The labels that must have exactly these values.
    pub labels: Vec<(&'a str, &'a str)>,
    expressions: &'a [Value],
}

impl<'a> Selector<'a> {
    /// Reads a plain map of labels, as in a Service.
    pub fn from_labels(labels: &'a Value) -> Self {
        Self {
            labels: text_entries(labels).collect(),
            expressions: &[],
        }
    }

    /// Reads a selector with `matchLabels` and `matchExpressions`.
    pub fn from_selector(selector: &'a Value) -> Self {
        Self {
            labels: text_entries(&selector["matchLabels"]).collect(),
            expressions: items(&selector["matchExpressions"]),
        }
    }

    /// Returns whether the selector has no requirement. The meaning of an empty
    /// selector depends on the kind of the object.
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty() && self.expressions.is_empty()
    }

    pub fn matches(&self, labels: &Value) -> bool {
        self.labels
            .iter()
            .all(|(key, value)| labels[*key] == *value)
            && self
                .expressions
                .iter()
                .all(|expression| meets(expression, labels))
    }
}

/// An unknown operator matches nothing.
fn meets(expression: &Value, labels: &Value) -> bool {
    let label = labels[text(&expression["key"])].as_str();
    let is_listed = || {
        items(&expression["values"])
            .iter()
            .any(|value| value.as_str() == label)
    };
    match text(&expression["operator"]) {
        "In" => label.is_some() && is_listed(),
        // An object without the label also matches.
        "NotIn" => label.is_none() || !is_listed(),
        "Exists" => label.is_some(),
        "DoesNotExist" => label.is_none(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn all_labels_must_match() {
        let selector = json!({"app": "api", "tier": "web"});
        let selector = Selector::from_labels(&selector);
        assert!(selector.matches(&json!({"app": "api", "tier": "web", "a": "b"})));
        assert!(!selector.matches(&json!({"app": "api"})));
        assert!(!selector.matches(&json!({"app": "api", "tier": "db"})));
        assert!(!selector.matches(&json!(null)));
    }

    #[test]
    fn each_operator_has_its_own_meaning() {
        let web = json!({"tier": "web"});
        let none = json!({});
        for (operator, matches_web, matches_none) in [
            ("In", true, false),
            ("NotIn", false, true),
            ("Exists", true, false),
            ("DoesNotExist", false, true),
            ("Similar", false, false),
        ] {
            let selector = json!({"matchExpressions": [
                {"key": "tier", "operator": operator, "values": ["web", "db"]},
            ]});
            let selector = Selector::from_selector(&selector);
            assert_eq!(selector.matches(&web), matches_web, "{operator}");
            assert_eq!(selector.matches(&none), matches_none, "{operator}");
        }
    }
}
