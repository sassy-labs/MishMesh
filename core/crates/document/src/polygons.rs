//! Polygon forms in the document (ADR-0013).
//!
//! A mesh with a polygon form keeps it in `Mesh::POLYGONS`, and its triangle primitives are
//! derived from it: [`derive_mesh`] replaces them in the same transaction as the edit, so export
//! and the renderer keep reading ordinary [`Primitive`] rows, and undo restores both forms
//! together. Line and point primitives don't promote; they stay as they are.

use std::sync::Arc;

use mishmesh_mesh::polygon::{self, PolygonMesh, PromoteInput};
use mishmesh_mesh::primitive::{PrimitiveMode, SharedData};
use mishmesh_store::{Handle, OrderKey, Read, StoreError, Transaction};

use crate::{Extensions, Extras, Material, Mesh, Primitive};

/// What a material slot stands for: the material and glTF data of the primitive it came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slot {
    pub material: Option<Handle<Material>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// A mesh's polygon form plus what each face's material slot means.
#[derive(Clone, Debug, Default)]
pub struct EditableMesh {
    pub form: PolygonMesh,
    pub slots: Vec<Slot>,
}

/// A shared polygon form, as stored in `Mesh::POLYGONS`. An edit stores an edited copy (cheap:
/// chunks are shared until written). Two values are equal only if they're the same copy, since
/// comparing whole meshes on every write would cost as much as the mesh.
#[derive(Clone, Debug)]
pub struct Polygons(pub Arc<EditableMesh>);

/// A polygon form is bulk data: its element counts. Edits go through mesh commands.
impl mishmesh_store::Reflect for Polygons {
    fn reflect(&self) -> mishmesh_store::Dynamic {
        use mishmesh_store::Dynamic;
        let form = &self.0.form;
        Dynamic::Data {
            kind: "polygons",
            summary: [
                ("points", form.point_count()),
                ("edges", form.edge_count()),
                ("faces", form.face_count()),
                ("corners", form.corner_count()),
                ("slots", self.0.slots.len() as u32),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Dynamic::Int(i64::from(v))))
            .collect(),
        }
    }
}

impl PartialEq for Polygons {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Whether a primitive of this mode promotes to faces.
pub fn promotes(mode: PrimitiveMode) -> bool {
    matches!(
        mode,
        PrimitiveMode::Triangles | PrimitiveMode::TriangleStrip | PrimitiveMode::TriangleFan
    )
}

/// Whether a primitive has attribute or morph target values of glTF 2.1's 64-bit types.
pub fn has_wide_values(primitive: &Primitive) -> bool {
    primitive
        .attributes
        .iter()
        .chain(primitive.targets.iter().flatten())
        .any(|(_, data)| {
            matches!(
                data.values,
                mishmesh_mesh::primitive::Values::F64(_)
                    | mishmesh_mesh::primitive::Values::I64(_)
                    | mishmesh_mesh::primitive::Values::U64(_)
            )
        })
}

/// A promoted polygon form and the primitives it came from.
pub type Promoted = (EditableMesh, Vec<Handle<Primitive>>);

/// The polygon form `mesh`'s triangle primitives promote to (one material slot per primitive),
/// with the primitives it comes from, without storing it; `None` if it has no triangles. Promoting
/// is deterministic, so the form's element ids are the ones [`promote_mesh`] would store.
pub fn promoted_form(read: &impl Read, mesh: Handle<Mesh>) -> Result<Option<Promoted>, StoreError> {
    let mut promoted = Vec::new();
    for handle in read.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER) {
        let row = read.get_row(handle)?;
        if promotes(row.mode) {
            promoted.push((handle, row));
        }
    }
    // The polygon form holds 32-bit values: glTF 2.1's 64-bit ones keep the primitives as they
    // are.
    if promoted.is_empty() || promoted.iter().any(|(_, row)| has_wide_values(row)) {
        return Ok(None);
    }
    let inputs: Vec<PromoteInput> = promoted
        .iter()
        .enumerate()
        .map(|(slot, (_, row))| PromoteInput {
            mode: row.mode,
            attributes: &row.attributes,
            indices: row.indices.as_deref(),
            targets: &row.targets,
            slot: slot as u32,
        })
        .collect();
    let form = polygon::promote(&inputs);
    let slots = promoted
        .iter()
        .map(|(_, row)| Slot {
            material: row.material,
            extras: row.extras.clone(),
            extensions: row.extensions.clone(),
        })
        .collect();
    let handles = promoted.into_iter().map(|(handle, _)| handle).collect();
    Ok(Some((EditableMesh { form, slots }, handles)))
}

