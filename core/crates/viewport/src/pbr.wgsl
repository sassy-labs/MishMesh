// glTF PBR metallic-roughness, following the spec's reference BRDF (Appendix B), lit by image-based
// lighting (split-sum specular with multiple-scattering compensation, as in Khronos's glTF Sample
// Viewer) and the document's punctual lights (KHR_lights_punctual), and tone-mapped with Khronos
// PBR Neutral. brdf.wgsl is prepended; `#if` blocks are resolved per variant (variants.rs).

struct Frame {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    // Intensity, highest specular mip level, punctual light count, linear output (1: no tone
    // mapping or highlight, for the opaque scene transmission sees).
    environment: vec4<f32>,
    orbit: vec4<f32>, // orbit target, camera distance
};

struct Light {
    position: vec4<f32>,  // position, range (0: unlimited)
    direction: vec4<f32>, // direction it shines in, kind (0 directional, 1 point, 2 spot)
    color: vec4<f32>,     // colour times intensity
    cone: vec4<f32>,      // spot falloff: scale and offset on the angle's cosine
};

struct Material {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    params: vec4<f32>,   // metallic, roughness, normal scale, occlusion strength
    alpha: vec4<f32>,    // cutoff, mode (0 opaque, 1 mask, 2 blend), unlit (KHR_materials_unlit)
    ior_specular: vec4<f32>, // index of refraction, specular strength
    specular_color: vec4<f32>,
    clearcoat: vec4<f32>, // strength, roughness, normal scale (KHR_materials_clearcoat)
    sheen: vec4<f32>,     // colour, roughness (KHR_materials_sheen)
    anisotropy: vec4<f32>, // strength, rotation's cosine and sine (KHR_materials_anisotropy)
    iridescence: vec4<f32>, // strength, film IOR, thickness range in nm (KHR_materials_iridescence)
    // Transmission strength (KHR_materials_transmission); thickness and attenuation distance,
    // 0 for none (KHR_materials_volume); dispersion (KHR_materials_dispersion).
    transmission: vec4<f32>,
    attenuation_color: vec4<f32>,
    diffuse_transmission: vec4<f32>, // colour, strength (KHR_materials_diffuse_transmission)
    // Per texture slot (variants.rs's SLOTS: base colour, metallic-roughness, normal, occlusion,
    // emissive, then the extensions'), its UV set, four to a vector...
    uv_sets: array<vec4<u32>, 6>,
    // ...its sampler (sampler_0 to sampler_3), four to a vector...
    samplers: array<vec4<u32>, 6>,
    // ...and its UV transform's rows (KHR_texture_transform; identity without one).
    transforms: array<vec4<f32>, 48>,
};

struct Draw {
    model: mat4x4<f32>,
    normal: mat4x4<f32>,
    // Has vertex normals, unlit, highlight (0 none, 1 selected, 2 active), display bits (1: UV
    // checker instead of the base colour, 2: wireframe shading, wires seen through, 4: one joint's
    // skin weights instead of the base colour, the joint in `mesh.z`).
    flags: vec4<u32>,
    deform: vec4<u32>,   // first joint, joint count (0: not skinned), first morph weight, target count
    mesh: vec4<u32>,     // vertex count, morph target count, painted joint
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var specular_env: texture_cube<f32>;
@group(0) @binding(2) var irradiance_env: texture_cube<f32>;
@group(0) @binding(3) var brdf_lut: texture_2d<f32>;
@group(0) @binding(4) var env_sampler: sampler;
@group(0) @binding(5) var<storage, read> lights: array<Light>;
@group(0) @binding(6) var sheen_env: texture_cube<f32>;
// The opaque scene in linear light, mipmapped, for transmissive surfaces.
@group(0) @binding(7) var transmission_scene: texture_2d<f32>;

@group(1) @binding(0) var<uniform> material: Material;
// The material's samplers and textures are declared per variant by variants.rs.

@group(2) @binding(0) var<uniform> draw: Draw;
// Skinning: every skin's joint matrices this frame (posed world matrix times inverse bind).
@group(2) @binding(1) var<storage, read> joints: array<mat4x4<f32>>;
// Every draw's morph target weights this frame.
@group(2) @binding(2) var<storage, read> morph_weights: array<f32>;
// The mesh's morph deltas: per target and vertex, the position's then the normal's.
@group(3) @binding(0) var<storage, read> morph_deltas: array<vec4<f32>>;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) joints: vec4<u32>,
    @location(6) weights: vec4<f32>,
    // TANGENT, or MikkTSpace's (ADR-0034); valid when draw.flags.w has bit 8.
    @location(7) tangent: vec4<f32>,
};

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    // Weight painting: the shown joint's weight.
    @location(5) paint: f32,
    // World-space tangent and the bitangent's sign.
    @location(6) tangent: vec4<f32>,
};

@vertex
fn vs_main(v: VertexIn, @builtin(vertex_index) index: u32) -> VertexOut {
    return deformed(v, index);
}

