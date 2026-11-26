//! Whether the pipeline still runs (P17, H9 of the review). The join,
//! builder and sender each hold a [`TaskGuard`]; one that ends, returns or
//! panics, marks the bridge down. A bridge that is down answers 503 on
//! `/live` and `/ready`, and the binary exits so its supervisor restarts
//! it: streams it admitted would otherwise wait for an ack that no task
//! will send.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// The pipeline's health, shared by its tasks and the admin listener.
#[derive(Debug, Clone, Default)]
pub struct Health {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    down: AtomicBool,
    changed: Notify,
}

impl Health {
    /// A guard for one task: dropping it marks the pipeline down.
    #[must_use]
    pub fn guard(&self, task: &'static str) -> TaskGuard {
        TaskGuard {
            health: self.clone(),
            task,
        }
    }

    /// Whether every task still runs.
    #[must_use]
    pub fn is_up(&self) -> bool {
        !self.inner.down.load(Ordering::Acquire)
    }

    /// Resolves once a task has stopped.
    pub async fn stopped(&self) {
        loop {
            let changed = self.inner.changed.notified();
            if !self.is_up() {
                return;
            }
            changed.await;
        }
    }

    fn mark_down(&self) {
        self.inner.down.store(true, Ordering::Release);
        self.inner.changed.notify_waiters();
    }
}

/// Held by a pipeline task for as long as it runs.
#[derive(Debug)]
pub struct TaskGuard {
    health: Health,
    task: &'static str,
}

impl TaskGuard {
    /// The task this guard watches.
    #[must_use]
    pub fn task(&self) -> &'static str {
        self.task
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.health.mark_down();
    }
}

/// Run `task` while holding `guard`, so the pipeline is marked down when
/// it returns, panics or is aborted.
pub async fn guarded<F: Future<Output = ()>>(guard: TaskGuard, task: F) {
    task.await;
    eprintln!("tpx-bridge: the {} task stopped", guard.task());
    drop(guard);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_task_that_returns_or_panics_marks_the_pipeline_down() {
        let h = Health::default();
        assert!(h.is_up());
        let returns = tokio::spawn(guarded(h.guard("join"), async {}));
        returns.await.unwrap();
        assert!(!h.is_up());
        h.stopped().await;

        let h = Health::default();
        let waiting = tokio::spawn({
            let h = h.clone();
            async move { h.stopped().await }
        });
        let panics = tokio::spawn(guarded(h.guard("sender"), async { panic!("boom") }));
        assert!(panics.await.is_err());
        waiting.await.unwrap();
        assert!(!h.is_up());
    }

    #[tokio::test]
    async fn an_aborted_task_marks_it_down_and_a_running_one_does_not() {
        let h = Health::default();
        let t = tokio::spawn(guarded(h.guard("builder"), std::future::pending()));
        tokio::task::yield_now().await;
        assert!(h.is_up());
        t.abort();
        let _ = t.await;
        assert!(!h.is_up());
    }
}