/// Builds `mesh`'s polygon form from its triangle primitives (see [`promoted_form`]) and
/// replaces them with derived ones. Returns false if the mesh already has a polygon form or no
/// triangles to promote.
pub fn promote_mesh(tx: &mut Transaction<'_>, mesh: Handle<Mesh>) -> Result<bool, StoreError> {
    if tx.get(Mesh::POLYGONS, mesh)?.is_some() {
        return Ok(false);
    }
    let Some((editable, promoted)) = promoted_form(tx, mesh)? else {
        return Ok(false);
    };
    for handle in promoted {
        tx.delete(handle)?;
    }
    tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
    derive_mesh(tx, mesh)?;
    Ok(true)
}

/// Replaces `mesh`'s triangle primitives with ones derived from its polygon form, ahead of any
/// line or point primitives it has. Does nothing for a mesh without a polygon form.
pub fn derive_mesh(tx: &mut Transaction<'_>, mesh: Handle<Mesh>) -> Result<(), StoreError> {
    derive_mesh_keeping(tx, mesh).map(|_| ())
}

/// The triangle primitives [`derive_mesh_keeping`] made for a mesh, with their vertices' sources,
/// so [`refresh_mesh`] can update them in place while the topology stays as it was.
#[derive(Clone, Debug)]
pub struct Derived {
    pub mesh: Handle<Mesh>,
    rows: Vec<(Handle<Primitive>, SharedData, polygon::Sources)>,
}

/// [`derive_mesh`], keeping what it made for [`refresh_mesh`]; `None` without a polygon form.
pub fn derive_mesh_keeping(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
) -> Result<Option<Derived>, StoreError> {
    let Some(Polygons(editable)) = tx.get(Mesh::POLYGONS, mesh)?.clone() else {
        return Ok(None);
    };
    let mut first_kept: Option<OrderKey> = None;
    for handle in tx.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER) {
        if tx.get(Primitive::MODE, handle)? == &PrimitiveMode::Triangles {
            tx.delete(handle)?;
        } else if first_kept.is_none() {
            first_kept = Some(tx.get(Primitive::ORDER, handle)?.clone());
        }
    }
    let mut previous: Option<OrderKey> = None;
    let mut rows = Vec::new();
    for (derived, sources) in polygon::derive_with_sources(&editable.form) {
        let order = OrderKey::between(previous.as_ref(), first_kept.as_ref());
        let slot = editable
            .slots
            .get(derived.slot as usize)
            .cloned()
            .unwrap_or_default();
        let indices = derived.indices.clone();
        let row = tx.insert_row(Primitive {
            mesh: Some(mesh),
            order: order.clone(),
            mode: PrimitiveMode::Triangles,
            material: slot.material,
            indices: Some(derived.indices),
            attributes: Arc::new(derived.attributes),
            targets: Arc::new(derived.targets),
            extras: slot.extras,
            extensions: slot.extensions,
        });
        rows.push((row, indices, sources));
        previous = Some(order);
    }
    Ok(Some(Derived { mesh, rows }))
}

