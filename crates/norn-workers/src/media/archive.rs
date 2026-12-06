use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};

use ruzstd::{
    decoding::StreamingDecoder,
    encoding::{CompressionLevel, compress_to_vec},
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    Artifact, EvidenceProvenance, MAX_EXPANDED_BYTES, Parsed, Result, WorkerError, invalid,
    limit_input,
};

const MAX_MEMBERS: usize = 2048;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarZstd,
}

/// Pack a normalized archive. The source digest covers member names and hashes
/// in sorted order, independent of the order supplied by the caller.
pub fn pack(members: &[Member], format: ArchiveFormat) -> Result<Artifact> {
    let members = sorted(members)?;
    let inventory: Vec<_> = members
        .iter()
        .map(|member| (&member.name, EvidenceProvenance::of(&member.bytes)))
        .collect();
    let inventory = norn_canonical::canonical_json_exact_of(&inventory)
        .map_err(|error| invalid("archive inventory", error))?;
    let bytes = match format {
        ArchiveFormat::Zip => zip(&members)?,
        ArchiveFormat::Tar => tar(&members)?,
        ArchiveFormat::TarZstd => {
            compress_to_vec(tar(&members)?.as_slice(), CompressionLevel::Fastest)
        }
    };
    limit_input(&bytes)?;
    Ok(Artifact::new(&inventory, bytes, Vec::new()))
}

/// Read regular files only and return them in name order.
pub fn unpack(bytes: &[u8], format: ArchiveFormat) -> Result<Parsed<Vec<Member>>> {
    limit_input(bytes)?;
    let mut members = match format {
        ArchiveFormat::Zip => unzip(bytes)?,
        ArchiveFormat::Tar => untar(bytes)?,
        ArchiveFormat::TarZstd => untar(&decompress(bytes)?)?,
    };
    sorted(&members)?;
    members.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(Parsed::new(bytes, members, Vec::new()))
}

/// Encode bytes as a Zstandard frame using the pure-Rust encoder.
pub fn compress_zstd(bytes: &[u8]) -> Result<Artifact> {
    limit_input(bytes)?;
    let compressed = compress_to_vec(bytes, CompressionLevel::Fastest);
    Ok(Artifact::new(bytes, compressed, Vec::new()))
}

/// Decode exactly one bounded Zstandard frame.
pub fn decompress_zstd(bytes: &[u8]) -> Result<Artifact> {
    limit_input(bytes)?;
    Ok(Artifact::new(bytes, decompress(bytes)?, Vec::new()))
}

fn decompress(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = StreamingDecoder::new(bytes).map_err(|error| invalid("Zstandard", error))?;
    let output = read_bounded(&mut decoder, MAX_EXPANDED_BYTES)?;
    if !decoder.get_ref().is_empty() {
        return Err(invalid("Zstandard", "unexpected bytes after the frame"));
    }
    Ok(output)
}

pub(crate) fn check_zip(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|error| invalid("ZIP", error))?;
    if archive.has_duplicate_names() {
        return Err(invalid("ZIP", "duplicate member name"));
    }
    if archive.len() > MAX_MEMBERS {
        return Err(WorkerError::Limit("archive members"));
    }
    let mut names = BTreeSet::new();
    let mut expanded = 0_usize;
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|error| invalid("ZIP", error))?;
        let name = file.name().map_err(|error| invalid("ZIP name", error))?;
        validate_name(name.trim_end_matches('/'))?;
        if !names.insert(name.trim_end_matches('/').to_owned()) {
            return Err(invalid("ZIP", "duplicate member name"));
        }
        if file.is_symlink() {
            return Err(invalid("ZIP", "symbolic links are unsupported"));
        }
        expanded = expanded.saturating_add(usize::try_from(file.size()).unwrap_or(usize::MAX));
        if expanded > MAX_EXPANDED_BYTES {
            return Err(WorkerError::Limit("expanded archive bytes"));
        }
    }
    Ok(archive)
}

fn unzip(bytes: &[u8]) -> Result<Vec<Member>> {
    let mut archive = check_zip(bytes)?;
    let mut members = Vec::new();
    let mut budget = MAX_EXPANDED_BYTES;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|error| invalid("ZIP", error))?;
        if file.is_dir() {
            continue;
        }
        let name = file
            .name()
            .map_err(|error| invalid("ZIP name", error))?
            .into_owned();
        let data = read_bounded(&mut file, budget)?;
        budget = budget.saturating_sub(data.len());
        members.push(Member { name, bytes: data });
    }
    Ok(members)
}

fn untar(bytes: &[u8]) -> Result<Vec<Member>> {
    let mut archive = tar::Archive::new(bytes);
    let entries = archive.entries().map_err(|error| invalid("TAR", error))?;
    let mut members = Vec::new();
    let mut budget = MAX_EXPANDED_BYTES;
    for (index, entry) in entries.enumerate() {
        if index >= MAX_MEMBERS {
            return Err(WorkerError::Limit("archive members"));
        }
        let mut entry = entry.map_err(|error| invalid("TAR", error))?;
        let path = entry.path_bytes();
        let name = std::str::from_utf8(&path).map_err(|error| invalid("TAR path", error))?;
        validate_name(name.trim_end_matches('/'))?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err(invalid("TAR", "only files and directories are supported"));
        }
        let name = name.to_owned();
        let data = read_bounded(&mut entry, budget)?;
        budget = budget.saturating_sub(data.len());
        members.push(Member { name, bytes: data });
    }
    Ok(members)
}

fn zip(members: &[&Member]) -> Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    for member in members {
        writer
            .start_file(&member.name, options)
            .map_err(|error| invalid("ZIP", error))?;
        writer
            .write_all(&member.bytes)
            .map_err(|error| invalid("ZIP", error))?;
    }
    let output = writer.finish().map_err(|error| invalid("ZIP", error))?;
    Ok(output.into_inner())
}

fn tar(members: &[&Member]) -> Result<Vec<u8>> {
    let mut writer = tar::Builder::new(Vec::new());
    writer.mode(tar::HeaderMode::Deterministic);
    for member in members {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_size(as_u64(member.bytes.len()));
        writer
            .append_data(&mut header, &member.name, member.bytes.as_slice())
            .map_err(|error| invalid("TAR", error))?;
    }
    writer.into_inner().map_err(|error| invalid("TAR", error))
}

fn sorted(members: &[Member]) -> Result<Vec<&Member>> {
    if members.len() > MAX_MEMBERS {
        return Err(WorkerError::Limit("archive members"));
    }
    let mut sorted: Vec<_> = members.iter().collect();
    sorted.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut total = 0_usize;
    for member in &sorted {
        validate_name(&member.name)?;
        total = total.saturating_add(member.bytes.len());
    }
    if total > MAX_EXPANDED_BYTES {
        return Err(WorkerError::Limit("expanded archive bytes"));
    }
    if sorted
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if a.name == b.name))
    {
        return Err(invalid("archive", "duplicate member name"));
    }
    Ok(sorted)
}

fn validate_name(name: &str) -> Result<()> {
    if name.len() > 1024
        || name.contains(['\\', ':'])
        || name.chars().any(char::is_control)
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(invalid("archive", "unsafe member name"));
    }
    Ok(())
}

pub(crate) fn read_bounded(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(as_u64(max).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| invalid("stream", error))?;
    if bytes.len() > max {
        return Err(WorkerError::Limit("expanded stream bytes"));
    }
    Ok(bytes)
}

fn as_u64(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}
