//! The places a listener open to the network gives: a connection takes one
//! and holds it until it ends.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Connections a listener serves at once.
pub(crate) const MAX_CONNECTIONS: usize = 32;

#[derive(Default)]
pub(crate) struct Places {
    taken: Arc<AtomicUsize>,
}

/// One place, given back when dropped.
pub(crate) struct Place(Arc<AtomicUsize>);

impl Places {
    /// A free place, or None when all are taken.
    pub(crate) fn take(&self) -> Option<Place> {
        // Counted first: the place is given back at once when it was one too many.
        let taken = self.taken.fetch_add(1, Ordering::SeqCst);
        let place = Place(self.taken.clone());
        (taken < MAX_CONNECTIONS).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
