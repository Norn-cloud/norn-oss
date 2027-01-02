use std::borrow::Cow;
use std::sync::Mutex;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::StatusCode;
use serde::{Deserialize, Serialize};

use super::HttpRequest;
use crate::refusal::Refusal;
use crate::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES as LIMIT;
use crate::uploads::sha256_hex;

pub const CODING: &str = "norn-delta-v1";
pub const OFFER: &str = "x-norn-plan-cache";
pub const DIGEST: &str = "x-norn-plan-sha256";
pub const MISS: &str = "defs.delta_miss";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change<'a> {
    pub base: &'a str,
    pub target: &'a str,
    pub bytes: usize,
    pub prefix: usize,
    pub suffix: usize,
    pub replacement: &'a str,
}

impl Change<'_> {
    fn restore(&self, mut source: Vec<u8>) -> Option<String> {
        let kept = self.prefix.checked_add(self.suffix)?;
        let size = self.bytes.checked_sub(kept)?;
        if self.bytes > LIMIT
            || kept > source.len()
            || base64::encoded_len(size, false)? != self.replacement.len()
            || sha256_hex(&source) != self.base
        {
            return None;
        }
        let end = source.len();
        let start = end.checked_sub(self.suffix)?;
        let to = self.bytes.checked_sub(self.suffix)?;
        if self.bytes > end {
            source.reserve_exact(self.bytes.checked_sub(end)?);
            source.resize(self.bytes, 0);
        }
        source.copy_within(start..end, to);
        source.truncate(self.bytes);
        let middle = source.get_mut(self.prefix..to)?;
        if URL_SAFE_NO_PAD
            .decode_slice(self.replacement, middle)
            .ok()?
            != size
            || sha256_hex(&source) != self.target
        {
            return None;
        }
        String::from_utf8(source).ok()
    }
}

struct Stored {
    actor: Option<String>,
    digest: String,
    #[cfg(feature = "http-server")]
    bytes: usize,
    #[cfg(feature = "http-server")]
    packed: Vec<u8>,
}

impl Stored {
    #[cfg(feature = "http-server")]
    fn pack(body: &str, actor: Option<&str>) -> Option<Self> {
        use flate2::{Compress, Compression, FlushCompress, Status};
        let mut packed = Vec::with_capacity(body.len().min(1 << 20));
        let mut compressor = Compress::new(Compression::fast(), true);
        let status = compressor
            .compress_vec(body.as_bytes(), &mut packed, FlushCompress::Finish)
            .ok()?;
        if status != Status::StreamEnd || compressor.total_in() != u64::try_from(body.len()).ok()? {
            return None;
        }
        packed.shrink_to_fit();
        Some(Self {
            actor: actor.map(str::to_owned),
            digest: sha256_hex(body.as_bytes()),
            bytes: body.len(),
            packed,
        })
    }

    #[cfg(feature = "http-server")]
    fn unpack(&self) -> Option<Vec<u8>> {
        use flate2::{Decompress, FlushDecompress, Status};
        let mut source = Vec::with_capacity(self.bytes);
        let mut decoder = Decompress::new(true);
        let status = decoder
            .decompress_vec(&self.packed, &mut source, FlushDecompress::Finish)
            .ok()?;
        (status == Status::StreamEnd && source.len() == self.bytes).then_some(source)
    }

    #[cfg(not(feature = "http-server"))]
    fn pack(_: &str, _: Option<&str>) -> Option<Self> {
        None
    }

    #[cfg(not(feature = "http-server"))]
    fn unpack(&self) -> Option<Vec<u8>> {
        None
    }
}

#[derive(Default)]
pub(super) struct Plans(Mutex<Option<Stored>>);

