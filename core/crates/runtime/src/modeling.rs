//! Making and reshaping meshes: primitive shapes from the Add menu (Shift+A → Mesh), as a new
//! node in object mode or into the edited mesh in edit mode, as Blender adds them; subdividing,
//! bevelling and decimating.
//!
//! - `mesh.add_plane`, `mesh.add_cube`, `mesh.add_uv_sphere`, `mesh.add_ico_sphere`,
//!   `mesh.add_cylinder`, `mesh.add_cone`, `mesh.add_torus`: optional arguments size the shape
//!   (`size`, `cuts`, `radius`, `segments`, `rings`, `subdivisions`, `depth`, `radius_top`,
//!   `radius_bottom`, `major_radius`, `minor_radius`, `major_segments`, `minor_segments`). Placed
//!   at the placement point; in edit mode the new elements are selected and the rest deselected.
//! - `mesh.subdivide`, `mesh.subdivide_smooth`: `{"levels": 1..=4?}` splits the selected faces
//!   in edit mode, or the active node's whole mesh in object mode, into quads; the smooth one is
//!   Catmull–Clark.
//! - `mesh.bevel`: `{"width": metres}` chamfers the selected edges (edit mode); a frontend widens
//!   it interactively.
//! - `mesh.decimate`: `{"ratio": 0..1, "error": 0..1?}` simplifies the active node's mesh to
//!   about `ratio` of its triangles (object mode); a mesh with a polygon form is promoted again
//!   from the result.

use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document::{EditableMesh, Mesh, Node, Polygons, Slot};
use mishmesh_mesh::polygon::shapes::{self, Shape};
use mishmesh_mesh::polygon::{SelectDomain, SelectOp};
use mishmesh_mesh::primitive::{
    AttributeData, ComponentType, ElementKind, Encoding, PrimitiveMode, Values,
};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Param, Registry};
use crate::edit::{Edited, modify};

pub(crate) fn register(registry: &mut Registry) {
    for kind in [
        ShapeKind::Plane,
        ShapeKind::Cube,
        ShapeKind::UvSphere,
        ShapeKind::IcoSphere,
        ShapeKind::Cylinder,
        ShapeKind::Cone,
        ShapeKind::Torus,
    ] {
        registry.register(AddShape(kind));
    }
    registry.register(Subdivide { smooth: false });
    registry.register(Subdivide { smooth: true });
    registry.register(Bevel);
    registry.register(Decimate);
}

/// A node's local transform at its rest values.
pub(crate) fn local_matrix(read: &impl Read, node: Handle<Node>) -> Mat4 {
    let (translation, [x, y, z, w], scale) = crate::anim::posed_trs(read, node);
    Mat4::from_scale_rotation_translation(
        Vec3::from(scale),
        Quat::from_xyzw(x, y, z, w).normalize(),
        Vec3::from(translation),
    )
}

/// A node's world transform: its parents' transforms times its own.
pub(crate) fn world_matrix(read: &impl Read, node: Handle<Node>) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    let mut depth = 0;
    while let Some(node) = at.filter(|&n| read.contains(n) && depth < 1024) {
        matrix = local_matrix(read, node) * matrix;
        at = read.get(Node::PARENT, node).ok().copied().flatten();
        depth += 1;
    }
    matrix
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShapeKind {
    Plane,
    Cube,
    UvSphere,
    IcoSphere,
    Cylinder,
    Cone,
    Torus,
}

fn number(args: &Value, name: &str, default: f32) -> Result<f32, CommandError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v as f32)
            .ok_or_else(|| {
                CommandError::InvalidArguments(format!("`{name}` must be a positive number"))
            }),
    }
}

fn count(args: &Value, name: &str, default: u32, max: u32) -> Result<u32, CommandError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|v| *v <= u64::from(max))
            .map(|v| v as u32)
            .ok_or_else(|| {
                CommandError::InvalidArguments(format!("`{name}` must be a count up to {max}"))
            }),
    }
}

