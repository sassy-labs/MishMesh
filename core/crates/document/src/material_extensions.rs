//! glTF's PBR material extensions (ADR-0018), one attached table each: a row gives its material
//! the extension, with the extension's factors and texture references; a material without a row
//! doesn't use it. Field defaults are the extensions' own.

use mishmesh_store::{Handle, Table};

use crate::{Material, TextureRef};

/// `KHR_materials_ior`: the index of refraction of the material's dielectric part.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialIor {
    #[index]
    pub material: Option<Handle<Material>>,
    pub ior: f32,
}

impl Default for MaterialIor {
    fn default() -> Self {
        Self {
            material: None,
            ior: 1.5,
        }
    }
}

/// `KHR_materials_specular`: the strength (texture alpha) and colour (texture RGB) of the
/// dielectric specular reflection.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialSpecular {
    #[index]
    pub material: Option<Handle<Material>>,
    pub specular_factor: f32,
    pub specular_texture: Option<TextureRef>,
    #[hint(color)]
    pub specular_color_factor: [f32; 3],
    pub specular_color_texture: Option<TextureRef>,
}

impl Default for MaterialSpecular {
    fn default() -> Self {
        Self {
            material: None,
            specular_factor: 1.0,
            specular_texture: None,
            specular_color_factor: [1.0; 3],
            specular_color_texture: None,
        }
    }
}

/// `KHR_materials_clearcoat`: a clear coat over the material (strength in the texture's red,
/// roughness in the green), with its own normal map.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialClearcoat {
    #[index]
    pub material: Option<Handle<Material>>,
    pub clearcoat_factor: f32,
    pub clearcoat_texture: Option<TextureRef>,
    pub clearcoat_roughness_factor: f32,
    pub clearcoat_roughness_texture: Option<TextureRef>,
    pub clearcoat_normal_texture: Option<TextureRef>,
    pub clearcoat_normal_scale: f32,
}

impl Default for MaterialClearcoat {
    fn default() -> Self {
        Self {
            material: None,
            clearcoat_factor: 0.0,
            clearcoat_texture: None,
            clearcoat_roughness_factor: 0.0,
            clearcoat_roughness_texture: None,
            clearcoat_normal_texture: None,
            clearcoat_normal_scale: 1.0,
        }
    }
}

/// `KHR_materials_sheen`: a cloth-like sheen (colour in the texture's RGB, roughness in its
/// alpha).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialSheen {
    #[index]
    pub material: Option<Handle<Material>>,
    #[hint(color)]
    pub sheen_color_factor: [f32; 3],
    pub sheen_color_texture: Option<TextureRef>,
    pub sheen_roughness_factor: f32,
    pub sheen_roughness_texture: Option<TextureRef>,
}

/// `KHR_materials_transmission`: how much light passes through the surface (texture red).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialTransmission {
    #[index]
    pub material: Option<Handle<Material>>,
    pub transmission_factor: f32,
    pub transmission_texture: Option<TextureRef>,
}

/// `KHR_materials_volume`: the thickness (texture green) and absorption of the volume behind a
/// transmissive or diffusely transmissive surface.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialVolume {
    #[index]
    pub material: Option<Handle<Material>>,
    pub thickness_factor: f32,
    pub thickness_texture: Option<TextureRef>,
    /// `None`: light isn't absorbed (the extension's infinite default).
    pub attenuation_distance: Option<f32>,
    #[hint(color)]
    pub attenuation_color: [f32; 3],
}

impl Default for MaterialVolume {
    fn default() -> Self {
        Self {
            material: None,
            thickness_factor: 0.0,
            thickness_texture: None,
            attenuation_distance: None,
            attenuation_color: [1.0; 3],
        }
    }
}

/// `KHR_materials_iridescence`: a thin film on the surface (strength in the texture's red, film
/// thickness in nanometres between the minimum and maximum by the thickness texture's green).
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialIridescence {
    #[index]
    pub material: Option<Handle<Material>>,
    pub iridescence_factor: f32,
    pub iridescence_texture: Option<TextureRef>,
    pub iridescence_ior: f32,
    pub iridescence_thickness_minimum: f32,
    pub iridescence_thickness_maximum: f32,
    pub iridescence_thickness_texture: Option<TextureRef>,
}

impl Default for MaterialIridescence {
    fn default() -> Self {
        Self {
            material: None,
            iridescence_factor: 0.0,
            iridescence_texture: None,
            iridescence_ior: 1.3,
            iridescence_thickness_minimum: 100.0,
            iridescence_thickness_maximum: 400.0,
            iridescence_thickness_texture: None,
        }
    }
}

