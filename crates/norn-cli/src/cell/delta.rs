use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use norn_api::cell_definitions::{APPLY_PATH, PLAN_PATH};
use norn_api::runtime::delta::{Change, MISS};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Artifact, Client, Request, body, with_version};
use crate::cache::{Entry, sha256_hex};

const WINDOW: usize = 8192;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    digest: String,
    bytes: usize,
    front: Vec<String>,
    back: Vec<String>,
}

fn front_windows(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let (windows, _) = bytes.as_chunks::<WINDOW>();
    windows.iter().map(<[u8; WINDOW]>::as_slice)
}

fn matched<'a>(old: &[String], new: impl Iterator<Item = &'a [u8]>) -> usize {
    old.iter()
        .zip(new)
        .take_while(|(sign, chunk)| sha256_hex(chunk) == **sign)
        .count()
        .saturating_mul(WINDOW)
}

fn encode(base: &str, bytes: &[u8], prefix: usize, suffix: usize) -> Option<String> {
    let changed = bytes.get(prefix..bytes.len().checked_sub(suffix)?)?;
    if base.len() != 64
        || base64::encoded_len(changed.len(), false)?.checked_add(512)? >= bytes.len()
    {
        return None;
    }
    let change = Change {
        base,
        target: &sha256_hex(bytes),
        bytes: bytes.len(),
        prefix,
        suffix,
        replacement: &URL_SAFE_NO_PAD.encode(changed),
    };
    let encoded = body(&Request::Delta(change)).ok()?;
    (encoded.len() < bytes.len()).then_some(encoded)
}

impl Index {
    fn new(bytes: &[u8], digest: String) -> Self {
        Self {
            digest,
            bytes: bytes.len(),
            front: front_windows(bytes).map(sha256_hex).collect(),
            back: bytes.rchunks_exact(WINDOW).map(sha256_hex).collect(),
        }
    }

    fn change(&self, bytes: &[u8]) -> Option<String> {
        if self.bytes / WINDOW != self.front.len() || self.front.len() != self.back.len() {
            return None;
        }
        let prefix = matched(&self.front, front_windows(bytes));
        let end = bytes.len().min(self.bytes).checked_sub(prefix)?;
        let suffix = matched(&self.back, bytes.rchunks_exact(WINDOW).take(end / WINDOW));
        encode(&self.digest, bytes, prefix, suffix)
    }
}

pub(super) struct Snapshot {
    body: String,
    digest: Option<String>,
}

type Reply = (u16, Value, Option<String>);

fn transmit(
    full: &str,
    delta: Option<&str>,
    mut post: impl FnMut(&str, bool) -> Result<Reply, String>,
) -> Result<Reply, String> {
    if let Some(delta) = delta {
        let reply = post(delta, true)?;
        let miss = reply.0 == 409 && reply.1.get("code").and_then(Value::as_str) == Some(MISS);
        if !matches!(reply.0, 400 | 415) && !miss {
            return Ok(reply);
        }
    }
    post(full, false)
}

impl Snapshot {
    pub(super) fn plain(pack: &[Artifact]) -> Result<Self, String> {
        Ok(Self {
            body: body(&Request::Full { artifacts: pack })?,
            digest: None,
        })
    }

    pub(super) fn plan(client: &Client, pack: &[Artifact]) -> Result<(u16, Value, Self), String> {
        let mut snapshot = Self::plain(pack)?;
        let bytes = snapshot.body.as_bytes();
        let entry = if bytes.len() >= WINDOW {
            Entry::new("published", ("v1", &client.base, &client.org, &client.env))
        } else {
            None
        };
        let delta = entry
            .as_ref()
            .and_then(Entry::read::<Index>)
            .and_then(|index| index.change(bytes));
        let (status, answer, digest) =
            transmit(&snapshot.body, delta.as_deref(), |wire, encoded| {
                client.post(PLAN_PATH, wire, encoded, entry.is_some())
            })?;
        if status == 200
            && let (Some(entry), Some(digest)) = (entry, digest)
            && digest == sha256_hex(bytes)
        {
            entry.write(&Index::new(bytes, digest.clone()));
            snapshot.digest = Some(digest);
        }
        Ok((status, answer, snapshot))
    }

    pub(super) fn apply(self, client: &Client, expected: u64) -> Result<(u16, Value), String> {
        let prefix = self.body.len().saturating_sub(1);
        let full = with_version(self.body, expected)?;
        let delta = self
            .digest
            .and_then(|digest| encode(&digest, full.as_bytes(), prefix, 0));
        let (status, answer, _) = transmit(&full, delta.as_deref(), |wire, encoded| {
            client.post(APPLY_PATH, wire, encoded, false)
        })?;
        Ok((status, answer))
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Index, MISS, URL_SAFE_NO_PAD, WINDOW, encode, sha256_hex, transmit};
    use base64::Engine as _;
    use norn_testkit::hegel::generators as gs;
    use serde_json::json;

    #[test]
    fn only_a_refused_encoding_or_missing_base_retries_the_same_bytes() {
        norn_testkit::finite::check_property(
            [
                (400, "", true),
                (415, "", true),
                (409, MISS, true),
                (409, "defs.stale", false),
                (403, "", false),
                (200, "", false),
                (503, "", false),
                (0, "", false),
            ],
            |(status, code, retry)| {
                let full = r#"{"artifacts":[],"expectedVersion":18}"#;
                let mut attempts = Vec::new();
                let result = transmit(full, Some("patch"), |wire, encoded| {
                    attempts.push(encoded);
                    assert_eq!(wire, if encoded { "patch" } else { full });
                    if status == 0 {
                        return Err("lost response".to_owned());
                    }
                    Ok((status, json!({"code":code}), None))
                });
                assert_eq!(result.is_err(), status == 0);
                assert_eq!(attempts, if retry { vec![true, false] } else { vec![true] });
            },
        );
    }

    #[test]
    fn delta_preserves_the_exact_body_between_unchanged_windows() {
        crate::test_support::assert_hegel(32, |tc| {
            let removed = tc.draw(gs::integers::<u16>());
            let added = tc.draw(gs::integers::<u16>());
            let edge = "α".repeat(WINDOW);
            let pack = |n: u16| format!("{edge}{}{edge}", "A".repeat(usize::from(n)));
            let base = pack(removed);
            let target = pack(added);
            let index = Index::new(base.as_bytes(), sha256_hex(base.as_bytes()));
            let wire = index
                .change(target.as_bytes())
                .ok_or("lost matching windows")?;
            let change: Change<'_> = serde_json::from_str(&wire)?;
            let end = base.len().checked_sub(change.suffix).ok_or("suffix")?;
            let mut restored = base
                .as_bytes()
                .get(..change.prefix)
                .ok_or("prefix")?
                .to_vec();
            restored.extend(URL_SAFE_NO_PAD.decode(change.replacement)?);
            restored.extend_from_slice(base.as_bytes().get(end..).ok_or("tail")?);
            assert_eq!(restored, target.as_bytes());
            assert_eq!(change.target, sha256_hex(&restored));
            assert_eq!(change.base, index.digest);
            assert!(wire.len() < target.len());
            assert!(encode(&index.digest, target.as_bytes(), usize::MAX, 1).is_none());

            Ok(())
        });
    }
}
