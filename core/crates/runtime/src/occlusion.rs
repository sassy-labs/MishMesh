//! Baking ambient occlusion and thickness into textures (ADR-0028), ray traced on the CPU through
//! a mesh's own triangles. The app traces on the GPU in the background instead (the viewport's
//! `occlusion` module, through [`Job`]); the command, for scripts, on the CPU's cores.
//!
//! `bake.occlusion` `{"mesh", "kind": "occlusion" | "thickness", "set"?: 0, "size"?: 512,
//! "samples"?: 64, "distance"?, "margin"?: 4}`: each texel a triangle covers in UV set `set` is a
//! point on the mesh, with its interpolated normal. Ambient occlusion casts rays over the
//! hemisphere around the normal (cosine weighted) and counts those that hit the mesh within
//! `distance` (by default a fifth of the mesh's size): white is open, black enclosed. Thickness
//! casts them into the mesh, around the inverted normal, and averages how far they go before
//! leaving it, as a fraction of `distance`. The result is a PNG texture that the mesh's materials
//! then use: occlusion as their occlusion texture (red), thickness as `KHR_materials_volume`'s
//! thickness texture (green) with `distance` as the thickness factor, adding the extension if a
//! material hasn't got it. A material other meshes use is copied for this one first. One undo step.

use std::collections::HashMap;
use std::sync::Mutex;

use mishmesh_document::{Material, MaterialVolume, Mesh, TextureRef};
use mishmesh_mesh::polygon::{Domain, PolygonMesh, uv as polygon_uv};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::progress::Progress;
use crate::uv::{self, BakeTriangle};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(BakeOcclusion);
}

pub type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalize(a: V3) -> V3 {
    let length = dot(a, a).sqrt();
    if length > 1e-12 {
        scale(a, 1.0 / length)
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// A bounding volume hierarchy over triangles, for casting rays.
pub struct Bvh {
    triangles: Vec<[V3; 3]>,
    nodes: Vec<Node>,
    order: Vec<u32>,
}

struct Node {
    min: V3,
    max: V3,
    /// Children's index (the right one follows the left's subtree), or for a leaf its triangles.
    start: u32,
    count: u32,
    right: u32,
}

impl Bvh {
    pub fn new(triangles: Vec<[V3; 3]>) -> Self {
        let mut bvh = Self {
            order: (0..triangles.len() as u32).collect(),
            triangles,
            nodes: Vec::new(),
        };
        if !bvh.triangles.is_empty() {
            let count = bvh.order.len();
            bvh.build(0, count);
        }
        bvh
    }

    fn bounds(&self, start: usize, end: usize) -> (V3, V3) {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for &t in &self.order[start..end] {
            for p in self.triangles[t as usize] {
                for i in 0..3 {
                    min[i] = min[i].min(p[i]);
                    max[i] = max[i].max(p[i]);
                }
            }
        }
        (min, max)
    }

    fn build(&mut self, start: usize, end: usize) -> u32 {
        let (min, max) = self.bounds(start, end);
        let index = self.nodes.len() as u32;
        self.nodes.push(Node {
            min,
            max,
            start: start as u32,
            count: (end - start) as u32,
            right: 0,
        });
        if end - start <= 4 {
            return index;
        }
        // Split at the median centroid along the longest axis.
        let extent = sub(max, min);
        let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
            0
        } else if extent[1] >= extent[2] {
            1
        } else {
            2
        };
        let triangles = &self.triangles;
        let centre = |t: u32| triangles[t as usize].iter().map(|p| p[axis]).sum::<f32>();
        let middle = (start + end) / 2;
        self.order[start..end]
            .select_nth_unstable_by(middle - start, |&a, &b| centre(a).total_cmp(&centre(b)));
        self.build(start, middle);
        let right = self.build(middle, end);
        let node = &mut self.nodes[index as usize];
        node.count = 0;
        node.right = right;
        index
    }

    /// The hierarchy as the GPU tracer reads it. Nodes are eight words each: the box's minimum,
    /// a first index, its maximum and a triangle count, floats as their bits. A leaf's first
    /// index is into the triangles in leaf order; an inner node's is its right child's, the left
    /// one following the node. Triangles are three corners of four floats (the last unused).
    pub fn packed(&self) -> (Vec<u32>, Vec<[f32; 4]>) {
        let mut nodes = Vec::with_capacity(self.nodes.len() * 8);
        for node in &self.nodes {
            let first = if node.count > 0 {
                node.start
            } else {
                node.right
            };
            nodes.extend(node.min.map(f32::to_bits));
            nodes.push(first);
            nodes.extend(node.max.map(f32::to_bits));
            nodes.push(node.count);
        }
        let triangles = self
            .order
            .iter()
            .flat_map(|&t| self.triangles[t as usize].map(|[x, y, z]| [x, y, z, 0.0]))
            .collect();
        (nodes, triangles)
    }

    /// The nearest hit along the ray within `max` (its distance), skipping hits closer than
    /// `min`.
    pub fn cast(&self, origin: V3, direction: V3, min: f32, max: f32) -> Option<f32> {
        if self.nodes.is_empty() {
            return None;
        }
        let inverse = direction.map(|d| {
            if d.abs() > 1e-12 {
                1.0 / d
            } else {
                f32::INFINITY.copysign(d)
            }
        });
        let mut nearest = max;
        let mut found = false;
        let mut stack = vec![0u32];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index as usize];
            // The ray against the node's box.
            let mut t0 = min;
            let mut t1 = nearest;
            let mut miss = false;
            for i in 0..3 {
                let (mut a, mut b) = (
                    (node.min[i] - origin[i]) * inverse[i],
                    (node.max[i] - origin[i]) * inverse[i],
                );
                if a > b {
                    std::mem::swap(&mut a, &mut b);
                }
                t0 = t0.max(a);
                t1 = t1.min(b);
                if t0 > t1 {
                    miss = true;
                    break;
                }
            }
            if miss {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.start as usize..(node.start + node.count) as usize] {
                    if let Some(d) = intersect(&self.triangles[t as usize], origin, direction)
                        && d > min
                        && d < nearest
                    {
                        nearest = d;
                        found = true;
                    }
                }
            } else {
                stack.push(index + 1);
                stack.push(node.right);
            }
        }
        found.then_some(nearest)
    }
}

