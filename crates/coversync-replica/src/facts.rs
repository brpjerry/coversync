//! Facts: what the device did, sent to the server in batches and kept here
//! until it confirms them. What never gets there is lost with the sync: the
//! next plan repeats a put, and an unsent move or delete has the next sync
//! check the folder ([`Facts::check_owed`]).

use std::sync::{Mutex, MutexGuard};

use coversync_protocol::{Fact, Failure};

/// Most facts in one batch.
const BATCH: usize = 5000;

#[derive(Default)]
pub(crate) struct Facts(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// Facts not yet confirmed, in the order they happened.
    unconfirmed: Vec<Fact>,
    failed: Vec<Failure>,
}

/// A batch being sent: confirmed with [`Facts::confirmed`].
pub(crate) struct Batch {
    pub done: Vec<Fact>,
    pub failed: Vec<Failure>,
}

impl Facts {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Facts done and not yet confirmed.
    pub(crate) fn unconfirmed(&self) -> usize {
        self.lock().unconfirmed.len()
    }

    /// Whether the server may not know of a move or a delete. Repeating a
    /// move isn't always safe: another file may be where it began by now. And
    /// a file the server still counts on wouldn't come back, should the
    /// Library want it there again.
    pub(crate) fn check_owed(&self) -> bool {
        let i = self.lock();
        i.unconfirmed.iter().any(|f| !matches!(f, Fact::Put { .. }))
    }

    /// Something done: sent with the next batch.
    pub(crate) fn done(&self, fact: Fact) {
        self.lock().unconfirmed.push(fact);
    }

    pub(crate) fn failed(&self, failure: Failure) {
        self.lock().failed.push(failure);
    }

    /// The next batch: the oldest unconfirmed facts, and the failures.
    pub(crate) fn batch(&self) -> Batch {
        let mut i = self.lock();
        let n = i.unconfirmed.len().min(BATCH);
        Batch {
            done: i.unconfirmed[..n].to_vec(),
            failed: std::mem::take(&mut i.failed),
        }
    }

    /// The server took the batch's `n` facts.
    pub(crate) fn confirmed(&self, n: usize) {
        // Facts are only added at the end, so the batch is the start.
        self.lock().unconfirmed.drain(..n);
    }

    /// The batch didn't reach the server: its failures go with the next.
    pub(crate) fn unsent(&self, mut failed: Vec<Failure>) {
        let mut i = self.lock();
        failed.append(&mut i.failed);
        i.failed = failed;
    }
}
