use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::error::WireError;

/// Message-scoped allocation budget shared with boxed decode futures.
///
/// The budget uses atomics so a future can keep its `&mut WireReader` borrow
/// while the caller charges the heap allocation that will hold that future.
/// Decoding itself is single-task; relaxed ordering is sufficient.
#[derive(Clone, Debug)]
pub(crate) struct AllocationBudget {
    inner: Arc<BudgetInner>,
}

#[derive(Debug)]
struct BudgetInner {
    limit: usize,
    used: AtomicUsize,
}

impl AllocationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            inner: Arc::new(BudgetInner {
                limit,
                used: AtomicUsize::new(0),
            }),
        }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.inner
            .limit
            .saturating_sub(self.inner.used.load(Ordering::Relaxed))
    }

    pub(crate) fn reserve(&self, bytes: usize) -> Result<(), WireError> {
        let limit = self.inner.limit;
        let mut current = self.inner.used.load(Ordering::Relaxed);
        loop {
            let total = current
                .checked_add(bytes)
                .ok_or(WireError::AllocationLimitExceeded { limit })?;
            if total > limit {
                return Err(WireError::AllocationLimitExceeded { limit });
            }
            match self.inner.used.compare_exchange_weak(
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