// Morph targets, then skinning, to world and clip space.
fn deformed(v: VertexIn, index: u32) -> VertexOut {
    var out: VertexOut;
    // Morph targets, then skinning (glTF's order).
    var position = v.position;
    var normal = v.normal;
    for (var t = 0u; t < draw.deform.w; t++) {
        let weight = morph_weights[draw.deform.z + t];
        if (weight != 0.0) {
            let at = (t * draw.mesh.x + index) * 2u;
            position += morph_deltas[at].xyz * weight;
            normal += morph_deltas[at + 1u].xyz * weight;
        }
    }
    var world: vec4<f32>;
    if (draw.deform.y > 0u) {
        // A skinned mesh's own node transform doesn't apply: the joints place it.
        let first = draw.deform.x;
        let last = draw.deform.x + draw.deform.y - 1u;
        let skin = joints[min(first + v.joints.x, last)] * v.weights.x
            + joints[min(first + v.joints.y, last)] * v.weights.y
            + joints[min(first + v.joints.z, last)] * v.weights.z
            + joints[min(first + v.joints.w, last)] * v.weights.w;
        world = skin * vec4<f32>(position, 1.0);
        out.normal = (skin * vec4<f32>(normal, 0.0)).xyz;
        out.tangent = vec4<f32>((skin * vec4<f32>(v.tangent.xyz, 0.0)).xyz, v.tangent.w);
    } else {
        world = draw.model * vec4<f32>(position, 1.0);
        out.normal = (draw.normal * vec4<f32>(normal, 0.0)).xyz;
        out.tangent = vec4<f32>((draw.model * vec4<f32>(v.tangent.xyz, 0.0)).xyz, v.tangent.w);
    }
    out.clip = frame.view_proj * world;
    out.world = world.xyz;
    out.uv0 = v.uv0;
    out.uv1 = v.uv1;
    out.color = v.color;
    out.paint = 0.0;
    if ((draw.flags.w & 4u) != 0u) {
        let joint = draw.mesh.z;
        out.paint = select(0.0, v.weights.x, v.joints.x == joint)
            + select(0.0, v.weights.y, v.joints.y == joint)
            + select(0.0, v.weights.z, v.joints.z == joint)
            + select(0.0, v.weights.w, v.joints.w == joint);
    }
    return out;
}

// A texture slot's UVs: its UV set, through its transform.
fn slot_uv(slot: u32, uv0: vec2<f32>, uv1: vec2<f32>) -> vec2<f32> {
    let uv = select(uv0, uv1, material.uv_sets[slot / 4u][slot % 4u] == 1u);
    let r0 = material.transforms[slot * 2u];
    let r1 = material.transforms[slot * 2u + 1u];
    return vec2<f32>(dot(r0.xy, uv) + r0.z, dot(r1.xy, uv) + r1.z);
}

// A texture slot's texel, through its UVs and the material sampler it uses.
fn sample_slot(t: texture_2d<f32>, slot: u32, uv0: vec2<f32>, uv1: vec2<f32>) -> vec4<f32> {
    let uv = slot_uv(slot, uv0, uv1);
    switch material.samplers[slot / 4u][slot % 4u] {
        case 1u: { return textureSample(t, sampler_1, uv); }
        case 2u: { return textureSample(t, sampler_2, uv); }
        case 3u: { return textureSample(t, sampler_3, uv); }
        default: { return textureSample(t, sampler_0, uv); }
    }
}

// Khronos PBR Neutral tone mapping.
fn neutral(input: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desaturation = 0.15;
    var color = input;
    let x = min(color.r, min(color.g, color.b));
    color -= select(0.04, x - 6.25 * x * x, x < 0.08);
    let peak = max(color.r, max(color.g, color.b));
    if (peak < start) {
        return color;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    color *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return mix(color, vec3<f32>(new_peak), g);
}

// What a lit colour shows as: highlighted and tone-mapped, or as it is in the linear pass for
// transmission.
fn shown(color: vec3<f32>, rim: f32) -> vec3<f32> {
    if (frame.environment.w == 1.0) {
        return color;
    }
    return neutral(highlight(color, rim));
}

// Selection highlight: a rim glow plus a slight tint; brighter and yellower for the active node.
fn highlight(color: vec3<f32>, rim: f32) -> vec3<f32> {
    if (draw.flags.z == 0u) {
        return color;
    }
    let tint = select(vec3<f32>(1.0, 0.45, 0.05), vec3<f32>(1.0, 0.75, 0.2), draw.flags.z == 2u);
    return mix(color, tint * 1.6, 0.12 + 0.75 * rim);
}

// The surface's optical description for lighting, as glTF's BRDF (Appendix B) layers it: a
// dielectric (diffuse under a Fresnel-weighted specular) mixed with a metal by `metallic`.
struct Surface {
    base: vec3<f32>,
    metallic: f32,
    roughness: f32,
    // The dielectric's Fresnel at normal incidence (from the index of refraction and the
    // specular colour) and its strength (KHR_materials_ior, KHR_materials_specular).
    dielectric_f0: vec3<f32>,
    specular_weight: f32,
    // The layers on top (KHR_materials_clearcoat, KHR_materials_sheen); strength 0 and black
    // without them.
    clearcoat: f32,
    clearcoat_roughness: f32,
    clearcoat_normal: vec3<f32>,
    sheen_color: vec3<f32>,
    sheen_roughness: f32,
    // KHR_materials_anisotropy: the strength and the direction the highlight stretches along
    // (and its perpendicular), in world space.
    anisotropy: f32,
    anisotropy_t: vec3<f32>,
    anisotropy_b: vec3<f32>,
    // KHR_materials_iridescence: the strength, and the thin film's Fresnel over the dielectric
    // and over the metal.
    iridescence: f32,
    iridescence_dielectric: vec3<f32>,
    iridescence_metal: vec3<f32>,
    // KHR_materials_transmission and _volume: how much of the dielectric's diffuse light is
    // light passing through instead, the volume's thickness (in the mesh's units) and absorption
    // (attenuation distance 0: none), and the index of refraction and its spread
    // (KHR_materials_dispersion) that bend it.
    transmission: f32,
    thickness: f32,
    attenuation_distance: f32,
    attenuation_color: vec3<f32>,
    ior: f32,
    dispersion: f32,
    // KHR_materials_diffuse_transmission: how much of the diffuse light is light scattered
    // through from behind instead, and its colour.
    diffuse_transmission: f32,
    diffuse_transmission_color: vec3<f32>,
};

// The light a surface's layers reflect, before they're combined.
struct Layers {
    base: vec3<f32>,
    clearcoat: vec3<f32>,
    sheen: vec3<f32>,
};

fn max3(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

// The sheen's directional albedo (brdf_lut's blue channel): how much light the sheen takes from
// the layers under it, seen from `n_dot`.
fn sheen_albedo(n_dot: f32, roughness: f32) -> f32 {
    return textureSampleLevel(brdf_lut, env_sampler, vec2<f32>(n_dot, roughness), 0.0).b;
}

#if ANISOTROPY
// GGX's anisotropic distribution times its visibility (KHR_materials_anisotropy, as the glTF
// Sample Viewer implements it): roughness `alpha` across the direction, stretched towards 1
// along it.
fn ggx_anisotropic(l: vec3<f32>, v: vec3<f32>, h: vec3<f32>, n: vec3<f32>, alpha: f32, s: Surface) -> f32 {
    let at = mix(alpha, 1.0, s.anisotropy * s.anisotropy);
    let ab = clamp(alpha, 0.001, 1.0);
    let t = s.anisotropy_t;
    let b = s.anisotropy_b;
    let n_dot_l = clamp(dot(n, l), 0.0, 1.0);
    let n_dot_v = clamp(dot(n, v), 1e-4, 1.0);
    let a2 = at * ab;
    let f = vec3<f32>(ab * dot(t, h), at * dot(b, h), a2 * clamp(dot(n, h), 0.0, 1.0));
    let w2 = a2 / dot(f, f);
    let distribution = a2 * w2 * w2 / PI;
    let ggx_v = n_dot_l * length(vec3<f32>(at * dot(t, v), ab * dot(b, v), n_dot_v));
    let ggx_l = n_dot_v * length(vec3<f32>(at * dot(t, l), ab * dot(b, l), n_dot_l));
    let visibility = clamp(0.5 / (ggx_v + ggx_l), 0.0, 1.0);
    return distribution * visibility;
}
#endif

#if IRIDESCENCE
// The thin film's Fresnel (KHR_materials_iridescence; Belcour and Barla's model as the glTF
// Sample Viewer implements it): light reflected at the film's top and bottom interferes by the
// optical path difference, evaluated with the CIE sensitivity curves and converted to linear
// Rec. 709.
fn sq3(x: vec3<f32>) -> vec3<f32> {
    return x * x;
}

fn fresnel0_to_ior(f0: vec3<f32>) -> vec3<f32> {
    let root = sqrt(f0);
    return (vec3<f32>(1.0) + root) / (vec3<f32>(1.0) - root);
}

fn ior_to_fresnel0(transmitted: vec3<f32>, incident: f32) -> vec3<f32> {
    return sq3((transmitted - vec3<f32>(incident)) / (transmitted + vec3<f32>(incident)));
}

fn schlick3(f0: vec3<f32>, cos_t: f32) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_t, 0.0, 1.0), 5.0);
}

