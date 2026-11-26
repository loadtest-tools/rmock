// SPDX-License-Identifier: Apache-2.0

//! Bounded webhook scheduler.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

/// Bounded scheduler used for asynchronous webhook delivery.
///
/// The permit is acquired before a task is spawned, so the number of pending
/// and in-flight webhooks is bounded by `threadpool_size`. When the bound is
/// reached callers receive `None` and can emit a backpressure error instead of
/// growing an unbounded queue.
pub struct WebhookRuntime {
    permits: Arc<Semaphore>,
    shutdown_tx: watch::Sender<bool>,
    shutdown: AtomicBool,
}

impl WebhookRuntime {
    /// Creates a runtime with the supplied concurrency bound.
    pub fn new(threadpool_size: usize) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            permits: Arc::new(Semaphore::new(threadpool_size.max(1))),
            shutdown_tx,
            shutdown: AtomicBool::new(false),
        }
    }

    /// Tries to reserve a slot for a pending webhook.
    pub fn try_reserve(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.permits).try_acquire_owned().ok()
    }

    /// Returns true when shutdown has been requested.
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Subscribes to shutdown notifications.
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Requests shutdown. Idempotent.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
    }

    /// Spawns a task when a Tokio runtime is available.
    pub fn spawn<F>(&self, future: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("no Tokio runtime available to dispatch a webhook");
            return false;
        };
        handle.spawn(future);
        true
    }

    /// Waits for the shutdown signal to change.
    pub async fn cancelled(receiver: &mut watch::Receiver<bool>) {
        loop {
            if *receiver.borrow() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

impl std::fmt::Debug for WebhookRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebhookRuntime")
            .field("available_permits", &self.permits.available_permits())
            .field("shutdown", &self.is_shutdown())
            .finish()
    }
}
