#![doc = " Git Smart HTTP `pkt-line` codec and `upload-pack` / `receive-pack` wire messages."]

use std::collections::BTreeMap;

use super::GitLakeError;
use super::hash::{GitHashFormat, GitOid};

#[doc = " Maximum wire length of a single Git `pkt-line` including its 4-byte hex prefix."]
pub const MAX_PKT_LINE_LEN: usize = 65_520;

#[doc = " Maximum payload bytes in a single Git `pkt-line` (`65520 - 4`)."]
pub const MAX_PKT_PAYLOAD_LEN: usize = 65_516;

const MAX_SIDEBAND_CHUNK_LEN: usize = 65_515;
const FLUSH_PKT: &[u8; 4] = b"0000";
const SIDEBAND_DATA_CHANNEL: u8 = 1;

fn proto_err(message: impl Into<String>) -> GitLakeError {
    GitLakeError::Protocol(message.into())
}

#[doc = " Git Smart HTTP service endpoints."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitService {
    #[doc = " Clone / fetch service (`git-upload-pack`)."]
    UploadPack,
    #[doc = " Push service (`git-receive-pack`)."]
    ReceivePack,
}

impl GitService {
    #[doc = " Canonical Smart HTTP `service=` query value."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UploadPack => "git-upload-pack",
            Self::ReceivePack => "git-receive-pack",
        }
    }

    #[doc = " HTTP `Content-Type` header for `/info/refs?service=...` responses."]
    #[must_use]
    pub const fn advertisement_content_type(self) -> &'static str {
        match self {
            Self::UploadPack => "application/x-git-upload-pack-advertisement",
            Self::ReceivePack => "application/x-git-receive-pack-advertisement",
        }
    }

    #[doc = " HTTP `Content-Type` header for service POST responses."]
    #[must_use]
    pub const fn result_content_type(self) -> &'static str {
        match self {
            Self::UploadPack => "application/x-git-upload-pack-result",
            Self::ReceivePack => "application/x-git-receive-pack-result",
        }
    }
}

#[doc = " Decoded Git `pkt-line` frame."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PktLine {
    #[doc = " Flush packet (`0000`)."]
    Flush,
    #[doc = " Delimiter packet (`0001`)."]
    Delim,
    #[doc = " Payload data packet (`0004`..=`fff0`)."]
    Data(Vec<u8>),
}

#[doc = " Encode a single payload into a Git `pkt-line` frame."]
pub fn encode_pkt_line(payload: &[u8]) -> Result<Vec<u8>, GitLakeError> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(4));
    append_pkt_line(&mut out, payload)?;
    Ok(out)
}

#[doc = " Append a single payload as a Git `pkt-line` frame into `out`."]
pub fn append_pkt_line(out: &mut Vec<u8>, payload: &[u8]) -> Result<(), GitLakeError> {
    if payload.len() > MAX_PKT_PAYLOAD_LEN {
        return Err(proto_err(format!(
            "pkt-line payload {} exceeds max {MAX_PKT_PAYLOAD_LEN}",
            payload.len()
        )));
    }
    let total = payload
        .len()
        .checked_add(4)
        .ok_or_else(|| proto_err("pkt-line length overflow"))?;
    let header = format!("{total:04x}");
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

#[doc = " Decode one Git `pkt-line` from the prefix of `input`, returning `(frame, bytes_consumed)`."]
pub fn read_pkt_line(input: &[u8]) -> Result<(PktLine, usize), GitLakeError> {
    let prefix = input
        .get(..4)
        .ok_or_else(|| proto_err("truncated pkt-line length prefix"))?;
    let len_str = std::str::from_utf8(prefix)
        .map_err(|_err| proto_err("non-UTF-8 pkt-line length prefix"))?;
    if !len_str.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(proto_err(format!(
            "invalid pkt-line hex length `{len_str}`"
        )));
    }
    let total_u16 = u16::from_str_radix(len_str, 16)
        .map_err(|_err| proto_err(format!("unparseable pkt-line length `{len_str}`")))?;
    let total = usize::from(total_u16);

    match total {
        0 => Ok((PktLine::Flush, 4)),
        1 => Ok((PktLine::Delim, 4)),
        2 | 3 => Err(proto_err(format!(
            "invalid reserved pkt-line length {total}"
        ))),
        _ if total > MAX_PKT_LINE_LEN => Err(proto_err(format!(
            "pkt-line length {total} exceeds max {MAX_PKT_LINE_LEN}"
        ))),
        _ => {
            let payload = input
                .get(4..total)
                .ok_or_else(|| proto_err("truncated pkt-line payload"))?;
            Ok((PktLine::Data(payload.to_vec()), total))
        }
    }
}

