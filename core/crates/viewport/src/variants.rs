//! Pipeline variants of the PBR shader (ADR-0018): which material extensions a material uses
//! picks the variant, which binds only those extensions' textures and runs only their code.
//!
//! The material bind group holds the uniform (binding 0), [`SAMPLERS`] samplers (bindings 1 to
//! 4) that the material's textures share, and each texture slot the variant has at
//! `TEXTURE_BINDING + slot`. The declarations are generated here from [`SLOTS`]; `pbr.wgsl`
//! guards a slot's sampling with `#if <NAME>` (the slot's name in capitals).

use std::fmt::Write;

/// The material extensions a variant renders, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Features(u32);

impl Features {
    /// `KHR_materials_specular`.
    pub const SPECULAR: Features = Features(1);
    /// `KHR_materials_clearcoat`.
    pub const CLEARCOAT: Features = Features(2);
    /// `KHR_materials_sheen`.
    pub const SHEEN: Features = Features(4);
    /// `KHR_materials_anisotropy`.
    pub const ANISOTROPY: Features = Features(8);
    /// `KHR_materials_iridescence`.
    pub const IRIDESCENCE: Features = Features(16);
    /// `KHR_materials_transmission`.
    pub const TRANSMISSION: Features = Features(32);
    /// `KHR_materials_volume`.
    pub const VOLUME: Features = Features(64);
    /// `KHR_materials_diffuse_transmission`.
    pub const DIFFUSE_TRANSMISSION: Features = Features(128);

    /// Each feature with the name `#if` lines in `pbr.wgsl` use for it.
    const NAMES: &[(Features, &str)] = &[
        (Self::SPECULAR, "SPECULAR"),
        (Self::CLEARCOAT, "CLEARCOAT"),
        (Self::SHEEN, "SHEEN"),
        (Self::ANISOTROPY, "ANISOTROPY"),
        (Self::IRIDESCENCE, "IRIDESCENCE"),
        (Self::TRANSMISSION, "TRANSMISSION"),
        (Self::VOLUME, "VOLUME"),
        (Self::DIFFUSE_TRANSMISSION, "DIFFUSE_TRANSMISSION"),
    ];

    /// Every feature set, each a variant.
    #[cfg(test)]
    fn every_set() -> impl Iterator<Item = Features> {
        (0..1 << Self::NAMES.len()).map(Features)
    }

    pub fn contains(self, other: Features) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Features) {
        self.0 |= other.0;
    }
}

/// What a material texture slot falls back to without a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    White,
    FlatNormal,
    /// Anisotropy along the tangent at full strength (direction (1, 0) in red and green).
    Tangent,
}

/// A material texture slot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    /// Its texture's name in `pbr.wgsl`.
    pub name: &'static str,
    /// Sampled as sRGB (colours) rather than linear data.
    pub srgb: bool,
    pub fallback: Fallback,
    /// The feature that brings it; core slots are in every variant.
    pub feature: Option<Features>,
}

const fn slot(
    name: &'static str,
    srgb: bool,
    fallback: Fallback,
    feature: Option<Features>,
) -> Slot {
    Slot {
        name,
        srgb,
        fallback,
        feature,
    }
}

