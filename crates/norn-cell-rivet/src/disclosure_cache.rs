use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use crate::disclosure_reuse::{Stamp, reusable};

struct Held<T> {
    stamp: Stamp,
    bytes: usize,
    value: Arc<T>,
}

pub(crate) struct DisclosureCache<T> {
    held: Mutex<Vec<Held<T>>>,
    max_bytes: usize,
}

impl<T> fmt::Debug for DisclosureCache<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisclosureCache")
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl<T> DisclosureCache<T> {
    pub(crate) const fn new(max_bytes: usize) -> Self {
        Self {
            held: Mutex::new(Vec::new()),
            max_bytes,
        }
    }

    pub(crate) fn get(&self, now: Stamp) -> Option<Arc<T>> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let found = held.iter().position(|entry| reusable(entry.stamp, now))?;
        let entry = held.remove(found);
        let value = Arc::clone(&entry.value);
        held.push(entry);
        Some(value)
    }

    pub(crate) fn insert(&self, stamp: Stamp, bytes: usize, value: &Arc<T>) {
        if !reusable(stamp, stamp) || bytes > self.max_bytes {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|entry| entry.stamp.manifest == stamp.manifest && entry.stamp != stamp);
        held.push(Held {
            stamp,
            bytes,
            value: Arc::clone(value),
        });
        let mut total = held
            .iter()
            .fold(0_usize, |sum, entry| sum.saturating_add(entry.bytes));
        while total > self.max_bytes && !held.is_empty() {
            total = total.saturating_sub(held.remove(0).bytes);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Arc, DisclosureCache, Stamp};
    use crate::disclosure_reuse::Digest;

    const fn stamp(scope: u128, manifest: u128, authority: Option<u128>) -> Stamp {
        const fn digest(low: u128) -> Digest {
            Digest { high: 7, low }
        }
        Stamp {
            scope: digest(scope),
            manifest: digest(manifest),
            authority: match authority {
                Some(low) => Some(digest(low)),
                None => None,
            },
        }
    }

    pub(crate) fn only_the_same_known_authority_finds_its_own_entry() {
        let cache = DisclosureCache::new(100);
        for (now, value) in [(stamp(1, 2, Some(3)), "a"), (stamp(1, 2, Some(4)), "b")] {
            cache.insert(now, 40, &Arc::new(value));
        }
        assert_eq!(cache.get(stamp(1, 2, Some(3))).as_deref(), Some(&"a"));
        assert_eq!(cache.get(stamp(1, 2, Some(4))).as_deref(), Some(&"b"));
        for other in [
            stamp(9, 2, Some(3)),
            stamp(1, 9, Some(3)),
            stamp(1, 2, Some(9)),
            stamp(1, 2, None),
        ] {
            assert_eq!(cache.get(other), None);
        }
        cache.insert(stamp(1, 2, None), 1, &Arc::new("unknown"));
        assert_eq!(cache.get(stamp(1, 2, None)), None);
        assert_eq!(cache.get(stamp(1, 2, Some(3))).as_deref(), Some(&"a"));
        cache.insert(stamp(1, 2, Some(5)), 40, &Arc::new("c"));
        assert_eq!(cache.get(stamp(1, 2, Some(4))), None);
        assert_eq!(cache.get(stamp(1, 2, Some(3))).as_deref(), Some(&"a"));
        cache.insert(stamp(1, 2, Some(6)), 101, &Arc::new("large"));
        assert_eq!(cache.get(stamp(1, 2, Some(6))), None);
        cache.insert(stamp(1, 8, Some(3)), 1, &Arc::new("next manifest"));
        assert_eq!(cache.get(stamp(1, 2, Some(3))), None);
    }
}
