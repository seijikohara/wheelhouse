//! Keeps the objects of a watch in order.

use std::sync::Arc;

use crate::{
    Error,
    object::Object,
    resource::ObjectKey,
    table::{Column, Row},
};

/// A value with the name of an object.
pub trait Keyed {
    /// Returns the name and the namespace.
    fn key(&self) -> &ObjectKey;
}

impl Keyed for Row {
    fn key(&self) -> &ObjectKey {
        &self.key
    }
}

impl Keyed for Object {
    fn key(&self) -> &ObjectKey {
        Self::key(self)
    }
}

/// The state of a watch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchState {
    /// The first objects arrive.
    Loading,
    /// All objects are present, and their changes arrive.
    Live,
    /// The connection is interrupted. The objects are as old as the last contact.
    /// The watch connects again without a call.
    Interrupted(Error),
}

/// The changes since the previous update.
#[derive(Clone, Debug, PartialEq)]
pub struct Update<T> {
    /// The columns of the table, if they are new. Objects have no columns.
    pub columns: Option<Arc<[Column]>>,
    /// The objects that are new or different.
    pub changed: Vec<Arc<T>>,
    /// The objects that no longer exist.
    pub removed: Vec<ObjectKey>,
    /// The state of the watch.
    pub state: WatchState,
}

/// All objects of a watch, sorted by the namespace and the name.
#[derive(Clone, Debug, PartialEq)]
pub struct Collection<T> {
    columns: Arc<[Column]>,
    items: Vec<Arc<T>>,
    state: WatchState,
}

impl<T> Default for Collection<T> {
    fn default() -> Self {
        Self {
            columns: Arc::new([]),
            items: Vec::new(),
            state: WatchState::Loading,
        }
    }
}

impl<T: Keyed> Collection<T> {
    /// Adds the changes of an update.
    pub fn apply(&mut self, update: Update<T>) {
        if let Some(columns) = update.columns {
            self.columns = columns;
        }
        for key in &update.removed {
            if let Ok(index) = self.position(key) {
                self.items.remove(index);
            }
        }
        for item in update.changed {
            match self.position(item.key()) {
                Ok(index) => self.items[index] = item,
                Err(index) => self.items.insert(index, item),
            }
        }
        self.state = update.state;
    }

    /// Returns the columns of a table.
    pub fn columns(&self) -> &Arc<[Column]> {
        &self.columns
    }

    /// Returns the objects.
    pub fn items(&self) -> &[Arc<T>] {
        &self.items
    }

    /// Returns the state of the watch.
    pub fn state(&self) -> &WatchState {
        &self.state
    }

    /// Finds an object.
    pub fn get(&self, key: &ObjectKey) -> Option<&Arc<T>> {
        self.position(key).ok().map(|index| &self.items[index])
    }

    /// Returns the objects with a name that contains all words of `filter`. The
    /// letter case has no meaning.
    pub fn matching(&self, filter: &str) -> Vec<Arc<T>> {
        let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
        let is_match = |item: &&Arc<T>| {
            let name = item.key().name.to_lowercase();
            words.iter().all(|word| name.contains(word))
        };
        self.items.iter().filter(is_match).cloned().collect()
    }

    fn position(&self, key: &ObjectKey) -> Result<usize, usize> {
        // The objects often arrive in order. Then the end is the right place.
        if self.items.last().is_some_and(|last| last.key() < key) {
            return Err(self.items.len());
        }
        self.items.binary_search_by(|item| item.key().cmp(key))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(namespace: &str, name: &str) -> Arc<Object> {
        let content = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"namespace": namespace, "name": name},
        });
        Arc::new(Object::new(content).unwrap())
    }

    fn update(changed: Vec<Arc<Object>>, removed: Vec<ObjectKey>) -> Update<Object> {
        Update {
            columns: None,
            changed,
            removed,
            state: WatchState::Live,
        }
    }

    fn names(collection: &Collection<Object>) -> Vec<&str> {
        collection.items().iter().map(|item| item.name()).collect()
    }

    #[test]
    fn the_objects_stay_in_order() {
        let mut collection = Collection::default();
        assert_eq!(collection.state(), &WatchState::Loading);
        let all = vec![
            object("b", "1"),
            object("a", "2"),
            object("a", "1"),
            object("c", "0"),
        ];
        let key = all[1].key().clone();
        collection.apply(update(all, Vec::new()));
        assert_eq!(names(&collection), ["1", "2", "1", "0"]);
        // An unknown name has no effect.
        collection.apply(update(
            vec![object("a", "1")],
            vec![key.clone(), key.clone()],
        ));
        assert_eq!(names(&collection), ["1", "1", "0"]);
        assert!(collection.get(&key).is_none());
        assert_eq!(collection.state(), &WatchState::Live);
    }

    #[test]
    fn a_filter_contains_words() {
        let mut collection = Collection::default();
        let all = ["payments-api", "payments-worker", "Shop"].map(|name| object("a", name));
        collection.apply(update(all.to_vec(), Vec::new()));
        assert_eq!(collection.matching("").len(), 3);
        assert_eq!(collection.matching("API pay").len(), 1);
        assert_eq!(collection.matching("shop")[0].name(), "Shop");
        assert_eq!(collection.matching("missing").len(), 0);
    }
}
