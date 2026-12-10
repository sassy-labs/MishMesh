// The environment behind the scene (View → Environment Background): one triangle covering the
// view, each pixel showing the environment's radiance in its direction, tone-mapped as surfaces
// are. Orthographic views look along their direction with the perspective field of view, as if
// from the eye. brdf.wgsl is prepended.

struct Frame {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    environment: vec4<f32>, // intensity, specular mip levels, light count, linear output
    orbit: vec4<f32>,
    grid: vec4<f32>,
    // The world direction through a pixel: forward + x · right + y · up, for x and y in NDC.
    sky_right: vec4<f32>,
    sky_up: vec4<f32>,
    sky_forward: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var radiance: texture_cube<f32>;
@group(1) @binding(1) var radiance_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    // A triangle whose middle covers [-1, 1]², on the far plane.
    let ndc = vec2<f32>(f32((index << 1u) & 2u) * 2.0 - 1.0, f32(index & 2u) * 2.0 - 1.0);
    var out: VertexOut;
    out.position = vec4<f32>(ndc, 1.0, 1.0);
    out.ndc = ndc;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let direction = frame.sky_forward.xyz + in.ndc.x * frame.sky_right.xyz + in.ndc.y * frame.sky_up.xyz;
    let color = textureSample(radiance, radiance_sampler, direction).rgb;
    if (frame.environment.w == 1.0) {
        return vec4<f32>(color, 1.0);
    }
    return vec4<f32>(neutral(color), 1.0);
}
