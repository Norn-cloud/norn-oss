use std::path::Path;

use zeroize::Zeroizing;

const LEAST_BYTES: usize = 32;
const MOST_BYTES: usize = 4096;
const LEAST_DISTINCT_BYTES: usize = 8;

fn distinct_bytes(line: &[u8]) -> usize {
    let (low, high) = line.iter().fold((0_u128, 0_u128), |(low, high), &byte| {
        if byte < 128 {
            (low | 1_u128.checked_shl(u32::from(byte)).unwrap_or(0), high)
        } else {
            let shift = u32::from(byte.saturating_sub(128));
            (low, high | 1_u128.checked_shl(shift).unwrap_or(0))
        }
    });
    usize::try_from(low.count_ones().saturating_add(high.count_ones())).unwrap_or(usize::MAX)
}

pub struct PseudonymSecret(Zeroizing<Vec<u8>>);

impl std::fmt::Debug for PseudonymSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PseudonymSecret(..)")
    }
}

impl PseudonymSecret {
    pub fn read(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let refused = |why: &str| format!("pseudonym secret file `{}`: {why}", path.display());
        let file = open(path).map_err(|why| refused(&why))?;
        let limit = u64::try_from(MOST_BYTES).map_or(u64::MAX, |most| most.saturating_add(3));
        let mut read = Zeroizing::new(Vec::with_capacity(MOST_BYTES.saturating_add(4)));
        file.take(limit)
            .read_to_end(&mut read)
            .map_err(|error| refused(&error.to_string()))?;
        let line = read.strip_suffix(b"\n").unwrap_or(&read);
        Self::of_line(line.strip_suffix(b"\r").unwrap_or(line)).ok_or_else(|| {
            refused(&format!(
                "must hold one line of {LEAST_BYTES} to {MOST_BYTES} printable characters without spaces and at least {LEAST_DISTINCT_BYTES} distinct characters"
            ))
        })
    }

    fn of_line(line: &[u8]) -> Option<Self> {
        ((LEAST_BYTES..=MOST_BYTES).contains(&line.len())
            && line.iter().all(u8::is_ascii_graphic)
            && distinct_bytes(line) >= LEAST_DISTINCT_BYTES)
            .then(|| Self(Zeroizing::new(line.to_vec())))
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(unix)]
fn open(path: &Path) -> Result<std::fs::File, String> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::empty()).map_err(|error| {
        if error == rustix::io::Errno::LOOP {
            "links are refused".to_owned()
        } else {
            error.to_string()
        }
    })?;
    let found = rustix::fs::fstat(&file).map_err(|error| error.to_string())?;
    let runner = rustix::process::geteuid().as_raw();
    unfit(found.st_mode, found.st_uid, runner)
        .map_or_else(|| Ok(std::fs::File::from(file)), |why| Err(why.to_owned()))
}

#[cfg(unix)]
fn unfit(
    mode: rustix::fs::RawMode,
    owner: rustix::process::RawUid,
    runner: rustix::process::RawUid,
) -> Option<&'static str> {
    use rustix::fs::FileType;
    if FileType::from_raw_mode(mode) != FileType::RegularFile {
        Some("not a regular file")
    } else if mode & 0o077 != 0 {
        Some("must be accessible by its owner only (0600)")
    } else if owner != runner {
        Some("must belong to the user that runs this process")
    } else {
        None
    }
}

#[cfg(not(unix))]
fn open(_path: &Path) -> Result<std::fs::File, String> {
    Err("owner-only files are supported only on Unix".to_owned())
}

#[cfg(test)]
mod laws {
    use std::collections::BTreeSet;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use hegel::generators as gs;
    use norn_testkit::finite::check_oracle;
    #[cfg(unix)]
    use rustix::fs::FileType;

    use super::*;

    type Checked = Result<(), Box<dyn std::error::Error>>;

    fn must(holds: bool, what: impl FnOnce() -> String) -> Checked {
        if holds { Ok(()) } else { Err(what().into()) }
    }

    fn repeating_line(alphabet: &[u8], length: usize) -> Vec<u8> {
        alphabet.iter().copied().cycle().take(length).collect()
    }

    #[cfg(unix)]
    #[test]
    fn only_an_owners_private_regular_file_is_fit() -> Checked {
        let kinds = [
            FileType::RegularFile,
            FileType::Directory,
            FileType::Symlink,
            FileType::Fifo,
            FileType::Socket,
            FileType::CharacterDevice,
            FileType::BlockDevice,
        ];
        check_oracle(kinds, |kind| {
            for access in 0..=0o7777 {
                for (owner, runner) in [(0, 0), (7, 7), (0, 7), (7, 0)] {
                    let fit = unfit(kind.as_raw_mode() | access, owner, runner).is_none();
                    let wanted = kind == FileType::RegularFile
                        && access.trailing_zeros() >= 6
                        && owner == runner;
                    must(fit == wanted, || {
                        format!("{kind:?} {access:o} of {owner} for {runner}: {fit}")
                    })?;
                }
            }
            Checked::Ok(())
        })
    }

