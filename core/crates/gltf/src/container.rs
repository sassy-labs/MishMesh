//! The `.glb` container and `data:` URIs.

use crate::ImportError;

const MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

/// Whether `bytes` start like a `.glb` file.
pub(crate) fn is_glb(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && read_u32(bytes, 0) == MAGIC
}

/// Splits a `.glb` file into its JSON chunk and optional binary chunk.
pub(crate) fn read_glb(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), ImportError> {
    let invalid = |reason: &str| ImportError::Invalid(format!("GLB: {reason}"));
    if bytes.len() < 20 {
        return Err(invalid("file too short"));
    }
    if read_u32(bytes, 4) != 2 {
        return Err(invalid("only container version 2 is supported"));
    }
    let length = (read_u32(bytes, 8) as usize).min(bytes.len());
    let mut offset = 12;
    let mut json = None;
    let mut bin = None;
    while offset + 8 <= length {
        let chunk_length = read_u32(bytes, offset) as usize;
        let kind = read_u32(bytes, offset + 4);
        let start = offset + 8;
        let end = start
            .checked_add(chunk_length)
            .filter(|&end| end <= length)
            .ok_or_else(|| invalid("chunk runs past the end of the file"))?;
        match kind {
            CHUNK_JSON if json.is_none() => json = Some(&bytes[start..end]),
            CHUNK_BIN if json.is_some() && bin.is_none() => bin = Some(&bytes[start..end]),
            _ => {} // unknown chunks are skipped, as the spec requires
        }
        offset = end;
    }
    Ok((json.ok_or_else(|| invalid("no JSON chunk"))?, bin))
}

/// Builds a `.glb` file: the JSON chunk padded with spaces, the binary chunk with zeros.
pub(crate) fn write_glb(json: &[u8], bin: &[u8]) -> Vec<u8> {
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

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"))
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
        let glb = write_glb(br#"{"asset":{}}"#, &[1, 2, 3]);
        assert!(is_glb(&glb));
        assert_eq!(glb.len() % 4, 0);
        let (json, bin) = read_glb(&glb).unwrap();
        assert_eq!(json.trim_ascii_end(), br#"{"asset":{}}"#);
        assert_eq!(bin, Some(&[1, 2, 3, 0][..]));
    }
}