/// Möller–Trumbore: the distance along the ray to the triangle, either side facing.
fn intersect(triangle: &[V3; 3], origin: V3, direction: V3) -> Option<f32> {
    let [a, b, c] = *triangle;
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(direction, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(origin, a);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(direction, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some(dot(e2, q) * inv)
}

/// `count` directions over the hemisphere around `normal`, cosine weighted, stratified, turned by
/// `turn` (0..1) so neighbouring texels don't band.
fn hemisphere(normal: V3, count: u32, turn: f32) -> Vec<V3> {
    let tangent = normalize(if normal[0].abs() < 0.9 {
        cross(normal, [1.0, 0.0, 0.0])
    } else {
        cross(normal, [0.0, 1.0, 0.0])
    });
    let bitangent = cross(normal, tangent);
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    (0..count)
        .map(|i| {
            let r = ((i as f32 + 0.5) / count as f32).sqrt();
            let phi = i as f32 * golden + turn * std::f32::consts::TAU;
            let (x, y) = (r * phi.cos(), r * phi.sin());
            let z = (1.0 - r * r).max(0.0).sqrt();
            normalize(add(
                add(scale(tangent, x), scale(bitangent, y)),
                scale(normal, z),
            ))
        })
        .collect()
}

/// A texel's turn of the sample pattern, from its position.
fn turn(p: V3) -> f32 {
    let h = (p[0] * 12.9898 + p[1] * 78.233 + p[2] * 37.719).sin() * 43_758.547;
    h - h.floor()
}

/// A triangle of the mesh with its corners' normals.
struct Surface {
    points: [V3; 3],
    normals: [V3; 3],
}

/// The mesh's triangles (fanned from each face's first corner), their surfaces and their UVs in
/// set `set`.
fn surfaces(
    form: &PolygonMesh,
    set: u32,
) -> Result<(Vec<Surface>, Vec<BakeTriangle>), CommandError> {
    let uvs = form.attribute(&polygon_uv::set_name(set)).ok_or_else(|| {
        CommandError::InvalidArguments(format!("the mesh has no {}", polygon_uv::set_name(set)))
    })?;
    let normals = form.attribute("NORMAL").filter(|a| a.target.is_none());
    let mut surfaces = Vec::new();
    let mut triangles = Vec::new();
    for face in form.faces() {
        let corners: Vec<u32> = form.face_corners(face).collect();
        let point = |c: u32| form.position(form.corner_point(c));
        for i in 1..corners.len().saturating_sub(1) {
            let three = [corners[0], corners[i], corners[i + 1]];
            let points = three.map(point);
            let flat = normalize(cross(sub(points[1], points[0]), sub(points[2], points[0])));
            let normal = |c: u32| match normals {
                Some(n) => {
                    let element = if n.domain == Domain::Corner {
                        c
                    } else {
                        form.corner_point(c)
                    };
                    let v = n.values.get_f64(element);
                    normalize([v[0] as f32, v[1] as f32, v[2] as f32])
                }
                None => flat,
            };
            surfaces.push(Surface {
                points,
                normals: three.map(normal),
            });
            triangles.push(BakeTriangle {
                // Barycentric coordinates, so each texel finds its point on the triangle.
                source: [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
                target: three.map(|c| polygon_uv::corner_uv(form, uvs, c)),
                from: surfaces.len() - 1,
            });
        }
    }
    Ok((surfaces, triangles))
}

/// Which bake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Occlusion,
    Thickness,
}

/// A texel to trace: where its rays start (just off the surface) and the axis of their
/// hemisphere (the normal for occlusion, into the mesh for thickness).
#[derive(Clone, Copy, Debug)]
pub struct Texel {
    /// Row by row in the image.
    pub index: u32,
    pub origin: V3,
    pub axis: V3,
    /// How far the sample pattern turns here (0..1), so neighbouring texels don't band.
    pub turn: f32,
}

/// A bake read from the document, ready to trace off the model thread (on the GPU, or the CPU's
/// cores) and then [`finish`](Job::finish) in one undo step.
pub struct Job {
    mesh: Handle<Mesh>,
    pub kind: Kind,
    set: u32,
    size: u32,
    margin: u32,
    pub samples: u32,
    /// How far rays reach.
    pub distance: f32,
    /// How near a hit is ignored, as the ray's own surface.
    pub bias: f32,
    pub texels: Vec<Texel>,
    pub bvh: Bvh,
}

impl Job {
    /// The bake `args` ask for (as `bake.occlusion` takes them). Leaves the document as it was
    /// apart from promoting the mesh, so it can run on a scratch transaction.
    pub fn prepare(tx: &mut Transaction<'_>, args: &Value) -> Result<Self, CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        if !tx.contains(mesh) {
            return Err(CommandError::Stale("that mesh no longer exists".into()));
        }
        let kind = match args
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("occlusion")
        {
            "occlusion" => Kind::Occlusion,
            "thickness" => Kind::Thickness,
            other => return Err(CommandError::InvalidArguments(format!("no {other} bake"))),
        };
        let number = |name: &str, default: u32| {
            args.get(name)
                .and_then(Value::as_u64)
                .map_or(default, |v| v as u32)
        };
        let set = number("set", 0);
        let size = number("size", 512).clamp(8, 8192);
        let samples = number("samples", 64).clamp(1, 4096);
        let margin = number("margin", 4);
        let distance = args
            .get("distance")
            .and_then(Value::as_f64)
            .map(|d| d as f32);

        let editable = crate::bake::polygons(tx, mesh)?;
        let (surfaces, triangles) = surfaces(&editable.form, set)?;
        let bvh = Bvh::new(surfaces.iter().map(|s| s.points).collect());
        let (min, max) = bvh
            .nodes
            .first()
            .map_or(([0.0; 3], [1.0; 3]), |n| (n.min, n.max));
        let size_of_mesh = dot(sub(max, min), sub(max, min)).sqrt().max(1e-6);
        let distance = distance.filter(|d| *d > 0.0).unwrap_or(size_of_mesh * 0.2);
        // Off the surface a little, so a ray doesn't hit where it starts.
        let bias = size_of_mesh * 1e-4;
        let texels = uv::coverage(&triangles, size)
            .into_iter()
            .map(|(index, from, [w0, w1])| {
                let surface = &surfaces[from];
                let w2 = 1.0 - w0 - w1;
                let p = add(
                    add(scale(surface.points[0], w0), scale(surface.points[1], w1)),
                    scale(surface.points[2], w2),
                );
                let n = normalize(add(
                    add(scale(surface.normals[0], w0), scale(surface.normals[1], w1)),
                    scale(surface.normals[2], w2),
                ));
                let axis = match kind {
                    Kind::Occlusion => n,
                    Kind::Thickness => scale(n, -1.0),
                };
                Texel {
                    index,
                    origin: add(p, scale(axis, bias)),
                    axis,
                    turn: turn(p),
                }
            })
            .collect();
        Ok(Self {
            mesh,
            kind,
            set,
            size,
            margin,
            samples,
            distance,
            bias,
            texels,
            bvh,
        })
    }

    /// The undo step's name.
    pub fn label(&self) -> &'static str {
        match self.kind {
            Kind::Occlusion => "Bake Ambient Occlusion",
            Kind::Thickness => "Bake Thickness",
        }
    }

    /// One texel's value: for occlusion the share of rays that escape, for thickness how far
    /// they go on average, as a share of the distance.
    pub fn value(&self, texel: &Texel) -> f32 {
        let directions = hemisphere(texel.axis, self.samples, texel.turn);
        let count = directions.len().max(1) as f32;
        match self.kind {
            Kind::Occlusion => {
                let hits = directions
                    .into_iter()
                    .filter(|&d| {
                        self.bvh
                            .cast(texel.origin, d, self.bias, self.distance)
                            .is_some()
                    })
                    .count();
                1.0 - hits as f32 / count
            }
            Kind::Thickness => {
                let total: f32 = directions
                    .into_iter()
                    .map(|d| {
                        self.bvh
                            .cast(texel.origin, d, self.bias, self.distance)
                            .unwrap_or(self.distance)
                    })
                    .sum();
                total / count / self.distance
            }
        }
    }

    /// Every texel's value, traced on all the CPU's cores; `None` if cancelled. Counts texels.
    pub fn trace(&self, progress: &Progress) -> Option<Vec<f32>> {
        progress.start(self.texels.len() as u64);
        let mut values = vec![0.0; self.texels.len()];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let work = Mutex::new(values.chunks_mut(256).zip(self.texels.chunks(256)));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        if progress.cancelled() {
                            return;
                        }
                        let Some((out, texels)) = work.lock().expect("not poisoned").next() else {
                            return;
                        };
                        for (value, texel) in out.iter_mut().zip(texels) {
                            *value = self.value(texel);
                        }
                        progress.advance(texels.len() as u64);
                    }
                });
            }
        });
        (!progress.cancelled()).then_some(values)
    }

    /// The baked image from the texels' `values`: grey (red, green and blue alike), opaque where
    /// covered, grown into the margin.
    pub fn image(&self, values: &[f32]) -> image::RgbaImage {
        let mut out = image::RgbaImage::new(self.size, self.size);
        let mut covered = vec![false; (self.size * self.size) as usize];
        for (texel, value) in self.texels.iter().zip(values) {
            let grey = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            out.put_pixel(
                texel.index % self.size,
                texel.index / self.size,
                image::Rgba([grey, grey, grey, 255]),
            );
            covered[texel.index as usize] = true;
        }
        uv::grow_margin(&mut out, &mut covered, self.margin);
        out
    }

    /// Adds the image of `values` as a texture and has the mesh's materials use it.
    pub fn finish(&self, tx: &mut Transaction<'_>, values: &[f32]) -> Result<(), CommandError> {
        let mesh = self.mesh;
        if !tx.contains(mesh) {
            return Err(CommandError::Stale(
                "the baked mesh no longer exists".into(),
            ));
        }
        let pixels = self.image(values);
        let name = format!(
            "{} {}",
            tx.get(Mesh::NAME, mesh)?
                .clone()
                .unwrap_or_else(|| "Mesh".into()),
            match self.kind {
                Kind::Occlusion => "Occlusion",
                Kind::Thickness => "Thickness",
            }
        );
        let texture = uv::insert_texture(tx, &pixels, name, None)?;
        let reference = TextureRef {
            texture,
            tex_coord: self.set,
            transform: None,
            extras: None,
            extensions: None,
        };

        // The mesh's materials, each its own (copied if other meshes use it).
        let editable = crate::bake::polygons(tx, mesh)?;
        let mut copies: HashMap<Handle<Material>, Handle<Material>> = HashMap::new();
        for material in uv::slot_materials(&editable) {
            let own = if uv::used_elsewhere(tx, material, mesh) {
                let id = tx.table_named("Material").expect("document table");
                let copy = Handle::from_row(crate::inspector::copy_with_attached(
                    tx,
                    id,
                    material.row(),
                )?);
                copies.insert(material, copy);
                copy
            } else {
                material
            };
            match self.kind {
                Kind::Occlusion => {
                    tx.set(Material::OCCLUSION_TEXTURE, own, Some(reference.clone()))?;
                }
                Kind::Thickness => {
                    let existing = tx.rows_by(MaterialVolume::MATERIAL, own).next();
                    let volume = match existing {
                        Some(volume) => volume,
                        None => tx.insert_row(MaterialVolume {
                            material: Some(own),
                            ..MaterialVolume::default()
                        }),
                    };
                    tx.set(
                        MaterialVolume::THICKNESS_TEXTURE,
                        volume,
                        Some(reference.clone()),
                    )?;
                    tx.set(MaterialVolume::THICKNESS_FACTOR, volume, self.distance)?;
                }
            }
        }
        if !copies.is_empty() {
            uv::finish_mesh(tx, mesh, None, &copies)?;
        }
        Ok(())
    }
}