/// `KHR_materials_anisotropy`: specular highlights stretched along a direction (radians from the
/// tangent; the texture's red and green give a direction, its blue a strength).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialAnisotropy {
    #[index]
    pub material: Option<Handle<Material>>,
    pub anisotropy_strength: f32,
    #[hint(angle)]
    pub anisotropy_rotation: f32,
    pub anisotropy_texture: Option<TextureRef>,
}

/// `KHR_materials_dispersion`: how much the index of refraction varies with wavelength, as 20 /
/// Abbe number.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialDispersion {
    #[index]
    pub material: Option<Handle<Material>>,
    pub dispersion: f32,
}

/// `KHR_materials_diffuse_transmission`: light scattered through thin surfaces such as leaves and
/// paper (strength in the texture's alpha, colour in the colour texture's RGB).
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialDiffuseTransmission {
    #[index]
    pub material: Option<Handle<Material>>,
    pub diffuse_transmission_factor: f32,
    pub diffuse_transmission_texture: Option<TextureRef>,
    #[hint(color)]
    pub diffuse_transmission_color_factor: [f32; 3],
    pub diffuse_transmission_color_texture: Option<TextureRef>,
}

impl Default for MaterialDiffuseTransmission {
    fn default() -> Self {
        Self {
            material: None,
            diffuse_transmission_factor: 0.0,
            diffuse_transmission_texture: None,
            diffuse_transmission_color_factor: [1.0; 3],
            diffuse_transmission_color_texture: None,
        }
    }
}

/// Registers the tables; deleting a material deletes its extension rows.
pub(crate) fn register(store: &mut mishmesh_store::Store) {
    macro_rules! tables {
        ($($table:ident),*) => {$(
            store.register::<$table>();
            store.cascade_delete($table::MATERIAL);
        )*};
    }
    tables!(
        MaterialIor,
        MaterialSpecular,
        MaterialClearcoat,
        MaterialSheen,
        MaterialTransmission,
        MaterialVolume,
        MaterialIridescence,
        MaterialAnisotropy,
        MaterialDispersion,
        MaterialDiffuseTransmission
    );
}

/// The UV set a material's tangent frame comes from (ADR-0034): its normal texture's, else its
/// clearcoat normal texture's, else its anisotropy texture's (set 0 when anisotropy has no
/// texture). `None` when nothing in the material uses a tangent frame.
pub fn tangent_set(read: &impl mishmesh_store::Read, material: Handle<Material>) -> Option<u32> {
    let set = |t: &TextureRef| t.transform.and_then(|x| x.tex_coord).unwrap_or(t.tex_coord);
    let row = read.get_row::<Material>(material).ok()?;
    if let Some(normal) = &row.normal_texture {
        return Some(set(normal));
    }
    macro_rules! row {
        ($table:ident) => {
            read.has_table::<$table>()
                .then(|| read.rows_by($table::MATERIAL, material).next())
                .flatten()
                .and_then(|r| read.get_row::<$table>(r).ok())
        };
    }
    if let Some(normal) = row!(MaterialClearcoat).and_then(|c| c.clearcoat_normal_texture) {
        return Some(set(&normal));
    }
    row!(MaterialAnisotropy).map(|a| a.anisotropy_texture.as_ref().map_or(0, set))
}

