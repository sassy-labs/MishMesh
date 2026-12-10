// What the PBR shader, the environment passes and the background share: the sheen lobe of
// KHR_materials_sheen, and tone mapping. Prepended to their sources (WGSL has no includes).

const PI: f32 = 3.14159265;

// Sheen roughness below this makes the Charlie lobe degenerate (a ring at grazing angles), as
// Filament also clamps it.
const MIN_SHEEN_ROUGHNESS: f32 = 0.07;

// The Charlie sheen distribution (Estevez and Kulla), by N·H, for sheen roughness `r`.
fn charlie(n_dot_h: f32, r: f32) -> f32 {
    let inv_alpha = 1.0 / (r * r);
    let sin2 = max(1.0 - n_dot_h * n_dot_h, 0.0);
    return (2.0 + inv_alpha) * pow(sin2, inv_alpha * 0.5) / (2.0 * PI);
}

fn sheen_lambda_helper(x: f32, alpha: f32) -> f32 {
    let t = (1.0 - alpha) * (1.0 - alpha);
    let a = mix(21.5473, 25.3245, t);
    let b = mix(3.82987, 3.32435, t);
    let c = mix(0.19823, 0.16801, t);
    let d = mix(-1.97760, -1.27393, t);
    let e = mix(-4.32054, -4.85967, t);
    return a / (1.0 + b * pow(x, c)) + d * x + e;
}

fn sheen_lambda(cos_t: f32, alpha: f32) -> f32 {
    if (abs(cos_t) < 0.5) {
        return exp(sheen_lambda_helper(cos_t, alpha));
    }
    return exp(2.0 * sheen_lambda_helper(0.5, alpha) - sheen_lambda_helper(1.0 - cos_t, alpha));
}

// The sheen's visibility term (Estevez and Kulla's, as KHR_materials_sheen recommends).
fn sheen_visibility(n_dot_l: f32, n_dot_v: f32, r: f32) -> f32 {
    let alpha = r * r;
    let denominator = (1.0 + sheen_lambda(n_dot_v, alpha) + sheen_lambda(n_dot_l, alpha)) * 4.0 * n_dot_v * n_dot_l;
    return clamp(1.0 / denominator, 0.0, 1.0);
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
