#![doc = " Versioned canonical JSON and hashing profiles for Norn artifact identities."]
#![doc = ""]
#![doc = " [`HashProfile::Norn1`] is the new identity format. [`HashProfile::Legacy0`]"]
#![doc = " is intentionally a compatibility adapter for the JSON hashing that existed"]
#![doc = " before this crate: compact Serde JSON with recursively ordered object keys,"]
#![doc = " the historical artifact null pruning, and an unprefixed SHA-256 digest."]
#![deny(
    clippy::float_arithmetic,
    clippy::integer_division,
    clippy::modulo_arithmetic,
    clippy::disallowed_types
)]

use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::str;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

mod byte_len;
mod direct;
pub mod hex;
pub mod number;
mod pretty;

pub use byte_len::{ByteCounter, CanonicalSink, byte_len_of, canonical_json_byte_len};
pub use direct::Sha256Sink;
pub use pretty::{canonical_json_pretty, canonical_json_pretty_of};

#[doc = " Deterministic per-thread work counters for the commit path."]
#[doc = ""]
#[doc = " Counts, never timings: each counter is the number of times a piece of work"]
#[doc = " ran on the current thread since the last [`counters::take`]. Without the"]
#[doc = " `counters` feature every function is an empty inline body and [`counters::take`]"]
#[doc = " returns zeros, so production builds pay nothing."]
pub mod counters {
    #[doc = " One counted kind of work."]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Counter {
        #[doc = " `norn_expr` expression or unary-test compilations."]
        ExpressionCompiles,
        #[doc = " Typed expression environments derived from a type catalog."]
        ExpressionEnvironmentBuilds,
        #[doc = " Governing-law payloads decoded from their artifact JSON."]
        LawDecodes,
        #[doc = " `TypeCatalog` constructions."]
        TypeCatalogBuilds,
        #[doc = " Effective object models derived by a `TypeCatalog`."]
        EffectiveModelBuilds,
        #[doc = " Calls into the storage engine: one per statement, and one per"]
        #[doc = " `execute_batch` script (schema setup, never on the commit path)."]
        #[doc = " Transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`) is excluded:"]
        #[doc = " it is a constant two statements per committed transaction."]
        SqlStatements,
        #[doc = " Rows inserted, updated or deleted by those statements."]
        RowsWritten,
        #[doc = " Parameter bytes bound to statements that write."]
        BytesWritten,
        #[doc = " SHA-256 identities computed through this crate."]
        Hashes,
    }

    #[doc = " A snapshot of every counter."]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Counts {
        #[doc = " See [`Counter::ExpressionCompiles`]."]
        pub expression_compiles: u64,
        #[doc = " See [`Counter::ExpressionEnvironmentBuilds`]."]
        pub expression_environment_builds: u64,
        #[doc = " See [`Counter::LawDecodes`]."]
        pub law_decodes: u64,
        #[doc = " See [`Counter::TypeCatalogBuilds`]."]
        pub type_catalog_builds: u64,
        #[doc = " See [`Counter::EffectiveModelBuilds`]."]
        pub effective_model_builds: u64,
        #[doc = " See [`Counter::SqlStatements`]."]
        pub sql_statements: u64,
        #[doc = " See [`Counter::RowsWritten`]."]
        pub rows_written: u64,
        #[doc = " See [`Counter::BytesWritten`]."]
        pub bytes_written: u64,
        #[doc = " See [`Counter::Hashes`]."]
        pub hashes: u64,
    }

    impl Counts {
        #[doc = " Every counter as a `(name, value)` pair, in declaration order."]
        #[must_use]
        pub const fn entries(&self) -> [(&'static str, u64); 9] {
            [
                ("expression_compiles", self.expression_compiles),
                (
                    "expression_environment_builds",
                    self.expression_environment_builds,
                ),
                ("law_decodes", self.law_decodes),
                ("type_catalog_builds", self.type_catalog_builds),
                ("effective_model_builds", self.effective_model_builds),
                ("sql_statements", self.sql_statements),
                ("rows_written", self.rows_written),
                ("bytes_written", self.bytes_written),
                ("hashes", self.hashes),
            ]
        }

        #[cfg(feature = "counters")]
        const fn slot(&mut self, counter: Counter) -> &mut u64 {
            match counter {
                Counter::ExpressionCompiles => &mut self.expression_compiles,
                Counter::ExpressionEnvironmentBuilds => &mut self.expression_environment_builds,
                Counter::LawDecodes => &mut self.law_decodes,
                Counter::TypeCatalogBuilds => &mut self.type_catalog_builds,
                Counter::EffectiveModelBuilds => &mut self.effective_model_builds,
                Counter::SqlStatements => &mut self.sql_statements,
                Counter::RowsWritten => &mut self.rows_written,
                Counter::BytesWritten => &mut self.bytes_written,
                Counter::Hashes => &mut self.hashes,
            }
        }
    }

    #[doc = " Whether this build counts."]
    pub const ENABLED: bool = cfg!(feature = "counters");

    #[cfg(feature = "counters")]
    std::thread_local! {
        static COUNTS: std::cell::Cell<Counts> = const { std::cell::Cell::new(Counts {
            expression_compiles: 0,
            expression_environment_builds: 0,
            law_decodes: 0,
            type_catalog_builds: 0,
            effective_model_builds: 0,
            sql_statements: 0,
            rows_written: 0,
            bytes_written: 0,
            hashes: 0,
        }) };
    }

    #[doc = " Add `amount` to `counter` on this thread."]
    #[inline]
    pub fn add(counter: Counter, amount: u64) {
        #[cfg(feature = "counters")]
        COUNTS.with(|counts| {
            let mut current = counts.get();
            let slot = current.slot(counter);
            *slot = slot.saturating_add(amount);
            counts.set(current);
        });
        #[cfg(not(feature = "counters"))]
        let _ = (counter, amount);
    }

    #[doc = " Add one to `counter` on this thread."]
    #[inline]
    pub fn bump(counter: Counter) {
        add(counter, 1);
    }

    #[doc = " Return this thread's counts and reset them to zero."]
    #[must_use]
    pub fn take() -> Counts {
        #[cfg(feature = "counters")]
        {
            COUNTS.with(|counts| counts.replace(Counts::default()))
        }
        #[cfg(not(feature = "counters"))]
        {
            Counts::default()
        }
    }
}

use number::NumberOrigin;
pub use number::{
    JsonNumber, JsonNumberKind, JsonTree, deserialize_json_tree, json_tree_from_value,
};

#[doc = " The Norn1 domain separator, including a trailing NUL as part of the tag."]
#[doc = ""]
#[doc = " The tag is deliberately a stable, human-readable byte string with an"]
#[doc = " explicit profile name and version. It is prepended verbatim to Norn1"]
#[doc = " canonical bytes before SHA-256; it is not used by Legacy0."]
pub const NORN1_DOMAIN_TAG: &[u8] = b"norn.canonical.json/norn1\0";

#[doc = " Maximum size of one normalized Norn1 number, in UTF-8 bytes."]
#[doc = ""]
#[doc = " This keeps an otherwise valid, adversarial exponent from forcing an"]
#[doc = " unbounded allocation during exact decimal expansion. It is part of the"]
#[doc = " Norn1 ingress profile; callers may impose a smaller document limit."]
pub const MAX_CANONICAL_NUMBER_BYTES: usize = 1_048_576;

#[doc = " Maximum cumulative UTF-8 bytes of decimal expansion (`output_len - raw_len`)"]
#[doc = " across Norn1 numbers in a single document, preventing many small exponential"]
#[doc = " tokens from amplifying memory while allowing large documents of plain numbers."]
pub const MAX_DOCUMENT_NUMBER_BYTES: usize = 4 * MAX_CANONICAL_NUMBER_BYTES;

#[doc = " Maximum nesting depth for Norn1 JSON values."]
#[doc = ""]
#[doc = " The root value starts at depth zero. The limit is deliberately broader than"]
#[doc = " the kernel's 32-level schema guards while still bounding recursive parser"]
#[doc = " and serializer stack use for generic JSON."]
pub const MAX_JSON_NESTING_DEPTH: usize = 256;

#[doc = " The registered hash profiles, in stable identifier order."]
pub const HASH_PROFILE_REGISTRY: &[HashProfile] = &[HashProfile::Legacy0, HashProfile::Norn1];

#[doc = " Versioned identity and canonicalization profiles."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashProfile {
    #[doc = " The pre-registry JSON artifact hash behavior."]
    Legacy0,
    #[doc = " The first versioned Norn canonical JSON profile."]
    Norn1,
}