/// Calls `visit` with the name and reference of every texture `material` has, its extensions'
/// included.
pub fn material_textures(
    read: &impl mishmesh_store::Read,
    material: Handle<Material>,
    mut visit: impl FnMut(&'static str, &TextureRef),
) {
    let Ok(row) = read.get_row::<Material>(material) else {
        return;
    };
    for (name, reference) in [
        ("Base Color", &row.base_color_texture),
        ("Metallic Roughness", &row.metallic_roughness_texture),
        ("Normal", &row.normal_texture),
        ("Occlusion", &row.occlusion_texture),
        ("Emissive", &row.emissive_texture),
    ] {
        if let Some(reference) = reference {
            visit(name, reference);
        }
    }
    macro_rules! visit {
        ($table:ident: $($name:literal $field:ident),+) => {
            if read.has_table::<$table>() {
                for r in read.rows_by($table::MATERIAL, material) {
                    if let Ok(row) = read.get_row::<$table>(r) {
                        $(if let Some(reference) = &row.$field {
                            visit($name, reference);
                        })+
                    }
                }
            }
        };
    }
    visit!(MaterialSpecular: "Specular" specular_texture, "Specular Color" specular_color_texture);
    visit!(MaterialClearcoat: "Clearcoat" clearcoat_texture,
        "Clearcoat Roughness" clearcoat_roughness_texture, "Clearcoat Normal" clearcoat_normal_texture);
    visit!(MaterialSheen: "Sheen Color" sheen_color_texture, "Sheen Roughness" sheen_roughness_texture);
    visit!(MaterialTransmission: "Transmission" transmission_texture);
    visit!(MaterialVolume: "Thickness" thickness_texture);
    visit!(MaterialIridescence: "Iridescence" iridescence_texture,
        "Iridescence Thickness" iridescence_thickness_texture);
    visit!(MaterialAnisotropy: "Anisotropy" anisotropy_texture);
    visit!(MaterialDiffuseTransmission: "Diffuse Transmission" diffuse_transmission_texture,
        "Diffuse Transmission Color" diffuse_transmission_color_texture);
}

/// The two UV sets a renderer with two UV inputs gives `material`: TEXCOORD_0 and _1, unless its
/// textures read higher sets (which glTF 2.1 lets a primitive have without the lower ones). Each
/// higher set takes an input whose set no texture reads, the second first. A material reading
/// more than two sets reads input 0 for those left over.
pub fn renderer_uv_sets(read: &impl mishmesh_store::Read, material: Handle<Material>) -> [u32; 2] {
    let mut used = std::collections::BTreeSet::new();
    material_textures(read, material, |_, reference| {
        used.insert(texture_set(reference));
    });
    let mut sets = [0, 1];
    for &set in used.iter().filter(|&&set| set >= 2) {
        if let Some(input) = [1, 0].into_iter().find(|&i| !used.contains(&sets[i])) {
            sets[input] = set;
        }
    }
    sets
}

/// The UV set a texture reference reads: its `KHR_texture_transform` override, else its own.
pub fn texture_set(reference: &TextureRef) -> u32 {
    reference
        .transform
        .and_then(|t| t.tex_coord)
        .unwrap_or(reference.tex_coord)
}

/// Renumbers the UV sets every texture of `material` reads (its extensions' included, and
/// `KHR_texture_transform` overrides) through `map`.
pub fn renumber_texture_sets(
    tx: &mut mishmesh_store::Transaction<'_>,
    material: Handle<Material>,
    map: impl Fn(u32) -> u32,
) -> Result<(), mishmesh_store::StoreError> {
    use mishmesh_store::Read;
    let renumbered = |reference: &Option<TextureRef>| {
        reference.clone().map(|mut r| {
            r.tex_coord = map(r.tex_coord);
            if let Some(t) = &mut r.transform {
                t.tex_coord = t.tex_coord.map(&map);
            }
            r
        })
    };
    for column in [
        Material::BASE_COLOR_TEXTURE,
        Material::METALLIC_ROUGHNESS_TEXTURE,
        Material::NORMAL_TEXTURE,
        Material::OCCLUSION_TEXTURE,
        Material::EMISSIVE_TEXTURE,
    ] {
        let old = tx.get(column, material)?.clone();
        let new = renumbered(&old);
        if new != old {
            tx.set(column, material, new)?;
        }
    }
    macro_rules! renumber {
        ($table:ident: $($column:ident),+) => {
            if tx.has_table::<$table>() {
                let rows: Vec<_> = tx.rows_by($table::MATERIAL, material).collect();
                for r in rows {
                    $(
                        let old = tx.get($table::$column, r)?.clone();
                        let new = renumbered(&old);
                        if new != old {
                            tx.set($table::$column, r, new)?;
                        }
                    )+
                }
            }
        };
    }
    renumber!(MaterialSpecular: SPECULAR_TEXTURE, SPECULAR_COLOR_TEXTURE);
    renumber!(MaterialClearcoat: CLEARCOAT_TEXTURE, CLEARCOAT_ROUGHNESS_TEXTURE, CLEARCOAT_NORMAL_TEXTURE);
    renumber!(MaterialSheen: SHEEN_COLOR_TEXTURE, SHEEN_ROUGHNESS_TEXTURE);
    renumber!(MaterialTransmission: TRANSMISSION_TEXTURE);
    renumber!(MaterialVolume: THICKNESS_TEXTURE);
    renumber!(MaterialIridescence: IRIDESCENCE_TEXTURE, IRIDESCENCE_THICKNESS_TEXTURE);
    renumber!(MaterialAnisotropy: ANISOTROPY_TEXTURE);
    renumber!(MaterialDiffuseTransmission: DIFFUSE_TRANSMISSION_TEXTURE, DIFFUSE_TRANSMISSION_COLOR_TEXTURE);
    Ok(())
}
