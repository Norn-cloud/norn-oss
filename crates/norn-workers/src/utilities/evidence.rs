use std::collections::BTreeSet;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{
    Artifact, EvidenceProvenance, Parsed, Result, WorkerError, invalid,
    media::archive::{self, ArchiveFormat, Member},
};

const MANIFEST: &str = "manifest.json";
const SIGNATURE: &str = "manifest.ed25519";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u8,
    pub artifacts: Vec<ArtifactEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEntry {
    pub name: String,
    pub evidence: EvidenceProvenance,
}

#[derive(Clone, Copy)]
pub enum Signing<'a> {
    Unsigned,
    Ed25519(&'a SigningKey),
}

#[derive(Clone, Copy)]
pub enum Verification<'a> {
    Unsigned,
    Ed25519(&'a VerifyingKey),
}

/// Build a byte-reproducible audit pack. An optional Ed25519 signature covers
/// the RFC 8785 bytes of the SHA-256 manifest.
pub fn pack(artifacts: &[Member], signing: Signing<'_>) -> Result<Artifact> {
    if artifacts
        .iter()
        .any(|member| matches!(member.name.as_str(), MANIFEST | SIGNATURE))
    {
        return Err(invalid("evidence pack", "artifact name is reserved"));
    }
    let manifest = manifest(artifacts.iter());
    let json = canonical(&manifest)?;
    let signature = match signing {
        Signing::Unsigned => None,
        Signing::Ed25519(key) => Some(key.sign(&json).to_bytes().to_vec()),
    };
    let mut members = artifacts.to_vec();
    if let Some(bytes) = signature {
        members.push(Member {
            name: SIGNATURE.to_owned(),
            bytes,
        });
    }
    members.push(Member {
        name: MANIFEST.to_owned(),
        bytes: json.clone(),
    });
    let packed = archive::pack(&members, ArchiveFormat::Zip)?;
    Ok(Artifact::new(&json, packed.bytes, Vec::new()))
}

/// Verify manifest bytes, complete membership, digests and requested signature
/// policy. The trusted verifying key is supplied outside the pack.
pub fn verify(bytes: &[u8], verification: Verification<'_>) -> Result<Parsed<Manifest>> {
    let pack = archive::unpack(bytes, ArchiveFormat::Zip)?;
    let members = &pack.value;
    let manifest_bytes = members
        .iter()
        .find(|member| member.name == MANIFEST)
        .ok_or(WorkerError::Integrity("missing manifest"))?
        .bytes
        .as_slice();
    let expected: Manifest = serde_json::from_slice(manifest_bytes)
        .map_err(|error| invalid("evidence manifest", error))?;
    if expected.version != 1 || canonical(&expected)? != manifest_bytes {
        return Err(WorkerError::Integrity(
            "noncanonical or unsupported manifest",
        ));
    }
    let signature = members.iter().find(|member| member.name == SIGNATURE);
    match (verification, signature) {
        (Verification::Unsigned, None) => {}
        (Verification::Ed25519(key), Some(signature)) => {
            let signature = Signature::from_slice(&signature.bytes)
                .map_err(|error| invalid("Ed25519 signature", error))?;
            if key.verify_strict(manifest_bytes, &signature).is_err() {
                return Err(WorkerError::Integrity("invalid signature"));
            }
        }
        _ => return Err(WorkerError::Integrity("unexpected signature policy")),
    }
    let actual = manifest(
        members
            .iter()
            .filter(|member| !matches!(member.name.as_str(), MANIFEST | SIGNATURE)),
    );
    let names: BTreeSet<_> = expected.artifacts.iter().map(|entry| &entry.name).collect();
    if names.len() != expected.artifacts.len() || expected != actual {
        return Err(WorkerError::Integrity(
            "artifact membership or digest mismatch",
        ));
    }
    Ok(Parsed {
        value: expected,
        source: pack.source,
        losses: pack.losses,
    })
}

fn manifest<'a>(members: impl Iterator<Item = &'a Member>) -> Manifest {
    let mut artifacts: Vec<_> = members
        .map(|member| ArtifactEntry {
            name: member.name.clone(),
            evidence: EvidenceProvenance::of(&member.bytes),
        })
        .collect();
    artifacts.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Manifest {
        version: 1,
        artifacts,
    }
}

fn canonical(manifest: &Manifest) -> Result<Vec<u8>> {
    norn_canonical::canonical_json_exact_of(manifest)
        .map_err(|error| invalid("evidence manifest", error))
}