fn sensitivity(opd: f32, shift: vec3<f32>) -> vec3<f32> {
    let phase = 2.0 * PI * opd * 1.0e-9;
    let val = vec3<f32>(5.4856e-13, 4.4201e-13, 5.2481e-13);
    let pos = vec3<f32>(1.6810e+06, 1.7953e+06, 2.2084e+06);
    let variance = vec3<f32>(4.3278e+09, 9.3046e+09, 6.6121e+09);
    var xyz = val * sqrt(2.0 * PI * variance) * cos(pos * phase + shift) * exp(-phase * phase * variance);
    xyz.x += 9.7470e-14 * sqrt(2.0 * PI * 4.5282e+09) * cos(2.2399e+06 * phase + shift.x) * exp(-4.5282e+09 * phase * phase);
    xyz /= 1.0685e-7;
    let xyz_to_rec709 = mat3x3<f32>(
        3.2404542, -0.9692660, 0.0556434,
        -1.5371385, 1.8760108, -0.2040259,
        -0.4985314, 0.0415560, 1.0572252,
    );
    return xyz_to_rec709 * xyz;
}

fn iridescence_fresnel(film_ior: f32, cos_theta1: f32, thickness: f32, base_f0: vec3<f32>) -> vec3<f32> {
    // From outside (air, IOR 1) into the film; a vanishing film fades to no film.
    let ior = mix(1.0, film_ior, smoothstep(0.0, 0.03, thickness));
    let sin2_theta2 = (1.0 / (ior * ior)) * (1.0 - cos_theta1 * cos_theta1);
    let cos2_theta2 = 1.0 - sin2_theta2;
    if (cos2_theta2 < 0.0) {
        return vec3<f32>(1.0); // total internal reflection
    }
    let cos_theta2 = sqrt(cos2_theta2);
    // The film's top...
    let r0 = pow((ior - 1.0) / (ior + 1.0), 2.0);
    let r12 = r0 + (1.0 - r0) * pow(clamp(1.0 - cos_theta1, 0.0, 1.0), 5.0);
    let t121 = 1.0 - r12;
    let phi12 = select(0.0, PI, ior < 1.0);
    let phi21 = PI - phi12;
    // ...and its bottom, on the base.
    let base_ior = fresnel0_to_ior(clamp(base_f0, vec3<f32>(0.0), vec3<f32>(0.9999)));
    let r1 = ior_to_fresnel0(base_ior, ior);
    let r23 = schlick3(r1, cos_theta2);
    let phi23 = select(vec3<f32>(0.0), vec3<f32>(PI), base_ior < vec3<f32>(ior));
    let opd = 2.0 * ior * thickness * cos_theta2;
    let phi = vec3<f32>(phi21) + phi23;
    let r123 = clamp(r12 * r23, vec3<f32>(1e-5), vec3<f32>(0.9999));
    let root123 = sqrt(r123);
    let rs = t121 * t121 * r23 / (vec3<f32>(1.0) - r123);
    var result = r12 + rs;
    var cm = rs - t121;
    for (var m = 1; m <= 2; m++) {
        cm *= root123;
        result += cm * 2.0 * sensitivity(f32(m) * opd, f32(m) * phi);
    }
    return max(result, vec3<f32>(0.0));
}
#endif

