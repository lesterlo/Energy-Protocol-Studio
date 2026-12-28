use super::{Entry, Request};
use std::{collections::VecDeque, ops::Range, sync::Arc};

pub(super) struct History<T = Entry> {
    pub entries: VecDeque<Arc<T>>,
    // A separate reference keeps the pinned exchange stable even after ring eviction.
    pinned: Option<Arc<T>>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            pinned: None,
        }
    }
}

impl<T> History<T> {
    pub fn push(&mut self, entry: Arc<T>) {
        if self.entries.len() == 500 {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }
    pub fn follow(&self) -> bool {
        self.pinned.is_none()
    }
    pub fn current(&self) -> Option<&Arc<T>> {
        self.pinned.as_ref().or_else(|| self.entries.back())
    }
    pub fn select(&mut self, entry: Option<Arc<T>>) {
        self.pinned = entry;
    }
}

impl Entry {
    pub fn raw(&self, tx: bool) -> &[u8] {
        if tx {
            &self.exchange.tx
        } else {
            &self.exchange.rx
        }
    }

    pub fn payload(&self, tx: bool) -> Option<Range<usize>> {
        if !tx {
            return self.exchange.data_range();
        }
        let fc = if self.tcp { 7 } else { 1 };
        let end = self
            .exchange
            .tx
            .len()
            .checked_sub(if self.tcp { 0 } else { 2 })?;
        let extra = match self.exchange.request {
            Request::Write { fc: 15 | 16, .. } => 5,
            _ => 0,
        };
        let start = fc + 1 + extra;
        (start <= end).then_some(start..end)
    }

    pub fn address(&self, tx: bool, offset: usize) -> Option<String> {
        let start = self.payload(tx)?.start;
        let (fc, address) = match &self.exchange.request {
            Request::Read { fc, address, .. } if !tx => (*fc, *address),
            Request::Write {
                fc: 15 | 16,
                address,
                ..
            } if tx => (self.exchange.request.function(), *address),
            _ => return None,
        };
        if offset >= self.payload(tx)?.end {
            return None;
        }
        let index = offset.checked_sub(start)?;
        let base = usize::from(address);
        Some(if matches!(fc, 1 | 2 | 15) {
            format!("Bits from {}", base + 8 * index)
        } else {
            format!(
                "Register {} · {}",
                base + index / 2,
                if index.is_multiple_of(2) {
                    "high"
                } else {
                    "low"
                }
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_exchange_survives_eviction() {
        let mut log = History::default();
        log.push(Arc::new(0));
        log.select(log.current().cloned());
        for id in 1..=502 {
            log.push(Arc::new(id));
        }
        assert_eq!(log.entries.len(), 500);
        assert_eq!(log.entries.front().map(Arc::as_ref), Some(&3));
        assert_eq!(log.current().map(Arc::as_ref), Some(&0));
        log.select(None);
        assert_eq!(log.current().map(Arc::as_ref), Some(&502));
    }
}
