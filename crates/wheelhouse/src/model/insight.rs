//! Explains the objects of a cluster on a background thread.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use wheelhouse_core::Object;
use wheelhouse_insight::{Finding, Relation, Snapshot, diagnose, relations};

use super::KindId;

/// The time that a resolved problem stays on the screen.
pub const RESOLVED_TIME: Duration = Duration::from_secs(5);

/// The objects of one moment.
pub struct Input {
    /// The objects of each type, and whether the list contains all of them.
    pub kinds: Vec<(KindId, Vec<Arc<Object>>, bool)>,
}

/// The explanation of the objects of one moment.
pub struct Output {
    pub findings: Vec<Finding>,
    pub relations: Vec<Relation>,
}

impl Input {
    /// Finds the problems and the relations. The function takes some milliseconds.
    pub fn explain(&self, now: Timestamp) -> Output {
        let objects = self.kinds.iter().flat_map(|(_, objects, _)| objects);
        let complete = self.kinds.iter().filter(|(.., is_complete)| *is_complete);
        let snapshot = Snapshot::new(objects.map(|object| object.json()))
            .with_complete_kinds(complete.map(|(id, ..)| (id.group.as_str(), id.kind.as_str())));
        Output {
            findings: diagnose(&snapshot, now),
            relations: relations(&snapshot),
        }
    }
}

/// A problem on the page.
#[derive(Clone, Debug)]
pub struct Item {
    pub finding: Arc<Finding>,
    /// The time at which the problem disappeared.
    pub resolved_at: Option<Instant>,
}

/// The latest explanation of a cluster.
#[derive(Clone, Debug, Default)]
pub struct Insight {
    items: Vec<Item>,
    relations: Arc<Vec<Relation>>,
    is_ready: bool,
}

impl Insight {
    /// Returns the problems. A resolved problem stays for some seconds.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Returns the problems that exist now.
    pub fn findings(&self) -> impl Iterator<Item = &Arc<Finding>> {
        self.items
            .iter()
            .filter(|item| item.resolved_at.is_none())
            .map(|item| &item.finding)
    }

    pub fn relations(&self) -> &Arc<Vec<Relation>> {
        &self.relations
    }

    /// Returns whether the explanation covers all objects.
    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    /// Replaces the explanation. A known problem keeps its place, so the page does not
    /// move while the user reads it.
    pub fn apply(&mut self, output: Output, now: Instant) {
        let mut findings: Vec<Option<Finding>> = output.findings.into_iter().map(Some).collect();
        for item in &mut self.items {
            let same = findings.iter_mut().find(|finding| {
                finding
                    .as_ref()
                    .is_some_and(|finding| finding.key == item.finding.key)
            });
            match same.and_then(Option::take) {
                Some(finding) => {
                    item.finding = Arc::new(finding);
                    item.resolved_at = None;
                }
                None => item.resolved_at = item.resolved_at.or(Some(now)),
            }
        }
        for finding in findings.into_iter().flatten() {
            let position = self
                .items
                .iter()
                .rposition(|item| item.finding.severity >= finding.severity)
                .map_or(0, |position| position + 1);
            let item = Item {
                finding: Arc::new(finding),
                resolved_at: None,
            };
            self.items.insert(position, item);
        }
        self.relations = Arc::new(output.relations);
        self.is_ready = true;
    }

    /// Removes the problems that disappeared some time ago. Returns whether resolved
    /// problems are left.
    pub fn forget_resolved(&mut self, now: Instant) -> bool {
        self.items.retain(|item| {
            item.resolved_at
                .is_none_or(|time| now.duration_since(time) < RESOLVED_TIME)
        });
        self.items.iter().any(|item| item.resolved_at.is_some())
    }
}

#[cfg(test)]
mod tests {
    use wheelhouse_insight::{ObjectRef, Problem, Severity};

    use super::*;

    fn finding(key: &str, severity: Severity) -> Finding {
        Finding {
            key: key.to_owned(),
            problem: Problem::Crash,
            severity,
            subject: ObjectRef::new("", "Pod", "shop", key),
            affected: Vec::new(),
            title: key.to_owned(),
            explanation: String::new(),
            evidence: Vec::new(),
            next_steps: Vec::new(),
            logs: None,
            since: None,
        }
    }

    fn output(findings: Vec<Finding>) -> Output {
        Output {
            findings,
            relations: Vec::new(),
        }
    }

    fn keys(insight: &Insight) -> String {
        let keys = insight.items().iter().map(|item| {
            let mark = if item.resolved_at.is_some() { "-" } else { "" };
            format!("{mark}{}", item.finding.key)
        });
        keys.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_known_problem_keeps_its_place() {
        let start = Instant::now();
        let mut insight = Insight::default();
        let warning = |key| finding(key, Severity::Warning);
        let critical = |key| finding(key, Severity::Critical);
        insight.apply(output(vec![critical("a"), warning("b")]), start);
        insight.apply(
            output(vec![critical("c"), warning("b"), warning("a")]),
            start,
        );
        assert_eq!(keys(&insight), "c a b");

        insight.apply(output(vec![critical("c")]), start);
        assert_eq!(keys(&insight), "c -a -b");
        assert_eq!(insight.findings().count(), 1);
        assert!(insight.forget_resolved(start + Duration::from_secs(4)));
        // A problem can return before it disappears from the page.
        insight.apply(output(vec![critical("c"), warning("b")]), start);
        assert_eq!(keys(&insight), "c -a b");
        assert!(!insight.forget_resolved(start + RESOLVED_TIME));
        assert_eq!(keys(&insight), "c b");
    }
}
