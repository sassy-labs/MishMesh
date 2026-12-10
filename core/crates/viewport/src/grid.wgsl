// The ground grid: a large quad on the y = 0 plane around the camera target, with lines drawn
// analytically (anti-aliased with screen-space derivatives). Cells come in powers of ten, each
// level's strength following how large its cells are against the zoom, so zooming fades levels
// in and out gradually; the X, Y and Z axes are drawn in red,
// green and blue. It fades with distance and at grazing angles, where lines would only make
// moiré. Orthographic views from the front or a side get it in the plane they face instead.

struct Frame {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    environment: vec4<f32>,
    orbit: vec4<f32>, // orbit target, camera distance
    grid: vec4<f32>, // plane: 0 ground (XZ), 1 XY, 2 YZ
};

// A point of the grid's plane at in-plane coordinates `plane`, around the orbit target.
fn on_plane(plane: vec2<f32>) -> vec3<f32> {
    let centre = frame.orbit.xyz;
    if (frame.grid.x == 1.0) {
        return vec3<f32>(centre.x + plane.x, centre.y + plane.y, 0.0);
    }
    if (frame.grid.x == 2.0) {
        return vec3<f32>(0.0, centre.y + plane.y, centre.z + plane.x);
    }
    return vec3<f32>(centre.x + plane.x, 0.0, centre.z + plane.y);
}

// A world point's in-plane coordinates, and its distance along the plane's normal.
fn plane_coords(world: vec3<f32>) -> vec3<f32> {
    if (frame.grid.x == 1.0) {
        return vec3<f32>(world.x, world.y, world.z);
    }
    if (frame.grid.x == 2.0) {
        return vec3<f32>(world.z, world.y, world.x);
    }
    return vec3<f32>(world.x, world.z, world.y);
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let extent = frame.orbit.w * 40.0;
    let corner = corners[index] * extent;
    let world = on_plane(corner);
    var out: VertexOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    return out;
}

// Coverage of lines at integer `coord`s, about `width` pixels wide, faded out where the cells
// shrink below a few pixels.
fn lines(coord: vec2<f32>, width: f32) -> f32 {
    let derivative = max(fwidth(coord), vec2<f32>(1e-6));
    let distance = abs(fract(coord - 0.5) - 0.5) / derivative;
    let coverage = 1.0 - clamp(min(distance.x, distance.y) - (width - 1.0) * 0.5, 0.0, 1.0);
    let density = max(derivative.x, derivative.y);
    return coverage * (1.0 - smoothstep(0.15, 0.4, density));
}

// Coverage of the line `coord` = 0.
fn axis(coord: f32, width: f32) -> f32 {
    let distance = abs(coord) / max(fwidth(coord), 1e-6);
    return 1.0 - clamp(distance - (width - 1.0) * 0.5, 0.0, 1.0);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let distance = frame.orbit.w;
    // At a camera distance of 8, cells are 1 unit; ten times further, 10 units.
    let level = log2(max(distance, 1e-4) / 8.0) / log2(10.0);
    let coords = plane_coords(in.world).xy;
    // Three levels, from the finest shown up: a level a step below the zoom's is gone, one at it
    // is faint, and one a step or more above is strong and a little wider. Each level's lines
    // are among the finer ones', so the strongest wins and nothing jumps as levels move up.
    var alpha = 0.0;
    for (var i = 0; i < 3; i++) {
        let n = floor(level) + f32(i);
        let above = n - level;
        let strength = select(mix(0.18, 0.35, clamp(above, 0.0, 1.0)), 0.18 * (above + 1.0), above < 0.0);
        let width = mix(1.0, 1.3, clamp(above, 0.0, 1.0));
        alpha = max(alpha, lines(coords / pow(10.0, n), width) * strength);
    }
    var color = vec3<f32>(0.42);

    // The axes in the plane: along its first coordinate (X, or Z in the YZ plane) and its
    // second (Z on the ground, Y upright).
    let red = vec3<f32>(0.75, 0.15, 0.2);
    let green = vec3<f32>(0.3, 0.7, 0.15);
    let blue = vec3<f32>(0.15, 0.35, 0.9);
    var first = red;
    var second = blue;
    if (frame.grid.x == 1.0) {
        second = green;
    } else if (frame.grid.x == 2.0) {
        first = blue;
        second = green;
    }
    let first_axis = axis(coords.y, 1.6);
    let second_axis = axis(coords.x, 1.6);
    color = mix(color, first, first_axis);
    color = mix(color, second, second_axis * (1.0 - first_axis));
    alpha = max(alpha, max(first_axis, second_axis) * 0.8);

    let to_eye = plane_coords(frame.camera.xyz - in.world);
    let reach = length(to_eye.xy);
    let fade = (1.0 - smoothstep(distance * 2.0, distance * 10.0, reach))
        * smoothstep(0.0, 0.1, abs(normalize(to_eye).z));
    return vec4<f32>(color, alpha * fade);
}