impl HashProfile {
    #[doc = " Return the wire identifier for this profile."]
    #[must_use]
    pub const fn identifier(self) -> &'static str {
        match self {
            Self::Legacy0 => "legacy0",
            Self::Norn1 => "norn1",
        }
    }

    #[doc = " Return the numeric profile version."]
    #[must_use]
    pub const fn version(self) -> u8 {
        match self {
            Self::Legacy0 => 0,
            Self::Norn1 => 1,
        }
    }

    #[doc = " Return the hash domain tag, if this profile has one."]
    #[must_use]
    pub const fn domain_tag(self) -> Option<&'static [u8]> {
        match self {
            Self::Legacy0 => None,
            Self::Norn1 => Some(NORN1_DOMAIN_TAG),
        }
    }

    #[doc = " Canonicalize one JSON document according to this profile."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError`] when the input is invalid for the"]
    #[doc = " selected profile."]
    pub fn canonicalize_json(self, input: impl AsRef<[u8]>) -> Result<Vec<u8>, CanonicalJsonError> {
        match self {
            Self::Legacy0 => legacy_canonicalize_json(input.as_ref()),
            Self::Norn1 => canonicalize_json(input.as_ref()),
        }
    }

    #[doc = " Return the lower-case hexadecimal SHA-256 identity of one JSON"]
    #[doc = " document according to this profile."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError`] when the input cannot be canonicalized."]
    pub fn hash_json(self, input: impl AsRef<[u8]>) -> Result<String, CanonicalJsonError> {
        let digest = self.digest_json(input)?;
        Ok(hex::encode(&digest))
    }

    #[doc = " Return the raw SHA-256 digest of one JSON document according to this"]
    #[doc = " profile."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError`] when the input cannot be canonicalized."]
    pub fn digest_json(self, input: impl AsRef<[u8]>) -> Result<[u8; 32], CanonicalJsonError> {
        match self {
            Self::Legacy0 => {
                let bytes = legacy_canonicalize_json(input.as_ref())?;
                Ok(self.digest_canonical_bytes(bytes.as_slice()))
            }
            Self::Norn1 => {
                let value = parse(input.as_ref())?;
                let mut sink = Sha256Sink::new(self.domain_tag());
                let mut number_bytes = 0;
                write_value(&value, &mut sink, 0, false, &mut number_bytes)?;
                counters::bump(counters::Counter::Hashes);
                Ok(sink.finish())
            }
        }
    }

    #[doc = " Hash bytes that have already been canonicalized for this profile."]
    #[doc = ""]
    #[doc = " This method does not parse or validate `bytes`. Callers must obtain the"]
    #[doc = " bytes from [`HashProfile::canonicalize_json`] or [`serialize`]. Norn1"]
    #[doc = " hashes `NORN1_DOMAIN_TAG || bytes`; Legacy0 hashes `bytes` exactly."]
    #[must_use]
    pub fn hash_canonical_bytes(self, bytes: &[u8]) -> String {
        let digest = self.digest_canonical_bytes(bytes);
        hex::encode(&digest)
    }

    #[doc = " Return the digest for bytes that have already been canonicalized for"]
    #[doc = " this profile."]
    #[must_use]
    pub fn digest_canonical_bytes(self, bytes: &[u8]) -> [u8; 32] {
        counters::bump(counters::Counter::Hashes);
        let mut hasher = Sha256::new();
        if let Some(domain_tag) = self.domain_tag() {
            hasher.update(domain_tag);
        }
        hasher.update(bytes);
        hasher.finalize().into()
    }
}

impl Display for HashProfile {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.identifier())
    }
}

#[doc = " Compatibility hasher for the structured `norn-ir` Legacy0 commitments."]
#[doc = ""]
#[doc = " Each part is encoded as `SHA-256(label) || SHA-256(value)` and the final"]
#[doc = " digest is unprefixed. This is the byte-for-byte scheme used by the private"]
#[doc = " `StableHash` helper in `norn-ir`'s quantity-ledger boundary code. It is"]
#[doc = " separate from Norn1 canonical JSON and exists so those existing commitments"]
#[doc = " can be read without recomputation under a new profile."]
pub struct LegacyStableHasher {
    hasher: Sha256,
}

impl LegacyStableHasher {
    #[doc = " Start a Legacy0 structured commitment with its domain value."]
    #[must_use]
    pub fn new(domain: &[u8]) -> Self {
        let mut hasher = Self {
            hasher: Sha256::new(),
        };
        hasher.part(b"domain", domain);
        hasher
    }

    #[doc = " Add a marker part using the historical `marker` label."]
    pub fn marker(&mut self, marker: &[u8]) {
        self.part(b"marker", marker);
    }

    #[doc = " Add a UTF-8 text part with its caller-supplied label."]
    pub fn text(&mut self, label: &[u8], value: &str) {
        self.part(label, value.as_bytes());
    }

    #[doc = " Add one byte with its caller-supplied label."]
    pub fn byte(&mut self, label: &[u8], value: u8) {
        self.part(label, &[value]);
    }

    #[doc = " Add a big-endian `u64` with its caller-supplied label."]
    pub fn u64(&mut self, label: &[u8], value: u64) {
        self.part(label, value.to_be_bytes().as_slice());
    }

    #[doc = " Finish the commitment as lower-case hexadecimal SHA-256."]
    #[must_use]
    pub fn finish(self) -> String {
        counters::bump(counters::Counter::Hashes);
        hex::encode(&self.hasher.finalize())
    }

    fn part(&mut self, label: &[u8], value: &[u8]) {
        self.hasher.update(Sha256::digest(label));
        self.hasher.update(Sha256::digest(value));
    }
}

#[doc = " Return the complete profile registry."]
#[must_use]
pub const fn profile_registry() -> &'static [HashProfile] {
    HASH_PROFILE_REGISTRY
}

#[doc = " A parsed Norn1 JSON value."]
#[doc = ""]
#[doc = " Numbers are kept as normalized exact decimal strings rather than floating"]
#[doc = " point values. Object keys and string values are NFC-normalized when a value"]
#[doc = " is parsed or serialized."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    #[doc = " The JSON null value."]
    Null,
    #[doc = " A JSON boolean."]
    Bool(bool),
    #[doc = " An exact decimal JSON number in Norn1 form ([`parse_json_tokens`]:"]
    #[doc = " the number token as written)."]
    Number(String),
    #[doc = " A Unicode JSON string."]
    String(String),
    #[doc = " An ordered JSON array."]
    Array(Vec<JsonValue>),
    #[doc = " A JSON object. Keys are unique in this representation."]
    Object(BTreeMap<String, JsonValue>),
}

#[doc = " Errors returned while parsing, canonicalizing, or hashing JSON."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalJsonError {
    #[doc = " The input was not valid UTF-8."]
    InvalidUtf8 {
        #[doc = " The first byte that could not be decoded."]
        offset: usize,
    },
    #[doc = " The input was not valid JSON."]
    InvalidJson {
        #[doc = " The byte offset at which parsing stopped."]
        offset: usize,
        #[doc = " A stable, human-readable error description."]
        message: String,
    },
    #[doc = " An object contained duplicate keys, including keys that collide after"]
    #[doc = " NFC normalization."]
    DuplicateKey {
        #[doc = " The normalized duplicate key."]
        key: String,
        #[doc = " The byte offset of the duplicate key."]
        offset: usize,
    },
    #[doc = " A non-finite number was supplied to the Norn1 serializer."]
    NonFiniteNumber {
        #[doc = " The supplied spelling."]
        value: String,
        #[doc = " The byte offset of the value when parsing source JSON."]
        offset: usize,
    },
    #[doc = " A number did not follow the JSON decimal grammar."]
    InvalidDecimal {
        #[doc = " The supplied spelling."]
        value: String,
        #[doc = " The byte offset of the value when parsing source JSON."]
        offset: usize,
    },
    #[doc = " A decimal exponent or expansion could not be represented safely."]
    NumberTooLarge {
        #[doc = " The supplied spelling."]
        value: String,
        #[doc = " The byte offset of the value when parsing source JSON."]
        offset: usize,
    },
    #[doc = " A JSON value exceeded the profile's recursive nesting limit."]
    NestingTooDeep {
        #[doc = " The attempted depth, counting the root value as zero."]
        depth: usize,
        #[doc = " The maximum permitted depth."]
        limit: usize,
        #[doc = " The byte offset of the attempted value, or zero for programmatic values."]
        offset: usize,
    },
    #[doc = " Legacy0 could not parse its input with Serde JSON."]
    LegacyParse {
        #[doc = " The parser's error description."]
        message: String,
    },
    #[doc = " Legacy0 could not serialize its normalized Serde value."]
    LegacySerialize {
        #[doc = " The serializer's error description."]
        message: String,
    },
    #[doc = " A typed value could not be serialized to JSON"]
    #[doc = " ([`canonical_json_of`] or [`serialize_json_verbatim`])."]
    Serialize {
        #[doc = " The serializer's error description."]
        message: String,
    },
}

impl Display for CanonicalJsonError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUtf8 { offset } => {
                write!(formatter, "invalid UTF-8 at byte offset {offset}")
            }
            Self::InvalidJson { offset, message } => {
                write!(formatter, "invalid JSON at byte offset {offset}: {message}")
            }
            Self::DuplicateKey { key, offset } => {
                write!(
                    formatter,
                    "duplicate JSON key {key:?} at byte offset {offset}"
                )
            }
            Self::NonFiniteNumber { value, offset } => {
                write!(
                    formatter,
                    "non-finite number {value:?} at byte offset {offset}"
                )
            }
            Self::InvalidDecimal { value, offset } => {
                write!(
                    formatter,
                    "invalid decimal {value:?} at byte offset {offset}"
                )
            }
            Self::NumberTooLarge { value, offset } => {
                write!(
                    formatter,
                    "decimal {value:?} is too large at byte offset {offset}"
                )
            }
            Self::NestingTooDeep {
                depth,
                limit,
                offset,
            } => {
                write!(
                    formatter,
                    "JSON nesting depth {depth} exceeds limit {limit} at byte offset {offset}"
                )
            }
            Self::LegacyParse { message } => {
                write!(formatter, "Legacy0 JSON parse failed: {message}")
            }
            Self::LegacySerialize { message } => {
                write!(formatter, "Legacy0 JSON serialization failed: {message}")
            }
            Self::Serialize { message } => {
                write!(formatter, "JSON serialization failed: {message}")
            }
        }
    }
}

