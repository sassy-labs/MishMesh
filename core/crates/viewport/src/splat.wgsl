// KHR_gaussian_splatting: each instance is one splat, drawn as a screen-aligned quad around the
// 2D projection of its 3D Gaussian (the affine approximation of 3D Gaussian Splatting), out to
// 3σ, in back-to-front order (sorted on the CPU), with premultiplied alpha. Colour comes from the
// splat's spherical harmonics, seen from the camera; it's display-referred, so it isn't lit or
// tone-mapped.

struct Splats {
    view: mat4x4<f32>,
    projection: mat4x4<f32>,
    model: mat4x4<f32>,
    // The inverse of the model matrix's rotation, to turn view directions into the splats' frame.
    unrotate: mat4x4<f32>,
    camera: vec4<f32>,
    viewport: vec4<f32>, // width, height, focal length x and y in pixels
    shape: vec4<u32>,    // floats per splat, harmonic coefficients, sRGB colours (1), count
};

@group(0) @binding(0) var<uniform> splats: Splats;
// Per splat: centre, opacity; rotation (x, y, z, w); scale, unused; then each coefficient's RGB
// and an unused float.
@group(0) @binding(1) var<storage, read> data: array<f32>;
// Splat indices, farthest first.
@group(0) @binding(2) var<storage, read> order: array<u32>;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) offset: vec2<f32>, // in standard deviations
    @location(1) color: vec3<f32>,
    @location(2) opacity: f32,
};

fn value(splat: u32, i: u32) -> f32 {
    return data[splat * splats.shape.x + i];
}

fn coefficient(splat: u32, k: u32) -> vec3<f32> {
    let at = splat * splats.shape.x + 12u + 4u * k;
    return vec3<f32>(data[at], data[at + 1u], data[at + 2u]);
}

// Real spherical harmonics with the Condon-Shortley phase, coefficients ordered by degree then
// order m, as 3D Gaussian Splatting evaluates them; plus the 0.5 bias.
fn harmonics(splat: u32, d: vec3<f32>) -> vec3<f32> {
    var color = 0.28209479 * coefficient(splat, 0u);
    let count = splats.shape.y;
    if (count >= 4u) {
        color += 0.48860251 * (-d.y * coefficient(splat, 1u) + d.z * coefficient(splat, 2u) - d.x * coefficient(splat, 3u));
    }
    if (count >= 9u) {
        let xx = d.x * d.x;
        let yy = d.y * d.y;
        let zz = d.z * d.z;
        color += 1.09254843 * d.x * d.y * coefficient(splat, 4u)
            - 1.09254843 * d.y * d.z * coefficient(splat, 5u)
            + 0.31539157 * (2.0 * zz - xx - yy) * coefficient(splat, 6u)
            - 1.09254843 * d.x * d.z * coefficient(splat, 7u)
            + 0.54627422 * (xx - yy) * coefficient(splat, 8u);
        if (count >= 16u) {
            color += -0.59004359 * d.y * (3.0 * xx - yy) * coefficient(splat, 9u)
                + 2.89061144 * d.x * d.y * d.z * coefficient(splat, 10u)
                - 0.45704580 * d.y * (4.0 * zz - xx - yy) * coefficient(splat, 11u)
                + 0.37317633 * d.z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * coefficient(splat, 12u)
                - 0.45704580 * d.x * (4.0 * zz - xx - yy) * coefficient(splat, 13u)
                + 1.44530572 * d.z * (xx - yy) * coefficient(splat, 14u)
                - 0.59004359 * d.x * (xx - 3.0 * yy) * coefficient(splat, 15u);
        }
    }
    return max(color + vec3<f32>(0.5), vec3<f32>(0.0));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// Column-major rotation from a unit quaternion (x, y, z, w).
fn rotation(q: vec4<f32>) -> mat3x3<f32> {
    let x = q.x;
    let y = q.y;
    let z = q.z;
    let w = q.w;
    return mat3x3<f32>(
        vec3<f32>(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3<f32>(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3<f32>(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)),
    );
}

fn upper(m: mat4x4<f32>) -> mat3x3<f32> {
    return mat3x3<f32>(m[0].xyz, m[1].xyz, m[2].xyz);
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOut {
    var out: VertexOut;
    out.clip = vec4<f32>(0.0, 0.0, 2.0, 1.0); // culled unless set below
    let splat = order[instance];
    let center = vec3<f32>(value(splat, 0u), value(splat, 1u), value(splat, 2u));
    let world = splats.model * vec4<f32>(center, 1.0);
    let t = (splats.view * world).xyz;
    let depth = -t.z;
    if (depth <= 0.01) {
        return out;
    }
    // Σ = M Mᵀ for M = view · model · R · S.
    let q = vec4<f32>(value(splat, 4u), value(splat, 5u), value(splat, 6u), value(splat, 7u));
    let s = vec3<f32>(value(splat, 8u), value(splat, 9u), value(splat, 10u));
    let m = upper(splats.view) * upper(splats.model) * rotation(normalize(q))
        * mat3x3<f32>(vec3<f32>(s.x, 0.0, 0.0), vec3<f32>(0.0, s.y, 0.0), vec3<f32>(0.0, 0.0, s.z));
    let sigma = m * transpose(m);
    // The perspective projection's Jacobian at the centre, in pixels (x right, y up).
    let f = splats.viewport.zw;
    let j = mat3x2<f32>(
        vec2<f32>(f.x / depth, 0.0),
        vec2<f32>(0.0, f.y / depth),
        vec2<f32>(f.x * t.x / (depth * depth), f.y * t.y / (depth * depth)),
    );
    // A third of a pixel's blur keeps tiny splats from aliasing, as 3D Gaussian Splatting does.
    let cov = j * sigma * transpose(j) + mat2x2<f32>(vec2<f32>(0.3, 0.0), vec2<f32>(0.0, 0.3));
    let a = cov[0][0];
    let b = cov[0][1];
    let d = cov[1][1];
    let mid = 0.5 * (a + d);
    let radius = sqrt(max(0.25 * (a - d) * (a - d) + b * b, 1e-8));
    let major = mid + radius;
    let minor = max(mid - radius, 1e-4);
    var axis = vec2<f32>(1.0, 0.0);
    if (abs(b) > 1e-8) {
        axis = normalize(vec2<f32>(b, major - a));
    } else if (d > a) {
        axis = vec2<f32>(0.0, 1.0);
    }
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - vec2<f32>(1.0);
    let pixels = 3.0 * (corner.x * sqrt(major) * axis + corner.y * sqrt(minor) * vec2<f32>(-axis.y, axis.x));
    let clip = splats.projection * vec4<f32>(t, 1.0);
    out.clip = clip + vec4<f32>(pixels * 2.0 / splats.viewport.xy * clip.w, 0.0, 0.0);
    out.offset = corner * 3.0;
    // Colour as seen from the camera, in the splats' own frame.
    let direction = normalize((splats.unrotate * vec4<f32>(world.xyz - splats.camera.xyz, 0.0)).xyz);
    var color = harmonics(splat, direction);
    if (splats.shape.z == 1u) {
        color = to_linear(min(color, vec3<f32>(1.0)));
    }
    out.color = color;
    out.opacity = value(splat, 3u);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.offset, in.offset);
    if (r2 > 9.0) {
        discard;
    }
    let alpha = in.opacity * exp(-0.5 * r2);
    if (alpha < 1.0 / 255.0) {
        discard;
    }
    return vec4<f32>(in.color * alpha, alpha);
}
