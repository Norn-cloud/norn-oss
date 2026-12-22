use std::fmt;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::aead::AeadInOut as _;
use chacha20poly1305::{KeyInit as _, XChaCha20Poly1305};
use hkdf::Hkdf;
use norn_ir::canonical::canonical_json_of;
use transparency_sha2::Sha256;
use zeroize::Zeroizing;

use crate::CellError;

const FORMAT: u8 = 1;
const NONCE_BYTES: usize = 24;
const TAG_BYTES: usize = 16;
const MAX_SEALED: usize = 8_192;
const KEY_DOMAIN: &[u8] = b"norn.shown-seal.key/1\0";
const BINDING_DOMAIN: &str = "norn.shown-seal.binding/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealPurpose {
    RecordShown,
    ApprovalShown,
}

impl SealPurpose {
    const fn name(self) -> &'static str {
        match self {
            Self::RecordShown => "record-shown",
            Self::ApprovalShown => "approval-shown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealBinding<'a> {
    pub object_type: &'a str,
    pub object_id: &'a str,
    pub scope: &'a str,
    pub reader: &'a str,
    pub definitions_version: u64,
}

pub struct ShownSeal {
    purpose: SealPurpose,
    key: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for ShownSeal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ShownSeal")
            .field("purpose", &self.purpose)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl ShownSeal {
    pub fn new(secret: &[u8; 32], purpose: SealPurpose) -> Result<Self, CellError> {
        let mut key = Zeroizing::new([0_u8; 32]);
        Hkdf::<Sha256>::new(None, secret)
            .expand_multi_info(&[KEY_DOMAIN, purpose.name().as_bytes()], &mut *key)
            .map_err(|_length| CellError::Encoding("seal key derivation failed".to_owned()))?;
        Ok(Self { purpose, key })
    }

    pub fn seal(
        &self,
        binding: &SealBinding<'_>,
        content: &[u8],
        randomness: impl FnOnce(&mut [u8; NONCE_BYTES]) -> Result<(), CellError>,
    ) -> Result<String, CellError> {
        let bound = self.bound(binding)?;
        let mut nonce = [0_u8; NONCE_BYTES];
        randomness(&mut nonce)?;
        let mut sealed = content.to_vec();
        let tag = self
            .cipher()
            .encrypt_inout_detached((&nonce).into(), &bound, sealed.as_mut_slice().into())
            .map_err(|_size| CellError::OutOfRange("sealed content"))?;
        let raw = [
            [FORMAT].as_slice(),
            nonce.as_slice(),
            tag.as_slice(),
            sealed.as_slice(),
        ]
        .concat();
        if raw.len() > MAX_SEALED {
            return Err(CellError::OutOfRange("sealed content"));
        }
        Ok(URL_SAFE_NO_PAD.encode(raw))
    }

    #[must_use]
    pub fn open(&self, binding: &SealBinding<'_>, text: &str) -> Option<Zeroizing<Vec<u8>>> {
        if text.len() > base64::encoded_len(MAX_SEALED, false)? {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(text).ok()?;
        let (format, rest) = raw.split_first()?;
        let (nonce, rest) = rest.split_first_chunk::<NONCE_BYTES>()?;
        let (tag, sealed) = rest.split_first_chunk::<TAG_BYTES>()?;
        if *format != FORMAT {
            return None;
        }
        let bound = self.bound(binding).ok()?;
        let mut content = Zeroizing::new(sealed.to_vec());
        self.cipher()
            .decrypt_inout_detached(
                nonce.into(),
                &bound,
                content.as_mut_slice().into(),
                tag.into(),
            )
            .ok()?;
        Some(content)
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&*self.key).into())
    }

    fn bound(&self, binding: &SealBinding<'_>) -> Result<Vec<u8>, CellError> {
        canonical_json_of(&(
            BINDING_DOMAIN,
            self.purpose.name(),
            binding.object_type,
            binding.object_id,
            binding.scope,
            binding.reader,
            binding.definitions_version,
        ))
        .map_err(|error| CellError::Encoding(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::{SealBinding, SealPurpose, ShownSeal};
    use crate::CellError;
    use crate::hegel_support::{Gen, TestCase, VecOf, cases, draw, gs};

    type Parts = ([String; 4], u64, bool);

    fn parts(tc: &TestCase) -> Parts {
        let text = || draw(tc, "[a\",]{0,2}");
        (
            [text(), text(), text(), text()],
            draw(tc, 0_u64..2),
            draw(tc, Gen(gs::booleans())),
        )
    }

    fn seal((_, _, approval): &Parts, secret: &[u8; 32]) -> Result<ShownSeal, CellError> {
        let purpose = if *approval {
            SealPurpose::ApprovalShown
        } else {
            SealPurpose::RecordShown
        };
        ShownSeal::new(secret, purpose)
    }

    fn binding(([object_type, object_id, scope, reader], version, _): &Parts) -> SealBinding<'_> {
        SealBinding {
            object_type,
            object_id,
            scope,
            reader,
            definitions_version: *version,
        }
    }

    #[hegel::test(cases(512))]
    fn a_seal_opens_only_unchanged_for_the_same_purpose_and_binding(tc: TestCase) {
        let secret = [draw(&tc, Gen(gs::integers::<u8>())); 32];
        let content = draw(&tc, VecOf(Gen(gs::integers::<u8>()), 0..48));
        let nonce = [draw(&tc, Gen(gs::integers::<u8>())); 24];
        let (made, asked) = (parts(&tc), parts(&tc));
        let text = seal(&made, &secret).and_then(|seal| {
            seal.seal(&binding(&made), &content, |bytes| {
                *bytes = nonce;
                Ok(())
            })
        });
        let open = |parts: &Parts, secret: &[u8; 32], text: &str| {
            seal(parts, secret).map(|seal| seal.open(&binding(parts), text))
        };
        let Ok(text) = text else {
            panic!("sealing failed: {text:?}");
        };
        assert!(matches!(open(&made, &secret, &text), Ok(Some(found)) if *found == content));
        assert!(
            matches!(open(&asked, &secret, &text), Ok(found) if found.is_some() == (made == asked))
        );
        assert!(matches!(
            open(&made, &secret.map(|byte| !byte), &text),
            Ok(None)
        ));

        let at = draw(&tc, 0_usize..text.len());
        let replacement = draw(&tc, "[A-Za-z0-9_=-]");
        let altered: String = text
            .char_indices()
            .map(|(index, kept)| {
                if index == at {
                    replacement.clone()
                } else {
                    kept.to_string()
                }
            })
            .collect();
        let shortened: String = text.chars().take(at).collect();
        assert!(
            matches!(open(&made, &secret, &altered), Ok(found) if found.is_some() == (altered == text))
        );
        assert!(matches!(open(&made, &secret, &shortened), Ok(None)));
    }
}