impl std::error::Error for CanonicalJsonError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Canonical,
    VerbatimStrings,
    RawTokens,
}

fn parse_with(bytes: &[u8], mode: ParseMode) -> Result<JsonValue, CanonicalJsonError> {
    let text = str::from_utf8(bytes).map_err(|error| CanonicalJsonError::InvalidUtf8 {
        offset: error.valid_up_to(),
    })?;
    Parser::new(text, mode).parse_document()
}

#[doc = " Parse and normalize one Norn1 JSON document."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError`] for invalid UTF-8, invalid JSON, duplicate"]
#[doc = " keys, non-finite numbers, or an unsupported exact decimal."]
pub fn parse(input: impl AsRef<[u8]>) -> Result<JsonValue, CanonicalJsonError> {
    parse_with(input.as_ref(), ParseMode::Canonical)
}

#[doc = " Parse one JSON document like [`parse`], with numbers normalized to exact"]
#[doc = " Norn1 decimal strings, but strings and object keys kept verbatim (no NFC"]
#[doc = " normalization): the exact ingress parse for runtime values, which"]
#[doc = " must not change user text. Hash the result with [`serialize`] for Norn1,"]
#[doc = " which normalizes. Exact-byte commitments instead retain the original input"]
#[doc = " or [`serialize_json_verbatim`] output; this parser validates those bytes,"]
#[doc = " but its normalized numbers must not replace the commitment's bytes."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same errors as [`parse`]."]
pub fn parse_json_verbatim(input: impl AsRef<[u8]>) -> Result<JsonValue, CanonicalJsonError> {
    parse_with(input.as_ref(), ParseMode::VerbatimStrings)
}

#[doc = " Parse one JSON document like [`parse_json_verbatim`], but with every"]
#[doc = " [`JsonValue::Number`] the validated number token exactly as written, not"]
#[doc = " expanded to a Norn1 decimal: the read for a consumer that parses numbers"]
#[doc = " itself (JCS's binary64 read), so an exponent such as `1e-1048576`"]
#[doc = " is never expanded and so never meets [`MAX_CANONICAL_NUMBER_BYTES`]."]
#[doc = " Duplicate member names are refused as by [`parse`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same errors as [`parse`], except a number's exact expansion."]
pub fn parse_json_tokens(input: impl AsRef<[u8]>) -> Result<JsonValue, CanonicalJsonError> {
    parse_with(input.as_ref(), ParseMode::RawTokens)
}

#[doc = " Encode a typed value as compact Serde JSON for an exact-byte commitment."]
#[doc = ""]
#[doc = " This preserves the existing `serde_json::to_vec` representation, including"]
#[doc = " typed field order, the active map backend, Unicode spelling, numeric tokens"]
#[doc = " and escaping. It does not apply Norn1 normalization or add a hash domain."]
#[doc = " Unlike [`canonical_json_of`], its bytes may depend on Serde JSON features."]
#[doc = " It preserves the typed serialization, not the original source document's"]
#[doc = " whitespace, escape spelling or number spelling lost during deserialization."]
#[doc = ""]
#[doc = " Callers retain their existing byte budgets and [`parse_json_verbatim`]"]
#[doc = " validation before committing these bytes: this function adds no validation,"]
#[doc = " number/depth limits or refusal policy. Use [`canonical_json_of`] for ordinary"]
#[doc = " Norn1 identities; use this path only when the commitment requires the exact"]
#[doc = " typed representation rather than Norn1 equivalence."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError::Serialize`] if Serde JSON cannot encode the value."]
pub fn serialize_json_verbatim<T: Serialize + ?Sized>(
    value: &T,
) -> Result<Vec<u8>, CanonicalJsonError> {
    serde_json::to_vec(value).map_err(|error| CanonicalJsonError::Serialize {
        message: error.to_string(),
    })
}

#[doc = " Sort generated JSON object keys without normalizing Unicode or number tokens."]
#[doc = ""]
#[doc = " PROOF-BIND-1: generated commitments have identical bytes under either Serde"]
#[doc = " map backend. Arrays retain order; strings retain their exact Unicode spelling,"]
#[doc = " and numbers retain the serialized token, without floating-point conversion."]
#[doc = " This is distinct from Norn1 equivalence and from raw source-byte commitments."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns serialization errors or the validation errors of [`parse_json_tokens`]."]
pub fn canonical_json_exact_of<T: Serialize + ?Sized>(
    value: &T,
) -> Result<Vec<u8>, CanonicalJsonError> {
    let bytes = serialize_json_verbatim(value)?;
    let tree = parse_json_tokens(&bytes)?;
    let mut output = String::with_capacity(bytes.len());
    let mut number_bytes = 0;
    write_value(&tree, &mut output, 0, false, &mut number_bytes)?;
    Ok(output.into_bytes())
}

#[doc = " Stream the same JSON bytes as [`serialize_json_verbatim`] into a writer."]
#[doc = ""]
#[doc = " This preserves Serde JSON's write boundaries so budget writers can refuse"]
#[doc = " oversized input without allocating the full encoded value."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the serialization or writer error, including any budget refusal."]
#[doc = " Writes completed before an error remain charged by the writer."]
pub fn meter_json_verbatim<W: std::io::Write, T: Serialize + ?Sized>(
    writer: W,
    value: &T,
) -> Result<(), serde_json::Error> {
    serde_json::to_writer(writer, value)
}

#[doc = " Alias for [`parse`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same errors as [`parse`]."]
pub fn parse_json(input: impl AsRef<[u8]>) -> Result<JsonValue, CanonicalJsonError> {
    parse(input)
}

#[doc = " Serialize a parsed or programmatically constructed value using Norn1."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError`] when a programmatically supplied number is"]
#[doc = " not a valid finite JSON decimal or when normalized object keys collide."]
pub fn serialize(value: &JsonValue) -> Result<Vec<u8>, CanonicalJsonError> {
    let mut output = String::new();
    let mut number_bytes = 0;
    write_value(value, &mut output, 0, true, &mut number_bytes)?;
    Ok(output.into_bytes())
}

#[doc = " Alias for [`serialize`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same errors as [`serialize`]."]
pub fn serialize_json(value: &JsonValue) -> Result<Vec<u8>, CanonicalJsonError> {
    serialize(value)
}

#[doc = " Parse and serialize one document using Norn1."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same errors as [`parse`] and [`serialize`]."]
pub fn canonicalize_json(input: impl AsRef<[u8]>) -> Result<Vec<u8>, CanonicalJsonError> {
    let input = input.as_ref();
    let value = parse(input)?;
    let mut output = String::with_capacity(input.len());
    let mut number_bytes = 0;
    write_value(&value, &mut output, 0, false, &mut number_bytes)?;
    Ok(output.into_bytes())
}

#[doc = " Norn1 canonical bytes of a typed value."]
#[doc = ""]
#[doc = " The value is encoded with Serde JSON and then parsed and re-serialized under"]
#[doc = " Norn1 (sorted keys, NFC strings, exact numbers), so the bytes never depend"]
#[doc = " on `serde_json`'s map backend. `preserve_order` (insertion order) is"]
#[doc = " feature-unified into any build that links `cedar-policy`. This is"]
#[doc = " the typed serialization path for Norn1 hashes. Existing exact-byte"]
#[doc = " commitments instead use [`serialize_json_verbatim`], also owned by this"]
#[doc = " crate; the skeleton guard rejects raw Serde JSON byte encodings elsewhere."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`CanonicalJsonError::Serialize`] if Serde JSON cannot encode the value,"]
#[doc = " or any Norn1 canonicalization error (for example a non-finite number)."]
#[doc = ""]
#[doc = " # Panics"]
#[doc = ""]
#[doc = " Debug builds only: if the direct encoding and the text path ever produce"]
#[doc = " different bytes (INGEST-CANONICAL-ONCE-1), which is a bug in this crate."]
pub fn canonical_json_of<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonicalJsonError> {
    if let Some(bytes) = direct::stream_to_vec(value) {
        #[cfg(debug_assertions)]
        assert_eq!(
            canonical_json_of_text(value).as_deref(),
            Ok(bytes.as_slice()),
            "the direct Norn1 encoding differs from the text path"
        );
        return Ok(bytes);
    }
    canonical_json_of_text(value)
}

#[doc = " [`canonical_json_of`] through Serde JSON text: encode, parse, re-serialize."]
fn canonical_json_of_text<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonicalJsonError> {
    let bytes = serde_json::to_vec(value).map_err(|error| CanonicalJsonError::Serialize {
        message: error.to_string(),
    })?;
    canonicalize_json(bytes)
}