/// Every texture slot, in binding order: base colour, metallic-roughness, normal, occlusion,
/// emissive, then the extensions', roughly from most to least important (an adapter with too
/// few texture bindings loses the last ones first).
pub(crate) const SLOTS: [Slot; 19] = [
    slot("base_texture", true, Fallback::White, None),
    slot("mr_texture", false, Fallback::White, None),
    slot("normal_texture", false, Fallback::FlatNormal, None),
    slot("occlusion_texture", false, Fallback::White, None),
    slot("emissive_texture", true, Fallback::White, None),
    // KHR_materials_specular: strength (alpha), colour.
    slot(
        "specular_texture",
        false,
        Fallback::White,
        Some(Features::SPECULAR),
    ),
    slot(
        "specular_color_texture",
        true,
        Fallback::White,
        Some(Features::SPECULAR),
    ),
    // KHR_materials_clearcoat: strength (red), roughness (green), normal.
    slot(
        "clearcoat_texture",
        false,
        Fallback::White,
        Some(Features::CLEARCOAT),
    ),
    slot(
        "clearcoat_roughness_texture",
        false,
        Fallback::White,
        Some(Features::CLEARCOAT),
    ),
    slot(
        "clearcoat_normal_texture",
        false,
        Fallback::FlatNormal,
        Some(Features::CLEARCOAT),
    ),
    // KHR_materials_sheen: colour, roughness (alpha).
    slot(
        "sheen_color_texture",
        true,
        Fallback::White,
        Some(Features::SHEEN),
    ),
    slot(
        "sheen_roughness_texture",
        false,
        Fallback::White,
        Some(Features::SHEEN),
    ),
    // KHR_materials_anisotropy: direction (red, green) and strength (blue).
    slot(
        "anisotropy_texture",
        false,
        Fallback::Tangent,
        Some(Features::ANISOTROPY),
    ),
    // KHR_materials_iridescence: strength (red), thickness (green).
    slot(
        "iridescence_texture",
        false,
        Fallback::White,
        Some(Features::IRIDESCENCE),
    ),
    slot(
        "iridescence_thickness_texture",
        false,
        Fallback::White,
        Some(Features::IRIDESCENCE),
    ),
    // KHR_materials_transmission: strength (red).
    slot(
        "transmission_texture",
        false,
        Fallback::White,
        Some(Features::TRANSMISSION),
    ),
    // KHR_materials_volume: thickness (green).
    slot(
        "thickness_texture",
        false,
        Fallback::White,
        Some(Features::VOLUME),
    ),
    // KHR_materials_diffuse_transmission: strength (alpha), colour.
    slot(
        "diffuse_transmission_texture",
        false,
        Fallback::White,
        Some(Features::DIFFUSE_TRANSMISSION),
    ),
    slot(
        "diffuse_transmission_color_texture",
        true,
        Fallback::White,
        Some(Features::DIFFUSE_TRANSMISSION),
    ),
];

/// Room for texture slots in the material uniform (UV sets, samplers and transforms), for the
/// extensions still to come.
pub(crate) const SLOT_CAPACITY: usize = 24;

/// Samplers per material: textures with the same sampler share one, and a material whose
/// textures use more distinct samplers than this has the rest use the first. Metal and many
/// WebGPU adapters allow only 16 samplers per shader stage.
pub(crate) const SAMPLERS: usize = 4;

/// The first texture binding in the material bind group, after the uniform and the samplers.
pub(crate) const TEXTURE_BINDING: u32 = 1 + SAMPLERS as u32;

/// Textures the frame bind group gives the fragment shader (the environment's and the opaque
/// scene for transmission), which count against the same per-stage limit as the material's.
pub(crate) const FRAME_TEXTURES: u32 = 5;

/// A variant: the features it renders and the texture slots it binds (as bits). The slots are
/// those of its features, less any an adapter with few texture bindings can't fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Shape {
    pub features: Features,
    pub textures: u32,
}

impl Slot {
    pub fn in_variant(&self, features: Features) -> bool {
        self.feature.is_none_or(|f| features.contains(f))
    }

    /// The name `#if` lines use for the slot's texture.
    fn define(&self) -> String {
        self.name.to_uppercase()
    }
}

impl Shape {
    /// The variant for `features` on an adapter allowing `limit` sampled textures per shader
    /// stage: its features' slots, dropping the last ones until they fit. Dropped slots render
    /// with their factors alone.
    pub fn new(features: Features, limit: u32) -> Self {
        let mut textures = SLOTS
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.in_variant(features))
            .fold(0u32, |bits, (index, _)| bits | 1 << index);
        for index in (0..SLOTS.len()).rev() {
            if textures.count_ones() + FRAME_TEXTURES <= limit {
                break;
            }
            if SLOTS[index].feature.is_some() {
                textures &= !(1 << index);
            }
        }
        Self { features, textures }
    }

    pub fn has(&self, slot: usize) -> bool {
        self.textures & 1 << slot != 0
    }

    /// Whether the variant has fewer slots than its features bring.
    pub fn is_reduced(&self) -> bool {
        *self != Self::new(self.features, u32::MAX)
    }

    fn named(&self, name: &str) -> Option<bool> {
        Features::NAMES
            .iter()
            .find(|(_, n)| *n == name)
            .map(|&(feature, _)| self.features.contains(feature))
            .or_else(|| {
                SLOTS
                    .iter()
                    .position(|slot| slot.define() == name)
                    .map(|index| self.has(index))
            })
    }

    /// The variant's WGSL: its sampler and texture declarations, the shared BRDF functions and
    /// `pbr.wgsl` with its `#if` blocks resolved.
    pub fn source(&self) -> String {
        let mut out = String::new();
        for index in 0..SAMPLERS {
            writeln!(
                out,
                "@group(1) @binding({}) var sampler_{index}: sampler;",
                1 + index
            )
            .unwrap();
        }
        for (index, slot) in SLOTS.iter().enumerate().filter(|&(i, _)| self.has(i)) {
            writeln!(
                out,
                "@group(1) @binding({}) var {}: texture_2d<f32>;",
                TEXTURE_BINDING + index as u32,
                slot.name
            )
            .unwrap();
        }
        out.push_str(&preprocess(PBR_SOURCE, self));
        out
    }
}

