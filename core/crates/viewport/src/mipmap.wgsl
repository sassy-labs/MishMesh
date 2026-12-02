// Mip generation: draws one level by sampling the level above with a linear filter, which
// averages each 2 × 2 block (in linear light for sRGB formats).

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

// One triangle covering the viewport.
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VertexOut;
    out.position = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    return textureSampleLevel(source, source_sampler, in.uv, 0.0);
}
