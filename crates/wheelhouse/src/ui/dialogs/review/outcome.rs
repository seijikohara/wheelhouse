//! The results of a change for each of its objects.

use wheelhouse_core::{Changed, Error};

/// The results of an operation for all changes of a proposal.
pub(super) struct Outcome<T> {
    /// The results of the successful changes in their order.
    pub results: Vec<T>,
    /// The positions of the changes that are left.
    pub left: Vec<usize>,
    /// The positions of the changes that failed, with the reasons.
    pub errors: Vec<(usize, Error)>,
}

impl<T> Default for Outcome<T> {
    fn default() -> Self {
        Self {
            results: Vec::new(),
            left: Vec::new(),
            errors: Vec::new(),
        }
    }
}

impl Outcome<Vec<Changed>> {
    /// Returns the result of work that has only one part.
    pub fn of(result: Result<(), Error>) -> Self {
        match result {
            Ok(()) => Self::default(),
            Err(error) => Self {
                left: vec![0],
                errors: vec![(0, error)],
                ..Self::default()
            },
        }
    }
}

/// Explains why some objects did not change.
pub(super) struct Failure {
    /// The number of the changed objects.
    pub done: usize,
    /// The number of all objects of the original proposal.
    pub total: usize,
    /// The names of the objects that failed, with the reasons.
    pub errors: Vec<(String, Error)>,
}

impl Failure {
    /// Returns the number of the changed objects in words, if the change has several
    /// objects.
    pub fn progress(&self) -> Option<String> {
        (self.total > 1).then(|| format!("{} of {} objects changed", self.done, self.total))
    }
}

/// Performs an operation for each change. A failure does not affect the other objects,
/// unless all of them would fail for the same reason.
pub(super) fn perform_each<C, T>(
    changes: &[C],
    perform: impl Fn(&C) -> Result<T, Error>,
) -> Outcome<T> {
    let mut outcome = Outcome::default();
    for (index, change) in changes.iter().enumerate() {
        match perform(change) {
            Ok(result) => outcome.results.push(result),
            Err(error) => {
                let is_end = affects_all(&error);
                outcome.left.push(index);
                outcome.errors.push((index, error));
                if is_end {
                    outcome.left.extend(index + 1..changes.len());
                    break;
                }
            }
        }
    }
    outcome
}

/// Returns whether the change can be in effect despite the error.
pub(super) fn is_unconfirmed(error: &Error) -> bool {
    match error {
        Error::Partial { error, .. } => is_unconfirmed(error),
        error => matches!(error, Error::Unconfirmed(_)),
    }
}

/// Returns the number of the objects of a change that can be different after an error.
pub(super) fn possible_changes(error: &Error) -> usize {
    match error {
        Error::Partial { done, error, .. } => done + possible_changes(error),
        Error::Unconfirmed(_) => 1,
        _ => 0,
    }
}

/// Returns whether an error has nothing to do with the object of the change.
fn affects_all(error: &Error) -> bool {
    match error {
        Error::Partial { error, .. } => affects_all(error),
        error => matches!(
            error,
            Error::Canceled
                | Error::Unconfirmed(_)
                | Error::Protected(_)
                | Error::ServerChanged { .. }
                | Error::Unauthorized
                | Error::Unreachable { .. }
                | Error::ProviderBusy { .. }
                | Error::ProviderFailed { .. }
                | Error::Certificate { .. }
                | Error::TimedOut(_)
                | Error::NoProgram { .. }
                | Error::Authentication { .. }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_common_reason_ends_the_work() {
        let run = |error: Error| {
            let outcome = perform_each(&[0, 1, 2], |change| match change {
                1 => Err(error.clone()),
                _ => Ok(()),
            });
            outcome.left
        };
        assert_eq!(run(Error::Invalid(String::new())), [1]);
        assert_eq!(run(Error::NotFound(String::new())), [1]);
        assert_eq!(run(Error::Outdated(String::new())), [1]);
        assert_eq!(run(Error::Canceled), [1, 2]);
        // The user must know the state of the object first.
        let lost = Error::Invalid(String::new());
        assert_eq!(run(Error::Unconfirmed(Box::new(lost))), [1, 2]);
        assert_eq!(run(Error::Protected(String::new())), [1, 2]);
        let moved = Error::ServerChanged {
            context: String::new(),
            server: String::new(),
        };
        assert_eq!(run(moved), [1, 2]);
        let busy = Error::ProviderBusy {
            provider: String::new(),
            pause: None,
        };
        assert_eq!(run(busy), [1, 2]);
        let failed = Error::ProviderFailed {
            provider: String::new(),
            code: 503,
            pause: None,
        };
        assert_eq!(run(failed), [1, 2]);
    }

    #[test]
    fn a_part_without_an_answer_makes_the_result_unknown() {
        let partial = |error: Error| Error::Partial {
            done: 1,
            total: 3,
            error: Box::new(error),
        };
        let lost = Error::Unconfirmed(Box::new(Error::Canceled));
        assert!(is_unconfirmed(&lost) && is_unconfirmed(&partial(lost.clone())));
        assert!(!is_unconfirmed(&partial(Error::Canceled)));
        assert_eq!(possible_changes(&lost), 1);
        assert_eq!(possible_changes(&partial(lost)), 2);
        assert_eq!(possible_changes(&partial(Error::Canceled)), 1);
        assert_eq!(possible_changes(&Error::Canceled), 0);
    }
}
