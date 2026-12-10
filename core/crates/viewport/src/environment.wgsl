// Image-based lighting, precomputed once on the GPU: a procedural studio environment cube with a
// mip chain, its diffuse irradiance, its GGX-prefiltered specular cube (roughness grows with the
// mip level), its sheen-prefiltered cube (KHR_materials_sheen's Charlie lobe), and the split-sum
// BRDF lookup table with the sheen's directional albedo. Each pass is its own entry point; binding
// numbers are unique across the module so every pass gets its own automatic layout.

// PI and the sheen lobe come from brdf.wgsl, which is prepended.

// Unit direction through `uv` (0..1, v down) of cube face `face`, in WebGPU's face order
// (+X, -X, +Y, -Y, +Z, -Z) and orientation, so sampling the cube in that direction finds it.
fn cube_direction(face: u32, uv: vec2<f32>) -> vec3<f32> {
    let u = uv.x * 2.0 - 1.0;
    let v = uv.y * 2.0 - 1.0;
    switch face {
        case 0u: { return normalize(vec3<f32>(1.0, -v, -u)); }
        case 1u: { return normalize(vec3<f32>(-1.0, -v, u)); }
        case 2u: { return normalize(vec3<f32>(u, 1.0, v)); }
        case 3u: { return normalize(vec3<f32>(u, -1.0, -v)); }
        case 4u: { return normalize(vec3<f32>(u, -v, 1.0)); }
        default: { return normalize(vec3<f32>(-u, -v, -1.0)); }
    }
}

// 1 inside a rectangular softbox facing the origin from `center`, `size` half-extents across and
// up in the plane at unit distance, with soft edges; 0 outside.
fn softbox(d: vec3<f32>, center: vec3<f32>, up: vec3<f32>, size: vec2<f32>) -> f32 {
    let c = normalize(center);
    let facing = dot(d, c);
    if (facing <= 0.0) {
        return 0.0;
    }
    let across = normalize(cross(up, c));
    let upward = cross(c, across);
    let p = d / facing;
    let x = abs(dot(p, across)) / size.x;
    let y = abs(dot(p, upward)) / size.y;
    return (1.0 - smoothstep(0.85, 1.0, x)) * (1.0 - smoothstep(0.85, 1.0, y));
}

// The studio, in linear radiance (y up): a dark floor rising to a light grey horizon under a
// slightly darker ceiling, a large warm key softbox front-left above, a cool fill on the right,
// a rim strip behind, and a narrow strip overhead.
fn studio(d: vec3<f32>) -> vec3<f32> {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    var color = mix(vec3<f32>(0.05, 0.05, 0.055), vec3<f32>(0.3, 0.3, 0.32), smoothstep(-0.25, 0.2, d.y));
    color = mix(color, vec3<f32>(0.18, 0.185, 0.2), smoothstep(0.3, 1.0, d.y));
    color += vec3<f32>(1.0, 0.96, 0.9) * 7.0 * softbox(d, vec3<f32>(-0.7, 0.6, 0.7), up, vec2<f32>(0.5, 0.38));
    color += vec3<f32>(0.9, 0.95, 1.0) * 2.5 * softbox(d, vec3<f32>(1.0, 0.15, 0.35), up, vec2<f32>(0.3, 0.55));
    color += vec3<f32>(1.0, 1.0, 1.0) * 5.0 * softbox(d, vec3<f32>(0.25, 0.45, -1.0), up, vec2<f32>(0.7, 0.12));
    color += vec3<f32>(1.0, 1.0, 1.0) * 2.0 * softbox(d, vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), vec2<f32>(0.9, 0.1));
    return color;
}

fn hammersley(i: u32, count: u32) -> vec2<f32> {
    return vec2<f32>(f32(i) / f32(count), f32(reverseBits(i)) * 2.3283064365386963e-10);
}

// An orthonormal basis around `n`, as columns (tangent, bitangent, n).
fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let helper = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.x) > 0.9);
    let t = normalize(cross(helper, n));
    return mat3x3<f32>(t, cross(n, t), n);
}

// A GGX half vector (tangent space, z up) for roughness alpha `a`.
fn ggx_half(xi: vec2<f32>, a: f32) -> vec3<f32> {
    let phi = 2.0 * PI * xi.x;
    // Rounding can push cos θ just past 1 at tiny roughness; unclamped, sin θ would be NaN.
    let cos_t = min(sqrt((1.0 - xi.y) / (1.0 + (a * a - 1.0) * xi.y)), 1.0);
    let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
    return vec3<f32>(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);
}

// The mip level whose texels cover the solid angle of one sample with probability `pdf`, so
// N samples of a filtered source integrate smoothly (filtered importance sampling).
fn sample_lod(pdf: f32, count: u32, size: f32) -> f32 {
    let sample_angle = 1.0 / (f32(count) * max(pdf, 1e-6));
    let texel_angle = 4.0 * PI / (6.0 * size * size);
    return max(0.5 * log2(sample_angle / texel_angle) + 1.0, 0.0);
}

// --- The studio, into mip 0 of the source cube.

