#![doc = " The compare-and-swap decision of commit admission (K1/K3)."]
#![doc = ""]
#![doc = " A commit names, for each object it reads and then each object it writes,"]
#![doc = " the version the turn observed. [`first_conflict`] reads the current version"]
#![doc = " of each in that order and reports the first that differs; nothing after it"]
#![doc = " is read. The host lookup is the [`CurrentVersion`] parameter. Verus checks each observed result."]
#![doc = " The caller owns lookup order and short-circuiting."]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " The current committed version of a key, read from the host."]
pub(crate) trait CurrentVersion<K, E> {
    #[doc = " The current version of `key`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The host's read failure."]
    fn current(&mut self, key: &K) -> Result<u64, E>;
}

#[doc = " A stale expectation: the key, the version the turn read, and the version"]
#[doc = " now current."]
pub(crate) type Conflict<K> = (K, u64, u64);

#[cfg(verus_keep_ghost)]
verus! {
    spec fn observation<K, E>(
        key: K, expected: u64, observed: Result<u64, E>, result: Result<Option<(K, u64, u64)>, E>,
    ) -> bool {
        match observed {
            Err(error) => result == Err(error),
            Ok(current) => if current == expected {
                result == Ok(None)
            } else {
                result == Ok(Some((key, expected, current)))
            },
        }
    }

    #[verifier::verify]
    proof fn cas_safe<K, E>(key: K, expected: u64, observed: Result<u64, E>)
        ensures observation(key, expected, observed, Ok(None)) <==> observed == Ok(expected),
    {
        match observed {
            Err(_) => {},
            Ok(_) => {},
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    observation(key, expected, observed, r),
))]
fn compare_version<K, E>(
    key: K,
    expected: u64,
    observed: Result<u64, E>,
) -> Result<Option<Conflict<K>>, E> {
    match observed {
        Err(error) => Err(error),
        Ok(current) if current != expected => Ok(Some((key, expected, current))),
        Ok(_) => Ok(None),
    }
}

#[doc = " The first expectation in `reads`, then in `writes`, whose current version"]
#[doc = " differs from the version the turn read. Each current version is read once,"]
#[doc = " in that order, and none after the first conflict or the first host error."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first host read failure."]
pub(crate) fn first_conflict<K: Copy, E, C: CurrentVersion<K, E>>(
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
