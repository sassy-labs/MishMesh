//! The knife and bisect tools' geometry: what the pointer is over, the cutting plane a drawn
//! line makes, and the previews. The tools' states live in `input.rs`'s controller.

use glam::{Mat3, Mat4, Vec2, Vec3};
use mishmesh_mesh::polygon::{CutPoint, KnifeView, SelectDomain};
use mishmesh_runtime::Document;
use serde_json::{Value, json};

use crate::gizmo::{OverlayVertex, View, ribbon};
use crate::scene;

/// The previews' colour (linear) and width in pixels, as loop cut's.
const COLOR: [f32; 4] = [1.0, 0.75, 0.0, 1.0];
const WIDTH: f32 = 2.0;
/// Half the size of a knife point's marker, in pixels.
const MARKER: f32 = 4.0;

/// A point of the knife's path: what it cuts through, and where it is in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct KnifePoint {
    pub cut: CutPoint,
    pub world: Vec3,
}

/// The edited mesh's form and where it is in the world.
fn edited(document: &Document) -> Option<(std::sync::Arc<mishmesh_document::EditableMesh>, Mat4)> {
    let state = document.edit_mode()?;
    let editable = document.editable()?;
    Some((editable, scene::world_matrix(document.store(), state.node)))
}

/// The knife point under `pixel`: a point within a few pixels, else an edge (its middle with
/// `midpoint`, as Blender's Ctrl), else where the pointer meets a face. `free` (Blender's Shift)
/// skips points and edges.
pub(crate) fn knife_point(
    document: &Document,
    view: &View,
    pixel: Vec2,
    free: bool,
    midpoint: bool,
) -> Option<KnifePoint> {
    let (editable, world) = edited(document)?;
    let form = &editable.form;
    let read = document.store();
    let pick = |domain| crate::edit::pick(read, form, world, domain, view, pixel);
    let cut = if let Some(p) = pick(SelectDomain::Point).filter(|_| !free) {
        CutPoint::Point(p)
    } else if let Some(e) = pick(SelectDomain::Edge).filter(|_| !free) {
        let [a, b] = form
            .edge_points(e)
            .map(|p| world.transform_point3(Vec3::from(form.position(p))));
        let t = if midpoint {
            0.5
        } else {
            view.ray(pixel)
                .closest_on_line(a, (b - a).normalize_or_zero())
                .map_or(0.5, |on| (on - a).dot(b - a) / (b - a).length_squared())
                .clamp(0.0, 1.0)
        };
        CutPoint::Edge(e, t)
    } else {
        let face = pick(SelectDomain::Face)?;
        let to_mesh = world.inverse();
        let ray = view.ray(pixel);
        let (origin, direction) = (
            to_mesh.transform_point3(ray.origin),
            to_mesh.transform_vector3(ray.direction),
        );
        let (centre, normal) = (form.face_center(face), form.face_normal(face));
        let along = direction.dot(normal);
        if along.abs() < 1e-12 {
            return None;
        }
        let at = origin + direction * ((centre - origin).dot(normal) / along);
        form.snap_cut_point(face, at)
    };
    Some(KnifePoint {
        cut,
        world: world.transform_point3(form.cut_position(cut)),
    })
}

/// How the knife's cuts face the view, in the mesh's space.
fn knife_view(view: &View, world: Mat4) -> KnifeView {
    let to_mesh = world.inverse();
    match view.orthographic {
        Some(_) => KnifeView::Direction(to_mesh.transform_vector3(view.forward)),
        None => KnifeView::Eye(to_mesh.transform_point3(view.eye)),
    }
}

/// `mesh.knife`'s arguments for `path` seen in `view`.
pub(crate) fn knife_args(document: &Document, view: &View, path: &[KnifePoint]) -> Option<Value> {
    let (_, world) = edited(document)?;
    let points: Vec<Value> = path
        .iter()
        .map(|point| match point.cut {
            CutPoint::Point(p) => json!({"point": p}),
            CutPoint::Edge(e, t) => json!({"edge": e, "t": t}),
            CutPoint::Inside(f, at) => json!({"face": f, "at": at}),
        })
        .collect();
    Some(match knife_view(view, world) {
        KnifeView::Eye(eye) => json!({"path": points, "eye": eye.to_array()}),
        KnifeView::Direction(d) => json!({"path": points, "direction": d.to_array()}),
        KnifeView::Surface => json!({"path": points}),
    })
}