@group(0) @binding(0) var sky_out: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn sky(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(sky_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    textureStore(sky_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(studio(cube_direction(id.z, uv)), 1.0));
}

// --- An equirectangular HDR image (longitude across, latitude down, +Y up), into mip 0 of the
// source cube instead of the studio. Texels are read and blended by hand: 32-bit float textures
// aren't filterable everywhere. Very bright texels (a sun) are held to a ceiling, so the
// prefiltered cubes don't sparkle.

@group(0) @binding(11) var equirect: texture_2d<f32>;
@group(0) @binding(13) var equirect_out: texture_storage_2d_array<rgba16float, write>;

fn equirect_texel(x: i32, y: i32) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(equirect));
    let wrapped = vec2<i32>(((x % size.x) + size.x) % size.x, clamp(y, 0, size.y - 1));
    return textureLoad(equirect, wrapped, 0).rgb;
}

@compute @workgroup_size(8, 8, 1)
fn from_equirect(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(equirect_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let d = cube_direction(id.z, (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size));
    let uv = vec2<f32>(atan2(d.z, d.x) / (2.0 * PI) + 0.5, 0.5 - asin(clamp(d.y, -1.0, 1.0)) / PI);
    let image = vec2<f32>(textureDimensions(equirect));
    let p = uv * image - 0.5;
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let top = mix(equirect_texel(base.x, base.y), equirect_texel(base.x + 1, base.y), f.x);
    let bottom = mix(equirect_texel(base.x, base.y + 1), equirect_texel(base.x + 1, base.y + 1), f.x);
    var radiance = max(mix(top, bottom, f.y), vec3<f32>(0.0));
    let peak = max(radiance.r, max(radiance.g, radiance.b));
    if (peak > 64.0) {
        radiance = radiance * (64.0 / peak);
    }
    textureStore(equirect_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(radiance, 1.0));
}

// --- One source mip level from the one above: the average of each 2 × 2 block.

@group(0) @binding(1) var down_in: texture_2d_array<f32>;
@group(0) @binding(2) var down_out: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(down_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let p = vec2<i32>(id.xy) * 2;
    let face = i32(id.z);
    let sum = textureLoad(down_in, p, face, 0) + textureLoad(down_in, p + vec2<i32>(1, 0), face, 0)
        + textureLoad(down_in, p + vec2<i32>(0, 1), face, 0) + textureLoad(down_in, p + vec2<i32>(1, 1), face, 0);
    textureStore(down_out, vec2<i32>(id.xy), face, sum * 0.25);
}

// --- Diffuse: the cosine-weighted average radiance around each normal (irradiance / π), so a
// Lambertian surface reflects exactly this times its diffuse colour.

@group(0) @binding(3) var irradiance_in: texture_cube<f32>;
@group(0) @binding(4) var irradiance_sampler: sampler;
@group(0) @binding(5) var irradiance_out: texture_storage_2d_array<rgba16float, write>;

const IRRADIANCE_SAMPLES: u32 = 1024u;

@compute @workgroup_size(8, 8, 1)
fn irradiance(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(irradiance_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let n = cube_direction(id.z, (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size));
    let frame = basis(n);
    let source_size = f32(textureDimensions(irradiance_in).x);
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < IRRADIANCE_SAMPLES; i++) {
        let xi = hammersley(i, IRRADIANCE_SAMPLES);
        // Cosine-weighted: the estimator of the cosine-weighted average is the plain mean.
        let phi = 2.0 * PI * xi.x;
        let cos_t = sqrt(1.0 - xi.y);
        let sin_t = sqrt(xi.y);
        let l = frame * vec3<f32>(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);
        let lod = sample_lod(cos_t / PI, IRRADIANCE_SAMPLES, source_size);
        sum += textureSampleLevel(irradiance_in, irradiance_sampler, l, lod).rgb;
    }
    textureStore(irradiance_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(sum / f32(IRRADIANCE_SAMPLES), 1.0));
}

// --- Specular: radiance prefiltered with the GGX lobe for one roughness, assuming the view
// direction equals the normal and the reflection (the split-sum approximation). With the
// uniform's second value at 1, prefiltered with the Charlie sheen lobe instead.

@group(0) @binding(6) var prefilter_in: texture_cube<f32>;
@group(0) @binding(7) var prefilter_sampler: sampler;
@group(0) @binding(8) var prefilter_out: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(9) var<uniform> prefilter_roughness: vec4<f32>; // roughness, Charlie

const PREFILTER_SAMPLES: u32 = 512u;

@compute @workgroup_size(8, 8, 1)
fn prefilter(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(prefilter_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let n = cube_direction(id.z, (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size));
    let roughness = prefilter_roughness.x;
    if (prefilter_roughness.y == 1.0) {
        textureStore(prefilter_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(prefilter_sheen(n, max(roughness, MIN_SHEEN_ROUGHNESS)), 1.0));
        return;
    }
    if (roughness == 0.0) {
        // The source mip as large as this cube, so a larger source (an image's) doesn't alias.
        let level = log2(f32(textureDimensions(prefilter_in).x) / f32(size.x));
        let mirror = textureSampleLevel(prefilter_in, prefilter_sampler, n, max(level, 0.0)).rgb;
        textureStore(prefilter_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(mirror, 1.0));
        return;
    }
    let a = roughness * roughness;
    let frame = basis(n);
    let source_size = f32(textureDimensions(prefilter_in).x);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < PREFILTER_SAMPLES; i++) {
        let h = frame * ggx_half(hammersley(i, PREFILTER_SAMPLES), a);
        let n_dot_h = clamp(dot(n, h), 0.0, 1.0);
        let l = 2.0 * n_dot_h * h - n;
        let n_dot_l = dot(n, l);
        if (n_dot_l > 0.0) {
            let f = n_dot_h * n_dot_h * (a * a - 1.0) + 1.0;
            let distribution = a * a / (PI * f * f);
            // With V = N, the half vector's pdf D·(N·H)/(4·V·H) reduces to D/4.
            let lod = sample_lod(distribution / 4.0, PREFILTER_SAMPLES, source_size);
            sum += textureSampleLevel(prefilter_in, prefilter_sampler, l, lod).rgb * n_dot_l;
            weight += n_dot_l;
        }
    }
    textureStore(prefilter_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(sum / max(weight, 1e-6), 1.0));
}

// Radiance around `n` weighted by the Charlie lobe (with V = N, so H = normalize(N + L)), from
// cosine-weighted samples: the lobe is too wide for a half-vector importance sampler to pay off.
fn prefilter_sheen(n: vec3<f32>, r: f32) -> vec3<f32> {
    let frame = basis(n);
    let source_size = f32(textureDimensions(prefilter_in).x);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < PREFILTER_SAMPLES; i++) {
        let xi = hammersley(i, PREFILTER_SAMPLES);
        let phi = 2.0 * PI * xi.x;
        let cos_t = sqrt(1.0 - xi.y);
        let sin_t = sqrt(xi.y);
        let l = frame * vec3<f32>(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);
        // N·H for H halfway between N and L.
        let d = charlie(sqrt(0.5 + 0.5 * cos_t), r);
        let lod = sample_lod(cos_t / PI, PREFILTER_SAMPLES, source_size);
        sum += textureSampleLevel(prefilter_in, prefilter_sampler, l, lod).rgb * d;
        weight += d;
    }
    return sum / max(weight, 1e-6);
}

