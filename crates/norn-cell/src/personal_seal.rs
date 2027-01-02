use std::fmt;

use aes_siv::KeyInit as _;
use aes_siv::siv::Aes256Siv;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use transparency_sha2::{Digest as _, Sha256};
use zeroize::{Zeroize as _, Zeroizing};

use crate::CellError;
use crate::binding_core::bind;

const FORMAT: &str = "norn-sealed-1";
const NAME_DOMAIN: &[u8] = b"norn.personal.key/1";
const SEAL_DOMAIN: &[u8] = b"norn.personal.seal/1";
const SIZES: [usize; 5] = [64, 256, 1_024, 4_096, 16_384];
const TAG_BYTES: usize = 16;
const KEY_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyOwner<'a> {
    pub organization: &'a str,
    pub environment: &'a str,
    pub home: &'a str,
    pub object_type: &'a str,
    pub record: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyName(String);

impl KeyName {
    #[doc = "`pub fn of(owner: &KeyOwner<'_>) -> Result<Self, CellError>`\n\n# Errors\n\n`Result<Self, CellError>`"]
    pub fn of(owner: &KeyOwner<'_>) -> Result<Self, CellError> {
        let bound = bind(&[
            NAME_DOMAIN,
            owner.organization.as_bytes(),
            owner.environment.as_bytes(),
            owner.home.as_bytes(),
            owner.object_type.as_bytes(),
            owner.record.as_bytes(),
        ])
        .ok_or(CellError::OutOfRange("personal key owner"))?;
        Ok(Self(hex::encode(Sha256::digest(bound))))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn stored(text: &str) -> Option<Self> {
        let whole = text.len() == KEY_BYTES
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        whole.then(|| Self(text.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed(String);

impl Sealed {
    #[must_use]
    pub fn stored(text: &str) -> Option<Self> {
        let sealed = Self(text.to_owned());
        let (key, property, content) = sealed.parts()?;
        KeyName::stored(key)?;
        let bytes = URL_SAFE_NO_PAD.decode(content).ok()?;
        let size = bytes.len().checked_sub(TAG_BYTES)?;
        (!property.is_empty() && SIZES.contains(&size)).then_some(sealed)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn property(&self) -> Option<&str> {
        self.parts().map(|(_, property, _)| property)
    }

    #[must_use]
    pub fn key(&self) -> Option<KeyName> {
        self.parts().and_then(|(key, _, _)| KeyName::stored(key))
    }

    #[must_use]
    pub fn is_for(&self, key: &KeyName, property: &str) -> bool {
        self.parts()
            .is_some_and(|(name, named, _)| name == key.as_str() && named == property)
    }

    fn parts(&self) -> Option<(&str, &str, &str)> {
        let mut parts = self.0.split(':');
        let (format, key, property, content) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        (format == FORMAT && parts.next().is_none()).then_some((key, property, content))
    }
}

pub struct DataKey(Zeroizing<[u8; KEY_BYTES]>);

impl fmt::Debug for DataKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DataKey(<redacted>)")
    }
}

impl DataKey {
    #[must_use]
    pub fn new(mut bytes: Vec<u8>) -> Option<Self> {
        let mut key = Zeroizing::new([0_u8; KEY_BYTES]);
        let whole = bytes.len() == KEY_BYTES;
        if whole {
            key.copy_from_slice(&bytes);
        }
        bytes.zeroize();
        whole.then_some(Self(key))
    }

    #[doc = "`pub fn seal(&self, name: &KeyName, property: &str, text: &str) -> Result<Sealed, CellError>`\n\n# Errors\n\n`Result<Sealed, CellError>`"]
    pub fn seal(&self, name: &KeyName, property: &str, text: &str) -> Result<Sealed, CellError> {
        if property.is_empty() || property.contains(':') {
            return Err(CellError::OutOfRange("personal property name"));
        }
        let padded = padded(text).ok_or(CellError::OutOfRange("personal text"))?;
        let sealed = self
            .cipher()
            .encrypt([bound(name, property)?], &padded)
            .map_err(|_size| CellError::OutOfRange("personal text"))?;
        Ok(Sealed(format!(
            "{FORMAT}:{}:{property}:{}",
            name.as_str(),
            URL_SAFE_NO_PAD.encode(sealed)
        )))
    }

    #[must_use]
    pub fn open(
        &self,
        name: &KeyName,
        property: &str,
        sealed: &Sealed,
    ) -> Option<Zeroizing<String>> {
        if !sealed.is_for(name, property) {
            return None;
        }
        let (_, _, content) = sealed.parts()?;
        let bytes = URL_SAFE_NO_PAD.decode(content).ok()?;
        let padded = Zeroizing::new(
            self.cipher()
                .decrypt([bound(name, property).ok()?], &bytes)
                .ok()?,
        );
        let (size, rest) = padded.split_first_chunk::<2>()?;
        let text = rest.get(..usize::from(u16::from_be_bytes(*size)))?;
        Some(Zeroizing::new(std::str::from_utf8(text).ok()?.to_owned()))
    }

    fn cipher(&self) -> Aes256Siv {
        Aes256Siv::new((&*self.0).into())
    }
}

fn bound(name: &KeyName, property: &str) -> Result<Vec<u8>, CellError> {
    bind(&[SEAL_DOMAIN, name.as_str().as_bytes(), property.as_bytes()])
        .ok_or(CellError::OutOfRange("personal property name"))
}

fn padded(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let size = u16::try_from(text.len()).ok()?;
    let used = text.len().checked_add(2)?;
    let whole = SIZES.into_iter().find(|size| used <= *size)?;
    let mut padded = Zeroizing::new(Vec::with_capacity(whole));
    padded.extend_from_slice(&size.to_be_bytes());
    padded.extend_from_slice(text.as_bytes());
    padded.resize(whole, 0);
    Some(padded)
}

#[cfg(test)]
mod tests {
    use super::{DataKey, KeyName, KeyOwner, Sealed};
    use crate::hegel_support::{Gen, TestCase, cases, draw, gs};

    type Owner = [String; 5];

    fn owner(tc: &TestCase) -> Owner {
        std::array::from_fn(|_part| draw(tc, "[a:]{0,2}"))
    }

    fn name([organization, environment, home, object_type, record]: &Owner) -> KeyName {
        KeyName::of(&KeyOwner {
            organization,
            environment,
            home,
            object_type,
            record,
        })
        .unwrap_or_else(|error| panic!("no key name: {error}"))
    }

    fn key(byte: u8) -> DataKey {
        DataKey::new(vec![byte; 64]).unwrap_or_else(|| panic!("no data key"))
    }

    #[hegel::test(cases(512))]
    fn personal_text_opens_only_with_its_key_person_and_property(tc: TestCase) {
        let text: String = draw(&tc, "[é\\x00-z]{0,300}");
        let byte = draw(&tc, Gen(gs::integers::<u8>()));
        let (made, asked) = (owner(&tc), owner(&tc));
        let property: String = draw(&tc, "[ab]{1,2}");
        let other: String = draw(&tc, "[ab]{1,2}");
        let seal = |text: &str| {
            key(byte)
                .seal(&name(&made), &property, text)
                .unwrap_or_else(|error| panic!("sealing failed: {error}"))
        };
        let sealed = seal(&text);
        assert_eq!(sealed, seal(&text));
        assert_eq!(Sealed::stored(sealed.as_str()), Some(sealed.clone()));
        let open = |byte: u8, owner: &Owner, property: &str, sealed: &Sealed| {
            key(byte)
                .open(&name(owner), property, sealed)
                .map(|text| text.to_string())
        };
        assert_eq!(open(byte, &made, &property, &sealed), Some(text.clone()));
        assert_eq!(open(!byte, &made, &property, &sealed), None);
        assert_eq!(
            open(byte, &asked, &property, &sealed).is_some(),
            made == asked
        );
        assert_eq!(
            open(byte, &made, &other, &sealed).is_some(),
            property == other
        );
        let renamed = Sealed(sealed.as_str().replacen(
            &format!(":{property}:"),
            &format!(":{other}:"),
            1,
        ));
        assert_eq!(
            open(byte, &made, &other, &renamed).is_some(),
            property == other
        );

        let at = draw(&tc, 0_usize..sealed.as_str().len());
        let replacement: String = draw(&tc, "[A-Za-z0-9_=:-]");
        let mut altered = sealed.as_str().to_owned();
        altered.replace_range(at..=at, &replacement);
        assert_eq!(
            Sealed::stored(&altered)
                .and_then(|altered| open(byte, &made, &property, &altered))
                .is_some(),
            altered == sealed.as_str()
        );
    }

    #[test]
    fn personal_text_shows_only_its_size_step() {
        let sealed = |length: usize| {
            key(7)
                .seal(&name(&owner_named("a")), "note", &"x".repeat(length))
                .map(|sealed| sealed.as_str().len())
        };
        let reached = norn_testkit::finite::check_oracle(
            [
                (0, 62),
                (63, 254),
                (255, 1_022),
                (1_023, 4_094),
                (4_095, 16_382),
            ],
            |(shortest, longest)| match (sealed(shortest), sealed(longest), sealed(longest + 1)) {
                (Ok(short), Ok(long), Ok(next)) if short == long && long < next => Ok(()),
                (Ok(short), Ok(long), Err(_)) if short == long && longest == 16_382 => Ok(()),
                other => Err(format!("{other:?}")),
            },
        );
        assert_eq!(reached, Ok(()));
    }

    fn owner_named(part: &str) -> Owner {
        std::array::from_fn(|_part| part.to_owned())
    }
}