struct BakeOcclusion;

impl Command for BakeOcclusion {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "bake.occlusion",
            label: "Bake Ambient Occlusion",
            menu: None,
            shortcuts: &[],
        }
    }

    /// Traces on the CPU and waits for it; the app bakes on the GPU in the background instead
    /// (through [`Job`]).
    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let job = Job::prepare(tx, args)?;
        let values = job.trace(&Progress::new()).expect("not cancelled");
        job.finish(tx, &values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_hit_the_nearest_triangle() {
        let quad = |z: f32| {
            [
                [[-1.0, -1.0, z], [1.0, -1.0, z], [1.0, 1.0, z]],
                [[-1.0, -1.0, z], [1.0, 1.0, z], [-1.0, 1.0, z]],
            ]
        };
        let mut triangles = Vec::new();
        for z in [1.0, 3.0, 2.0, 5.0] {
            triangles.extend(quad(z));
        }
        let bvh = Bvh::new(triangles);
        assert_eq!(
            bvh.cast([0.2, 0.1, 0.0], [0.0, 0.0, 1.0], 0.0, 10.0),
            Some(1.0)
        );
        assert_eq!(
            bvh.cast([0.2, 0.1, 1.5], [0.0, 0.0, 1.0], 0.0, 10.0),
            Some(0.5)
        );
        assert_eq!(bvh.cast([0.2, 0.1, 1.5], [0.0, 0.0, 1.0], 0.0, 0.4), None);
        assert_eq!(bvh.cast([3.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.0, 10.0), None);
    }

    #[test]
    fn hemisphere_directions_lean_on_the_normal() {
        let directions = hemisphere([0.0, 0.0, 1.0], 64, 0.3);
        assert!(
            directions
                .iter()
                .all(|d| d[2] >= 0.0 && (dot(*d, *d) - 1.0).abs() < 1e-4)
        );
        // Cosine weighted: on average two thirds up.
        let mean = directions.iter().map(|d| d[2]).sum::<f32>() / 64.0;
        assert!((mean - 2.0 / 3.0).abs() < 0.05, "{mean}");
    }
}
