use std::path::Path;

use zeroize::Zeroizing;

const LEAST_BYTES: usize = 32;
const MOST_BYTES: usize = 4096;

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
                "must hold one line of {LEAST_BYTES} to {MOST_BYTES} printable characters without spaces"
            ))
        })
    }

    fn of_line(line: &[u8]) -> Option<Self> {
        ((LEAST_BYTES..=MOST_BYTES).contains(&line.len()) && line.iter().all(u8::is_ascii_graphic))
            .then(|| Self(Zeroizing::new(line.to_vec())))
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(unix)]
fn open(path: &Path) -> Result<std::fs::File, String> {
    use rustix::fs::{FileType, Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::empty()).map_err(|error| {
        if error == rustix::io::Errno::LOOP {
            "links are refused".to_owned()
        } else {
            error.to_string()
        }
    })?;
    let found = rustix::fs::fstat(&file).map_err(|error| error.to_string())?;
    if FileType::from_raw_mode(found.st_mode) != FileType::RegularFile {
        return Err("not a regular file".to_owned());
    }
    if found.st_mode & 0o077 != 0 {
        return Err("must be accessible by its owner only (0600)".to_owned());
    }
    if found.st_uid != rustix::process::geteuid().as_raw() {
        return Err("must belong to the user that runs this process".to_owned());
    }
    Ok(std::fs::File::from(file))
}

#[cfg(not(unix))]
fn open(_path: &Path) -> Result<std::fs::File, String> {
    Err("owner-only files are supported only on Unix".to_owned())
}
