// Edit-mode overlay: the edited mesh's points, edges and selected faces, pulled straight from
// storage buffers that mirror the polygon form's columns (vertex pulling). Element ids are slot
// indices; free slots are skipped through their flags. Everything is nudged towards the camera so
// it wins the depth test against the mesh's own surface, but stays hidden behind other surfaces.

struct Frame {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    environment: vec4<f32>,
    orbit: vec4<f32>,
};

struct Edit {
    world: mat4x4<f32>,
    // Viewport width and height in pixels, point size, line width.
    params: vec4<f32>,
    // Unselected edges' and points' colour: light in wireframe shading, black over surfaces.
    unselected: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var<uniform> edit: Edit;
// Three floats per point slot.
@group(1) @binding(1) var<storage, read> positions: array<f32>;
// Per point slot: bit 0 live, bit 1 selected, bits 8 to 15 the soft selection amount (0 to 255).
@group(1) @binding(2) var<storage, read> point_flags: array<u32>;
// Two point ids per edge slot.
@group(1) @binding(3) var<storage, read> edge_points: array<u32>;
@group(1) @binding(4) var<storage, read> edge_flags: array<u32>;

// Linear colour; about #FF8C1A on screen.
const SELECTED: vec4<f32> = vec4<f32>(1.0, 0.26, 0.01, 1.0);
const OUTSIDE: vec4<f32> = vec4<f32>(2.0, 2.0, 2.0, 1.0);

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    // Points: where in the square (-1..1 each way) and its size in pixels, for its outline.
    // Zero size for edges and faces, which have none.
    @location(1) square: vec3<f32>,
};

fn clip_of(point: u32) -> vec4<f32> {
    let p = vec3<f32>(positions[point * 3u], positions[point * 3u + 1u], positions[point * 3u + 2u]);
    var world = (edit.world * vec4<f32>(p, 1.0)).xyz;
    world = world + (frame.camera.xyz - world) * 0.002;
    return frame.view_proj * vec4<f32>(world, 1.0);
}

// The six corners of a quad, as (-1..1, -1..1).
fn quad_corner(vertex: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    return corners[vertex];
}

@vertex
fn vs_point(@builtin(vertex_index) vertex: u32, @builtin(instance_index) point: u32) -> Out {
    var out: Out;
    let flags = point_flags[point];
    let clip = clip_of(point);
    if ((flags & 1u) == 0u || clip.w <= 0.0) {
        out.clip = OUTSIDE;
        out.color = vec4<f32>(0.0);
        return out;
    }
    let selected = (flags & 2u) != 0u;
    // Soft selected points sit between unselected and selected, by how much.
    let amount = select(f32((flags >> 8u) & 255u) / 255.0, 1.0, selected);
    let size = edit.params.z + 2.0 * amount;
    let corner = quad_corner(vertex);
    let offset = corner * size / edit.params.xy;
    out.clip = vec4<f32>(clip.xy + offset * clip.w, clip.zw);
    out.color = mix(vec4<f32>(edit.unselected.rgb, 1.0), SELECTED, amount);
    out.square = vec3<f32>(corner, size);
    return out;
}

@vertex
fn vs_edge(@builtin(vertex_index) vertex: u32, @builtin(instance_index) edge: u32) -> Out {
    var out: Out;
    let flags = edge_flags[edge];
    let a = clip_of(edge_points[edge * 2u]);
    let b = clip_of(edge_points[edge * 2u + 1u]);
    if ((flags & 1u) == 0u || a.w <= 0.0 || b.w <= 0.0) {
        out.clip = OUTSIDE;
        out.color = vec4<f32>(0.0);
        return out;
    }
    let selected = (flags & 2u) != 0u;
    // Expand the segment into a screen-space quad `width` pixels wide.
    let pixels = edit.params.xy * 0.5;
    let sa = a.xy / a.w * pixels;
    let sb = b.xy / b.w * pixels;
    var direction = sb - sa;
    if (dot(direction, direction) < 1e-8) {
        direction = vec2<f32>(1.0, 0.0);
    }
    let normal = normalize(vec2<f32>(-direction.y, direction.x));
    let width = select(edit.params.w, edit.params.w + 1.0, selected);
    let corner = quad_corner(vertex);
    let end = select(a, b, corner.x > 0.0);
    let offset = normal * corner.y * width * 0.5 / pixels;
    out.clip = vec4<f32>(end.xy + offset * end.w, end.zw);
    out.color = select(edit.unselected, SELECTED, selected);
    return out;
}

struct FaceIn {
    @location(0) position: vec3<f32>,
};

@vertex
fn vs_face(v: FaceIn) -> Out {
    var out: Out;
    var world = (edit.world * vec4<f32>(v.position, 1.0)).xyz;
    world = world + (frame.camera.xyz - world) * 0.001;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.color = vec4<f32>(SELECTED.rgb, 0.25);
    return out;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    // A point's square has a one-pixel dark rim, so it reads against light and dark alike.
    if (in.square.z > 0.0) {
        let edge = max(abs(in.square.x), abs(in.square.y));
        if (edge > 1.0 - 2.0 / in.square.z) {
            return vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
    }
    return in.color;
}