#[derive(Clone, Copy)]
pub(super) enum Upload<'a> {
    Plain(&'a str),
    Request(&'a HttpRequest),
}

pub fn encoded(request: &HttpRequest) -> Result<bool, Refusal> {
    match request.headers.get("content-encoding").map(Vec::as_slice) {
        None => Ok(false),
        Some([value]) if value == "identity" => Ok(false),
        Some([value]) if value == CODING => Ok(true),
        Some(_) => Err(Refusal::invalid("unsupported definitions content encoding")),
    }
}

impl Plans {
    pub(super) fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }

    pub(super) fn keep(
        &self,
        upload: Upload<'_>,
        body: &str,
        actor: Option<&str>,
    ) -> Option<String> {
        let Upload::Request(request) = upload else {
            return None;
        };
        if request.header(OFFER) != Some(CODING) || body.len() > LIMIT {
            return None;
        }
        let plan = Stored::pack(body, actor)?;
        let digest = plan.digest.clone();
        *self.0.lock().ok()? = Some(plan);
        Some(digest)
    }

    pub(super) fn open<'a>(
        &self,
        upload: Upload<'a>,
        actor: Option<&str>,
    ) -> Result<Cow<'a, str>, Refusal> {
        let request = match upload {
            Upload::Plain(body) => return Ok(Cow::Borrowed(body)),
            Upload::Request(request) => request,
        };
        if !encoded(request)? {
            return Ok(Cow::Borrowed(&request.body));
        }
        crate::cell_definitions::check_body_size(request.body.len())?;
        let change: Change<'_> = serde_json::from_str(&request.body)
            .map_err(|_error| Refusal::invalid("invalid definitions delta"))?;
        crate::cell_definitions::check_body_size(change.bytes)?;
        let source = self.0.lock().ok().and_then(|slot| {
            let plan = slot.as_ref()?;
            if plan.actor.as_deref() != actor || plan.digest != change.base {
                return None;
            }
            plan.unpack()
        });
        source
            .and_then(|base| change.restore(base))
            .map(Cow::Owned)
            .ok_or_else(|| {
                Refusal::new(
                    StatusCode::CONFLICT,
                    MISS,
                    "the plan bytes could not be restored",
                    "send the full request with the same expected version",
                )
            })
    }
}

#[cfg(all(test, feature = "http-server"))]
mod tests {
    use super::{CODING, Change, HttpRequest, OFFER, Plans, URL_SAFE_NO_PAD, Upload, sha256_hex};
    use base64::Engine as _;

    #[test]
    fn a_plan_that_does_not_fit_leaves_the_previous_digest_available() {
        use sha2::{Digest as _, Sha256};
        let mut bytes = Vec::new();
        for i in 0_u32..34_000 {
            bytes.extend_from_slice(&Sha256::digest(i.to_be_bytes()));
        }
        let large = URL_SAFE_NO_PAD.encode(bytes);
        let small = "a".repeat(8192);
        let plans = Plans::default();
        let mut request = HttpRequest::default();
        request.headers.insert(OFFER.into(), vec![CODING.into()]);
        let digest = sha256_hex(small.as_bytes());
        norn_testkit::finite::check_property([(&small, true), (&large, false)], |(body, fits)| {
            let kept = plans.keep(Upload::Request(&request), body, Some("owner"));
            assert_eq!(kept.is_some(), fits);
            assert_eq!(
                plans
                    .0
                    .lock()
                    .ok()
                    .and_then(|slot| slot.as_ref().map(|plan| plan.digest.clone())),
                Some(digest.clone())
            );
        });
    }

    #[test]
    fn moves_the_suffix_across_a_replacement_of_any_size() {
        let cases = (0..=17).flat_map(|before| (0..=17).map(move |after| (before, after)));
        norn_testkit::finite::check_property(cases, |(before, after)| {
            let text = |middle: &str| format!("α{middle}終");
            let source = text(&"x".repeat(before));
            let replacement = "y".repeat(after);
            let target = text(&replacement);
            let change = Change {
                base: &sha256_hex(source.as_bytes()),
                target: &sha256_hex(target.as_bytes()),
                prefix: "α".len(),
                suffix: "終".len(),
                bytes: target.len(),
                replacement: &URL_SAFE_NO_PAD.encode(replacement),
            };
            assert_eq!(change.restore(source.into_bytes()), Some(target));
        });
    }

    #[test]
    fn replacing_a_plan_or_losing_its_bytes_forces_a_full_upload() {
        norn_testkit::finite::check_property([false, true], |replace| {
            let plans = Plans::default();
            let actor = Some("owner");
            let mut request = HttpRequest::default();
            request.headers.insert(OFFER.into(), vec![CODING.into()]);
            let text = "a".repeat(8192);
            let digest = sha256_hex(text.as_bytes());
            assert_eq!(
                plans.keep(Upload::Request(&request), &text, actor),
                Some(digest.clone())
            );
            request.body = serde_json::json!({
                "base":digest,"target":digest,"prefix":text.len(),"bytes":text.len(),"suffix":0,"replacement":""
            }).to_string();
            request
                .headers
                .insert("content-encoding".into(), vec![CODING.into()]);
            assert_eq!(
                plans.open(Upload::Request(&request), actor).ok().as_deref(),
                Some(text.as_str())
            );
            if replace {
                assert!(
                    plans
                        .keep(Upload::Request(&request), &"b".repeat(8192), actor)
                        .is_some()
                );
            } else {
                plans.clear();
            }
            assert!(plans.open(Upload::Request(&request), actor).is_err());
        });
    }
}