#[doc = " Raw SHA-256 digest of `profile`'s canonical JSON for `value`, streaming"]
#[doc = " directly into a [`Sha256Sink`] without materializing canonical JSON bytes"]
#[doc = " or an intermediate value tree under [`HashProfile::Norn1`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`canonical_json_of`] for [`HashProfile::Norn1`], or"]
#[doc = " [`legacy_canonicalize_json`] for [`HashProfile::Legacy0`]."]
pub fn digest_of<T: Serialize + ?Sized>(
    profile: HashProfile,
    value: &T,
) -> Result<[u8; 32], CanonicalJsonError> {
    match profile {
        HashProfile::Legacy0 => {
            let bytes =
                serde_json::to_vec(value).map_err(|error| CanonicalJsonError::Serialize {
                    message: error.to_string(),
                })?;
            profile.digest_json(bytes)
        }
        HashProfile::Norn1 => {
            let mut sink = Sha256Sink::new(Some(NORN1_DOMAIN_TAG));
            if direct::stream_into(value, &mut sink) {
                let digest = sink.finish();
                #[cfg(debug_assertions)]
                {
                    let expected = canonical_json_of_text(value).map(|bytes| {
                        let mut check = Sha256::new();
                        check.update(NORN1_DOMAIN_TAG);
                        check.update(bytes.as_slice());
                        let out: [u8; 32] = check.finalize().into();
                        out
                    });
                    assert_eq!(
                        expected,
                        Ok(digest),
                        "the streaming Norn1 digest differs from the text path"
                    );
                }
                counters::bump(counters::Counter::Hashes);
                return Ok(digest);
            }
            let bytes = canonical_json_of_text(value)?;
            Ok(profile.digest_canonical_bytes(bytes.as_slice()))
        }
    }
}

#[doc = " Raw SHA-256 digest of `domain || canonical_json_of(value)`, streamed"]
#[doc = " directly without materializing canonical JSON bytes or an intermediate tree."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`canonical_json_of`]."]
pub fn domain_digest_of<T: Serialize + ?Sized>(
    domain: &[u8],
    value: &T,
) -> Result<[u8; 32], CanonicalJsonError> {
    let mut sink = Sha256Sink::new(Some(domain));
    if direct::stream_into(value, &mut sink) {
        let digest = sink.finish();
        #[cfg(debug_assertions)]
        {
            let expected = canonical_json_of_text(value).map(|bytes| {
                let mut check = Sha256::new();
                check.update(domain);
                check.update(bytes.as_slice());
                let out: [u8; 32] = check.finalize().into();
                out
            });
            assert_eq!(
                expected,
                Ok(digest),
                "the streaming Norn1 domain hash differs from the text path"
            );
        }
        counters::bump(counters::Counter::Hashes);
        return Ok(digest);
    }
    let bytes = canonical_json_of_text(value)?;
    counters::bump(counters::Counter::Hashes);
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes.as_slice());
    Ok(hasher.finalize().into())
}

#[doc = " Lower-case hexadecimal SHA-256 of `domain || canonical_json_of(value)`."]
#[doc = ""]
#[doc = " `domain` is the caller's own separator (for example"]
#[doc = " `b\"norn.action-effect.v1\\0\"`); the Norn1 profile tag is not added, so the"]
#[doc = " separator alone names the commitment."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`canonical_json_of`]."]
pub fn domain_hash_hex<T: Serialize + ?Sized>(
    domain: &[u8],
    value: &T,
) -> Result<String, CanonicalJsonError> {
    let digest = domain_digest_of(domain, value)?;
    Ok(hex::encode(&digest))
}

#[doc = " Hash one JSON document using an explicit profile."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError`] when the selected profile cannot"]
#[doc = " canonicalize the input."]
pub fn hash_json(
    profile: HashProfile,
    input: impl AsRef<[u8]>,
) -> Result<String, CanonicalJsonError> {
    profile.hash_json(input)
}

#[doc = " Apply the historical artifact null pruning, key ordering, and compact"]
#[doc = " Serde JSON serialization used by Legacy0."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError::LegacyParse`] or"]
#[doc = " [`CanonicalJsonError::LegacySerialize`] when Serde JSON rejects the input"]
#[doc = " or cannot serialize the normalized value."]
pub fn legacy_canonicalize_json(input: &[u8]) -> Result<Vec<u8>, CanonicalJsonError> {
    let value = serde_json::from_slice::<serde_json::Value>(input).map_err(|error| {
        CanonicalJsonError::LegacyParse {
            message: error.to_string(),
        }
    })?;
    number::legacy_canonicalize(value, NumberOrigin::Parsed)
}

#[doc = " Apply the historical Legacy0 transformation to an in-memory Serde JSON"]
#[doc = " value."]
#[doc = ""]
#[doc = " Numbers keep the value they were constructed with"]
#[doc = " ([`JsonNumber::from_serde`]), so a value built with `Number::from_f64`,"]
#[doc = " `json!`, or `serde_json::to_value` hashes identically whether or not"]
#[doc = " `serde_json/arbitrary_precision` is enabled. For JSON text use"]
#[doc = " [`legacy_canonicalize_json`], which reproduces the historical parse. A"]
#[doc = " value produced by `serde_json::from_slice` under `arbitrary_precision`"]
#[doc = " and passed here is treated as constructed and can differ by one bit from"]
#[doc = " the historical parse on near-halfway literals."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CanonicalJsonError::LegacyParse`] if the value contains a"]
#[doc = " number that is not a finite binary64 value, or"]
#[doc = " [`CanonicalJsonError::NestingTooDeep`] if nesting exceeds"]
#[doc = " [`MAX_JSON_NESTING_DEPTH`]."]
pub fn legacy_canonicalize_value(value: &serde_json::Value) -> Result<Vec<u8>, CanonicalJsonError> {
    number::legacy_canonicalize(value.clone(), NumberOrigin::Constructed)
}

#[doc = " Hash an already parsed Serde JSON value using Legacy0."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns the same serialization errors as [`legacy_canonicalize_value`]."]
pub fn legacy_hash_value(value: &serde_json::Value) -> Result<String, CanonicalJsonError> {
    let bytes = legacy_canonicalize_value(value)?;
    Ok(HashProfile::Legacy0.hash_canonical_bytes(bytes.as_slice()))
}

