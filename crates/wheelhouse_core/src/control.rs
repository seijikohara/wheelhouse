//! Cancels operations.

use std::cell::Cell;

use tokio_util::sync::CancellationToken;

use crate::Error;

tokio::task_local! {
    /// Whether the present operation sent a change.
    static HAS_SENT_CHANGE: Cell<bool>;
}

/// Records that the present operation sends a change. A cancellation cannot take it
/// back.
pub(crate) fn record_change() {
    // Nobody can cancel a stream, so it has no record.
    let _ = HAS_SENT_CHANGE.try_with(|has_sent| has_sent.set(true));
}

/// Cancels an operation. All clones of a value cancel the same operation.
#[derive(Clone, Debug, Default)]
pub struct Control {
    token: CancellationToken,
}

impl Control {
    /// Ends the operation as soon as possible. If the operation sent a change before, its
    /// result is [`Error::Unconfirmed`], because the change can be in effect.
    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// Returns whether [`Self::cancel`] was called.
    pub fn is_canceled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Waits for a call of [`Self::cancel`].
    pub(crate) async fn canceled(&self) {
        self.token.cancelled().await;
    }

    /// Waits for `work`, but ends it after a call of [`Self::cancel`].
    pub(crate) async fn limit<T>(
        &self,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let work = async {
            tokio::select! {
                biased;
                () = self.token.cancelled() => Err(match HAS_SENT_CHANGE.with(Cell::get) {
                    true => Error::Unconfirmed(Box::new(Error::Canceled)),
                    false => Error::Canceled,
                }),
                result = work => result,
            }
        };
        HAS_SENT_CHANGE.scope(Cell::new(false), work).await
    }
}