// Light absorbed over `distance` through the volume (Beer's law); none without an
// attenuation distance.
fn absorbed(light: vec3<f32>, distance: f32, s: Surface) -> vec3<f32> {
    if (s.attenuation_distance == 0.0) {
        return light;
    }
    return light * pow(s.attenuation_color, vec3<f32>(distance / s.attenuation_distance));
}

// How far light scattered through the surface travels inside its volume
// (KHR_materials_diffuse_transmission): its thickness at the mesh's average scale.
fn diffuse_thickness(s: Surface) -> f32 {
    let scale = length(draw.model[0].xyz) + length(draw.model[1].xyz) + length(draw.model[2].xyz);
    return s.thickness * scale / 3.0;
}

#if TRANSMISSION
// Where light passing through the surface travels inside its volume: refracted, as far as the
// volume is thick (scaled with the mesh). Zero for thin-walled surfaces.
fn transmission_ray(n: vec3<f32>, v: vec3<f32>, thickness: f32, ior: f32) -> vec3<f32> {
    let refracted = normalize(refract(-v, n, 1.0 / ior));
    let scale = vec3<f32>(length(draw.model[0].xyz), length(draw.model[1].xyz), length(draw.model[2].xyz));
    return refracted * thickness * scale;
}

// The opaque scene where a ray leaving the volume at `exit` shows on screen, blurred by the
// roughness (more so the more the IOR bends light), as the glTF Sample Viewer samples it.
fn scene_behind(exit: vec3<f32>, roughness: f32, ior: f32) -> vec3<f32> {
    let clip = frame.view_proj * vec4<f32>(exit, 1.0);
    let ndc = clip.xy / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let size = f32(textureDimensions(transmission_scene).x);
    let lod = log2(size) * roughness * clamp(ior * 2.0 - 2.0, 0.0, 1.0);
    return textureSampleLevel(transmission_scene, env_sampler, uv, lod).rgb;
}

// The opaque scene seen through the surface at `p`, tinted by its base colour. With dispersion,
// each colour channel refracts by its own index of refraction.
fn transmitted(p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, s: Surface) -> vec3<f32> {
    var light = vec3<f32>(0.0);
    var length_inside = 0.0;
    if (s.dispersion > 0.0) {
        let half_spread = (s.ior - 1.0) * 0.025 * s.dispersion;
        let iors = vec3<f32>(s.ior - half_spread, s.ior, s.ior + half_spread);
        for (var i = 0; i < 3; i++) {
            let ray = transmission_ray(n, v, s.thickness, iors[i]);
            length_inside = length(ray);
            light[i] = scene_behind(p + ray, s.roughness, iors[i])[i];
        }
    } else {
        let ray = transmission_ray(n, v, s.thickness, s.ior);
        length_inside = length(ray);
        light = scene_behind(p + ray, s.roughness, s.ior);
    }
    return absorbed(light, length_inside, s) * s.base;
}
#endif

// GGX's distribution times its height-correlated Smith visibility.
fn ggx(n_dot_l: f32, n_dot_v: f32, n_dot_h: f32, roughness: f32) -> f32 {
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let d_term = n_dot_h * n_dot_h * (alpha2 - 1.0) + 1.0;
    let distribution = alpha2 / (PI * d_term * d_term);
    let visibility = 0.5 / max(
        n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - alpha2) + alpha2)
            + n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - alpha2) + alpha2),
        1e-6,
    );
    return distribution * visibility;
}

// The split-sum Fresnel for environment light, with the energy single scattering loses at high
// roughness added back (Fdez-Agüera's multiple-scattering approximation, as the glTF Sample
// Viewer does).
fn ibl_fresnel(n_dot_v: f32, roughness: f32, f0: vec3<f32>, weight: f32, brdf: vec2<f32>) -> vec3<f32> {
    let fr = max(vec3<f32>(1.0 - roughness), f0) - f0;
    let k_s = f0 + fr * pow(1.0 - n_dot_v, 5.0);
    let fss_ess = weight * (k_s * brdf.x + brdf.y);
    let ems = 1.0 - (brdf.x + brdf.y);
    let f_avg = weight * (f0 + (vec3<f32>(1.0) - f0) / 21.0);
    let fms_ems = ems * fss_ess * f_avg / (vec3<f32>(1.0) - f_avg * ems);
    return fss_ess + fms_ems;
}

