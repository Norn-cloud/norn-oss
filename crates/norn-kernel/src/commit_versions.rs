#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) type Conflict<K> = (K, u64, u64);

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) open spec fn observation<K, E>(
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
pub(crate) fn compare_version<K, E>(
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