#[doc = " Format an exact Git Smart HTTP `/info/refs?service=...` advertisement body."]
#[must_use]
pub fn advertise_refs(
    service: GitService,
    format: GitHashFormat,
    refs: &BTreeMap<String, GitOid>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let header = format!("# service={}\n", service.as_str());
    push_pkt_line_bounded(&mut out, header.as_bytes());
    out.extend_from_slice(FLUSH_PKT);

    let caps = match (service, format) {
        (GitService::UploadPack, GitHashFormat::Sha1) => "ofs-delta side-band-64k agent=norn-git/1",
        (GitService::UploadPack, GitHashFormat::Sha256) => {
            "ofs-delta side-band-64k object-format=sha256 agent=norn-git/1"
        }
        (GitService::ReceivePack, GitHashFormat::Sha1) => {
            "report-status delete-refs ofs-delta agent=norn-git/1"
        }
        (GitService::ReceivePack, GitHashFormat::Sha256) => {
            "report-status delete-refs ofs-delta object-format=sha256 agent=norn-git/1"
        }
    };

    if refs.is_empty() {
        let zero = GitOid::zero(format);
        let line = format!("{zero} capabilities^{{}}\0{caps}\n");
        push_pkt_line_bounded(&mut out, line.as_bytes());
    } else {
        let mut ordered: Vec<(&str, &GitOid)> = Vec::with_capacity(refs.len());
        if let Some(head_oid) = refs.get("HEAD") {
            ordered.push(("HEAD", head_oid));
        }
        for (name, oid) in refs {
            if name != "HEAD" {
                ordered.push((name.as_str(), oid));
            }
        }
        for (idx, (name, oid)) in ordered.into_iter().enumerate() {
            let line = if idx == 0 {
                format!("{oid} {name}\0{caps}\n")
            } else {
                format!("{oid} {name}\n")
            };
            push_pkt_line_bounded(&mut out, line.as_bytes());
        }
    }

    out.extend_from_slice(FLUSH_PKT);
    out
}

#[doc = " A single ref update command parsed from a `git-receive-pack` request."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivePackCommand {
    #[doc = " Expected current OID (all zeros when creating a new ref)."]
    pub old_oid: GitOid,
    #[doc = " Target OID (all zeros when deleting a ref)."]
    pub new_oid: GitOid,
    #[doc = " Full Git reference name (for example `refs/heads/main`)."]
    pub ref_name: String,
}

#[doc = " Parsed Smart HTTP `git-receive-pack` push request."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivePackRequest {
    #[doc = " Ordered ref update commands sent before the flush packet."]
    pub commands: Vec<ReceivePackCommand>,
    #[doc = " Capabilities advertised by the pushing client on the first command line."]
    pub capabilities: Vec<String>,
    #[doc = " Optional trailing `PACK` v2 bytes following the flush packet."]
    pub pack_bytes: Vec<u8>,
}

#[doc = " Parse a Smart HTTP `git-receive-pack` request body."]
pub fn parse_receive_pack_request(
    format: GitHashFormat,
    body: &[u8],
) -> Result<ReceivePackRequest, GitLakeError> {
    let mut pos = 0_usize;
    let mut commands = Vec::new();
    let mut capabilities = Vec::new();
    let mut saw_flush = false;

    while pos < body.len() {
        let slice = body
            .get(pos..)
            .ok_or_else(|| proto_err("invalid receive-pack cursor"))?;
        let (frame, consumed) = read_pkt_line(slice)?;
        pos = pos
            .checked_add(consumed)
            .ok_or_else(|| proto_err("receive-pack offset overflow"))?;

        match frame {
            PktLine::Flush => {
                saw_flush = true;
                break;
            }
            PktLine::Delim => {
                return Err(proto_err("unexpected delimiter packet in receive-pack"));
            }
            PktLine::Data(raw_line) => {
                let is_first = commands.is_empty();
                let (cmd, caps) = parse_receive_command(format, &raw_line, is_first)?;
                if is_first {
                    capabilities = caps;
                }
                commands.push(cmd);
            }
        }
    }

    if !saw_flush {
        return Err(proto_err("receive-pack command list missing flush packet"));
    }
    let pack_bytes = body
        .get(pos..)
        .ok_or_else(|| proto_err("invalid receive-pack pack offset"))?
        .to_vec();

    Ok(ReceivePackRequest {
        commands,
        capabilities,
        pack_bytes,
    })
}

