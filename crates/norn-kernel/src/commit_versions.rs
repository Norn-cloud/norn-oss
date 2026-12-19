#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) trait CurrentVersion<K, E> {
    fn current(&mut self, key: &K) -> Result<u64, E>;
}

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

    #[verifier::verify]
    proof fn observation_classifies_every_outcome<K, E>(
        key: K, expected: u64, observed: Result<u64, E>,
        result: Result<Option<Conflict<K>>, E>,
    )
        requires observation(key, expected, observed, result),
        ensures
            (result == Ok(None)) <==> (observed == Ok(expected)),
            match observed {
                Err(error) => result == Err(error),
                Ok(current) => match result {
                    Err(_) => false,
                    Ok(None) => current == expected,
                    Ok(Some((found_key, found_expected, found_current))) => {
                        found_key == key && found_expected == expected
                            && found_current == current && current != expected
                    },
                },
            },
    {
        match observed {
            Err(_) => {},
            Ok(current) => {
                if current == expected {}
            },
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