/// Updates the attributes named in `names` of the primitives `derived` made from the mesh's
/// polygon form as it is now (see [`polygon::refresh`]): for strokes, which move points or paint
/// point values without changing the topology. False, changing nothing, if those primitives were
/// replaced or the form is gone; derive the mesh again then.
pub fn refresh_mesh(
    tx: &mut Transaction<'_>,
    derived: &Derived,
    names: &[&str],
) -> Result<bool, StoreError> {
    let Some(Polygons(editable)) = tx.get(Mesh::POLYGONS, derived.mesh)?.clone() else {
        return Ok(false);
    };
    for (row, indices, _) in &derived.rows {
        let current = tx
            .contains(*row)
            .then(|| tx.get(Primitive::INDICES, *row))
            .transpose()?;
        if !matches!(current, Some(Some(now)) if Arc::ptr_eq(now, indices)) {
            return Ok(false);
        }
    }
    for (row, _, sources) in &derived.rows {
        let attributes = tx.get(Primitive::ATTRIBUTES, *row)?.clone();
        // An attribute the stroke added (the first weights painted) needs a whole derive.
        let added = editable.form.attributes().iter().any(|a| {
            a.target.is_none()
                && names.contains(&a.name.as_str())
                && !attributes.iter().any(|(name, _)| *name == a.name)
        });
        if added {
            return Ok(false);
        }
        let refreshed = polygon::refresh(&editable.form, &attributes, sources, names);
        tx.set(Primitive::ATTRIBUTES, *row, Arc::new(refreshed))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind, Encoding, Values};
    use mishmesh_store::Store;

    use super::*;

    fn f32s(kind: ElementKind, values: Vec<f32>) -> Arc<AttributeData> {
        Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind,
            },
            values: Values::F32(values),
        })
    }

    #[test]
    fn promoting_replaces_triangles_keeps_lines_and_undoes() {
        let mut store = Store::new();
        crate::register(&mut store);
        // A unit square as two triangles, plus a line primitive.
        let square = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0, -1.0];
        let mut tx = store.begin("Import");
        let mesh = tx.insert_row(Mesh::default());
        let material = tx.insert_row(Material::default());
        let triangles = tx.insert_row(Primitive {
            mesh: Some(mesh),
            order: OrderKey::first(),
            material: Some(material),
            attributes: Arc::new(vec![(
                "POSITION".into(),
                f32s(ElementKind::Vec3, square.clone()),
            )]),
            indices: Some(Arc::new(AttributeData {
                encoding: Encoding {
                    component: ComponentType::U16,
                    normalized: false,
                    kind: ElementKind::Scalar,
                },
                values: Values::U32(vec![0, 1, 2, 0, 2, 3]),
            })),
            ..Primitive::default()
        });
        let lines = tx.insert_row(Primitive {
            mesh: Some(mesh),
            order: OrderKey::first().after(),
            mode: PrimitiveMode::Lines,
            attributes: Arc::new(vec![("POSITION".into(), f32s(ElementKind::Vec3, square))]),
            ..Primitive::default()
        });
        tx.commit();

        let mut tx = store.begin("Edit Mesh");
        assert!(promote_mesh(&mut tx, mesh).unwrap());
        assert!(!promote_mesh(&mut tx, mesh).unwrap(), "only once");
        tx.commit();

        let editable = store.get(Mesh::POLYGONS, mesh).unwrap().clone().unwrap().0;
        assert_eq!(
            editable.form.face_count(),
            1,
            "the two triangles are one quad"
        );
        assert_eq!(editable.slots[0].material, Some(material));
        let rows = store.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER);
        assert_eq!(rows.len(), 2);
        assert!(
            !store.contains(triangles),
            "replaced by a derived primitive"
        );
        assert_eq!(rows[1], lines, "lines stay, after the derived triangles");
        let derived = store.get_row(rows[0]).unwrap();
        assert_eq!(derived.material, Some(material));
        assert_eq!(derived.indices.unwrap().values.len(), 6);

        store.undo();
        assert!(store.get(Mesh::POLYGONS, mesh).unwrap().is_none());
        assert_eq!(
            store.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER),
            [triangles, lines]
        );
    }
}
