//! Creates values that only a cluster can create, for the tests and the pictures of
//! the app.

use jiff::Timestamp;
use serde_json::{Value, json};

use crate::{
    Change, Changed, Check, DrainPlan, DrainPod, Notice, Object, ObjectRef, ProgramMessage,
    ReviewedChange, Revision,
};

impl ReviewedChange {
    /// Creates the preview of a change of an invented cluster.
    pub fn invented(change: Change, effect: Vec<Changed>) -> Self {
        let seen = effect.iter().map(|changed| changed.before.clone());
        Self::new(change, seen.collect(), effect)
    }

    /// Adds the answer of an invented cluster to a deletion.
    pub fn with_invented_check(mut self, check: Check) -> Self {
        self.check = check;
        self
    }

    /// Adds what the user of an invented cluster must know.
    pub fn with_invented_notices(mut self, notices: Vec<Notice>) -> Self {
        self.notices = notices;
        self
    }
}

impl Revision {
    /// Creates a revision that no cluster can restore.
    pub fn invented(
        number: u64,
        created_at: Timestamp,
        images: Vec<String>,
        is_current: bool,
        template: Object,
    ) -> Self {
        Self {
            number,
            created_at: Some(created_at),
            images,
            change_cause: None,
            is_current,
            template,
            patch: Value::Null,
        }
    }
}

impl DrainPod {
    /// Creates a pod of an invented node.
    pub fn invented(pod: ObjectRef, has_local_data: bool, is_unmanaged: bool) -> Self {
        Self {
            pod,
            has_local_data,
            is_unmanaged,
            uid: String::new(),
        }
    }
}

impl DrainPlan {
    /// Creates the plan for an invented node.
    pub fn invented(node: &str, pods: Vec<DrainPod>) -> Self {
        let node = json!({"apiVersion": "v1", "kind": "Node", "metadata": {"name": node}});
        Self {
            pods,
            node: Object::new(node).expect("the node has a type"),
        }
    }
}

impl ProgramMessage {
    /// Creates the message of an invented program.
    pub fn invented(text: &str) -> Self {
        Self(text.to_owned())
    }
}