// Light reflected from the environment towards the viewer: prefiltered radiance and irradiance,
// weighted by the split-sum Fresnel of the dielectric and the metal. Like the glTF Sample
// Viewer, the dielectric blends diffuse and specular per channel by its Fresnel. The clearcoat
// reflects as a smooth-or-rough dielectric of IOR 1.5 with its own normal; the sheen reflects
// the Charlie-prefiltered environment, scaled by its albedo.
fn image_based(p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, s: Surface) -> Layers {
    var out: Layers;
    let n_dot_v = clamp(dot(n, v), 1e-4, 1.0);
    var r = reflect(-v, n);
#if ANISOTROPY
    // Anisotropy bends the normal the environment is reflected about towards the plane across
    // the direction (the glTF Sample Viewer's approximation).
    let tangent_roughness = mix(s.roughness, 1.0, s.anisotropy * s.anisotropy);
    let anisotropic_tangent = cross(s.anisotropy_b, v);
    let anisotropic_normal = cross(anisotropic_tangent, s.anisotropy_b);
    let bend = pow(1.0 - s.anisotropy * (1.0 - s.roughness), 4.0);
    r = reflect(-v, normalize(mix(anisotropic_normal, n, bend)));
#endif
    let levels = frame.environment.y;
    let radiance = textureSampleLevel(specular_env, env_sampler, r, s.roughness * levels).rgb;
    let irradiance = textureSampleLevel(irradiance_env, env_sampler, n, 0.0).rgb;
    let brdf = textureSampleLevel(brdf_lut, env_sampler, vec2<f32>(n_dot_v, s.roughness), 0.0).rg;
    var metal_fresnel = ibl_fresnel(n_dot_v, s.roughness, s.base, 1.0, brdf);
    var fresnel = ibl_fresnel(n_dot_v, s.roughness, s.dielectric_f0, s.specular_weight, brdf);
#if IRIDESCENCE
    metal_fresnel = mix(metal_fresnel, s.iridescence_metal, s.iridescence);
    fresnel = mix(fresnel, s.iridescence_dielectric, s.iridescence);
#endif
    let intensity = frame.environment.x;
    let metal = metal_fresnel * radiance * intensity;
    var diffuse = irradiance * s.base * intensity;
#if DIFFUSE_TRANSMISSION
    // The environment behind the surface, scattered through it (a Lambertian BTDF).
    let behind = textureSampleLevel(irradiance_env, env_sampler, -n, 0.0).rgb;
    let scattered = absorbed(behind * s.diffuse_transmission_color * intensity, diffuse_thickness(s), s);
    diffuse = mix(diffuse, scattered, s.diffuse_transmission);
#endif
#if TRANSMISSION
    // Light from behind replaces that much of the diffuse light (it doesn't come from the
    // environment, so the studio's switch doesn't dim it).
    diffuse = mix(diffuse, transmitted(p, n, v, s), s.transmission);
#endif
    let dielectric = mix(diffuse, radiance * intensity, fresnel);
    out.base = mix(dielectric, metal, s.metallic);
#if CLEARCOAT
    let cn_dot_v = clamp(dot(s.clearcoat_normal, v), 1e-4, 1.0);
    let cr = reflect(-v, s.clearcoat_normal);
    let coat_radiance = textureSampleLevel(specular_env, env_sampler, cr, s.clearcoat_roughness * levels).rgb;
    let coat_brdf = textureSampleLevel(brdf_lut, env_sampler, vec2<f32>(cn_dot_v, s.clearcoat_roughness), 0.0).rg;
    out.clearcoat = ibl_fresnel(cn_dot_v, s.clearcoat_roughness, vec3<f32>(0.04), 1.0, coat_brdf)
        * coat_radiance * frame.environment.x;
#endif
#if SHEEN
    let sheen_radiance = textureSampleLevel(sheen_env, env_sampler, r, s.sheen_roughness * levels).rgb;
    out.sheen = sheen_radiance * s.sheen_color * sheen_albedo(n_dot_v, s.sheen_roughness)
        * frame.environment.x;
#endif
    return out;
}

