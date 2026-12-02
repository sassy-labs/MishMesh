//! `KHR_materials_pbrSpecularGlossiness` (archived, still in many older files), converted to
//! metallic-roughness on import: the factors by Khronos' conversion formulas, and the diffuse and
//! specular-glossiness textures, texel by texel, into new base colour and metallic-roughness
//! textures (PNG). The extension doesn't save back: the material is metallic-roughness from then on.

use std::sync::Arc;

use mishmesh_document::{Image, Material, Sampler, Texture, TextureRef};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

pub const SPEC_GLOSS: &str = "KHR_materials_pbrSpecularGlossiness";

/// The specular a dielectric reflects head on (4%).
const DIELECTRIC: f32 = 0.04;

fn brightness(c: [f32; 3]) -> f32 {
    (0.299 * c[0] * c[0] + 0.587 * c[1] * c[1] + 0.114 * c[2] * c[2]).sqrt()
}

/// Metallic-roughness from linear diffuse, specular and glossiness: base colour (with the
/// diffuse's alpha), metallic and roughness.
pub fn convert(diffuse: [f32; 4], specular: [f32; 3], glossiness: f32) -> ([f32; 4], f32, f32) {
    let rgb = [diffuse[0], diffuse[1], diffuse[2]];
    let one_minus = 1.0 - specular.iter().copied().fold(0.0, f32::max);
    let d = brightness(rgb);
    let s = brightness(specular);
    let metallic = if s < DIELECTRIC {
        0.0
    } else {
        let a = DIELECTRIC;
        let b = d * one_minus / (1.0 - DIELECTRIC) + s - 2.0 * DIELECTRIC;
        let c = DIELECTRIC - s;
        let root = (b * b - 4.0 * a * c).max(0.0).sqrt();
        ((-b + root) / (2.0 * a)).clamp(0.0, 1.0)
    };
    let mut base = [0.0; 4];
    for i in 0..3 {
        let from_diffuse = rgb[i] * one_minus / (1.0 - DIELECTRIC) / (1.0 - metallic).max(1e-4);
        let from_specular = (specular[i] - DIELECTRIC * (1.0 - metallic)) / metallic.max(1e-4);
        let t = metallic * metallic;
        base[i] = (from_diffuse * (1.0 - t) + from_specular * t).clamp(0.0, 1.0);
    }
    base[3] = diffuse[3];
    (base, metallic, (1.0 - glossiness).clamp(0.0, 1.0))
}

