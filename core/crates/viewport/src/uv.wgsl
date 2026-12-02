// The UV editor's texture: a quad in normalised device coordinates showing a texture over a
// checkerboard where it's transparent, the texture's top left corner at UV (0, 0).

struct Quad {
    // Left, top, right, bottom, in normalised device coordinates.
    rect: vec4<f32>,
};

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var picture_sampler: sampler;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let corner = vec2<f32>(f32(index & 1u), f32((index >> 1u) & 1u));
    var out: VertexOut;
    out.clip = vec4<f32>(mix(quad.rect.xy, quad.rect.zw, corner), 0.0, 1.0);
    out.uv = corner;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let color = textureSample(picture, picture_sampler, in.uv);
    let cell = floor(in.clip.xy / 8.0);
    let checker = select(0.18, 0.28, (i32(cell.x + cell.y) & 1) == 0);
    return vec4<f32>(mix(vec3<f32>(checker), color.rgb, color.a), 1.0);
}

// The UV edges: lines in UV space, placed by a scale and offset into clip space.
struct Wire {
    // UV to clip space: scale x, y, then offset x, y.
    transform: vec4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(3) var<uniform> wire: Wire;

@vertex
fn vs_wire(@location(0) uv: vec2<f32>) -> @builtin(position) vec4<f32> {
    return vec4<f32>(uv * wire.transform.xy + wire.transform.zw, 0.0, 1.0);
}

@fragment
fn fs_wire() -> @location(0) vec4<f32> {
    return wire.color;
}
