// Ambient occlusion and thickness rays (ADR-0028), one invocation a texel: the same stratified,
// cosine-weighted hemisphere and bounding volume hierarchy as the CPU tracer in
// `mishmesh_runtime::occlusion`, so both bake alike. No shading: occlusion counts the rays that
// hit the mesh within the distance (white is open sky), thickness averages how far they go.

struct Params {
    count: u32,
    samples: u32,
    // 0 occlusion, 1 thickness.
    kind: u32,
    _pad0: u32,
    distance: f32,
    bias: f32,
    _pad1: u32,
    _pad2: u32,
}

// An inner node's `first` is its right child (the left follows the node); a leaf's, its first
// triangle.
struct Node {
    min: vec3<f32>,
    first: u32,
    max: vec3<f32>,
    count: u32,
}

struct Texel {
    origin: vec3<f32>,
    turn: f32,
    axis: vec3<f32>,
    _pad: f32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> nodes: array<Node>;
// Three corners a triangle, in leaf order.
@group(0) @binding(2) var<storage, read> corners: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> texels: array<Texel>;
@group(0) @binding(4) var<storage, read_write> values: array<f32>;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;
const STACK: u32 = 64u;

// Möller–Trumbore: the distance to triangle `t` along the ray, either side facing; -1 if missed.
fn intersect(t: u32, origin: vec3<f32>, direction: vec3<f32>) -> f32 {
    let a = corners[t * 3u].xyz;
    let e1 = corners[t * 3u + 1u].xyz - a;
    let e2 = corners[t * 3u + 2u].xyz - a;
    let p = cross(direction, e2);
    let det = dot(e1, p);
    if abs(det) < 1e-12 {
        return -1.0;
    }
    let inv = 1.0 / det;
    let s = origin - a;
    let u = dot(s, p) * inv;
    if u < 0.0 || u > 1.0 {
        return -1.0;
    }
    let q = cross(s, e1);
    let v = dot(direction, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return -1.0;
    }
    return dot(e2, q) * inv;
}

// The nearest hit between `near` and `far`, or `far` if none; with `first_hit`, any hit.
fn trace_ray(origin: vec3<f32>, direction: vec3<f32>, near: f32, far: f32, first_hit: bool) -> f32 {
    let inverse = select(1.0 / direction, vec3<f32>(1e30), abs(direction) < vec3<f32>(1e-12));
    var nearest = far;
    var stack: array<u32, STACK>;
    var top = 1u;
    stack[0] = 0u;
    loop {
        if top == 0u {
            break;
        }
        top -= 1u;
        let index = stack[top];
        let node = nodes[index];
        let a = (node.min - origin) * inverse;
        let b = (node.max - origin) * inverse;
        let low = min(a, b);
        let high = max(a, b);
        let t0 = max(max(max(low.x, low.y), low.z), near);
        let t1 = min(min(min(high.x, high.y), high.z), nearest);
        if t0 > t1 {
            continue;
        }
        if node.count > 0u {
            for (var t = node.first; t < node.first + node.count; t++) {
                let d = intersect(t, origin, direction);
                if d > near && d < nearest {
                    nearest = d;
                    if first_hit {
                        return nearest;
                    }
                }
            }
        } else if top + 2u <= STACK {
            stack[top] = node.first;
            stack[top + 1u] = index + 1u;
            top += 2u;
        }
    }
    return nearest;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= params.count {
        return;
    }
    let texel = texels[id.x];
    let n = texel.axis;
    let tangent = normalize(select(cross(n, vec3<f32>(0.0, 1.0, 0.0)), cross(n, vec3<f32>(1.0, 0.0, 0.0)), abs(n.x) < 0.9));
    let bitangent = cross(n, tangent);
    let golden = PI * (3.0 - sqrt(5.0));
    let occlusion = params.kind == 0u;
    var total = 0.0;
    for (var i = 0u; i < params.samples; i++) {
        let r = sqrt((f32(i) + 0.5) / f32(params.samples));
        let phi = f32(i) * golden + texel.turn * TAU;
        let z = sqrt(max(1.0 - r * r, 0.0));
        let direction = normalize(tangent * (r * cos(phi)) + bitangent * (r * sin(phi)) + n * z);
        let hit = trace_ray(texel.origin, direction, params.bias, params.distance, occlusion);
        if occlusion {
            total += select(0.0, 1.0, hit < params.distance);
        } else {
            total += hit;
        }
    }
    let count = f32(max(params.samples, 1u));
    values[id.x] = select(total / count / params.distance, 1.0 - total / count, occlusion);
}
