// Editor overlays: world-space triangles with vertex colours (the gizmo), or triangles in
// normalised device coordinates (the navigation cube), drawn over the scene without depth
// testing.

struct Frame {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    environment: vec4<f32>,
    orbit: vec4<f32>, // orbit target, camera distance
};

@group(0) @binding(0) var<uniform> frame: Frame;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> VertexOut {
    var out: VertexOut;
    out.clip = frame.view_proj * vec4<f32>(position, 1.0);
    out.color = color;
    return out;
}

@vertex
fn vs_screen(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> VertexOut {
    var out: VertexOut;
    out.clip = vec4<f32>(position.xy, 0.0, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return in.color;
}
