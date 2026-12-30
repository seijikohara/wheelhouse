//! Findings under construction.

use std::collections::HashMap;

use jiff::Timestamp;
use serde_json::Value;

use crate::{
    Evidence, Finding, LogTarget, ObjectRef, Problem, Severity, Step, event::Event, object::text,
};

/// The number of facts in a finding. The first facts are the most important ones.
const MAX_EVIDENCE: usize = 6;

/// A finding without its final title.
#[derive(Debug)]
pub(super) struct Draft {
    finding: Finding,
    /// The workloads with the same problem.
    subjects: Vec<ObjectRef>,
    /// The name of the container, if it belongs into the title.
    container: Option<String>,
    /// The title without the names of the subjects.
    predicate: String,
    /// Separates two problems of the same type and subject.
    cause: String,
    /// Whether one cause can affect many workloads.
    is_shared: bool,
}

impl Draft {
    /// Starts a finding. The title consists of the name of the subject and of the
    /// predicate, such as `cannot pull its image`.
    pub fn new(
        problem: Problem,
        severity: Severity,
        subject: ObjectRef,
        predicate: impl Into<String>,
        explanation: impl Into<String>,
    ) -> Self {
        Self {
            finding: Finding {
                key: String::new(),
                problem,
                severity,
                subject: subject.clone(),
                affected: Vec::new(),
                title: String::new(),
                explanation: explanation.into(),
                evidence: Vec::new(),
                next_steps: Vec::new(),
                logs: None,
                since: None,
            },
            subjects: vec![subject],
            container: None,
            predicate: predicate.into(),
            cause: String::new(),
            is_shared: false,
        }
    }

    pub fn container_in_title(mut self, container: &str) -> Self {
        self.container = Some(container.to_owned());
        self
    }

    /// Separates the finding from others with the same type and subject. The cause
    /// must not contain values that change, such as a number of restarts.
    pub fn cause(mut self, cause: impl Into<String>) -> Self {
        self.cause = cause.into();
        self
    }

    /// Joins the finding with those of other workloads that have the same cause.
    pub fn shared_cause(mut self, cause: impl Into<String>) -> Self {
        self.is_shared = true;
        self.cause(cause)
    }

    /// Adds a field of an object as a fact. A missing or empty value is no fact.
    pub fn field(mut self, object: &Value, path: impl Into<String>, value: &Value) -> Self {
        self.push_field(object, path.into(), value);
        self
    }

    /// Adds a condition of an object with its reason and its message. A condition
    /// without them still has a status.
    pub fn condition(mut self, object: &Value, condition: &Value) -> Self {
        self.push_condition(object, condition);
        self
    }

    pub fn push_condition(&mut self, object: &Value, condition: &Value) {
        let kind = text(&condition["type"]);
        let has_reason = ["reason", "message"]
            .iter()
            .any(|field| !text(&condition[*field]).is_empty());
        let fields: &[&str] = if has_reason {
            &["reason", "message"]
        } else {
            &["status"]
        };
        for field in fields {
            let path = format!("status.conditions[{kind}].{field}");
            self.push_field(object, path, &condition[*field]);
        }
    }

    fn push_field(&mut self, object: &Value, path: String, value: &Value) {
        let value = match value {
            Value::Null => return,
            Value::String(text) if text.is_empty() => return,
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        if let Some(object) = ObjectRef::of(object) {
            self.finding.evidence.push(Evidence::Field {
                object,
                path,
                value,
            });
        }
    }

    /// Adds events of an object as facts.
    pub fn event<'e>(
        mut self,
        object: &Value,
        event: impl IntoIterator<Item = &'e Event<'e>>,
    ) -> Self {
        for event in event {
            if let Some(object) = ObjectRef::of(object) {
                self.finding.evidence.push(Evidence::Event {
                    object,
                    reason: event.reason.to_owned(),
                    message: event.message.to_owned(),
                    count: event.count,
                    last_seen: event.last_seen,
                });
            }
        }
        self
    }

    pub fn step(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.finding.next_steps.push(Step { text, object: None });
        self
    }

    /// Adds a step with an object to open.
    pub fn step_at(mut self, text: impl Into<String>, object: ObjectRef) -> Self {
        self.finding.next_steps.push(Step {
            text: text.into(),
            object: Some(object),
        });
        self
    }

    pub fn steps(self, texts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        texts.into_iter().fold(self, Self::step)
    }

