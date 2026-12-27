//! Facts: what the device did, sent to the server in batches and kept here
//! until it confirms them. What never gets there is lost with the sync: the
//! next plan repeats a put, and where that won't do, the next sync checks the
//! folder ([`Facts::check_owed`]).

use std::sync::{Mutex, MutexGuard};

use coversync_protocol::{Fact, Failure};

/// Most facts in one batch.
const BATCH: usize = 5000;
/// The room to leave for what a cut sync was still downloading, which the
/// next plan may put first, and for the server's reserve.
const ROOM: u64 = 1 << 30;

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

    /// Whether what the server may not know of needs a look at the folder,
    /// with `free` bytes left there. Repeating a move isn't always safe:
    /// another file may be where it began by now. A deleted file that the
    /// server still counts on wouldn't come back, should the Library want it
    /// there again. And files put in place need room to be put there again:
    /// with too little, the server would call the device full for good.
    pub(crate) fn check_owed(&self, free: Option<u64>) -> bool {
        let mut again = 0;
        for fact in &self.lock().unconfirmed {
            match fact {
                Fact::Put { size, .. } => again += size,
                _ => return true,
            }
        }
        again > 0 && free.is_some_and(|free| free < again.saturating_add(ROOM))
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

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn whats_unsent_has_the_folder_checked_where_repeating_it_wont_do() {
        let hash = "0f".repeat(32);
        let path = "A/1.flac".to_string();
        let put = Fact::Put {
            path: path.clone(),
            hash: hash.clone(),
            size: 1_000,
        };
        let facts = Facts::default();
        assert!(!facts.check_owed(Some(0)));
        // A put is downloaded again, if there's room for that.
        facts.done(put);
        assert!(!facts.check_owed(Some(ROOM + 1_000)));
        assert!(!facts.check_owed(None));
        assert!(facts.check_owed(Some(ROOM + 999)));
        // The server knows of it: nothing to check.
        facts.confirmed(1);
        assert!(!facts.check_owed(Some(0)));
        let delete = Fact::Delete {
            path: path.clone(),
            hash: Some(hash.clone()),
        };
        let from = "A/0.flac".to_string();
        for fact in [delete, Fact::Move { from, path, hash }] {
            let facts = Facts::default();
            facts.done(fact);
            assert!(facts.check_owed(None));
        }
    }
}