/// The knife's preview: the cut along the path and on to the pointer, and a marker per point.
pub(crate) fn knife_overlay(
    document: &Document,
    view: &View,
    path: &[KnifePoint],
    hover: Option<KnifePoint>,
) -> Vec<OverlayVertex> {
    let mut out = Vec::new();
    let Some((editable, world)) = edited(document) else {
        return out;
    };
    let points: Vec<KnifePoint> = path.iter().copied().chain(hover).collect();
    let cuts: Vec<CutPoint> = points.iter().map(|p| p.cut).collect();
    for [a, b] in editable.form.knife_preview(&cuts, knife_view(view, world)) {
        line(
            &mut out,
            view,
            world.transform_point3(a),
            world.transform_point3(b),
        );
    }
    for point in points {
        marker(&mut out, view, point.world);
    }
    out
}

/// The plane through the view's rays at `start` and `end` (a line drawn on screen), as a point
/// and a normal in the mesh's space.
pub(crate) fn bisect_plane(
    document: &Document,
    view: &View,
    start: Vec2,
    end: Vec2,
) -> Option<(Vec3, Vec3)> {
    let (_, world) = edited(document)?;
    let (a, b) = (view.ray(start), view.ray(end));
    let normal = (b.origin - a.origin).cross(a.direction);
    if normal.length_squared() < 1e-12 {
        return None;
    }
    // Planes turn by the inverse transpose; back into the mesh that's the transpose.
    let normal = (Mat3::from_mat4(world).transpose() * normal).try_normalize()?;
    Some((world.inverse().transform_point3(a.origin), normal))
}

/// `mesh.bisect`'s arguments for a line drawn from `start` to `end`.
pub(crate) fn bisect_args(
    document: &Document,
    view: &View,
    start: Vec2,
    end: Vec2,
) -> Option<Value> {
    let (point, normal) = bisect_plane(document, view, start, end)?;
    Some(json!({"point": point.to_array(), "normal": normal.to_array()}))
}

/// Bisect's preview: the line being drawn, at the depth of the view's target, and where it would
/// cut the selection.
pub(crate) fn bisect_overlay(
    document: &Document,
    view: &View,
    target: Vec3,
    start: Vec2,
    end: Vec2,
) -> Vec<OverlayVertex> {
    let mut out = Vec::new();
    let on_target = |pixel: Vec2| {
        let ray = view.ray(pixel);
        ray.plane(target, view.forward).map(|t| ray.at(t))
    };
    if let (Some(a), Some(b)) = (on_target(start), on_target(end)) {
        line(&mut out, view, a, b);
    }
    if let (Some((editable, world)), Some((point, normal))) =
        (edited(document), bisect_plane(document, view, start, end))
    {
        for [a, b] in editable.form.bisect_preview(point, normal) {
            line(
                &mut out,
                view,
                world.transform_point3(a),
                world.transform_point3(b),
            );
        }
    }
    out
}

fn line(out: &mut Vec<OverlayVertex>, view: &View, a: Vec3, b: Vec3) {
    let middle = (a + b) * 0.5;
    ribbon(
        out,
        &[a, b],
        view.toward_viewer(middle),
        view.pixel_size(middle) * WIDTH,
        COLOR,
        |_| true,
    );
}

/// A small square outline facing the viewer.
fn marker(out: &mut Vec<OverlayVertex>, view: &View, at: Vec3) {
    let facing = view.toward_viewer(at);
    let right = facing.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
    let up = right.cross(facing);
    let size = view.pixel_size(at) * MARKER;
    let corners = [
        (-1.0, -1.0),
        (1.0, -1.0),
        (1.0, 1.0),
        (-1.0, 1.0),
        (-1.0, -1.0),
    ]
    .map(|(x, y)| at + (right * x + up * y) * size);
    ribbon(
        out,
        &corners,
        facing,
        view.pixel_size(at) * WIDTH,
        COLOR,
        |_| true,
    );
}