struct Parser<'a> {
    text: &'a str,
    input: &'a [u8],
    position: usize,
    mode: ParseMode,
    #[doc = " Cumulative expanded decimal bytes parsed in this document."]
    number_bytes: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, mode: ParseMode) -> Self {
        Self {
            text,
            input: text.as_bytes(),
            position: 0,
            mode,
            number_bytes: 0,
        }
    }

    fn parse_document(mut self) -> Result<JsonValue, CanonicalJsonError> {
        self.skip_whitespace();
        if self.peek().is_none() {
            return Err(self.invalid("a JSON value is required"));
        }
        let value = self.parse_value(0)?;
        self.skip_whitespace();
        if self.peek().is_some() {
            return Err(self.invalid("trailing characters"));
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, CanonicalJsonError> {
        self.skip_whitespace();
        if depth > MAX_JSON_NESTING_DEPTH {
            return Err(CanonicalJsonError::NestingTooDeep {
                depth,
                limit: MAX_JSON_NESTING_DEPTH,
                offset: self.position,
            });
        }
        if self.starts_with(b"NaN")
            || self.starts_with(b"+NaN")
            || self.starts_with(b"-NaN")
            || self.starts_with(b"Infinity")
            || self.starts_with(b"-Infinity")
            || self.starts_with(b"+Infinity")
        {
            let start = self.position;
            let value = self.take_token();
            return Err(CanonicalJsonError::NonFiniteNumber {
                value,
                offset: start,
            });
        }

        match self.peek() {
            Some(b'n') => {
                self.consume_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b't') => {
                self.consume_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.consume_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b'[') => self.parse_array(depth),
            Some(b'{') => self.parse_object(depth),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Number),
            Some(_) | None => Err(self.invalid("expected a JSON value")),
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, CanonicalJsonError> {
        self.expect_byte(b'[')?;
        self.skip_whitespace();
        let mut values = Vec::new();
        if self.peek() == Some(b']') {
            self.expect_byte(b']')?;
            return Ok(JsonValue::Array(values));
        }

        loop {
            let child_depth = next_depth(depth, self.position)?;
            values.push(self.parse_value(child_depth)?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.expect_byte(b',')?;
                    self.skip_whitespace();
                }
                Some(b']') => {
                    self.expect_byte(b']')?;
                    return Ok(JsonValue::Array(values));
                }
                Some(_) => return Err(self.invalid("expected ',' or ']' in array")),
                None => return Err(self.invalid("unterminated array")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, CanonicalJsonError> {
        self.expect_byte(b'{')?;
        self.skip_whitespace();
        let mut values = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.expect_byte(b'}')?;
            return Ok(JsonValue::Object(values));
        }

        loop {
            self.skip_whitespace();
            let key_offset = self.position;
            if self.peek() != Some(b'"') {
                return Err(self.invalid("object keys must be strings"));
            }
            let key = self.parse_string()?;
            match values.entry(key) {
                std::collections::btree_map::Entry::Occupied(occupied) => {
                    return Err(CanonicalJsonError::DuplicateKey {
                        key: occupied.key().clone(),
                        offset: key_offset,
                    });
                }
                std::collections::btree_map::Entry::Vacant(slot) => {
                    self.skip_whitespace();
                    self.expect_byte(b':')?;
                    let child_depth = next_depth(depth, self.position)?;
                    let value = self.parse_value(child_depth)?;
                    slot.insert(value);
                }
            }
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.expect_byte(b',')?;
                    self.skip_whitespace();
                }
                Some(b'}') => {
                    self.expect_byte(b'}')?;
                    return Ok(JsonValue::Object(values));
                }
                Some(_) => return Err(self.invalid("expected ',' or '}' in object")),
                None => return Err(self.invalid("unterminated object")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, CanonicalJsonError> {
        self.expect_byte(b'"')?;
        let start = self.position;
        while self
            .peek()
            .is_some_and(|byte| byte >= 0x20 && byte != b'"' && byte != b'\\')
        {
            self.position = self.position.saturating_add(1);
        }
        if self.peek() == Some(b'"') {
            let slice = self
                .text
                .get(start..self.position)
                .ok_or_else(|| self.invalid("string slice overflow"))?;
            self.expect_byte(b'"')?;
            return Ok(if self.mode == ParseMode::Canonical && !is_nfc(slice) {
                slice.nfc().collect()
            } else {
                slice.to_owned()
            });
        }

        let mut value = String::new();
        if self.position > start {
            let slice = self
                .text
                .get(start..self.position)
                .ok_or_else(|| self.invalid("string slice overflow"))?;
            value.push_str(slice);
        }
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.expect_byte(b'"')?;
                    return Ok(if self.mode == ParseMode::Canonical && !is_nfc(&value) {
                        value.nfc().collect()
                    } else {
                        value
                    });
                }
                Some(b'\\') => {
                    self.expect_byte(b'\\')?;
                    self.parse_escape(&mut value)?;
                }
                Some(byte) if byte < 0x20 => {
                    return Err(self.invalid("unescaped control character in string"));
                }
                Some(_) => {
                    let run_start = self.position;
                    while self
                        .peek()
                        .is_some_and(|byte| byte >= 0x20 && byte != b'"' && byte != b'\\')
                    {
                        self.position = self.position.saturating_add(1);
                    }
                    let slice = self
                        .text
                        .get(run_start..self.position)
                        .ok_or_else(|| self.invalid("string slice overflow"))?;
                    value.push_str(slice);
                }
                None => return Err(self.invalid("unterminated string")),
            }
        }
    }

    fn parse_escape(&mut self, output: &mut String) -> Result<(), CanonicalJsonError> {
        match self.bump()? {
            b'"' => output.push('"'),
            b'\\' => output.push('\\'),
            b'/' => output.push('/'),
            b'b' => output.push('\u{8}'),
            b'f' => output.push('\u{c}'),
            b'n' => output.push('\n'),
            b'r' => output.push('\r'),
            b't' => output.push('\t'),
            b'u' => {
                let first = self.parse_hex_u16()?;
                let character = if (0xD800..=0xDBFF).contains(&first) {
                    if self.bump()? != b'\\' || self.bump()? != b'u' {
                        return Err(
                            self.invalid("high surrogate must be followed by low surrogate")
                        );
                    }
                    let second = self.parse_hex_u16()?;
                    if !(0xDC00..=0xDFFF).contains(&second) {
                        return Err(
                            self.invalid("high surrogate must be followed by low surrogate")
                        );
                    }
                    let high = u32::from(first)
                        .checked_sub(0xD800)
                        .ok_or_else(|| self.invalid("invalid high surrogate"))?;
                    let low = u32::from(second)
                        .checked_sub(0xDC00)
                        .ok_or_else(|| self.invalid("invalid low surrogate"))?;
                    let codepoint = 0x1_0000_u32
                        .checked_add(
                            high.checked_mul(0x400)
                                .ok_or_else(|| self.invalid("Unicode code point overflow"))?,
                        )
                        .and_then(|value| value.checked_add(low))
                        .ok_or_else(|| self.invalid("Unicode code point overflow"))?;
                    char::from_u32(codepoint)
                        .ok_or_else(|| self.invalid("invalid Unicode code point"))?
                } else if (0xDC00..=0xDFFF).contains(&first) {
                    return Err(self.invalid("unpaired low surrogate"));
                } else {
                    char::from_u32(u32::from(first))
                        .ok_or_else(|| self.invalid("invalid Unicode code point"))?
                };
                output.push(character);
            }
            _ => return Err(self.invalid("invalid string escape")),
        }
        Ok(())
    }

    fn parse_hex_u16(&mut self) -> Result<u16, CanonicalJsonError> {
        let start = self.position;
        let end = start
            .checked_add(4)
            .ok_or_else(|| self.invalid("Unicode escape position overflow"))?;
        let digits = self
            .input
            .get(start..end)
            .ok_or_else(|| self.invalid("incomplete Unicode escape"))?;
        let mut value = 0_u16;
        for digit in digits {
            let nibble = hex_value(*digit)
                .ok_or_else(|| self.invalid("Unicode escape must contain four hex digits"))?;
            value = value
                .checked_mul(16)
                .and_then(|value| value.checked_add(u16::from(nibble)))
                .ok_or_else(|| self.invalid("Unicode escape overflow"))?;
        }
        self.position = end;
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<String, CanonicalJsonError> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.expect_byte(b'-')?;
        }

        match self.peek() {
            Some(b'0') => {
                self.expect_byte(b'0')?;
                if self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    return Err(self.invalid("leading zero in number"));
                }
            }
            Some(b'1'..=b'9') => self.consume_digits(),
            Some(_) | None => return Err(self.invalid("invalid number integer")),
        }

        if self.peek() == Some(b'.') {
            self.expect_byte(b'.')?;
            if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return Err(self.invalid("number fraction requires a digit"));
            }
            self.consume_digits();
        }

        if self.peek().is_some_and(|byte| byte == b'e' || byte == b'E') {
            self.bump()?;
            if self.peek().is_some_and(|byte| byte == b'+' || byte == b'-') {
                self.bump()?;
            }
            if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return Err(self.invalid("number exponent requires a digit"));
            }
            self.consume_digits();
        }

        let raw = self
            .text
            .get(start..self.position)
            .ok_or_else(|| self.invalid("number range overflow"))?;
        if self.mode == ParseMode::RawTokens {
            Ok(raw.to_owned())
        } else {
            normalize_number(raw, start, &mut self.number_bytes)
        }
    }

    fn consume_digits(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position = self.position.saturating_add(1);
        }
    }

    fn consume_literal(&mut self, literal: &[u8]) -> Result<(), CanonicalJsonError> {
        for expected in literal {
            if self.bump()? != *expected {
                return Err(self.invalid("invalid JSON literal"));
            }
        }
        Ok(())
    }

    fn skip_whitespace(&mut self) {
        while self
            .peek()
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.position = self.position.saturating_add(1);
        }
    }

    fn take_token(&mut self) -> String {
        let start = self.position;
        while self
            .peek()
            .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b',' | b']' | b'}'))
        {
            self.position = self.position.saturating_add(1);
        }
        self.text
            .get(start..self.position)
            .map_or_else(String::new, str::to_owned)
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), CanonicalJsonError> {
        let actual = self.bump()?;
        if actual == expected {
            Ok(())
        } else {
            Err(self.invalid("unexpected JSON character"))
        }
    }

    fn bump(&mut self) -> Result<u8, CanonicalJsonError> {
        let byte = self
            .input
            .get(self.position)
            .copied()
            .ok_or_else(|| self.invalid("unexpected end of JSON"))?;
        self.position = self
            .position
            .checked_add(1)
            .ok_or_else(|| self.invalid("JSON position overflow"))?;
        Ok(byte)
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn starts_with(&self, prefix: &[u8]) -> bool {
        self.input
            .get(self.position..)
            .is_some_and(|remaining| remaining.starts_with(prefix))
    }

    fn invalid(&self, message: &str) -> CanonicalJsonError {
        CanonicalJsonError::InvalidJson {
            offset: self.position,
            message: message.to_owned(),
        }
    }
}

#[doc = " Fast NFC check with an `is_ascii` short-circuit (every ASCII string is"]
#[doc = " already in Unicode NFC)."]
#[inline]
pub(crate) fn is_nfc(value: &str) -> bool {
    value.is_ascii()
        || unicode_normalization::is_nfc_quick(value.chars())
            == unicode_normalization::IsNormalized::Yes
}

#[doc = " [`nfc`] without copying text that is already in NFC (nearly all of it)."]
pub(crate) fn nfc_borrowed(value: &str) -> std::borrow::Cow<'_, str> {
    if is_nfc(value) {
        return std::borrow::Cow::Borrowed(value);
    }
    std::borrow::Cow::Owned(value.nfc().collect())
}

#[doc = " Fast NFC check with an `is_ascii` short-circuit (every ASCII string is"]
#[doc = " already in Unicode NFC)."]
#[inline]
#[must_use]
pub fn is_nfc_str(value: &str) -> bool {
    is_nfc(value)
}

#[doc = " Borrowed NFC normalization: avoids copying text that is already in NFC."]
#[inline]
#[must_use]
pub fn nfc_cow(value: &str) -> std::borrow::Cow<'_, str> {
    nfc_borrowed(value)
}

#[doc = " Write `value`'s Norn1 canonical JSON string (NFC, quoted, escaped) into any"]
#[doc = " [`CanonicalSink`]."]
#[inline]
pub fn write_canonical_str<S: CanonicalSink>(value: &str, sink: &mut S) {
    write_string(value, sink);
}

