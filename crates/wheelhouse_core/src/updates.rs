//! Delivers changes to the app at a limited rate.

use std::{
    fmt,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{Stream, task::AtomicWaker};
use tokio::{
    sync::{Notify, mpsc},
    time::sleep,
};

use crate::engine::Session;

/// The shortest time between two updates. The screen shows about six frames in
/// this time.
const UPDATE_INTERVAL: Duration = Duration::from_millis(100);

/// A stream of updates. The memory does not grow while the app does not read: the
/// changes of objects merge, and the source of a text waits. The work behind the
/// stream ends when the app drops the stream.
pub struct Updates<T> {
    source: Arc<dyn Source<T>>,
    _session: Option<Session>,
}

impl<T> fmt::Debug for Updates<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Updates").finish_non_exhaustive()
    }
}

impl<T> Stream for Updates<T> {
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        self.source.poll(context)
    }
}

trait Source<T>: Send + Sync {
    fn poll(&self, context: &mut Context<'_>) -> Poll<Option<T>>;
}

/// Values that must arrive one by one. The sender waits while the queue is full.
struct Queue<T>(Mutex<mpsc::Receiver<T>>);

impl<T: Send> Source<T> for Queue<T> {
    fn poll(&self, context: &mut Context<'_>) -> Poll<Option<T>> {
        // No code panics while it holds the lock.
        let mut receiver = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        receiver.poll_recv(context)
    }
}

impl<T: Send + 'static> Updates<T> {
    /// Creates a stream of values that must arrive one by one.
    pub(crate) fn queue(receiver: mpsc::Receiver<T>, session: Session) -> Self {
        Self {
            source: Arc::new(Queue(Mutex::new(receiver))),
            _session: Some(session),
        }
    }
}

/// Changes that wait for the app.
pub(crate) trait Pending: Send + 'static {
    /// The merged changes.
    type Update;

    /// Returns all waiting changes. Returns `None` if there are none.
    fn take(&mut self) -> Option<Self::Update>;
}

struct Shared<P> {
    slot: Mutex<Slot<P>>,
    waker: AtomicWaker,
    has_changes: Notify,
}

struct Slot<P> {
    pending: P,
    /// Whether the app can take the changes now.
    is_due: bool,
    is_closed: bool,
}

impl<P> Shared<P> {
    fn slot(&self) -> MutexGuard<'_, Slot<P>> {
        // No code panics while it holds the lock.
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<P: Pending> Source<P::Update> for Shared<P> {
    fn poll(&self, context: &mut Context<'_>) -> Poll<Option<P::Update>> {
        // The registration must come first. Otherwise a wake-up can get lost.
        self.waker.register(context.waker());
        let mut slot = self.slot();
        if (slot.is_due || slot.is_closed)
            && let Some(update) = slot.pending.take()
        {
            slot.is_due = false;
            return Poll::Ready(Some(update));
        }
        if slot.is_closed {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

/// Adds changes for the app. The stream ends after the last sender is gone.
pub(crate) struct Sender<P: Pending> {
    shared: Arc<Shared<P>>,
}

impl<P: Pending> Sender<P> {
    /// Changes the waiting changes.
    pub fn update<T>(&self, change: impl FnOnce(&mut P) -> T) -> T {
        let result = change(&mut self.shared.slot().pending);
        self.shared.has_changes.notify_one();
        result
    }

    /// Releases the changes at the limited rate. The function never ends.
    pub async fn pace(&self) {
        loop {
            self.shared.has_changes.notified().await;
            self.shared.slot().is_due = true;
            self.shared.waker.wake();
            sleep(UPDATE_INTERVAL).await;
        }
    }
}

impl<P: Pending> Drop for Sender<P> {
    fn drop(&mut self) {
        self.shared.slot().is_closed = true;
        self.shared.waker.wake();
    }
}

/// A stream without its session.
pub(crate) struct Receiver<P: Pending>(Arc<Shared<P>>);

impl<P: Pending> Receiver<P> {
    /// Ties the work to the stream.
    pub fn with_session(self, session: impl Into<Option<Session>>) -> Updates<P::Update> {
        Updates {
            source: self.0,
            _session: session.into(),
        }
    }
}

/// Creates the two ends of a stream.
pub(crate) fn channel<P: Pending>(pending: P) -> (Sender<P>, Receiver<P>) {
    let shared = Arc::new(Shared {
        slot: Mutex::new(Slot {
            pending,
            is_due: false,
            is_closed: false,
        }),
        waker: AtomicWaker::new(),
        has_changes: Notify::new(),
    });
    let sender = Sender {
        shared: shared.clone(),
    };
    (sender, Receiver(shared))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use futures_util::StreamExt as _;

    use super::*;

    #[derive(Default)]
    struct Sum(Option<u32>);

    impl Pending for Sum {
        type Update = u32;

        fn take(&mut self) -> Option<u32> {
            self.0.take()
        }
    }

    fn add(sender: &Sender<Sum>, value: u32) {
        sender.update(|sum| sum.0 = Some(sum.0.unwrap_or_default() + value));
    }

    #[tokio::test]
    async fn changes_merge_until_the_app_reads() {
        let (sender, receiver) = channel(Sum::default());
        let mut updates = receiver.with_session(None);
        let sender = Arc::new(sender);
        let pace = tokio::spawn({
            let sender = sender.clone();
            async move { sender.pace().await }
        });
        add(&sender, 1);
        assert_eq!(updates.next().await, Some(1));
        let start = Instant::now();
        for _ in 0..1000 {
            add(&sender, 1);
        }
        assert_eq!(updates.next().await, Some(1000));
        assert!(start.elapsed() >= UPDATE_INTERVAL / 2);
        // The rest arrives even if the sender ends before the next release.
        add(&sender, 7);
        pace.abort();
        let _ = pace.await;
        drop(sender);
        assert_eq!(updates.next().await, Some(7));
        assert_eq!(updates.next().await, None);
    }
}