// Light from the punctual lights towards the viewer: the spec's reference BRDF (Appendix B) with
// KHR_lights_punctual's falloff (inverse square, cut off smoothly at the range; the spot cone's
// suggested angular falloff).
fn punctual(p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, s: Surface) -> Layers {
    let n_dot_v = clamp(dot(n, v), 1e-4, 1.0);
    var out: Layers;
    for (var i = 0u; i < u32(frame.environment.z); i++) {
        let light = lights[i];
        let kind = u32(light.direction.w);
        var l = -light.direction.xyz;
        var attenuation = 1.0;
        if (kind != 0u) {
            let to_light = light.position.xyz - p;
            let distance2 = max(dot(to_light, to_light), 1e-8);
            let distance = sqrt(distance2);
            l = to_light / distance;
            attenuation = 1.0 / distance2;
            let range = light.position.w;
            if (range > 0.0) {
                attenuation *= clamp(1.0 - pow(distance / range, 4.0), 0.0, 1.0);
            }
            if (kind == 2u) {
                let falloff = clamp(dot(light.direction.xyz, -l) * light.cone.x + light.cone.y, 0.0, 1.0);
                attenuation *= falloff * falloff;
            }
        }
        if (attenuation <= 0.0) {
            continue;
        }
        let radiance = light.color.rgb * attenuation;
        let h = normalize(l + v);
        let v_dot_h = clamp(dot(v, h), 0.0, 1.0);
        let schlick = pow(1.0 - v_dot_h, 5.0);
#if CLEARCOAT
        // The coat's own GGX lobe on its own normal, with the Fresnel of IOR 1.5.
        let cn_dot_l = dot(s.clearcoat_normal, l);
        if (cn_dot_l > 0.0) {
            let cn_dot_v = clamp(dot(s.clearcoat_normal, v), 1e-4, 1.0);
            let cn_dot_h = clamp(dot(s.clearcoat_normal, h), 0.0, 1.0);
            let coat_fresnel = 0.04 + 0.96 * schlick;
            out.clearcoat += radiance * cn_dot_l * coat_fresnel
                * ggx(cn_dot_l, cn_dot_v, cn_dot_h, s.clearcoat_roughness);
        }
#endif
        let dielectric_f0 = s.dielectric_f0 * s.specular_weight;
        var dielectric_fresnel = dielectric_f0 + (vec3<f32>(s.specular_weight) - dielectric_f0) * schlick;
        var metal_fresnel = s.base + (vec3<f32>(1.0) - s.base) * schlick;
#if IRIDESCENCE
        dielectric_fresnel = mix(dielectric_fresnel, s.iridescence_dielectric, s.iridescence);
        metal_fresnel = mix(metal_fresnel, s.iridescence_metal, s.iridescence);
#endif
        var diffuse_weight = 1.0;
        var through_weight = 1.0;
#if TRANSMISSION
        through_weight = 1.0 - s.transmission;
#endif
#if DIFFUSE_TRANSMISSION
        // Light from behind, scattered through the surface (a Lambertian BTDF of the diffuse
        // transmission colour); it replaces that much of the diffuse light, before
        // transmission replaces its own share.
        diffuse_weight = 1.0 - s.diffuse_transmission;
        let back = dot(-n, l);
        if (back > 0.0 && s.diffuse_transmission > 0.0) {
            let scattered = absorbed(radiance * back * s.diffuse_transmission_color / PI, diffuse_thickness(s), s);
            out.base += (1.0 - s.metallic) * (vec3<f32>(1.0) - dielectric_fresnel) * through_weight
                * s.diffuse_transmission * scattered;
        }
#endif
        diffuse_weight *= through_weight;
#if TRANSMISSION
        // Light shining through from behind, from where it enters the volume, into a GGX lobe
        // around the light's mirror image (the glTF Sample Viewer's model); it replaces that
        // much of the diffuse light, and the dielectric's Fresnel reflects the rest.
        if (s.transmission > 0.0) {
            let ray = transmission_ray(n, v, s.thickness, s.ior);
            let to_light = select(light.position.xyz - p, -light.direction.xyz, kind == 0u) - ray;
            let lt = normalize(to_light);
            let mirrored = normalize(lt - 2.0 * n * dot(lt, n));
            let mh = normalize(mirrored + v);
            let alpha = s.roughness * s.roughness * clamp(s.ior * 2.0 - 2.0, 0.0, 1.0);
            let lobe = ggx(clamp(dot(n, mirrored), 0.0, 1.0), n_dot_v, clamp(dot(n, mh), 0.0, 1.0), sqrt(max(alpha, 1e-3)));
            let through = absorbed(radiance * s.base * lobe, length(ray), s);
            out.base += (1.0 - s.metallic) * (vec3<f32>(1.0) - dielectric_fresnel) * s.transmission * through;
        }
#endif
        let n_dot_l = dot(n, l);
        if (n_dot_l <= 0.0) {
            continue;
        }
        let n_dot_h = clamp(dot(n, h), 0.0, 1.0);
#if SHEEN
        let sheen_r = max(s.sheen_roughness, MIN_SHEEN_ROUGHNESS);
        out.sheen += radiance * n_dot_l * s.sheen_color
            * charlie(n_dot_h, sheen_r) * sheen_visibility(n_dot_l, n_dot_v, sheen_r);
#endif
#if ANISOTROPY
        let specular = ggx_anisotropic(l, v, h, n, s.roughness * s.roughness, s);
#else
        let specular = ggx(n_dot_l, n_dot_v, n_dot_h, s.roughness);
#endif
        let dielectric = mix(s.base / PI * diffuse_weight, vec3<f32>(specular), dielectric_fresnel);
        let metal = metal_fresnel * specular;
        out.base += radiance * n_dot_l * mix(dielectric, metal, s.metallic);
    }
    return out;
}

// An 8 × 8 grid of cells across the unit UV square, each split into a 2 × 2 checker, hued by
// column and shaded by row; outside the square it repeats.
fn uv_checker(uv: vec2<f32>) -> vec3<f32> {
    let cell = floor(fract(uv) * 8.0);
    let fine = floor(fract(uv) * 16.0);
    let dark = (u32(fine.x) + u32(fine.y)) % 2u == 0u;
    let hue = cell.x / 8.0;
    let k = (vec3<f32>(5.0, 3.0, 1.0) + hue * 6.0) % 6.0;
    let rgb = 1.0 - 0.55 * clamp(min(k, 4.0 - k), vec3<f32>(0.0), vec3<f32>(1.0));
    let shade = 0.55 + 0.45 * (1.0 - cell.y / 8.0);
    return rgb * shade * select(1.0, 0.55, dark);
}

// Wires: the same deformed vertices as the surface, drawn as lines a little nearer the viewer so
// they win against the surface they lie on.
@vertex
fn vs_wire(v: VertexIn, @builtin(vertex_index) index: u32) -> VertexOut {
    var out = deformed(v, index);
    out.clip.z = out.clip.z - 4e-4 * out.clip.w;
    return out;
}

@fragment
fn fs_wire(in: VertexOut) -> @location(0) vec4<f32> {
    let xray = (draw.flags.w & 2u) != 0u;
    if (draw.flags.z == 2u) {
        return vec4<f32>(1.0, 0.72, 0.25, 1.0);
    }
    if (draw.flags.z == 1u) {
        return vec4<f32>(0.95, 0.45, 0.1, 1.0);
    }
    return select(vec4<f32>(0.0, 0.0, 0.0, 0.45), vec4<f32>(0.78, 0.78, 0.8, 0.75), xray);
}

