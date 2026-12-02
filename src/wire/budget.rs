use std::sync::atomic::{AtomicUsize, Ordering};

use super::error::WireError;

/// Stack-owned, message-scoped allocation budget.
///
/// The budget uses atomics so a future can keep its `&mut WireReader` borrow
/// while the caller charges the heap allocation that will hold that future.
/// Decoding itself is single-task; relaxed ordering is sufficient. The budget
/// itself is borrowed from the message frame, so creating a reader does not
/// allocate a separate budget object.
#[derive(Debug)]
pub(crate) struct AllocationBudget {
    limit: usize,
    used: AtomicUsize,
}

impl AllocationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            used: AtomicUsize::new(0),
        }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.used.load(Ordering::Relaxed))
    }

    pub(crate) fn reserve(&self, bytes: usize) -> Result<(), WireError> {
        let limit = self.limit;
        let mut current = self.used.load(Ordering::Relaxed);
        loop {
            let total = current
                .checked_add(bytes)
                .ok_or(WireError::AllocationLimitExceeded { limit })?;
            if total > limit {
                return Err(WireError::AllocationLimitExceeded { limit });
            }
            match self.used.compare_exchange_weak(
                current,
                total,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => current = actual,
            }
        }
    }
}
