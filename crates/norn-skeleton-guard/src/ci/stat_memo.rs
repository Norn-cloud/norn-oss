use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ci::cache::{read_json, write_json};

type Stat = (u64, u64, u32);

fn stat_of(path: &Path) -> Option<Stat> {
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((m.len(), t.as_secs(), t.subsec_nanos()))
}

#[derive(Deserialize, Serialize)]
struct Memo {
    path: PathBuf,
    stat: Stat,
    value: String,
}

pub(crate) struct StatMemo {
    dir: Option<PathBuf>,
}

impl StatMemo {
    pub(crate) fn new(cache: Option<&Path>, ns: &str) -> Self {
        Self {
            dir: cache.map(|d| d.join(ns)),
        }
    }

    pub(crate) fn value(
        &self,
        path: &Path,
        label: &str,
        compute: impl FnOnce(&Path) -> Result<String, String>,
    ) -> Result<String, String> {
        let stat = stat_of(path);
        let entry = self.dir.as_ref().map(|dir| {
            let mut h = Sha256::new();
            h.update(label.as_bytes());
            h.update([0]);
            h.update(path.as_os_str().as_encoded_bytes());
            dir.join(format!("{}.json", hex::encode(h.finalize())))
        });
        if let (Some(e), Some(st)) = (&entry, stat)
            && let Some(memo) = read_json::<Memo>(e)
            && memo.stat == st
            && memo.path == path
        {
            return Ok(memo.value);
        }
        let value = compute(path)?;
        if let (Some(e), Some(st)) = (entry, stat)
            && stat_of(path) == Some(st)
        {
            write_json(
                &e,
                &Memo {
                    path: path.to_owned(),
                    stat: st,
                    value: value.clone(),
                },
            );
        }
        Ok(value)
    }

    pub(crate) fn digest(&self, path: &Path) -> Result<String, String> {
        self.value(path, "sha256", |p| {
            std::fs::read(p)
                .map(|b| hex::encode(Sha256::digest(b)))
                .map_err(|e| format!("read {}: {e}", p.display()))
        })
    }
}
