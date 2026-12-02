//! `KHR_texture_basisu` on export (ADR-0033): images re-encoded as KTX2 with Basis Universal data,
//! through imgio's port of the Basis Universal encoder. `compression` reads what this writes.

use imgio::basis::{BasisCodec, BasisEncodeOptions};
use imgio::ktx2::BasisKtx2Options;

/// How export writes the images textures show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureCompression {
    /// The images as the document holds them, as Save writes.
    #[default]
    Keep,
    /// KTX2 images (`KHR_texture_basisu`). With `fallback`, each texture keeps its original image
    /// for viewers without the extension; without it, the KTX2 image replaces it and the extension
    /// is required.
    Ktx2 { mode: Ktx2Mode, fallback: bool },
}

/// Which Basis Universal codec KTX2 export uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ktx2Mode {
    /// ETC1S for colour (base colour, emissive and the extensions' colour textures), UASTC for
    /// other data (normals, metallic-roughness, occlusion…), as `KHR_texture_basisu` recommends.
    #[default]
    Automatic,
    /// ETC1S everywhere: the smallest files.
    Etc1s,
    /// UASTC everywhere: the highest quality.
    Uastc,
}

impl Ktx2Mode {
    /// Whether an image in this colour space is encoded as UASTC (else ETC1S).
    pub(crate) fn uastc(self, srgb: bool) -> bool {
        match self {
            Self::Automatic => !srgb,
            Self::Etc1s => false,
            Self::Uastc => true,
        }
    }
}

/// How one image is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageEncoding {
    /// Colour data, flagged sRGB; otherwise linear.
    pub srgb: bool,
    pub uastc: bool,
    /// Wrap at the edges while filtering mipmaps (else clamp).
    pub wrap: bool,
}

/// The `basisu` tool's defaults: ETC1S quality 128, UASTC level 2.
const ETC1S_QUALITY: u32 = 128;
const UASTC_LEVEL: u32 = 2;
/// Zstandard level for UASTC (KTX-Software's `--zcmp` default range).
const ZSTD_LEVEL: i32 = 6;

/// Khronos Data Format colour primaries and transfer functions.
const PRIMARIES_UNSPECIFIED: u8 = 0;
const PRIMARIES_BT709: u8 = 1;
const TRANSFER_LINEAR: u8 = 1;
const TRANSFER_SRGB: u8 = 2;

/// Encodes a PNG, JPEG or WebP image as a KTX2 file with Basis Universal data and a full mip
/// chain. Its dimensions are resized to the nearest multiples of 4 when they aren't already.
pub(crate) fn encode(data: &[u8], encoding: ImageEncoding) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(data)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let (fit_width, fit_height) = (multiple_of_4(width), multiple_of_4(height));
    let image = if (fit_width, fit_height) == (width, height) {
        image
    } else {
        image::imageops::resize(
            &image,
            fit_width,
            fit_height,
            image::imageops::FilterType::Lanczos3,
        )
    };
    let surface = imgio::Surface::new(
        imgio::Format::Rgba8Unorm,
        fit_width,
        fit_height,
        image.as_raw(),
    )
    .map_err(|e| format!("{e:?}"))?;
    let options = BasisEncodeOptions {
        codec: if encoding.uastc {
            BasisCodec::UastcLdr4x4
        } else {
            BasisCodec::Etc1s
        },
        etc1s_quality: ETC1S_QUALITY,
        uastc_level: UASTC_LEVEL,
        srgb: encoding.srgb,
        mipmaps: true,
        mip_wrap: encoding.wrap,
        // Basis Universal 1.x key-values only, so every current transcoder reads the files.
        basisu_v2_keys: false,
        ..Default::default()
    };
    let ktx2 = BasisKtx2Options {
        zstd: encoding.uastc.then_some(ZSTD_LEVEL),
        key_values: &[],
    };
    let mut bytes = imgio::ktx2::encode_basis(&[surface], &options, &ktx2)
        .map_err(|e| format!("{e:?}"))?
        .to_vec();
    set_color_space(&mut bytes, encoding.srgb)?;
    Ok(bytes)
}

/// The nearest multiple of 4, at least 4.
fn multiple_of_4(size: u32) -> u32 {
    (size.saturating_add(2) / 4 * 4).max(4)
}

/// Sets the colour primaries and transfer function of a KTX2 file's basic data format
/// descriptor as `KHR_texture_basisu` requires: BT.709 and sRGB for colour, unspecified and
/// linear for other data. Encoders write BT.709 whatever the transfer function, and imgio 0.2.0
/// flags linear UASTC as sRGB.
fn set_color_space(ktx2: &mut [u8], srgb: bool) -> Result<(), String> {
    // The header's `dfdByteOffset` (KTX2 §3.1), then the descriptor block: its total size, the
    // block's vendor and type, its version and size, then colour model, primaries, transfer
    // function and flags, a byte each.
    let offset = ktx2
        .get(48..52)
        .map(|b| u32::from_le_bytes(b.try_into().expect("four bytes")) as usize)
        .ok_or("KTX2 header is truncated")?;
    let bytes = ktx2
        .get_mut(offset + 13..offset + 15)
        .ok_or("KTX2 data format descriptor is truncated")?;
    bytes.copy_from_slice(&if srgb {
        [PRIMARIES_BT709, TRANSFER_SRGB]
    } else {
        [PRIMARIES_UNSPECIFIED, TRANSFER_LINEAR]
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_to_multiples_of_4() {
        assert_eq!(multiple_of_4(1), 4);
        assert_eq!(multiple_of_4(5), 4);
        assert_eq!(multiple_of_4(6), 8);
        assert_eq!(multiple_of_4(1024), 1024);
        assert_eq!(multiple_of_4(1023), 1024);
    }
}