#[doc = " Write an already-NFC string as a quoted, escaped JSON string into any"]
#[doc = " [`CanonicalSink`]."]
#[inline]
pub fn write_canonical_str_raw<S: CanonicalSink>(value: &str, sink: &mut S) {
    write_string_raw(value, sink);
}

#[doc = " Append `value`'s Norn1 canonical JSON string (NFC, quoted, escaped) to"]
#[doc = " `output`: the bytes [`canonical_json_of`] writes for a string, for a caller"]
#[doc = " that composes canonical text from parts without copying them first."]
pub fn write_canonical_string(value: &str, output: &mut String) {
    write_string(value, output);
}

#[doc = " Unicode Normalization Form C of `value`: the form Norn1 canonicalizes"]
#[doc = " strings to, also an `EntityIR` v2 identity-key normalization step."]
#[must_use]
pub fn nfc(value: &str) -> String {
    if is_nfc(value) {
        return value.to_owned();
    }
    value.nfc().collect()
}

#[doc = " Unicode Normalization Form KC (compatibility composition) of `value`: an"]
#[doc = " `EntityIR` v2 identity-key normalization step."]
#[must_use]
pub fn nfkc(value: &str) -> String {
    value.nfkc().collect()
}

fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => value.checked_sub(b'0'),
        b'a'..=b'f' => value
            .checked_sub(b'a')
            .and_then(|digit| digit.checked_add(10)),
        b'A'..=b'F' => value
            .checked_sub(b'A')
            .and_then(|digit| digit.checked_add(10)),
        _ => None,
    }
}

struct DecimalParts<'a> {
    negative: bool,
    integer: &'a str,
    fraction: &'a str,
    exponent: i64,
}

fn decimal_parts(raw: &str, offset: usize) -> Result<DecimalParts<'_>, CanonicalJsonError> {
    if matches!(
        raw,
        "NaN" | "+NaN" | "-NaN" | "Infinity" | "-Infinity" | "+Infinity"
    ) {
        return Err(CanonicalJsonError::NonFiniteNumber {
            value: raw.to_owned(),
            offset,
        });
    }

    let magnitude = raw.strip_prefix('-').unwrap_or(raw);
    if magnitude.is_empty() {
        return Err(CanonicalJsonError::InvalidDecimal {
            value: raw.to_owned(),
            offset,
        });
    }

    let (mantissa, exponent_text) = match magnitude.find(['e', 'E']) {
        Some(index) => {
            let mantissa = magnitude
                .get(..index)
                .ok_or_else(|| invalid_decimal(raw, offset))?;
            let exponent = magnitude
                .get(
                    index
                        .checked_add(1)
                        .ok_or_else(|| invalid_decimal(raw, offset))?..,
                )
                .ok_or_else(|| invalid_decimal(raw, offset))?;
            (mantissa, Some(exponent))
        }
        None => (magnitude, None),
    };

    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (mantissa, ""),
    };
    if !valid_integer(integer)
        || (!fraction.is_empty() && !fraction.bytes().all(|byte| byte.is_ascii_digit()))
        || (mantissa.contains('.') && fraction.is_empty())
    {
        return Err(invalid_decimal(raw, offset));
    }

    let exponent = match exponent_text {
        Some(text) => {
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid_decimal(raw, offset));
            }
            match text.parse::<i64>() {
                Ok(value) => value,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow
                    ) =>
                {
                    return Err(number_too_large(raw, offset));
                }
                Err(_) => return Err(invalid_decimal(raw, offset)),
            }
        }
        None => 0,
    };

    Ok(DecimalParts {
        negative: raw.starts_with('-'),
        integer,
        fraction,
        exponent,
    })
}

#[doc = " Whether `raw` is already a Norn1-canonical integer or fractional decimal"]
#[doc = " string (`\"0\"`, optional `'-'` + `[1-9][0-9]*`, or optional `'-'` +"]
#[doc = " `(\"0\" | [1-9][0-9]*)` + `'.'` + `[0-9]*[1-9]`)."]
pub(crate) fn is_canonical_number(raw: &str) -> bool {
    if raw == "0" {
        return true;
    }
    let body = raw.strip_prefix('-').unwrap_or(raw);
    let bytes = body.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    let mut idx = 1_usize;
    if first == b'0' {
        if bytes.get(idx) != Some(&b'.') {
            return false;
        }
    } else if first.is_ascii_digit() {
        while bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            idx = idx.saturating_add(1);
        }
        if idx == bytes.len() {
            return true;
        }
        if bytes.get(idx) != Some(&b'.') {
            return false;
        }
    } else {
        return false;
    }
    let frac_start = idx.saturating_add(1);
    let Some(frac) = bytes.get(frac_start..) else {
        return false;
    };
    let Some(&last) = frac.last() else {
        return false;
    };
    if !matches!(last, b'1'..=b'9') {
        return false;
    }
    frac.iter().all(u8::is_ascii_digit)
}

pub(crate) fn normalize_number_cow<'a>(
    raw: &'a str,
    offset: usize,
    budget: &mut usize,
) -> Result<std::borrow::Cow<'a, str>, CanonicalJsonError> {
    if is_canonical_number(raw) {
        charge_number_bytes(raw, offset, raw.len(), budget)?;
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    normalize_number_slow(raw, offset, budget).map(std::borrow::Cow::Owned)
}

fn normalize_number(
    raw: &str,
    offset: usize,
    budget: &mut usize,
) -> Result<String, CanonicalJsonError> {
    if is_canonical_number(raw) {
        charge_number_bytes(raw, offset, raw.len(), budget)?;
        return Ok(raw.to_owned());
    }
    normalize_number_slow(raw, offset, budget)
}

fn normalize_number_slow(
    raw: &str,
    offset: usize,
    budget: &mut usize,
) -> Result<String, CanonicalJsonError> {
    let parts = decimal_parts(raw, offset)?;
    let mut digits =
        String::with_capacity(parts.integer.len().saturating_add(parts.fraction.len()));
    digits.push_str(parts.integer);
    digits.push_str(parts.fraction);
    let significant_all = digits.trim_start_matches('0');
    if significant_all.is_empty() {
        charge_number_bytes(raw, offset, 1, budget)?;
        return Ok("0".to_owned());
    }
    let significant = significant_all.trim_end_matches('0');
    let trailing_zero_count = significant_all
        .len()
        .checked_sub(significant.len())
        .ok_or_else(|| invalid_decimal(raw, offset))?;
    let fraction_len =
        i64::try_from(parts.fraction.len()).map_err(|_error| number_too_large(raw, offset))?;
    let trailing_zero_count =
        i64::try_from(trailing_zero_count).map_err(|_error| number_too_large(raw, offset))?;
    let scale = parts
        .exponent
        .checked_sub(fraction_len)
        .and_then(|value| value.checked_add(trailing_zero_count))
        .ok_or_else(|| number_too_large(raw, offset))?;
    format_decimal(raw, offset, parts.negative, significant, scale, budget)
}

pub(crate) fn charge_number_bytes(
    raw: &str,
    offset: usize,
    output_len: usize,
    budget: &mut usize,
) -> Result<(), CanonicalJsonError> {
    let expansion = output_len.saturating_sub(raw.len());
    let next = budget
        .checked_add(expansion)
        .ok_or_else(|| number_too_large(raw, offset))?;
    if output_len > MAX_CANONICAL_NUMBER_BYTES || next > MAX_DOCUMENT_NUMBER_BYTES {
        return Err(number_too_large(raw, offset));
    }
    *budget = next;
    Ok(())
}

fn format_decimal(
    raw: &str,
    offset: usize,
    negative: bool,
    significant: &str,
    scale: i64,
    budget: &mut usize,
) -> Result<String, CanonicalJsonError> {
    let significant_len =
        i64::try_from(significant.len()).map_err(|_error| number_too_large(raw, offset))?;
    let decimal_position = significant_len
        .checked_add(scale)
        .ok_or_else(|| number_too_large(raw, offset))?;

    let sign_len = usize::from(negative);
    let output_len = if decimal_position <= 0 {
        let zero_count = decimal_position
            .checked_neg()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| number_too_large(raw, offset))?;
        sign_len
            .checked_add(2)
            .and_then(|length| length.checked_add(zero_count))
            .and_then(|length| length.checked_add(significant.len()))
    } else {
        let position =
            usize::try_from(decimal_position).map_err(|_error| number_too_large(raw, offset))?;
        if position < significant.len() {
            sign_len
                .checked_add(significant.len())
                .and_then(|length| length.checked_add(1))
        } else {
            sign_len.checked_add(position)
        }
    }
    .ok_or_else(|| number_too_large(raw, offset))?;
    charge_number_bytes(raw, offset, output_len, budget)?;

    let mut output = String::with_capacity(output_len);
    if negative {
        output.push('-');
    }
    if decimal_position <= 0 {
        output.push('0');
        output.push('.');
        let zero_count = decimal_position
            .checked_neg()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| number_too_large(raw, offset))?;
        append_zeros(&mut output, zero_count);
        output.push_str(significant);
    } else {
        let position =
            usize::try_from(decimal_position).map_err(|_error| number_too_large(raw, offset))?;
        if position < significant.len() {
            let left = significant
                .get(..position)
                .ok_or_else(|| invalid_decimal(raw, offset))?;
            let right = significant
                .get(position..)
                .ok_or_else(|| invalid_decimal(raw, offset))?;
            output.push_str(left);
            output.push('.');
            output.push_str(right);
        } else {
            output.push_str(significant);
            let zero_count = position
                .checked_sub(significant.len())
                .ok_or_else(|| invalid_decimal(raw, offset))?;
            append_zeros(&mut output, zero_count);
        }
    }
    Ok(output)
}

