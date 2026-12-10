//! The `.glb` container and `data:` URIs.

use crate::ImportError;

const MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

/// Whether `bytes` start like a `.glb` file.
pub(crate) fn is_glb(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && read_u32(bytes, 0) == MAGIC
}

/// One chunk of a `.glb` file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Chunk<'a> {
    pub kind: u32,
    /// `chunkEncoding` (GLBv3); 0 is plain data, and GLBv2 chunks are all plain.
    pub encoding: u32,
    pub data: &'a [u8],
}

/// A `.glb` file split into chunks (GLBv2, or GLBv3 from the glTF 2.1 draft).
#[derive(Debug)]
pub(crate) struct Glb<'a> {
    /// The main glTF JSON: the first JSON chunk.
    pub json: &'a [u8],
    /// Every chunk, by index, the main JSON chunk included (`buffer.chunk` counts them).
    pub chunks: Vec<Chunk<'a>>,
    /// The binary chunk buffer 0 uses when it names neither a URI nor a chunk: the first `BIN`
    /// chunk after the main JSON chunk, as in glTF 2.0.
    pub bin: Option<&'a [u8]>,
}

impl<'a> Glb<'a> {
    /// The data of the chunk a buffer names; chunks with an encoding MishMesh doesn't know are
    /// refused, as the spec requires.
    pub fn chunk(&self, index: u32) -> Result<&'a [u8], ImportError> {
        let chunk = self
            .chunks
            .get(index as usize)
            .ok_or_else(|| ImportError::Invalid(format!("GLB: chunk {index} doesn't exist")))?;
        if chunk.encoding != PLAIN {
            return Err(ImportError::Invalid(format!(
                "GLB: chunk {index} has unknown encoding {:#x}",
                chunk.encoding
            )));
        }
        Ok(chunk.data)
    }
}

const PLAIN: u32 = 0;

/// Splits a `.glb` file into its chunks.
pub(crate) fn read_glb(bytes: &[u8]) -> Result<Glb<'_>, ImportError> {
    let invalid = |reason: &str| ImportError::Invalid(format!("GLB: {reason}"));
    if bytes.len() < 12 {
        return Err(invalid("file too short"));
    }
    let version = read_u32(bytes, 4);
    let (length, mut offset, header) = match version {
        2 => (read_u32(bytes, 8) as u64, 12, 8),
        3 => {
            if bytes.len() < 16 {
                return Err(invalid("file too short"));
            }
            let length = read_u64(bytes, 8);
            if length >> 63 != 0 {
                return Err(invalid("length has its most significant bit set"));
            }
            (length, 16, 16)
        }
        _ => {
            return Err(invalid(&format!(
                "container version {version} isn't supported (only 2 and 3)"
            )));
        }
    };
    let length = usize::try_from(length)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let mut chunks = Vec::new();
    while offset + header <= length {
        let (kind, encoding, chunk_length) = if version == 2 {
            (
                read_u32(bytes, offset + 4),
                PLAIN,
                read_u32(bytes, offset) as u64,
            )
        } else {
            (
                read_u32(bytes, offset),
                read_u32(bytes, offset + 4),
                read_u64(bytes, offset + 8),
            )
        };
        let start = offset + header;
        let end = usize::try_from(chunk_length)
            .ok()
            .and_then(|chunk_length| start.checked_add(chunk_length))
            .filter(|&end| end <= length)
            .ok_or_else(|| invalid("chunk runs past the end of the file"))?;
        chunks.push(Chunk {
            kind,
            encoding,
            data: &bytes[start..end],
        });
        // GLBv3 chunks start on 8-byte boundaries; padding isn't part of the chunk.
        offset = if version == 2 {
            end
        } else {
            end.next_multiple_of(8)
        };
    }
    let main = chunks
        .iter()
        .position(|chunk| chunk.kind == CHUNK_JSON)
        .ok_or_else(|| invalid("no JSON chunk"))?;
    // GLBv2 allows one JSON chunk, first; GLBv3 takes the first JSON chunk, wherever it is.
    if version == 2 && main != 0 {
        return Err(invalid("the JSON chunk must come first"));
    }
    if chunks[main].encoding != PLAIN {
        return Err(invalid(&format!(
            "the JSON chunk has unknown encoding {:#x}",
            chunks[main].encoding
        )));
    }
    let bin = chunks[main + 1..]
        .iter()
        .find(|chunk| chunk.kind == CHUNK_BIN)
        .filter(|chunk| chunk.encoding == PLAIN)
        .map(|chunk| chunk.data);
    Ok(Glb {
        json: chunks[main].data,
        chunks,
        bin,
    })
}

/// A `.glb` container version: 2 is glTF 2.0's, 3 the glTF 2.1 draft's 64-bit one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlbVersion {
    #[default]
    V2,
    V3,
}

/// Builds a `.glb` file, its chunks the JSON then the binary chunk (when there is one), so
/// buffer 0 finds it at chunk 1 either way.
pub(crate) fn write_glb(json: &[u8], bin: &[u8], version: GlbVersion) -> Vec<u8> {
    match version {
        GlbVersion::V2 => write_glb_v2(json, bin),
        GlbVersion::V3 => write_glb_v3(json, bin),
    }
}