/// The PBR shader's template, after the functions it shares with the environment passes.
const PBR_SOURCE: &str = concat!(include_str!("brdf.wgsl"), include_str!("pbr.wgsl"));

/// `source` with the lines between `#if NAME` and `#else`/`#endif` kept only when the variant
/// has the named feature or texture slot (and those after `#else` only when it hasn't).
/// Directive lines may be indented and nest; they're removed, as are the lines left out, so
/// line numbers in errors shift.
fn preprocess(source: &str, shape: &Shape) -> String {
    let mut out = String::with_capacity(source.len());
    // For each open `#if`: whether its current branch is kept.
    let mut stack: Vec<bool> = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let outer = stack.iter().all(|&kept| kept);
        if let Some(name) = trimmed.strip_prefix("#if ") {
            let on = shape
                .named(name.trim())
                .unwrap_or_else(|| panic!("pbr.wgsl: unknown feature or slot {name}"));
            stack.push(on);
        } else if trimmed.starts_with("#else") {
            let last = stack.last_mut().expect("pbr.wgsl: #else without #if");
            *last = !*last;
        } else if trimmed.starts_with("#endif") {
            stack.pop().expect("pbr.wgsl: #endif without #if");
        } else if outer {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert!(stack.is_empty(), "pbr.wgsl: #if without #endif");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocessing_keeps_the_branches_of_the_features_and_slots_on() {
        let source =
            "a\n#if SPECULAR\nb\n  #if SPECULAR_TEXTURE\n  c\n  #endif\n#else\nd\n#endif\ne\n";
        let shape = |features| Shape::new(features, u32::MAX);
        assert_eq!(preprocess(source, &shape(Features::default())), "a\nd\ne\n");
        assert_eq!(
            preprocess(source, &shape(Features::SPECULAR)),
            "a\nb\n  c\ne\n"
        );
        let without_texture = Shape {
            features: Features::SPECULAR,
            textures: 0,
        };
        assert_eq!(preprocess(source, &without_texture), "a\nb\ne\n");
    }

    #[test]
    fn variants_drop_their_last_extension_textures_to_fit_the_limit() {
        let all = Features(u32::MAX >> (32 - Features::NAMES.len()));
        let roomy = Shape::new(all, 96);
        assert_eq!(roomy.textures.count_ones() as usize, SLOTS.len());
        assert!(!roomy.is_reduced());
        // WebGPU's default: 16 textures per stage, 4 of them the environment's.
        let tight = Shape::new(all, 16);
        assert!(tight.is_reduced());
        assert_eq!(tight.textures.count_ones() + FRAME_TEXTURES, 16);
        assert!((0..11).all(|slot| tight.has(slot)) && !tight.has(SLOTS.len() - 1));
        // Core slots stay, however low the limit.
        assert_eq!(Shape::new(all, 0).textures, 0b11111);
    }

    #[test]
    fn every_variant_of_the_pbr_shader_is_valid_wgsl() {
        let shapes =
            Features::every_set().flat_map(|f| [Shape::new(f, u32::MAX), Shape::new(f, 0)]);
        for shape in shapes {
            let wgsl = shape.source();
            let module = naga::front::wgsl::parse_str(&wgsl)
                .unwrap_or_else(|e| panic!("{shape:?}: {}", e.emit_to_string(&wgsl)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::default(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{shape:?}: {e:?}"));
        }
    }
}
