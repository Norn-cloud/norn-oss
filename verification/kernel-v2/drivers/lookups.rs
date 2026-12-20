use super::commit_versions::{Conflict, compare_version};

trait CurrentVersion<K, E> {
    fn current(&mut self, key: &K) -> Result<u64, E>;
}

fn first_conflict<K: Copy, E, C: CurrentVersion<K, E>>(
    versions: &mut C,
    reads: &[(K, u64)],
    writes: &[(K, u64)],
) -> Result<Option<Conflict<K>>, E> {
    if let Some(conflict) = first_conflict_in(versions, reads)? {
        return Ok(Some(conflict));
    }
    first_conflict_in(versions, writes)
}

fn first_conflict_in<K: Copy, E, C: CurrentVersion<K, E>>(
    versions: &mut C,
    expectations: &[(K, u64)],
) -> Result<Option<Conflict<K>>, E> {
    let mut index: usize = 0;
    while let Some(expectation) = expectations.get(index) {
        let observed = versions.current(&expectation.0);
        if let Some(conflict) = compare_version(expectation.0, expectation.1, observed)? {
            return Ok(Some(conflict));
        }
        let Some(next) = index.checked_add(1) else {
            break;
        };
        index = next;
    }
    Ok(None)
}

#[derive(Default)]
struct Lookups {
    keys: Vec<u8>,
    failure: Option<u8>,
}

impl CurrentVersion<u8, u8> for Lookups {
    fn current(&mut self, key: &u8) -> Result<u64, u8> {
        self.keys.push(*key);
        if self.failure == Some(*key) {
            Err(*key)
        } else {
            Ok(1)
        }
    }
}

pub(super) fn check_order() {
    for split in 0..=4 {
        for stop in 0_u8..=4 {
            for fail in [false, true] {
                let mut host = Lookups {
                    keys: Vec::new(),
                    failure: fail.then_some(stop),
                };
                let entries = [0_u8, 1, 2, 3].map(|key| (key, u64::from(key != stop)));
                let (reads, writes) = entries.split_at(split);
                let actual = first_conflict(&mut host, reads, writes);
                let expected = if stop == 4 {
                    Ok(None)
                } else if fail {
                    Err(stop)
                } else {
                    Ok(Some((stop, 0, 1)))
                };
                assert_eq!(actual, expected);
                assert_eq!(host.keys, (0..=stop.min(3)).collect::<Vec<_>>());
            }
        }
    }
}