fn valid_integer(value: &str) -> bool {
    if value == "0" {
        return true;
    }
    let mut characters = value.chars();
    matches!(characters.next(), Some('1'..='9')) && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn invalid_decimal(value: &str, offset: usize) -> CanonicalJsonError {
    CanonicalJsonError::InvalidDecimal {
        value: value.to_owned(),
        offset,
    }
}

fn number_too_large(value: &str, offset: usize) -> CanonicalJsonError {
    CanonicalJsonError::NumberTooLarge {
        value: value.to_owned(),
        offset,
    }
}

pub(crate) fn next_depth(depth: usize, offset: usize) -> Result<usize, CanonicalJsonError> {
    let child_depth = depth
        .checked_add(1)
        .ok_or(CanonicalJsonError::NestingTooDeep {
            depth,
            limit: MAX_JSON_NESTING_DEPTH,
            offset,
        })?;
    if child_depth > MAX_JSON_NESTING_DEPTH {
        return Err(CanonicalJsonError::NestingTooDeep {
            depth: child_depth,
            limit: MAX_JSON_NESTING_DEPTH,
            offset,
        });
    }
    Ok(child_depth)
}

fn append_zeros(output: &mut String, count: usize) {
    for _ in 0..count {
        output.push('0');
    }
}

fn write_value<S: CanonicalSink>(
    value: &JsonValue,
    output: &mut S,
    depth: usize,
    normalize: bool,
    number_bytes: &mut usize,
) -> Result<(), CanonicalJsonError> {
    if depth > MAX_JSON_NESTING_DEPTH {
        return Err(CanonicalJsonError::NestingTooDeep {
            depth,
            limit: MAX_JSON_NESTING_DEPTH,
            offset: 0,
        });
    }
    match value {
        JsonValue::Null => output.push_str("null"),
        JsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        JsonValue::Number(value) => {
            if normalize {
                let normalized = normalize_number_cow(value, 0, number_bytes)?;
                output.push_str(&normalized);
            } else {
                output.push_str(value);
            }
        }
        JsonValue::String(value) => {
            if normalize {
                write_string(value, output);
            } else {
                write_string_raw(value, output);
            }
        }
        JsonValue::Array(values) => {
            output.push_char('[');
            let mut first = true;
            for value in values {
                if !first {
                    output.push_char(',');
                }
                first = false;
                let child_depth = next_depth(depth, 0)?;
                write_value(value, output, child_depth, normalize, number_bytes)?;
            }
            output.push_char(']');
        }
        JsonValue::Object(values) => write_object(values, output, depth, normalize, number_bytes)?,
    }
    Ok(())
}

fn write_object<S: CanonicalSink>(
    values: &BTreeMap<String, JsonValue>,
    output: &mut S,
    depth: usize,
    normalize: bool,
    number_bytes: &mut usize,
) -> Result<(), CanonicalJsonError> {
    let already_sorted = !normalize || values.keys().all(|key| is_nfc(key));
    output.push_char('{');
    if already_sorted {
        let mut first = true;
        for (key, value) in values {
            if !first {
                output.push_char(',');
            }
            first = false;
            write_string_raw(key, output);
            output.push_char(':');
            let child_depth = next_depth(depth, 0)?;
            write_value(value, output, child_depth, normalize, number_bytes)?;
        }
        output.push_char('}');
        return Ok(());
    }

    let mut entries = Vec::with_capacity(values.len());
    for (key, value) in values {
        entries.push((nfc_borrowed(key), value));
    }
    entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    for window in entries.windows(2) {
        if let [left, right] = window
            && left.0 == right.0
        {
            return Err(CanonicalJsonError::DuplicateKey {
                key: left.0.to_string(),
                offset: 0,
            });
        }
    }

    let mut first = true;
    for (key, value) in entries {
        if !first {
            output.push_char(',');
        }
        first = false;
        write_string_raw(&key, output);
        output.push_char(':');
        let child_depth = next_depth(depth, 0)?;
        write_value(value, output, child_depth, normalize, number_bytes)?;
    }
    output.push_char('}');
    Ok(())
}

pub(crate) fn write_string<S: CanonicalSink>(value: &str, output: &mut S) {
    let normalized = nfc_borrowed(value);
    write_string_raw(&normalized, output);
}

pub(crate) fn write_string_raw<S: CanonicalSink>(value: &str, output: &mut S) {
    output.push_char('"');
    let bytes = value.as_bytes();
    let mut start = 0_usize;
    let mut idx = 0_usize;
    while let Some(&byte) = bytes.get(idx) {
        if byte == b'"' || byte == b'\\' || byte < 0x20 {
            if idx > start
                && let Some(plain) = value.get(start..idx)
            {
                output.push_str(plain);
            }
            write_escaped(char::from(byte), output);
            idx = idx.saturating_add(1);
            start = idx;
        } else {
            idx = idx.saturating_add(1);
        }
    }
    if start < bytes.len()
        && let Some(tail) = value.get(start..)
    {
        output.push_str(tail);
    }
    output.push_char('"');
}

#[doc = " One character [`write_string`] escapes."]
fn write_escaped<S: CanonicalSink>(character: char, output: &mut S) {
    match character {
        '"' => output.push_str("\\\""),
        '\\' => output.push_str("\\\\"),
        '\u{8}' => output.push_str("\\b"),
        '\u{c}' => output.push_str("\\f"),
        '\n' => output.push_str("\\n"),
        '\r' => output.push_str("\\r"),
        '\t' => output.push_str("\\t"),
        character => output.push_unicode_escape(character),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_arch = "wasm32"))]
    use norn_testkit::hegel::{
        self, Hegel,
        generators::{self as gs, Generator as _, PrintableGenerator},
    };

    #[cfg(not(target_arch = "wasm32"))]
    fn json_values() -> impl PrintableGenerator<JsonValue> {
        let leaf = hegel::one_of![
            gs::just(JsonValue::Null),
            gs::booleans().map(JsonValue::Bool),
            gs::sampled_from(&["0", "1", "-1", "1.25", "10.0", "0.0010", "1e3", "-2.50e-2"])
                .map(|number| JsonValue::Number(number.to_owned())),
            gs::text().max_size(7).map(JsonValue::String),
        ];
        gs::recursive(leaf, |inner| {
            let key = gs::text()
                .alphabet("abcdefghijklmnopqrstuvwxyz")
                .max_size(7);
            hegel::one_of![
                gs::vecs(inner.clone()).max_size(3).map(JsonValue::Array),
                gs::btree_maps(key, inner)
                    .max_size(3)
                    .map(JsonValue::Object),
            ]
        })
        .max_depth(3)
        .max_leaves(32)
    }

    fn nested_array_json(depth: usize) -> String {
        let mut value = String::new();
        for _ in 0..depth {
            value.push('[');
        }
        value.push('0');
        for _ in 0..depth {
            value.push(']');
        }
        value
    }

    fn nested_array_value(depth: usize) -> JsonValue {
        let mut value = JsonValue::Number("0".to_owned());
        for _ in 0..depth {
            value = JsonValue::Array(vec![value]);
        }
        value
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn parse_serialize_parse_is_stable() {
        Hegel::new(|tc| {
            let value = tc.draw(json_values());
            let bytes = serialize(&value).expect("serialize generated JSON");
            let parsed = parse(&bytes).expect("parse canonical JSON");
            let roundtrip = serialize(&parsed).expect("serialize parsed JSON");
            assert_eq!(roundtrip, bytes);
            assert_eq!(parse(&roundtrip), Ok(parsed));
        })
        .settings(norn_testkit::hegel_settings(256))
        .run();
    }

    #[test]
    fn norn1_rejects_duplicate_keys_and_non_finite_numbers() {
        crate::check_property(0..=64, |i| {
            for key in ["é", "e\\u0301"] {
                let input = format!(r#"{{"{i}é":1,"{i}{key}":2}}"#);
                assert!(matches!(
                    parse(input),
                    Err(CanonicalJsonError::DuplicateKey { .. })
                ));
            }
        });
        for sign in ["", "-"] {
            for token in ["NaN", "Infinity"] {
                let text = format!("{sign}{token}");
                assert!(matches!(
                    parse(&text),
                    Err(CanonicalJsonError::NonFiniteNumber { .. })
                ));
                assert!(matches!(
                    serialize(&JsonValue::Number(text)),
                    Err(CanonicalJsonError::NonFiniteNumber { .. })
                ));
            }
        }
    }

    #[test]
    fn norn1_bounds_parse_and_serialize_nesting() {
        crate::check_property(1..=MAX_JSON_NESTING_DEPTH + 2, |depth| {
            let input = nested_array_json(depth);
            let output = serialize(&nested_array_value(depth));
            let parsed = parse(&input);
            if depth <= MAX_JSON_NESTING_DEPTH {
                assert_eq!(output.expect("encoded"), input.as_bytes());
                assert_eq!(parsed.expect("decoded"), nested_array_value(depth));
            } else {
                for error in [output.expect_err("deep"), parsed.expect_err("deep")] {
                    assert!(
                        matches!(error,CanonicalJsonError::NestingTooDeep{depth,limit,..} if depth==MAX_JSON_NESTING_DEPTH+1 && limit==MAX_JSON_NESTING_DEPTH)
                    );
                }
            }
        });
    }
    #[test]
    fn norn1_rejects_cumulative_decimal_expansion_amplification() {
        crate::check_property(
            MAX_CANONICAL_NUMBER_BYTES - 1..=MAX_CANONICAL_NUMBER_BYTES + 1,
            |width| {
                for count in [1, 4, 5] {
                    let number = format!("1e{}", width.saturating_sub(1));
                    let input = format!("[{}]", vec![number; count].join(","));
                    let parsed = parse(input);
                    if width > MAX_CANONICAL_NUMBER_BYTES
                        || width.saturating_mul(count) > MAX_DOCUMENT_NUMBER_BYTES
                    {
                        assert!(matches!(
                            parsed,
                            Err(CanonicalJsonError::NumberTooLarge { .. })
                        ));
                    } else {
                        assert!(parsed.is_ok());
                    }
                }
            },
        );
    }
}

#[doc = " INGEST-CANONICAL-ONCE-1: the direct encoding agrees with the text path on"]
#[doc = " every value it accepts, and declines nothing the text path would accept"]
#[doc = " differently."]
#[cfg(test)]
mod direct_equivalence {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "equivalence test")]
    use std::collections::BTreeMap;

    #[cfg(not(target_arch = "wasm32"))]
    use norn_testkit::hegel::{
        self, Hegel,
        generators::{self as gs, Generator as _, PrintableGenerator},
    };
    use serde::Serialize;
    use serde::ser::SerializeMap as _;
    use serde_json::Value;

    use super::{canonical_json_of, canonical_json_of_text, direct, domain_hash_hex};

    #[doc = " Where the direct path answers, the text path answers the same bytes;"]
    #[doc = " where the direct encoding declines, the text path decides."]
    fn agrees<T: Serialize + ?Sized>(value: &T) -> bool {
        let text = canonical_json_of_text(value);
        let Some(bytes) = direct::stream_to_vec(value) else {
            return true;
        };
        text.as_deref() == Ok(bytes.as_slice())
            && domain_hash_hex(b"", value).is_ok()
            && super::digest_of(super::HashProfile::Norn1, value).is_ok()
            && super::byte_len_of(value) == Ok(bytes.len())
    }

    fn accepted<T: Serialize + ?Sized>(value: &T) -> bool {
        direct::stream_to_vec(value).is_some()
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Record {
        commit_seq: u64,
        name: Option<String>,
        skipped: Option<u8>,
        tags: Vec<char>,
        kind: Kind,
        nested: BTreeMap<String, Kind>,
        unit: (),
        signed: i128,
        ratio: f64,
        small: f32,
    }

    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Tagged {
        One { value: u8 },
    }

    #[derive(Serialize)]
    enum Kind {
        Unit,
        Newtype(String),
        Tuple(u8, bool),
        Struct { at: u64 },
    }

    #[derive(Serialize)]
    struct Wrapper(String);

    #[doc = " A map that writes one key twice."]
    struct Repeated;

    impl Serialize for Repeated {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry("a", &1)?;
            map.serialize_entry("a", &2)?;
            map.end()
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn kind(tc: &hegel::TestCase) -> Kind {
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => Kind::Unit,
            1 => Kind::Newtype(tc.draw(strings())),
            2 => Kind::Tuple(tc.draw(gs::integers::<u8>()), tc.draw(gs::booleans())),
            _ => Kind::Struct {
                at: tc.draw(gs::integers::<u64>()),
            },
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn typed_shapes_take_the_direct_path_and_agree() {
        assert_eq!(canonical_json_of(&f64::NAN).unwrap(), b"null");
        Hegel::new(|tc| {
            let count = tc.draw(gs::integers::<u8>().max_value(3));
            let record = Record {
                commit_seq: tc.draw(gs::integers::<u64>()),
                name: tc.draw(gs::optional(strings())),
                skipped: tc.draw(gs::optional(gs::integers::<u8>())),
                tags: tc.draw(gs::vecs(gs::characters()).max_size(3)),
                kind: kind(&tc),
                nested: (0..count).map(|at| (format!("k{at}"), kind(&tc))).collect(),
                unit: (),
                signed: tc.draw(gs::integers::<i128>()),
                ratio: f64::from_bits(tc.draw(gs::integers::<u64>())),
                small: f32::from_bits(tc.draw(gs::integers::<u32>())),
            };
            assert!(agrees(&record) && accepted(&record));
            let value = tc.draw(gs::integers::<u8>());
            let text = tc.draw(strings());
            let tuple = (Tagged::One { value }, Wrapper(text), [record.commit_seq]);
            assert!(agrees(&tuple));
            let exponent = tc.draw(gs::integers::<i8>().min_value(-20).max_value(20));
            let literal = format!("{}.{value}0E{exponent:+}", record.commit_seq);
            let raw = serde_json::value::RawValue::from_string(literal).unwrap();
            assert!(accepted(&raw) && agrees(&vec![raw.clone(), raw]));
        })
        .settings(norn_testkit::hegel_settings(256))
        .run();
    }

    #[test]
    fn what_the_text_path_must_decide_is_declined_or_refused_alike() {
        assert!(direct::stream_to_vec(&Repeated).is_none());
        assert!(canonical_json_of(&Repeated).is_err());
        let colliding: BTreeMap<&str, u8> = [("\u{e9}", 1), ("e\u{301}", 2)].into_iter().collect();
        assert!(agrees(&colliding));
        assert!(canonical_json_of(&colliding).is_err());
        let numbered: BTreeMap<u8, u8> = [(1, 2)].into_iter().collect();
        assert!(direct::stream_to_vec(&numbered).is_none());
        assert!(agrees(&numbered));
        assert!(direct::stream_to_vec(&serde_bytes_like()).is_none());
        let raw_object = serde_json::value::RawValue::from_string("{\"a\":1}".to_owned()).unwrap();
        assert!(direct::stream_to_vec(&raw_object).is_none());
        crate::check_property(300..=315, |depth| {
            let deep = (0..depth).fold(Value::Null, |v, _| Value::Array(vec![v]));
            assert!(direct::stream_to_vec(&deep).is_none());
            assert!(canonical_json_of(&deep).is_err());
        });
    }

    fn serde_bytes_like() -> impl Serialize {
        struct Bytes;
        impl Serialize for Bytes {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_bytes(b"ab")
            }
        }
        Bytes
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn strings() -> impl PrintableGenerator<String> {
        const EDGE_CASES: [char; 12] = [
            'a', 'e', '\u{301}', 'é', '"', '\\', '\n', '\u{1}', '\u{1f}', '\u{7f}', '\u{2028}',
            '😀',
        ];
        gs::vecs(hegel::one_of![
            gs::sampled_from(&EDGE_CASES),
            gs::characters()
        ])
        .max_size(5)
        .map(|chars| chars.into_iter().collect())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn json_values() -> impl PrintableGenerator<Value> {
        let leaf = hegel::one_of![
            gs::just(Value::Null),
            gs::booleans().map(Value::Bool),
            gs::integers::<i64>().map(Value::from),
            gs::integers::<u64>().map(Value::from),
            gs::floats::<f64>()
                .allow_nan(true)
                .allow_infinity(true)
                .map(Value::from),
            strings().map(Value::String),
        ];
        gs::recursive(leaf, |inner| {
            hegel::one_of![
                gs::vecs(inner.clone()).max_size(4).map(Value::Array),
                gs::btree_maps(strings(), inner)
                    .max_size(4)
                    .map(|map| Value::Object(map.into_iter().collect())),
            ]
        })
        .max_depth(4)
        .max_leaves(48)
    }

    #[doc = " The string writer as it was: NFC, then one character at a time."]
    fn write_string_by_character(value: &str) -> String {
        let mut output = String::from("\"");
        for character in super::nfc(value).chars() {
            match character {
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                '\u{8}' => output.push_str("\\b"),
                '\u{c}' => output.push_str("\\f"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                character if character <= '\u{1f}' => {
                    std::fmt::Write::write_fmt(
                        &mut output,
                        format_args!("\\u{:04x}", u32::from(character)),
                    )
                    .unwrap();
                }
                character => output.push(character),
            }
        }
        output.push('"');
        output
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arbitrary_values_agree() {
        Hegel::new(|tc| {
            let value = tc.draw(json_values());
            assert!(agrees(&value));
            assert_eq!(
                super::canonical_json_byte_len(&value),
                super::canonical_json_of(&value).map(|bytes| bytes.len())
            );
        })
        .settings(norn_testkit::hegel_settings(2_000))
        .run();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn strings_are_written_as_one_character_at_a_time() {
        Hegel::new(|tc| {
            let value = tc.draw(strings());
            let mut output = String::new();
            super::write_string(&value, &mut output);
            assert_eq!(output, write_string_by_character(&value));
        })
        .settings(norn_testkit::hegel_settings(2_000))
        .run();
    }
}

#[cfg(test)]
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
