use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ci::cache::{FileStat, read_json, write_json};

#[derive(Deserialize, Serialize)]
struct Memo {
    path: PathBuf,
    stat: FileStat,
    value: String,
}

pub(crate) struct StatMemo {
    dir: Option<PathBuf>,
}

impl StatMemo {
    pub(crate) fn new(cache: Option<&Path>, namespace: &str) -> Self {
        Self {
            dir: cache.map(|dir| dir.join(namespace)),
        }
    }

    pub(crate) fn value(
        &self,
        path: &Path,
        label: &str,
        compute: impl FnOnce(&Path) -> Result<String, String>,
    ) -> Result<String, String> {
        let stat = FileStat::read(path);
        let entry = self.dir.as_ref().map(|dir| {
            let mut hash = Sha256::new();
            hash.update(label.as_bytes());
            hash.update([0]);
            hash.update(path.as_os_str().as_encoded_bytes());
            dir.join(format!("{}.json", hex::encode(hash.finalize())))
        });
        if let Some(entry) = &entry
            && let Some(stat) = stat
            && let Some(memo) = read_json::<Memo>(entry)
            && memo.stat == stat
            && memo.path == path
        {
            return Ok(memo.value);
        }
        let value = compute(path)?;
        if let Some(entry) = entry
            && let Some(stat) = stat
            && FileStat::read(path) == Some(stat)
        {
            write_json(
                &entry,
                &Memo {
                    path: path.to_owned(),
                    stat,
                    value: value.clone(),
                },
            );
        }
        Ok(value)
    }

    pub(crate) fn digest(&self, path: &Path) -> Result<String, String> {
        self.value(path, "sha256", |path| {
            std::fs::read(path)
                .map(|bytes| hex::encode(Sha256::digest(bytes)))
                .map_err(|err| format!("read {}: {err}", path.display()))
        })
    }
}