/// GLBv2: the JSON chunk padded with spaces, the binary chunk with zeros.
fn write_glb_v2(json: &[u8], bin: &[u8]) -> Vec<u8> {
    let json_length = json.len().next_multiple_of(4);
    let bin_length = bin.len().next_multiple_of(4);
    let total = 12 + 8 + json_length + if bin.is_empty() { 0 } else { 8 + bin_length };
    let mut out = Vec::with_capacity(total);
    for word in [MAGIC, 2, total as u32, json_length as u32, CHUNK_JSON] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(json);
    out.resize(20 + json_length, b' ');
    if !bin.is_empty() {
        out.extend_from_slice(&(bin_length as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(total, 0);
    }
    out
}

/// GLBv3: 64-bit lengths, chunks on 8-byte boundaries, zero padding outside chunk lengths.
fn write_glb_v3(json: &[u8], bin: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes()); // the total, filled in below
    let chunks: &[(u32, &[u8])] = if bin.is_empty() {
        &[(CHUNK_JSON, json)]
    } else {
        &[(CHUNK_JSON, json), (CHUNK_BIN, bin)]
    };
    for (index, (kind, data)) in chunks.iter().enumerate() {
        if index > 0 {
            out.resize(out.len().next_multiple_of(8), 0);
        }
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&PLAIN.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
    }
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_le_bytes());
    out
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"))
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("8 bytes"))
}

/// A decoded data URI: its MIME type (if any) and bytes.
pub(crate) type DataUri<'a> = (Option<&'a str>, Vec<u8>);

/// Decodes a `data:[<mime>][;base64],<data>` URI; `None` if `uri` isn't one.
pub(crate) fn decode_data_uri(uri: &str) -> Option<Result<DataUri<'_>, ImportError>> {
    let rest = uri.strip_prefix("data:")?;
    let Some((header, data)) = rest.split_once(',') else {
        return Some(Err(ImportError::Invalid("data URI without ','".into())));
    };
    let Some(mime) = header.strip_suffix(";base64") else {
        return Some(Err(ImportError::Invalid(
            "only base64 data URIs are supported".into(),
        )));
    };
    let mime = (!mime.is_empty()).then_some(mime);
    Some(
        base64_decode(data)
            .map(|bytes| (mime, bytes))
            .ok_or_else(|| ImportError::Invalid("malformed base64 in data URI".into())),
    )
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with optional padding; `None` if malformed.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut bits = 0u32;
    let mut count = 0;
    for byte in text.bytes() {
        let value = ALPHABET.iter().position(|&c| c == byte)? as u32;
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    // Leftover bits must be padding zeros, and a single leftover character is impossible.
    (count < 6 && bits & ((1 << count) - 1) == 0).then_some(out)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .enumerate()
            .fold(0u32, |word, (i, &b)| word | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(word >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes a URI's percent escapes (RFC 3986): glTF URIs are percent-encoded, file names aren't.
pub fn percent_decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for bytes in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            let text = base64_encode(bytes);
            assert_eq!(base64_decode(&text).as_deref(), Some(bytes), "{text}");
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            base64_decode("Zm9vYg"),
            Some(b"foob".to_vec()),
            "padding optional"
        );
        assert_eq!(base64_decode("Zm9v!"), None);
    }

    #[test]
    fn glb_round_trips() {
        let glb = write_glb(br#"{"asset":{}}"#, &[1, 2, 3], GlbVersion::V2);
        assert!(is_glb(&glb));
        assert_eq!(glb.len() % 4, 0);
        let glb = read_glb(&glb).unwrap();
        assert_eq!(glb.json.trim_ascii_end(), br#"{"asset":{}}"#);
        assert_eq!(glb.bin, Some(&[1, 2, 3, 0][..]));
    }

    #[test]
    fn glb_v3_round_trips() {
        let json = br#"{"asset":{"version":"2.1"}}"#; // 27 bytes: the binary chunk needs padding
        let bytes = write_glb(json, &[1, 2, 3], GlbVersion::V3);
        assert!(is_glb(&bytes));
        assert_eq!(read_u32(&bytes, 4), 3);
        assert_eq!(read_u64(&bytes, 8), bytes.len() as u64);
        let glb = read_glb(&bytes).unwrap();
        assert_eq!(glb.json, json, "no padding inside the chunk");
        assert_eq!(glb.bin, Some(&[1, 2, 3][..]));
        assert_eq!(glb.chunks.len(), 2);
        assert_eq!(glb.chunk(1).unwrap(), &[1, 2, 3]);
        // The binary chunk's header starts on an 8-byte boundary.
        let bin_header = 16 + 16 + json.len().next_multiple_of(8);
        assert_eq!(read_u32(&bytes, bin_header), CHUNK_BIN);
    }

    #[test]
    fn glb_v3_refuses_unknown_encodings() {
        let mut bytes = write_glb(br#"{"asset":{}}"#, &[1, 2, 3, 4], GlbVersion::V3);
        // The binary chunk's encoding: only refused once something reads it.
        let bin_header = 16 + 16 + 16;
        bytes[bin_header + 4] = 7;
        let glb = read_glb(&bytes).unwrap();
        assert!(glb.bin.is_none());
        assert!(glb.chunk(1).is_err());
        // The JSON chunk's encoding refuses the file.
        bytes[16 + 4] = 7;
        assert!(read_glb(&bytes).is_err());
    }

    #[test]
    fn glb_refuses_other_versions() {
        let mut bytes = write_glb(br#"{"asset":{}}"#, &[], GlbVersion::V2);
        bytes[4] = 4;
        assert!(read_glb(&bytes).is_err());
    }
}
