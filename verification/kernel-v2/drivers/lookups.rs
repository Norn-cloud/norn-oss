#[path = "../../../crates/norn-kernel/src/commit_versions.rs"]
mod versions;

#[derive(Default)]
struct Lookups {
    keys: Vec<u8>,
    failure: Option<u8>,
}

impl versions::CurrentVersion<u8, u8> for Lookups {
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
                let actual = versions::first_conflict(&mut host, reads, writes);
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