    #[test]
    fn a_secret_is_one_line_of_printable_characters() -> Checked {
        check_oracle([0_usize, 1, 31, 32, 33, 4_095, 4_096, 4_097], |length| {
            for byte in 0..=u8::MAX {
                for at in [0, length / 2, length.saturating_sub(1)] {
                    let mut line = repeating_line(b"abcdefgh", length);
                    if let Some(place) = line.get_mut(at) {
                        *place = byte;
                    }
                    let read = PseudonymSecret::of_line(&line);
                    let wanted = (32..=4_096).contains(&length) && (0x21..=0x7e).contains(&byte);
                    must(read.is_some() == wanted, || {
                        format!("{length} characters with {byte:#x} at {at}")
                    })?;
                    must(read.is_none_or(|read| read.bytes() == line), || {
                        format!("{length} characters with {byte:#x} at {at} read differently")
                    })?;
                }
            }
            Checked::Ok(())
        })
    }

    #[test]
    fn a_secret_requires_at_least_eight_distinct_characters() -> Checked {
        let bases = *b"!0Aan";
        check_oracle(
            [0_usize, 1, 31, 32, 33, 64, 4_095, 4_096, 4_097],
            |length| {
                for base in bases {
                    for distinct in 1_u8..=16 {
                        let alphabet: Vec<u8> = (0..distinct)
                            .map(|offset| base.saturating_add(offset))
                            .collect();
                        let line = repeating_line(&alphabet, length);
                        let read = PseudonymSecret::of_line(&line);
                        let wanted = (LEAST_BYTES..=MOST_BYTES).contains(&length)
                            && usize::from(distinct).min(length) >= LEAST_DISTINCT_BYTES;
                        must(read.is_some() == wanted, || {
                            format!("base {base:#x}, {distinct} distinct, length {length}")
                        })?;
                        must(read.is_none_or(|read| read.bytes() == line), || {
                            format!("base {base:#x}, {distinct} distinct, length {length} changed")
                        })?;
                    }
                }
                Checked::Ok(())
            },
        )
    }

    #[hegel::test(crate::hegel_cases(64))]
    fn any_line_matches_length_graphic_and_distinct_byte_oracle(tc: hegel::TestCase) {
        let length = tc.draw(crate::ints(0_usize, MOST_BYTES.saturating_add(8)));
        let alphabet_len = tc.draw(crate::ints(1_usize, 16));
        let alphabet = if tc.draw(gs::booleans()) {
            tc.draw(
                gs::vecs(crate::ints(0x21_u8, 0x7e_u8))
                    .min_size(alphabet_len)
                    .max_size(alphabet_len),
            )
        } else {
            tc.draw(
                gs::vecs(gs::integers::<u8>())
                    .min_size(alphabet_len)
                    .max_size(alphabet_len),
            )
        };
        let line: Vec<u8> = if tc.draw(gs::booleans()) {
            repeating_line(&alphabet, length)
        } else {
            let mut mixed = repeating_line(&alphabet, length);
            let at = tc.draw(crate::ints(0_usize, length.saturating_sub(1)));
            let byte = tc.draw(gs::integers::<u8>());
            if let Some(slot) = mixed.get_mut(at) {
                *slot = byte;
            }
            mixed
        };
        let distinct: BTreeSet<u8> = line.iter().copied().collect();
        let wanted = (LEAST_BYTES..=MOST_BYTES).contains(&line.len())
            && line.iter().all(|byte| (0x21..=0x7e).contains(byte))
            && distinct.len() >= LEAST_DISTINCT_BYTES;
        let parsed = PseudonymSecret::of_line(&line);
        assert_eq!(parsed.is_some(), wanted);
        assert!(parsed.is_none_or(|secret| secret.bytes() == line.as_slice()));
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_file_gives_exactly_its_line() -> Checked {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("secret");
        let alias = folder.path().join("alias");
        symlink(&path, &alias)?;
        check_oracle([31, 32, 4_096, 4_097], |length| {
            for (ending, allowed) in [
                ("", true),
                ("\n", true),
                ("\r\n", true),
                ("\r", true),
                ("\n\n", false),
                (" \n", false),
                ("\nmore", false),
            ] {
                let line_bytes = repeating_line(b"abcdefgh", length);
                let line = std::str::from_utf8(&line_bytes)?;
                std::fs::write(&path, format!("{line}{ending}"))?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
                let read = PseudonymSecret::read(&path).ok();
                let wanted = (allowed && (32..=4_096).contains(&length)).then_some(line.as_bytes());
                must(read.as_ref().map(PseudonymSecret::bytes) == wanted, || {
                    format!("{length} characters, then {ending:?}")
                })?;
                must(PseudonymSecret::read(&alias).is_err(), || {
                    "a link was followed".to_owned()
                })?;
            }
            Checked::Ok(())
        })?;
        let valid = repeating_line(b"abcdefgh", 32);
        std::fs::write(&path, "k".repeat(32))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        must(PseudonymSecret::read(&path).is_err(), || {
            "a constant secret was accepted".to_owned()
        })?;
        std::fs::write(&path, &valid)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;
        must(PseudonymSecret::read(&path).is_err(), || {
            "a file its group can read was accepted".to_owned()
        })?;
        must(PseudonymSecret::read(folder.path()).is_err(), || {
            "a folder was accepted".to_owned()
        })
    }
}