fn parse_receive_command(
    format: GitHashFormat,
    raw_line: &[u8],
    allow_caps: bool,
) -> Result<(ReceivePackCommand, Vec<String>), GitLakeError> {
    let trimmed = strip_crlf(raw_line);
    let (cmd_bytes, cap_bytes) = if let Some(nul_pos) = trimmed.iter().position(|&byte| byte == 0) {
        if !allow_caps {
            return Err(proto_err(
                "capabilities are only valid on the first receive-pack command",
            ));
        }
        let left = trimmed
            .get(..nul_pos)
            .ok_or_else(|| proto_err("invalid command split"))?;
        let right_start = nul_pos
            .checked_add(1)
            .ok_or_else(|| proto_err("capability split overflow"))?;
        let right = trimmed
            .get(right_start..)
            .ok_or_else(|| proto_err("invalid capability slice"))?;
        (left, Some(right))
    } else {
        (trimmed, None)
    };

    let cmd_text = std::str::from_utf8(cmd_bytes)
        .map_err(|_err| proto_err("non-UTF-8 receive-pack command"))?;
    let mut parts = cmd_text.split(' ');
    let old_str = parts
        .next()
        .ok_or_else(|| proto_err("receive-pack command missing old OID"))?;
    let new_str = parts
        .next()
        .ok_or_else(|| proto_err("receive-pack command missing new OID"))?;
    let ref_name = parts
        .next()
        .ok_or_else(|| proto_err("receive-pack command missing ref name"))?;
    if parts.next().is_some() {
        return Err(proto_err("unexpected extra token in receive-pack command"));
    }

    let old_oid = GitOid::parse(format, old_str)?;
    let new_oid = GitOid::parse(format, new_str)?;
    validate_ref_name(ref_name)?;

    let capabilities = match cap_bytes {
        Some(raw_caps) => {
            let cap_text = std::str::from_utf8(raw_caps)
                .map_err(|_err| proto_err("non-UTF-8 receive-pack capabilities"))?;
            cap_text
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };

    Ok((
        ReceivePackCommand {
            old_oid,
            new_oid,
            ref_name: ref_name.to_owned(),
        },
        capabilities,
    ))
}

#[doc = " Encode a Git `report-status` `pkt-line` response for `git-receive-pack`."]
#[must_use]
pub fn encode_receive_pack_response(
    unpack_ok: Result<(), &str>,
    ref_results: &[(&str, Result<(), &str>)],
) -> Vec<u8> {
    let mut out = Vec::new();
    let unpack_line = match unpack_ok {
        Ok(()) => "unpack ok\n".to_owned(),
        Err(reason) => format!("unpack {}\n", sanitize_status_text(reason)),
    };
    push_pkt_line_bounded(&mut out, unpack_line.as_bytes());

    for &(ref_name, result) in ref_results {
        let line = match result {
            Ok(()) => format!("ok {ref_name}\n"),
            Err(reason) => format!("ng {ref_name} {}\n", sanitize_status_text(reason)),
        };
        push_pkt_line_bounded(&mut out, line.as_bytes());
    }

    out.extend_from_slice(FLUSH_PKT);
    out
}

#[doc = " Parsed Smart HTTP `git-upload-pack` clone/fetch request."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadPackRequest {
    #[doc = " Requested tip OIDs (`want <oid>`)."]
    pub wants: Vec<GitOid>,
    #[doc = " OIDs the client already possesses (`have <oid>`)."]
    pub haves: Vec<GitOid>,
    #[doc = " Capabilities negotiated on the first `want` line."]
    pub capabilities: Vec<String>,
    #[doc = " Whether the client terminated negotiation with `done`."]
    pub done: bool,
}