impl ShapeKind {
    /// The shape with Blender's default sizes (a 2 m cube, a 1 m radius), or the arguments'.
    fn shape(self, args: &Value) -> Result<Shape, CommandError> {
        Ok(match self {
            Self::Plane => Shape::Plane {
                size: number(args, "size", 2.0)?,
                cuts: count(args, "cuts", 1, 256)?,
            },
            Self::Cube => Shape::Cube {
                size: number(args, "size", 2.0)?,
                cuts: count(args, "cuts", 1, 128)?,
            },
            Self::UvSphere => Shape::UvSphere {
                radius: number(args, "radius", 1.0)?,
                segments: count(args, "segments", 32, 512)?,
                rings: count(args, "rings", 16, 256)?,
            },
            Self::IcoSphere => Shape::IcoSphere {
                radius: number(args, "radius", 1.0)?,
                subdivisions: count(args, "subdivisions", 2, 7)?,
            },
            Self::Cylinder => {
                let radius = number(args, "radius", 1.0)?;
                Shape::Cylinder {
                    radius_bottom: number(args, "radius_bottom", radius)?,
                    radius_top: number(args, "radius_top", radius)?,
                    depth: number(args, "depth", 2.0)?,
                    segments: count(args, "segments", 32, 512)?,
                }
            }
            Self::Cone => Shape::Cylinder {
                radius_bottom: number(args, "radius_bottom", number(args, "radius", 1.0)?)?,
                radius_top: number(args, "radius_top", 0.0)?,
                depth: number(args, "depth", 2.0)?,
                segments: count(args, "segments", 32, 512)?,
            },
            Self::Torus => Shape::Torus {
                major_radius: number(args, "major_radius", 1.0)?,
                minor_radius: number(args, "minor_radius", 0.25)?,
                major_segments: count(args, "major_segments", 48, 512)?,
                minor_segments: count(args, "minor_segments", 12, 256)?,
            },
        })
    }
}

/// Adds a primitive shape (see the module docs).
struct AddShape(ShapeKind);

impl Command for AddShape {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            ShapeKind::Plane => ("mesh.add_plane", "Plane"),
            ShapeKind::Cube => ("mesh.add_cube", "Cube"),
            ShapeKind::UvSphere => ("mesh.add_uv_sphere", "UV Sphere"),
            ShapeKind::IcoSphere => ("mesh.add_ico_sphere", "Ico Sphere"),
            ShapeKind::Cylinder => ("mesh.add_cylinder", "Cylinder"),
            ShapeKind::Cone => ("mesh.add_cone", "Cone"),
            ShapeKind::Torus => ("mesh.add_torus", "Torus"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Add/Mesh"),
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        match self.0 {
            ShapeKind::Plane => {
                const {
                    &[
                        Param::length("size", "Size", 2.0),
                        Param::count("cuts", "Cuts", 1, 1, 256),
                    ]
                }
            }
            ShapeKind::Cube => {
                const {
                    &[
                        Param::length("size", "Size", 2.0),
                        Param::count("cuts", "Cuts", 1, 1, 128),
                    ]
                }
            }
            ShapeKind::UvSphere => {
                const {
                    &[
                        Param::length("radius", "Radius", 1.0),
                        Param::count("segments", "Segments", 32, 3, 512),
                        Param::count("rings", "Rings", 16, 2, 256),
                    ]
                }
            }
            ShapeKind::IcoSphere => {
                const {
                    &[
                        Param::length("radius", "Radius", 1.0),
                        Param::count("subdivisions", "Subdivisions", 2, 1, 7),
                    ]
                }
            }
            ShapeKind::Cylinder => {
                const {
                    &[
                        Param::length("radius", "Radius", 1.0),
                        Param::length("depth", "Depth", 2.0),
                        Param::count("segments", "Segments", 32, 3, 512),
                    ]
                }
            }
            ShapeKind::Cone => {
                const {
                    &[
                        Param::length("radius_bottom", "Bottom Radius", 1.0),
                        Param::length("radius_top", "Top Radius", 0.0),
                        Param::length("depth", "Depth", 2.0),
                        Param::count("segments", "Segments", 32, 3, 512),
                    ]
                }
            }
            ShapeKind::Torus => {
                const {
                    &[
                        Param::length("major_radius", "Major Radius", 1.0),
                        Param::length("minor_radius", "Minor Radius", 0.25),
                        Param::count("major_segments", "Major Segments", 48, 3, 512),
                        Param::count("minor_segments", "Minor Segments", 12, 3, 256),
                    ]
                }
            }
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let shape = self.0.shape(args)?;
        let built = shape.build();
        if let Some(edit) = context.edit {
            // Into the edited mesh, at the placement point in the mesh's space.
            let to_local = world_matrix(tx, edit.node).inverse()
                * Mat4::from_translation(Vec3::from(context.placement));
            modify(tx, edit.mesh, |editable| {
                let slot = 0;
                if editable.slots.is_empty() {
                    editable.slots.push(Slot::default());
                }
                let (points, faces) = shapes::append(&mut editable.form, &built, &to_local, slot);
                editable
                    .form
                    .select(SelectDomain::Face, &faces, SelectOp::Replace);
                (
                    (),
                    Edited {
                        moved: points,
                        geometry: true,
                    },
                )
            })?;
            return Ok(());
        }
        let name = shape.name();
        let mesh = tx.insert_row(Mesh {
            name: Some(name.to_owned()),
            polygons: Some(Polygons(Arc::new(EditableMesh {
                form: built,
                slots: vec![Slot::default()],
            }))),
            ..Mesh::default()
        });
        mishmesh_document::derive_mesh(tx, mesh)?;
        let node = crate::commands::add_node(tx, context, name.to_owned(), None)?;
        tx.set(Node::TRANSLATION, node, context.placement)?;
        tx.set(Node::MESH, node, Some(mesh))?;
        crate::selection::replace(tx, &[node]);
        Ok(())
    }
}

/// The mesh a reshaping command works on: the edited one, or the active node's.
fn target_mesh(context: &Context) -> Option<Handle<Mesh>> {
    context.edit.map(|edit| edit.mesh).or(context.active_mesh)
}

/// Splits faces into quads (see the module docs).
struct Subdivide {
    smooth: bool,
}

impl Command for Subdivide {
    fn info(&self) -> CommandInfo {
        let (id, label) = if self.smooth {
            ("mesh.subdivide_smooth", "Subdivide Smooth")
        } else {
            ("mesh.subdivide", "Subdivide")
        };
        CommandInfo {
            id,
            label,
            menu: Some("Mesh"),
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::count("levels", "Levels", 1, 1, 4)] }
    }

