//! Optional observation and cooperative cancellation for one dependency operation.

use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::{OhpmError, Result};

/// A stage can recur, for example when two downloads finish at different times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallStage {
    Resolving,
    Fetching,
    Verifying,
    Linking,
    Persisting,
}

/// Outcome of a dependency operation, including failures before resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStatus {
    Completed,
    Cancelled,
    Failed,
}

/// Effects so far, including work left in place after cancellation or failure.
/// Counts refer to successful operations and can include existing store entries.
/// Hooks and partial store/link work may have other side effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstallChanges {
    pub hooks_started: usize,
    pub cache_entries_saved: usize,
    pub store_started: bool,
    pub packages_installed: usize,
    pub linking_started: bool,
    pub modules_linked: usize,
    pub record_written: bool,
    pub manifests_written: usize,
    pub lockfiles_written: usize,
}

/// Events never include package strings, URLs, credentials, or server errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallEvent {
    /// Linking counts completed modules. Other stages are indeterminate.
    Stage {
        stage: InstallStage,
        completed: usize,
        total: Option<usize>,
    },
    /// Last event, delivered once after the pipeline releases its lock.
    Finished {
        status: InstallStatus,
        changes: InstallChanges,
    },
}

/// Create one control per operation. Clones share cancellation, which is sticky.
/// Keep awaiting the operation after calling cancel so running writes can finish.
#[derive(Clone)]
pub struct InstallControl {
    cancelled: watch::Sender<bool>,
    listener: Option<Arc<dyn Fn(InstallEvent) + Send + Sync>>,
}

impl Default for InstallControl {
    fn default() -> Self {
        Self {
            cancelled: watch::channel(false).0,
            listener: None,
        }
    }
}

impl InstallControl {
    /// Callbacks run synchronously and serially. Keep them short or forward to a channel.
    pub fn with_listener(
        mut self,
        listener: impl Fn(InstallEvent) + Send + Sync + 'static,
    ) -> Self {
        self.listener = Some(Arc::new(listener));
        self
    }

    /// Request a stop at the next safe boundary. Final metadata writes finish as a unit.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    pub(super) async fn observe<T, F: Future<Output = Result<T>>>(
        &self,
        operation: impl FnOnce(Progress) -> F,
    ) -> Result<T> {
        let progress = Progress(Some(Arc::new(Shared {
            control: self.clone(),
            changes: Mutex::new(Some(InstallChanges::default())),
        })));
        let guard = Finish(progress.clone());
        let result = match progress.check() {
            Ok(()) => operation(progress).await,
            Err(e) => Err(e),
        };
        guard.0.finish(match &result {
            Ok(_) => InstallStatus::Completed,
            Err(e) if e.code == CANCELLED => InstallStatus::Cancelled,
            Err(_) => InstallStatus::Failed,
        });
        result
    }
}

const CANCELLED: &str = "InstallCancelled";

fn cancelled() -> OhpmError {
    OhpmError::new(CANCELLED, "Dependency operation cancelled")
}

struct Shared {
    control: InstallControl,
    // Taking the snapshot closes the event stream, including for late workers.
    changes: Mutex<Option<InstallChanges>>,
}

#[derive(Clone, Default)]
pub(super) struct Progress(Option<Arc<Shared>>);

struct Finish(Progress);

impl Drop for Finish {
    fn drop(&mut self) {
        // A caller can also drop the operation future before it returns.
        self.0.finish(InstallStatus::Cancelled);
    }
}

impl Progress {
    fn finish(&self, status: InstallStatus) {
        if let Some(shared) = &self.0 {
            let mut state = shared.changes.lock().unwrap_or_else(|e| e.into_inner());
            if let (Some(changes), Some(listener)) = (state.take(), &shared.control.listener) {
                listener(InstallEvent::Finished { status, changes });
            }
        }
    }

    pub(super) fn change(&self, update: impl FnOnce(&mut InstallChanges)) {
        if let Some(shared) = &self.0 {
            if let Some(changes) = shared.changes.lock().unwrap().as_mut() {
                update(changes);
            }
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        if self
            .0
            .as_ref()
            .is_some_and(|s| *s.control.cancelled.borrow())
        {
            return Err(cancelled());
        }
        Ok(())
    }

    pub(super) fn stage(&self, stage: InstallStage) -> Result<()> {
        self.report(stage, 0, None)
    }

    pub(super) fn report(
        &self,
        stage: InstallStage,
        completed: usize,
        total: Option<usize>,
    ) -> Result<()> {
        if let Some(shared) = &self.0 {
            let state = shared.changes.lock().unwrap();
            self.check()?;
            if state.is_none() {
                return Err(cancelled());
            }
            if let Some(listener) = &shared.control.listener {
                listener(InstallEvent::Stage {
                    stage,
                    completed,
                    total,
                });
            }
        }
        self.check()
    }

    /// Use only for cancel-safe waits, never to detach a blocking filesystem task.
    pub(super) async fn interruptible<T>(
        &self,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let Some(shared) = &self.0 else {
            return work.await;
        };
        let mut signal = shared.control.cancelled.subscribe();
        tokio::select! {
            biased;
            _ = signal.wait_for(|v| *v) => Err(cancelled()),
            result = work => result,
        }
    }
}