fn to_linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(c: f32) -> u8 {
    let c = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (c.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn number(value: &Value, key: &str, default: f32) -> f32 {
    value
        .get(key)
        .and_then(Value::as_f64)
        .map_or(default, |v| v as f32)
}

fn vector<const N: usize>(value: &Value, key: &str, default: [f32; N]) -> [f32; N] {
    let mut out = default;
    if let Some(array) = value.get(key).and_then(Value::as_array) {
        for (i, v) in array.iter().take(N).enumerate() {
            out[i] = v.as_f64().unwrap_or(f64::from(default[i])) as f32;
        }
    }
    out
}

/// A texture's pixels (decoded) and sampler.
fn pixels(
    read: &impl Read,
    texture: Handle<Texture>,
) -> Option<(image::RgbaImage, Option<Handle<Sampler>>)> {
    let row = read.get_row(texture).ok()?;
    let data = read.get(Image::DATA, row.source?).ok()?;
    Some((image::load_from_memory(data).ok()?.to_rgba8(), row.sampler))
}

fn png_texture(
    tx: &mut Transaction<'_>,
    pixels: &image::RgbaImage,
    name: String,
    sampler: Option<Handle<Sampler>>,
) -> Option<Handle<Texture>> {
    let mut png = Vec::new();
    pixels
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    let image = tx.insert_row(Image {
        name: Some(name.clone()),
        mime_type: Some("image/png".into()),
        storage: Default::default(),
        uri: None,
        data: Arc::new(png),
        extras: None,
        extensions: None,
    });
    Some(tx.insert_row(Texture {
        name: Some(name),
        sampler,
        source: Some(image),
        extras: None,
        extensions: None,
    }))
}

/// Converts `material`'s specular-glossiness (`value`, the extension's JSON) to its
/// metallic-roughness, `texture` resolving a texture info.
pub(crate) fn import(
    tx: &mut Transaction<'_>,
    material: Handle<Material>,
    value: &Value,
    texture: &dyn Fn(&Value) -> Option<TextureRef>,
) {
    let diffuse_factor = vector(value, "diffuseFactor", [1.0; 4]);
    let specular_factor = vector(value, "specularFactor", [1.0; 3]);
    let glossiness_factor = number(value, "glossinessFactor", 1.0);
    let diffuse_info = value.get("diffuseTexture").and_then(texture);
    let gloss_info = value.get("specularGlossinessTexture").and_then(texture);
    let name = tx
        .get(Material::NAME, material)
        .ok()
        .cloned()
        .flatten()
        .unwrap_or_else(|| "Material".into());

    let (base, metallic, roughness) = convert(diffuse_factor, specular_factor, glossiness_factor);
    if diffuse_info.is_none() && gloss_info.is_none() {
        let _ = tx.set(Material::BASE_COLOR_FACTOR, material, base);
        let _ = tx.set(Material::METALLIC_FACTOR, material, metallic);
        let _ = tx.set(Material::ROUGHNESS_FACTOR, material, roughness);
        return;
    }
    // Texel by texel at the larger texture's size, each sampled at the matching place.
    let diffuse = diffuse_info.as_ref().and_then(|i| pixels(tx, i.texture));
    let gloss = gloss_info.as_ref().and_then(|i| pixels(tx, i.texture));
    let (width, height) = [diffuse.as_ref(), gloss.as_ref()]
        .into_iter()
        .flatten()
        .map(|(p, _)| p.dimensions())
        .fold((1, 1), |a, b| (a.0.max(b.0), a.1.max(b.1)));
    let sample = |image: &Option<(image::RgbaImage, Option<Handle<Sampler>>)>,
                  x: u32,
                  y: u32|
     -> Option<[u8; 4]> {
        let (p, _) = image.as_ref()?;
        let (w, h) = p.dimensions();
        Some(p.get_pixel(x * w / width, y * h / height).0)
    };
    let mut base_pixels = image::RgbaImage::new(width, height);
    let mut mr_pixels = image::RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let d = sample(&diffuse, x, y).map_or([1.0; 4], |p| {
                [
                    to_linear(p[0]),
                    to_linear(p[1]),
                    to_linear(p[2]),
                    f32::from(p[3]) / 255.0,
                ]
            });
            let g = sample(&gloss, x, y).map_or(([1.0; 3], 1.0), |p| {
                (
                    [to_linear(p[0]), to_linear(p[1]), to_linear(p[2])],
                    f32::from(p[3]) / 255.0,
                )
            });
            let diffuse = [0, 1, 2, 3].map(|i| d[i] * diffuse_factor[i]);
            let specular = [0, 1, 2].map(|i| g.0[i] * specular_factor[i]);
            let (b, m, r) = convert(diffuse, specular, g.1 * glossiness_factor);
            base_pixels.put_pixel(
                x,
                y,
                image::Rgba([
                    to_srgb(b[0]),
                    to_srgb(b[1]),
                    to_srgb(b[2]),
                    (b[3] * 255.0).round() as u8,
                ]),
            );
            mr_pixels.put_pixel(
                x,
                y,
                image::Rgba([
                    255,
                    (r * 255.0).round() as u8,
                    (m * 255.0).round() as u8,
                    255,
                ]),
            );
        }
    }
    let sampler = diffuse.as_ref().or(gloss.as_ref()).and_then(|(_, s)| *s);
    // The texture infos' UV set and transform carry over (the diffuse's, else the other's).
    let info = diffuse_info
        .clone()
        .or(gloss_info.clone())
        .expect("one is there");
    let base_texture = png_texture(tx, &base_pixels, format!("{name} Base Color"), sampler);
    let mr_texture = png_texture(
        tx,
        &mr_pixels,
        format!("{name} Metallic Roughness"),
        sampler,
    );
    let reference = |texture: Handle<Texture>| TextureRef {
        texture,
        ..info.clone()
    };
    let _ = tx.set(Material::BASE_COLOR_FACTOR, material, [1.0; 4]);
    let _ = tx.set(Material::METALLIC_FACTOR, material, 1.0);
    let _ = tx.set(Material::ROUGHNESS_FACTOR, material, 1.0);
    let _ = tx.set(
        Material::BASE_COLOR_TEXTURE,
        material,
        base_texture.map(reference),
    );
    let _ = tx.set(
        Material::METALLIC_ROUGHNESS_TEXTURE,
        material,
        mr_texture.map(reference),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dielectrics_stay_dielectric_and_metals_turn_metallic() {
        // A plastic: diffuse colour, 4% grey specular.
        let (base, metallic, roughness) = convert([0.5, 0.2, 0.1, 1.0], [0.04; 3], 0.75);
        assert_eq!(metallic, 0.0);
        assert!((roughness - 0.25).abs() < 1e-6);
        assert!((base[0] - 0.5 / 0.96 * 0.96).abs() < 0.02, "{base:?}");
        // Gold: black diffuse, coloured specular.
        let (base, metallic, _) = convert([0.0, 0.0, 0.0, 1.0], [1.0, 0.77, 0.34], 1.0);
        assert!(metallic > 0.95, "{metallic}");
        assert!((base[1] - 0.77).abs() < 0.05, "{base:?}");
    }
}