// --- The split-sum BRDF table: scale (r) and bias (g) on F0 for N·V across and roughness down,
// and (b) the sheen's directional albedo for N·V across and sheen roughness down, which both
// scales its image-based light and dims the layers under it (KHR_materials_sheen).

@group(0) @binding(10) var lut_out: texture_storage_2d<rgba16float, write>;

const LUT_SAMPLES: u32 = 1024u;

@compute @workgroup_size(8, 8, 1)
fn brdf_lut(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(lut_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let n_dot_v = (f32(id.x) + 0.5) / f32(size.x);
    let roughness = (f32(id.y) + 0.5) / f32(size.y);
    let a = roughness * roughness;
    let v = vec3<f32>(sqrt(1.0 - n_dot_v * n_dot_v), 0.0, n_dot_v);
    // Schlick-GGX geometry with the image-based-lighting k.
    let k = a / 2.0;
    var scale = 0.0;
    var bias = 0.0;
    for (var i = 0u; i < LUT_SAMPLES; i++) {
        let h = ggx_half(hammersley(i, LUT_SAMPLES), a);
        let v_dot_h = dot(v, h);
        let l = 2.0 * v_dot_h * h - v;
        let n_dot_l = l.z;
        if (n_dot_l > 0.0) {
            let n_dot_h = max(h.z, 0.0);
            let g = (n_dot_l / (n_dot_l * (1.0 - k) + k)) * (n_dot_v / (n_dot_v * (1.0 - k) + k));
            let g_vis = g * max(v_dot_h, 0.0) / max(n_dot_h * n_dot_v, 1e-6);
            let fc = pow(1.0 - max(v_dot_h, 0.0), 5.0);
            scale += (1.0 - fc) * g_vis;
            bias += fc * g_vis;
        }
    }
    // The sheen's albedo, from cosine-weighted samples (the estimator of ∫ f cos is π times the
    // mean of f).
    let r = max(roughness, MIN_SHEEN_ROUGHNESS);
    var sheen = 0.0;
    for (var i = 0u; i < LUT_SAMPLES; i++) {
        let xi = hammersley(i, LUT_SAMPLES);
        let phi = 2.0 * PI * xi.x;
        let cos_t = sqrt(1.0 - xi.y);
        let sin_t = sqrt(xi.y);
        let l = vec3<f32>(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);
        let h = normalize(l + v);
        sheen += charlie(h.z, r) * sheen_visibility(cos_t, n_dot_v, r);
    }
    let count = f32(LUT_SAMPLES);
    // The estimate overshoots 1 slightly at grazing angles for the sharpest lobes, where the
    // visibility term saturates; an albedo above 1 would make the layers under it negative.
    let sheen_albedo = min(PI * sheen / count, 1.0);
    textureStore(lut_out, vec2<i32>(id.xy), vec4<f32>(scale / count, bias / count, sheen_albedo, 1.0));
}