@fragment
fn fs_main(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Everything that needs derivatives runs first, in uniform control flow.
    let base_texel = sample_slot(base_texture, 0u, in.uv0, in.uv1);
    let mr_texel = sample_slot(mr_texture, 1u, in.uv0, in.uv1);
    let normal_uv = slot_uv(2u, in.uv0, in.uv1);
    let normal_texel = sample_slot(normal_texture, 2u, in.uv0, in.uv1).xyz;
    let ao_texel = sample_slot(occlusion_texture, 3u, in.uv0, in.uv1).r;
    let emissive_texel = sample_slot(emissive_texture, 4u, in.uv0, in.uv1).rgb;
    var specular_weight = material.ior_specular.y;
    var specular_color = material.specular_color.rgb;
#if SPECULAR_TEXTURE
    specular_weight *= sample_slot(specular_texture, 5u, in.uv0, in.uv1).a;
#endif
#if SPECULAR_COLOR_TEXTURE
    specular_color *= sample_slot(specular_color_texture, 6u, in.uv0, in.uv1).rgb;
#endif
    var clearcoat = material.clearcoat.x;
    var clearcoat_roughness = material.clearcoat.y;
    var clearcoat_texel = vec3<f32>(0.5, 0.5, 1.0);
#if CLEARCOAT_TEXTURE
    clearcoat *= sample_slot(clearcoat_texture, 7u, in.uv0, in.uv1).r;
#endif
#if CLEARCOAT_ROUGHNESS_TEXTURE
    clearcoat_roughness *= sample_slot(clearcoat_roughness_texture, 8u, in.uv0, in.uv1).g;
#endif
#if CLEARCOAT_NORMAL_TEXTURE
    clearcoat_texel = sample_slot(clearcoat_normal_texture, 9u, in.uv0, in.uv1).xyz;
#endif
    var sheen_color = material.sheen.rgb;
    var sheen_roughness = material.sheen.a;
#if SHEEN_COLOR_TEXTURE
    sheen_color *= sample_slot(sheen_color_texture, 10u, in.uv0, in.uv1).rgb;
#endif
#if SHEEN_ROUGHNESS_TEXTURE
    sheen_roughness *= sample_slot(sheen_roughness_texture, 11u, in.uv0, in.uv1).a;
#endif
    var anisotropy = material.anisotropy.x;
    var anisotropy_direction = vec2<f32>(1.0, 0.0);
#if ANISOTROPY_TEXTURE
    let anisotropy_texel = sample_slot(anisotropy_texture, 12u, in.uv0, in.uv1).rgb;
    anisotropy_direction = anisotropy_texel.rg * 2.0 - vec2<f32>(1.0);
    anisotropy *= anisotropy_texel.b;
#endif
    var iridescence = material.iridescence.x;
    var thickness_mix = 1.0; // the maximum thickness without a texture
#if IRIDESCENCE_TEXTURE
    iridescence *= sample_slot(iridescence_texture, 13u, in.uv0, in.uv1).r;
#endif
#if IRIDESCENCE_THICKNESS_TEXTURE
    thickness_mix = sample_slot(iridescence_thickness_texture, 14u, in.uv0, in.uv1).g;
#endif
    var transmission = material.transmission.x;
#if TRANSMISSION_TEXTURE
    transmission *= sample_slot(transmission_texture, 15u, in.uv0, in.uv1).r;
#endif
    var diffuse_transmission = material.diffuse_transmission.a;
    var diffuse_transmission_color = material.diffuse_transmission.rgb;
#if DIFFUSE_TRANSMISSION_TEXTURE
    diffuse_transmission *= sample_slot(diffuse_transmission_texture, 17u, in.uv0, in.uv1).a;
#endif
#if DIFFUSE_TRANSMISSION_COLOR_TEXTURE
    diffuse_transmission_color *= sample_slot(diffuse_transmission_color_texture, 18u, in.uv0, in.uv1).rgb;
#endif
    // Thin-walled without a volume.
    var volume_thickness = 0.0;
#if VOLUME
    volume_thickness = material.transmission.y;
#endif
#if THICKNESS_TEXTURE
    volume_thickness *= sample_slot(thickness_texture, 16u, in.uv0, in.uv1).g;
#endif
    let dp_dx = dpdx(in.world);
    let dp_dy = dpdy(in.world);
    var uv_dx = dpdx(normal_uv);
    var uv_dy = dpdy(normal_uv);

    var base = material.base_color * in.color * base_texel;
    // The UV checker shows how the first UV set lays the surface out: numbered-grid-like cells,
    // their hue by column and brightness alternating, so stretching and seams read at a glance.
    let checker = uv_checker(in.uv0);
    if ((draw.flags.w & 1u) != 0u) {
        base = vec4<f32>(checker, 1.0);
    }
    // Weight painting: blue at none through green to red at full weight, as Blender shows it.
    if ((draw.flags.w & 4u) != 0u) {
        let w = clamp(in.paint, 0.0, 1.0);
        let heat = select(
            mix(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), (w - 0.5) * 2.0),
            mix(vec3<f32>(0.0, 0.05, 0.6), vec3<f32>(0.0, 1.0, 0.0), w * 2.0),
            w < 0.5,
        );
        base = vec4<f32>(heat * heat, 1.0);
    }
    let mode = material.alpha.y;
    if (mode == 1.0 && base.a < material.alpha.x) {
        discard;
    }
    if (mode < 2.0) {
        base.a = 1.0; // OPAQUE and MASK render fully opaque
    }
    if (draw.flags.y == 1u) {
        return vec4<f32>(shown(base.rgb, 0.5), base.a);
    }
    // Unlit materials show their base colour as it is: no lighting, no tone mapping.
    if (material.alpha.z == 1.0) {
        return vec4<f32>(select(highlight(base.rgb, 0.5), base.rgb, frame.environment.w == 1.0), base.a);
    }

    let v = normalize(frame.camera.xyz - in.world);
    // Geometric normal; without vertex normals, a flat one facing the viewer (spec requirement).
    var ng = normalize(cross(dp_dx, dp_dy));
    var flip = dot(ng, v) < 0.0;
    if (draw.flags.x == 1u) {
        ng = normalize(in.normal);
        flip = !front;
    }
    // Tangent frame from derivatives, as in Khronos's glTF Sample Viewer.
    if (length(uv_dx) + length(uv_dy) <= 1e-6) {
        uv_dx = vec2<f32>(1.0, 0.0);
        uv_dy = vec2<f32>(0.0, 1.0);
    }
    var det = uv_dx.x * uv_dy.y - uv_dy.x * uv_dx.y;
    det = select(det, 1e-8, abs(det) < 1e-12);
    let t_raw = (uv_dy.y * dp_dx - uv_dx.y * dp_dy) / det;
    var t_perp = t_raw - ng * dot(ng, t_raw);
    if (dot(t_perp, t_perp) < 1e-12) {
        t_perp = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(ng.x) > 0.9);
        t_perp = t_perp - ng * dot(ng, t_perp);
    }
    var t = normalize(t_perp);
    var b = cross(ng, t);
    // The vertex tangent (TANGENT, or MikkTSpace's: ADR-0034) when there is one. Without vertex
    // normals the spec ignores tangents, so the derived frame stays.
    let vertex_tangent = in.tangent.xyz - ng * dot(ng, in.tangent.xyz);
    if (draw.flags.x == 1u && (draw.flags.w & 8u) != 0u && dot(vertex_tangent, vertex_tangent) > 1e-12) {
        t = normalize(vertex_tangent);
        b = cross(ng, t) * select(1.0, -1.0, in.tangent.w < 0.0);
    }
    if (flip) {
        t = -t;
        b = -b;
        ng = -ng;
    }
    let scale = material.params.z;
    let n_tangent = (normal_texel * 2.0 - vec3<f32>(1.0)) * vec3<f32>(scale, scale, 1.0);
    let n = normalize(mat3x3<f32>(t, b, ng) * n_tangent);
    // The coat's normal map in the same tangent frame; without one, the geometry's normal (the
    // base layer's normal map doesn't reach the coat).
    let coat_scale = material.clearcoat.z;
    let coat_tangent = (clearcoat_texel * 2.0 - vec3<f32>(1.0)) * vec3<f32>(coat_scale, coat_scale, 1.0);
    let clearcoat_normal = normalize(mat3x3<f32>(t, b, ng) * coat_tangent);

    let metallic = clamp(material.params.x * mr_texel.b, 0.0, 1.0);
    let roughness = clamp(material.params.y * mr_texel.g, 0.03, 1.0);
    // The dielectric's reflectance at normal incidence from its index of refraction (0.04 at
    // glTF's default 1.5), tinted by the specular colour.
    let ior = material.ior_specular.x;
    let f0_ior = pow((ior - 1.0) / (ior + 1.0), 2.0);
    let dielectric_f0 = min(vec3<f32>(f0_ior) * specular_color, vec3<f32>(1.0));
    // The anisotropy direction: the texture's, turned by the rotation, in the tangent frame.
    let rotation = material.anisotropy.yz;
    let direction = vec2<f32>(
        rotation.x * anisotropy_direction.x - rotation.y * anisotropy_direction.y,
        rotation.y * anisotropy_direction.x + rotation.x * anisotropy_direction.y,
    );
    let anisotropy_t = normalize(mat3x3<f32>(t, b, n) * vec3<f32>(direction, 0.0));
    var iridescence_dielectric = vec3<f32>(0.0);
    var iridescence_metal = vec3<f32>(0.0);