    pub fn logs(mut self, logs: Option<LogTarget>) -> Self {
        self.finding.logs = logs;
        self
    }

    pub fn since(mut self, since: Option<Timestamp>) -> Self {
        self.finding.since = since;
        self
    }

    pub fn affects(mut self, objects: impl IntoIterator<Item = ObjectRef>) -> Self {
        self.finding.affected.extend(objects);
        self
    }

    fn key(&self) -> String {
        let Finding {
            problem, subject, ..
        } = &self.finding;
        if self.is_shared {
            format!("{problem:?}|{}", self.cause)
        } else {
            let container = self.container.as_deref().unwrap_or_default();
            format!("{problem:?}|{subject}|{container}|{}", self.cause)
        }
    }

    /// Joins the same problem of another pod or workload.
    fn join(&mut self, mut other: Self) {
        let starts = [self.finding.since, other.finding.since];
        let since = starts.into_iter().flatten().min();
        let mut affected = std::mem::take(&mut self.finding.affected);
        affected.append(&mut other.finding.affected);
        let mut subjects = std::mem::take(&mut self.subjects);
        subjects.append(&mut other.subjects);
        // The worse state gives the text, because it is the more urgent one.
        if other.finding.severity > self.finding.severity {
            *self = other;
        }
        subjects.sort_unstable();
        subjects.dedup();
        self.subjects = subjects;
        self.finding.affected = affected;
        self.finding.since = since;
    }

    fn finish(mut self, key: String) -> Finding {
        let names: Vec<&str> = self
            .subjects
            .iter()
            .map(|subject| subject.name.as_str())
            .collect();
        let names = match &names[..] {
            [name] => (*name).to_owned(),
            [first, second] => format!("{first} and {second}"),
            [first, second, rest @ ..] => {
                let others = if rest.len() == 1 { "other" } else { "others" };
                format!("{first}, {second}, and {} {others}", rest.len())
            }
            [] => String::new(),
        };
        let container = self
            .container
            .map(|container| format!(" (container {container})"))
            .unwrap_or_default();
        let mut finding = self.finding;
        finding.title = format!("{names}{container} {}", self.predicate);
        finding.key = key;
        if let Some(first) = self.subjects.first() {
            finding.subject = first.clone();
        }
        finding.affected.extend(self.subjects.drain(1..));
        // A pod without a controller is its own subject.
        finding.affected.retain(|object| *object != finding.subject);
        finding.affected.sort_unstable();
        finding.affected.dedup();
        finding.evidence.truncate(MAX_EVIDENCE);
        finding
    }
}

/// The findings of a diagnosis without duplicates.
#[derive(Debug, Default)]
pub(super) struct Drafts {
    drafts: Vec<Draft>,
    by_key: HashMap<String, usize>,
}

/// The position of a finding during the diagnosis.
pub(super) type DraftId = usize;

impl Drafts {
    pub fn add(&mut self, draft: Draft) -> DraftId {
        let key = draft.key();
        if let Some(id) = self.by_key.get(&key) {
            self.drafts[*id].join(draft);
            return *id;
        }
        self.drafts.push(draft);
        self.by_key.insert(key, self.drafts.len() - 1);
        self.drafts.len() - 1
    }

    /// Records that a problem also affects an object.
    pub fn affect(&mut self, id: DraftId, object: &Value, severity: Severity) {
        let finding = &mut self.drafts[id].finding;
        finding.severity = finding.severity.max(severity);
        finding.affected.extend(ObjectRef::of(object));
    }

    /// Returns the findings about an object.
    pub fn about(&mut self, subject: &ObjectRef) -> Option<&mut Draft> {
        self.drafts
            .iter_mut()
            .find(|draft| draft.subjects.contains(subject))
    }

    /// Returns the findings. The most urgent ones are first.
    pub fn finish(self) -> Vec<Finding> {
        let mut keys: Vec<(String, usize)> = self.by_key.into_iter().collect();
        keys.sort_unstable_by_key(|(_, id)| *id);
        let mut findings: Vec<Finding> = self
            .drafts
            .into_iter()
            .zip(keys)
            .map(|(draft, (key, _))| draft.finish(key))
            .collect();
        findings.sort_by(|left, right| {
            (right.severity, left.problem, &left.title, &left.key).cmp(&(
                left.severity,
                right.problem,
                &right.title,
                &right.key,
            ))
        });
        findings
    }
}