#[doc = " Parse a Smart HTTP `git-upload-pack` request body."]
pub fn parse_upload_pack_request(
    format: GitHashFormat,
    body: &[u8],
) -> Result<UploadPackRequest, GitLakeError> {
    let mut pos = 0_usize;
    let mut wants = Vec::new();
    let mut haves = Vec::new();
    let mut capabilities = Vec::new();
    let mut done = false;

    while pos < body.len() {
        let slice = body
            .get(pos..)
            .ok_or_else(|| proto_err("invalid upload-pack cursor"))?;
        let (frame, consumed) = read_pkt_line(slice)?;
        pos = pos
            .checked_add(consumed)
            .ok_or_else(|| proto_err("upload-pack offset overflow"))?;

        match frame {
            PktLine::Flush | PktLine::Delim => {}
            PktLine::Data(raw_line) => {
                let text = std::str::from_utf8(strip_crlf(&raw_line))
                    .map_err(|_err| proto_err("non-UTF-8 upload-pack command"))?;
                if let Some(rest) = text.strip_prefix("want ") {
                    let mut tokens = rest.split_whitespace();
                    let oid_str = tokens
                        .next()
                        .ok_or_else(|| proto_err("upload-pack want missing OID"))?;
                    let oid = GitOid::parse(format, oid_str)?;
                    if wants.is_empty() {
                        capabilities = tokens.map(str::to_owned).collect();
                    }
                    wants.push(oid);
                } else if let Some(rest) = text.strip_prefix("have ") {
                    let oid = GitOid::parse(format, rest.trim())?;
                    haves.push(oid);
                } else if text == "done" {
                    done = true;
                } else if !text.is_empty() {
                    return Err(proto_err(format!("unsupported upload-pack line `{text}`")));
                }
            }
        }
    }

    Ok(UploadPackRequest {
        wants,
        haves,
        capabilities,
        done,
    })
}

#[doc = " Encode a Smart HTTP `git-upload-pack` response (`NAK` + raw pack or `side-band-64k`)."]
#[must_use]
pub fn encode_upload_pack_response(pack_bytes: &[u8], use_sideband: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(pack_bytes.len().saturating_add(64));
    push_pkt_line_bounded(&mut out, b"NAK\n");

    if !use_sideband {
        out.extend_from_slice(pack_bytes);
        return out;
    }

    for chunk in pack_bytes.chunks(MAX_SIDEBAND_CHUNK_LEN) {
        let total = chunk.len().saturating_add(5);
        let header = format!("{total:04x}");
        out.extend_from_slice(header.as_bytes());
        out.push(SIDEBAND_DATA_CHANNEL);
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(FLUSH_PKT);
    out
}

fn has_lock_extension(value: &str) -> bool {
    value
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("lock"))
}

#[doc = " Validate a Git reference name according to `git-check-ref-format` safety rules."]
pub fn validate_ref_name(name: &str) -> Result<(), GitLakeError> {
    if !name.starts_with("refs/") || name.len() <= 5 {
        return Err(proto_err(format!(
            "ref name must start with `refs/`: `{name}`"
        )));
    }
    if name.ends_with('/')
        || name.ends_with('.')
        || has_lock_extension(name)
        || name.contains("//")
        || name.contains("..")
        || name.contains("@{")
    {
        return Err(proto_err(format!("invalid ref name `{name}`")));
    }
    if name.bytes().any(|byte| {
        byte <= 0x20
            || byte == 0x7f
            || matches!(byte, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
    }) {
        return Err(proto_err(format!(
            "disallowed character in ref name `{name}`"
        )));
    }
    for component in name.split('/') {
        if component.is_empty()
            || component == "@"
            || component.starts_with('.')
            || has_lock_extension(component)
        {
            return Err(proto_err(format!("invalid path component in ref `{name}`")));
        }
    }
    Ok(())
}

fn strip_crlf(line: &[u8]) -> &[u8] {
    let without_lf = line.strip_suffix(b"\n").unwrap_or(line);
    without_lf.strip_suffix(b"\r").unwrap_or(without_lf)
}

fn sanitize_status_text(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch == '\r' || ch == '\n' || ch == '\0' {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

fn push_pkt_line_bounded(out: &mut Vec<u8>, payload: &[u8]) {
    let clamped = payload.get(..MAX_PKT_PAYLOAD_LEN).unwrap_or(payload);
    let total = clamped.len().saturating_add(4);
    let header = format!("{total:04x}");
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(clamped);
}