    fn poll(&self, context: &Context) -> bool {
        target_mesh(context).is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = target_mesh(context).ok_or(CommandError::Disabled(self.info().id))?;
        let levels = count(args, "levels", 1, 4)?.max(1);
        let in_edit = context.edit.is_some();
        if !in_edit {
            mishmesh_document::promote_mesh(tx, mesh)?;
        }
        let smooth = self.smooth;
        modify(tx, mesh, |editable| {
            let mut faces: Option<Vec<u32>> = in_edit.then(|| {
                editable
                    .form
                    .faces()
                    .filter(|&f| editable.form.is_selected(SelectDomain::Face, f))
                    .collect()
            });
            if faces.as_ref().is_some_and(Vec::is_empty) {
                return ((), Edited::default());
            }
            for _ in 0..levels {
                let (form, made) = editable.form.subdivided(faces.as_deref(), smooth);
                editable.form = form;
                if faces.is_some() {
                    faces = Some(made);
                }
            }
            if let Some(faces) = &faces {
                editable
                    .form
                    .select(SelectDomain::Face, faces, SelectOp::Replace);
            }
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Chamfers the selected edges (see the module docs).
struct Bevel;

impl Command for Bevel {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.bevel",
            label: "Bevel",
            menu: Some("Mesh"),
            shortcuts: &["Ctrl+B"],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::length("width", "Width", 0.1)] }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        let width = number(args, "width", 0.1)?;
        if width <= 0.0 {
            return Ok(());
        }
        modify(tx, edit.mesh, |editable| {
            let edges: Vec<u32> = editable
                .form
                .edges()
                .filter(|&e| editable.form.is_selected(SelectDomain::Edge, e))
                .collect();
            let Some((form, made)) = editable.form.bevelled(&edges, width) else {
                return ((), Edited::default());
            };
            editable.form = form;
            editable
                .form
                .select(SelectDomain::Face, &made, SelectOp::Replace);
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Simplifies the active node's mesh (see the module docs).
struct Decimate;

impl Command for Decimate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.decimate",
            label: "Decimate",
            menu: Some("Mesh"),
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::factor("ratio", "Ratio", 0.5)] }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none() && context.active_mesh.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = context
            .active_mesh
            .filter(|_| context.edit.is_none())
            .ok_or(CommandError::Disabled(self.info().id))?;
        let ratio = number(args, "ratio", 0.5)?.min(1.0);
        let error = number(args, "error", 1.0)?.min(1.0);
        // The polygon form goes; it's promoted again from the decimated triangles.
        let had_polygons = tx.get(Mesh::POLYGONS, mesh)?.is_some();
        tx.set(Mesh::POLYGONS, mesh, None)?;
        let primitives: Vec<Handle<mishmesh_document::Primitive>> = tx
            .rows_by(mishmesh_document::Primitive::MESH, mesh)
            .filter(|&p| {
                tx.get(mishmesh_document::Primitive::MODE, p).ok()
                    == Some(&PrimitiveMode::Triangles)
            })
            .collect();
        let lock_border = primitives.len() > 1;
        for primitive in primitives {
            let row = tx.get_row(primitive)?;
            let indices: Vec<u32> = match &row.indices {
                Some(indices) => (0..indices.values.len())
                    .map(|i| indices.values.get(i) as u32)
                    .collect(),
                None => {
                    let count = row
                        .attributes
                        .iter()
                        .find(|(n, _)| n == "POSITION")
                        .map_or(0, |(_, d)| d.count());
                    (0..count as u32).collect()
                }
            };
            let Some(result) = mishmesh_mesh::decimate::decimate(
                &row.attributes,
                &indices,
                &row.targets,
                ratio,
                error,
                lock_border,
            ) else {
                continue;
            };
            let component = if result.indices.iter().all(|&i| i < 65536) {
                ComponentType::U16
            } else {
                ComponentType::U32
            };
            tx.set(
                mishmesh_document::Primitive::INDICES,
                primitive,
                Some(Arc::new(AttributeData {
                    encoding: Encoding {
                        component,
                        normalized: false,
                        kind: ElementKind::Scalar,
                    },
                    values: Values::U32(result.indices),
                })),
            )?;
            tx.set(
                mishmesh_document::Primitive::ATTRIBUTES,
                primitive,
                Arc::new(result.attributes),
            )?;
            tx.set(
                mishmesh_document::Primitive::TARGETS,
                primitive,
                Arc::new(result.targets),
            )?;
        }
        if had_polygons {
            mishmesh_document::promote_mesh(tx, mesh)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Document;

    #[test]
    fn shapes_add_as_nodes_and_into_the_edited_mesh() {
        let mut document = Document::new();
        document.run("mesh.add_cube", &json!({})).unwrap();
        let node = *document.selection().last().unwrap();
        let read = document.store();
        let mesh = read.get(Node::MESH, node).unwrap().unwrap();
        assert_eq!(read.get(Node::NAME, node).unwrap().as_deref(), Some("Cube"));
        let primitives: Vec<_> = read
            .rows_by(mishmesh_document::Primitive::MESH, mesh)
            .collect();
        assert_eq!(primitives.len(), 1);
        let faces = || {
            crate::edit::editable(document.store(), mesh)
                .unwrap()
                .form
                .face_count()
        };
        assert_eq!(faces(), 6);

        document.run("mesh.edit", &json!({})).unwrap();
        document
            .run("mesh.add_uv_sphere", &json!({"segments": 8, "rings": 4}))
            .unwrap();
        let form = crate::edit::editable(document.store(), mesh).unwrap();
        assert_eq!(form.form.face_count(), 6 + 32);
        let selected = form
            .form
            .faces()
            .filter(|&f| form.form.is_selected(SelectDomain::Face, f))
            .count();
        assert_eq!(selected, 32);
        assert!(
            document
                .run("mesh.add_torus", &json!({"major_segments": -1}))
                .is_err()
        );
    }

    fn faces(document: &Document) -> u32 {
        let node = *document.selection().last().unwrap();
        let mesh = document.store().get(Node::MESH, node).unwrap().unwrap();
        crate::edit::editable(document.store(), mesh)
            .unwrap()
            .form
            .face_count()
    }

    #[test]
    fn subdividing_bevelling_and_decimating() {
        let mut document = Document::new();
        document.run("mesh.add_cube", &json!({})).unwrap();
        document
            .run("mesh.subdivide_smooth", &json!({"levels": 2}))
            .unwrap();
        assert_eq!(faces(&document), 96);
        document.undo();
        assert_eq!(faces(&document), 6);

        // Bevel every edge in edit mode.
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_all", &json!({})).unwrap();
        document.run("mesh.bevel", &json!({"width": 0.2})).unwrap();
        assert_eq!(faces(&document), 26);
        document.run("mesh.edit", &json!({})).unwrap();

        document.run("mesh.add_uv_sphere", &json!({})).unwrap();
        let before = faces(&document);
        document
            .run("mesh.decimate", &json!({"ratio": 0.2}))
            .unwrap();
        let after = faces(&document);
        assert!(after < before / 2, "{before} → {after}");
    }
}