#if IRIDESCENCE
    let thickness = mix(material.iridescence.z, material.iridescence.w, thickness_mix);
    if (thickness == 0.0) {
        iridescence = 0.0;
    }
    let film_n_dot_v = clamp(dot(n, v), 1e-4, 1.0);
    iridescence_dielectric = iridescence_fresnel(material.iridescence.y, film_n_dot_v, thickness, dielectric_f0);
    iridescence_metal = iridescence_fresnel(material.iridescence.y, film_n_dot_v, thickness, base.rgb);
#endif
    let surface = Surface(
        base.rgb,
        metallic,
        roughness,
        dielectric_f0,
        specular_weight,
        clamp(clearcoat, 0.0, 1.0),
        clamp(clearcoat_roughness, 0.03, 1.0),
        clearcoat_normal,
        sheen_color,
        clamp(sheen_roughness, 0.0, 1.0),
        clamp(anisotropy, 0.0, 1.0),
        anisotropy_t,
        cross(ng, anisotropy_t),
        clamp(iridescence, 0.0, 1.0),
        iridescence_dielectric,
        iridescence_metal,
        clamp(transmission, 0.0, 1.0),
        max(volume_thickness, 0.0),
        material.transmission.z,
        material.attenuation_color.rgb,
        ior,
        material.transmission.w,
        clamp(diffuse_transmission, 0.0, 1.0),
        diffuse_transmission_color,
    );

    // Occlusion applies to environment light only, as the spec says.
    let occlusion = 1.0 + material.params.w * (ao_texel - 1.0);
    let environment = image_based(in.world, n, v, surface);
    let direct = punctual(in.world, n, v, surface);
    var color = environment.base * occlusion + direct.base;
#if SHEEN
    // The sheen sits on the base and takes the light it reflects from it (its albedo scaling,
    // from the view direction as the glTF Sample Viewer does).
    let sheen_scaling = 1.0 - max3(surface.sheen_color) * sheen_albedo(clamp(dot(n, v), 1e-4, 1.0), surface.sheen_roughness);
    color = color * sheen_scaling + environment.sheen * occlusion + direct.sheen;
#endif
    color += material.emissive.rgb * emissive_texel;
#if CLEARCOAT
    // The coat covers everything under it, emission included, by its strength times its
    // Fresnel.
    let coat_fresnel = 0.04 + 0.96 * pow(1.0 - clamp(dot(clearcoat_normal, v), 0.0, 1.0), 5.0);
    color = color * (1.0 - surface.clearcoat * coat_fresnel)
        + surface.clearcoat * (environment.clearcoat * occlusion + direct.clearcoat);
#endif
    let rim = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 2.0);
    return vec4<f32>(shown(color, rim), base.a);
}
