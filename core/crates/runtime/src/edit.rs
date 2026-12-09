//! Edit mode: editing one node's mesh in its polygon form, or a light's or camera's values with
//! handles in the viewport ([`ValueEdit`]).
//!
//! Entering edit mode promotes the active node's mesh if it has no polygon form yet (an undo
//! step); the mode itself is session state ([`EditMode`]), like node selection. Element selection
//! lives in the polygon form (ADR-0013), so it undoes with the edits it led to. Every change to a
//! polygon form goes through [`modify`], which stores an edited copy and, for geometry changes,
//! recomputes the affected normals and re-derives the mesh's primitives in the same transaction.
//!
//! Keys follow Blender, plus the macOS conventions: Tab toggles edit mode; 1, 2 and 3 pick point,
//! edge or face selection; A or Cmd+A selects all, Alt+A or Cmd+Shift+A selects none; X,
//! Backspace, Cmd+Backspace or Delete deletes the selected elements of the current domain; E
//! extrudes the selection; I insets the selected faces (frontends let the mouse set the width);
//! Ctrl+R (Cmd+R on macOS) loop cuts (frontends let the mouse pick the edge); K or Cmd+K cuts with
//! the knife and bisect cuts along a drawn line (see [`crate::slice`]); M pops up the Merge menu
//! (at centre, collapse, by distance); Ctrl+X (Cmd+X on macOS) dissolves the selection.

use std::sync::Arc;

use mishmesh_document::{
    Derived, EditableMesh, Mesh, Node, Polygons, derive_mesh, derive_mesh_keeping, promote_mesh,
    refresh_mesh,
};
use mishmesh_mesh::polygon::SelectDomain;
use mishmesh_store::{Handle, Read, StoreError, Table, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, MenuInfo, Param, Registry};

/// The node whose mesh is in edit mode, and which elements clicks select. At most one row.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct EditMode {
    pub node: Option<Handle<Node>>,
    pub domain: SelectDomain,
}

/// The node whose light or camera edit mode shows handles for (range, cone angles, clipping
/// planes, field of view), dragged in the viewport. At most one row; session state.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct ValueEdit {
    pub node: Option<Handle<Node>>,
}

/// Whether a node has a light, a camera or a collider's or trigger's implicit shape, whose
/// values edit mode can change.
pub fn has_values(read: &impl Read, node: Handle<Node>) -> bool {
    read.get(Node::CAMERA, node).is_ok_and(|c| c.is_some())
        || mishmesh_document::light_of(read, node).is_some()
        || shape_of(read, node).is_some()
}

/// The implicit shape of a node's collider, or else of its trigger.
pub fn shape_of(read: &impl Read, node: Handle<Node>) -> Option<Handle<mishmesh_document::Shape>> {
    use mishmesh_document::{Collider, Trigger};
    let collider = read
        .has_table::<Collider>()
        .then(|| read.rows_by(Collider::NODE, node).next())
        .flatten()
        .and_then(|row| read.get(Collider::SHAPE, row).ok().copied().flatten());
    collider
        .or_else(|| {
            read.has_table::<Trigger>()
                .then(|| read.rows_by(Trigger::NODE, node).next())
                .flatten()
                .and_then(|row| read.get(Trigger::SHAPE, row).ok().copied().flatten())
        })
        .filter(|&shape| read.contains(shape))
}

/// The node whose light or camera is being edited, if it still has one.
pub fn value_edit(read: &impl Read) -> Option<Handle<Node>> {
    if !read.has_table::<ValueEdit>() {
        return None;
    }
    let row = read.rows::<ValueEdit>().next()?;
    read.get(ValueEdit::NODE, row)
        .ok()
        .copied()
        .flatten()
        .filter(|&node| read.contains(node) && has_values(read, node))
}

/// Edit mode as commands and frontends see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditState {
    pub node: Handle<Node>,
    pub mesh: Handle<Mesh>,
    pub domain: SelectDomain,
}

/// The current edit mode, if its node still exists and its mesh still has a polygon form.
pub fn current(read: &impl Read) -> Option<EditState> {
    let row = read.rows::<EditMode>().next()?;
    let EditMode { node, domain } = read.get_row(row).ok()?;
    let node = node?;
    let mesh = (*read.get(Node::MESH, node).ok()?)?;
    read.get(Mesh::POLYGONS, mesh).ok()?.as_ref()?;
    Some(EditState { node, mesh, domain })
}

/// The polygon form of `mesh`.
pub fn editable(read: &impl Read, mesh: Handle<Mesh>) -> Option<Arc<EditableMesh>> {
    Some(read.get(Mesh::POLYGONS, mesh).ok()?.as_ref()?.0.clone())
}

/// What an edit changed, beyond what [`modify`] stores.
#[derive(Clone, Debug, Default)]
pub struct Edited {
    /// Points that moved or whose faces changed; their normals are recomputed.
    pub moved: Vec<u32>,
    /// Faces, edges or points were added or removed, or positions changed: derive again.
    pub geometry: bool,
}

/// Edits `mesh`'s polygon form: `edit` changes a copy and says what it changed; the copy is
/// stored, affected normals are recomputed and the primitives derived again as needed.
pub fn modify<R>(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    edit: impl FnOnce(&mut EditableMesh) -> (R, Edited),
) -> Result<Option<R>, StoreError> {
    let Some(Polygons(shared)) = tx.get(Mesh::POLYGONS, mesh)?.clone() else {
        return Ok(None);
    };
    let mut editable = Arc::unwrap_or_clone(shared);
    let (result, edited) = edit(&mut editable);
    if !edited.moved.is_empty() {
        editable.form.recompute_normals(&edited.moved);
    }
    tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
    if edited.geometry || !edited.moved.is_empty() {
        derive_mesh(tx, mesh)?;
    }
    Ok(Some(result))
}

/// [`modify`] for one dab of a stroke, which moves points or paints point values but keeps the
/// topology: the primitives `derived` made last time are updated in place (only the attributes
/// in `names`), which is much quicker than deriving them again, and derived anew otherwise.
pub fn modify_stroke<R>(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    derived: &mut Option<Derived>,
    names: &[&str],
    edit: impl FnOnce(&mut EditableMesh) -> (R, Edited),
) -> Result<Option<R>, StoreError> {
    let Some(Polygons(shared)) = tx.get(Mesh::POLYGONS, mesh)?.clone() else {
        return Ok(None);
    };
    let mut editable = Arc::unwrap_or_clone(shared);
    let (result, edited) = edit(&mut editable);
    if !edited.moved.is_empty() {
        editable.form.recompute_normals(&edited.moved);
    }
    tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
    let refreshed = match derived.as_ref().filter(|d| d.mesh == mesh) {
        Some(previous) => refresh_mesh(tx, previous, names)?,
        None => false,
    };
    if !refreshed {
        *derived = derive_mesh_keeping(tx, mesh)?;
    }
    Ok(Some(result))
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(ToggleEditMode);
    let domains: [(
        SelectDomain,
        &'static str,
        &'static str,
        &'static [&'static str],
    ); 3] = [
        (
            SelectDomain::Point,
            "mesh.select_points",
            "Point Select",
            &["1"],
        ),
        (
            SelectDomain::Edge,
            "mesh.select_edges",
            "Edge Select",
            &["2"],
        ),
        (
            SelectDomain::Face,
            "mesh.select_faces",
            "Face Select",
            &["3"],
        ),
    ];
    for (domain, id, label, shortcuts) in domains {
        registry.register(SetSelectDomain {
            domain,
            info: CommandInfo {
                id,
                label,
                menu: Some("Mesh"),
                shortcuts,
            },
        });
    }
    registry.register(SelectAll { select: true });
    registry.register(SelectAll { select: false });
    registry.register(SelectArea { paint: false });
    registry.register(SelectArea { paint: true });
    registry.register(DeleteElements);
    registry.register(Extrude);
    registry.register(Inset);
    registry.register(LoopCut);
    crate::slice::register(registry);
    registry.register_menu(MenuInfo {
        path: "Mesh/Merge",
        shortcuts: &["M"],
    });
    for kind in [MergeKind::Center, MergeKind::Collapse, MergeKind::Distance] {
        registry.register(Merge(kind));
    }
    registry.register(Dissolve);
}

/// Enters edit mode on the active node's mesh (promoting it first if needed), or leaves it.
struct ToggleEditMode;

impl Command for ToggleEditMode {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.edit",
            label: "Edit Mode",
            menu: Some("Mesh"),
            shortcuts: &["Tab"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
            || context.value_edit.is_some()
            || context.active_mesh.is_some()
            || context.active_has_values
    }

    fn checked(&self, context: &Context) -> Option<bool> {
        Some(context.edit.is_some() || context.value_edit.is_some())
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let rows: Vec<Handle<EditMode>> = tx.rows().collect();
        let values: Vec<Handle<ValueEdit>> = tx.rows().collect();
        if !rows.is_empty() || !values.is_empty() {
            // An edited morph target goes back into its deltas first; brushes end.
            crate::morph::stop_editing(tx)?;
            crate::brush::clear(tx);
            for row in rows {
                tx.delete(row)?;
            }
            for row in values {
                tx.delete(row)?;
            }
            return Ok(());
        }
        enter(tx, context)
    }
}

/// Enters edit mode on the active node: its mesh's polygon form (promoting it first), or the
/// values of its light, camera or collider shape.
pub(crate) fn enter(tx: &mut Transaction<'_>, context: &Context) -> Result<(), CommandError> {
    let node = context
        .active()
        .ok_or(CommandError::Disabled("mesh.edit"))?;
    // A light or a camera without a mesh: its values get handles.
    if context.active_mesh.is_none() && has_values(tx, node) {
        tx.insert_row(ValueEdit { node: Some(node) });
        return Ok(());
    }
    let mesh = (*tx.get(Node::MESH, node)?)
        .ok_or_else(|| CommandError::InvalidArguments("the active node has no mesh".into()))?;
    promote_mesh(tx, mesh)?;
    if tx.get(Mesh::POLYGONS, mesh)?.is_none() {
        return Err(CommandError::InvalidArguments(
            "the mesh has no triangles to edit".into(),
        ));
    }
    tx.insert_row(EditMode {
        node: Some(node),
        domain: SelectDomain::Point,
    });
    Ok(())
}

/// Picks which elements clicks select.
struct SetSelectDomain {
    domain: SelectDomain,
    info: CommandInfo,
}

impl Command for SetSelectDomain {
    fn info(&self) -> CommandInfo {
        self.info
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn checked(&self, context: &Context) -> Option<bool> {
        Some(context.edit.is_some_and(|edit| edit.domain == self.domain))
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        for row in tx.rows::<EditMode>().collect::<Vec<_>>() {
            tx.set(EditMode::DOMAIN, row, self.domain)?;
        }
        Ok(())
    }
}

/// Box and paint selection (ADR-0051): tools in the viewport, which starts them from these
/// commands' keys and menu items. Run on their own (from a script), they fail.
struct SelectArea {
    paint: bool,
}

impl Command for SelectArea {
    fn info(&self) -> CommandInfo {
        if self.paint {
            CommandInfo {
                id: "mesh.select_paint",
                label: "Paint Select",
                menu: Some("Mesh"),
                // Blender's C (circle select).
                shortcuts: &["C"],
            }
        } else {
            CommandInfo {
                id: "mesh.select_box",
                label: "Box Select",
                menu: Some("Mesh"),
                // Blender's B; Option-dragging draws a box too.
                shortcuts: &["B"],
            }
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        _tx: &mut Transaction<'_>,
        _context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        Err(CommandError::InvalidArguments(format!(
            "{} is a tool in the viewport: press its key there",
            self.info().label
        )))
    }
}

/// Selects every element of the edited mesh, or none.
struct SelectAll {
    select: bool,
}

impl Command for SelectAll {
    fn info(&self) -> CommandInfo {
        if self.select {
            CommandInfo {
                id: "mesh.select_all",
                label: "Select All",
                menu: Some("Mesh"),
                shortcuts: &["A", "Ctrl+A"],
            }
        } else {
            CommandInfo {
                id: "mesh.select_none",
                label: "Select None",
                menu: Some("Mesh"),
                shortcuts: &["Alt+A", "Ctrl+Shift+A"],
            }
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        modify(tx, edit.mesh, |editable| {
            editable.form.select_all(self.select);
            ((), Edited::default())
        })?;
        Ok(())
    }
}

/// Deletes the selected elements of the current select domain, with the edges and faces built on
/// them (see [`mishmesh_mesh::polygon::PolygonMesh::delete_selected`]). Nothing selected, nothing
/// changes, not even an undo step.
struct DeleteElements;

impl Command for DeleteElements {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.delete",
            label: "Delete",
            menu: Some("Mesh"),
            // The same keys as node deletion, which stands aside in edit mode.
            shortcuts: &["X", "Backspace", "Ctrl+Backspace", "Del"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        if !editable(tx, edit.mesh).is_some_and(|e| e.form.has_selected(edit.domain)) {
            return Ok(());
        }
        modify(tx, edit.mesh, |editable| {
            let rim = editable
                .form
                .delete_selected(edit.domain)
                .unwrap_or_default();
            (
                (),
                Edited {
                    moved: rim,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Extrudes the selection, leaving the copy selected (see
/// [`mishmesh_mesh::polygon::PolygonMesh::extrude_selected`]). Args: `{"offset": [x, y, z]}`
/// moves the copy that far in the mesh's space (default: in place, for a frontend to move it
/// interactively). Nothing to extrude, nothing changes.
struct Extrude;

impl Command for Extrude {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.extrude",
            label: "Extrude",
            menu: Some("Mesh"),
            shortcuts: &["E"],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::vector("offset", "Offset")] }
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
        let offset = match args.get("offset") {
            None | Some(Value::Null) => [0.0; 3],
            Some(_) => crate::command::floats_arg::<3>(args, "offset")?.unwrap_or([0.0; 3]),
        };
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        // Extrude on a scratch copy first, so nothing to extrude stores nothing.
        let mut form = editable.form.clone();
        let Some(touched) = form.extrude_selected() else {
            return Ok(());
        };
        if offset != [0.0; 3] {
            for point in form.selected_points() {
                let at = form.position(point);
                form.set_position(point, [0, 1, 2].map(|i| at[i] + offset[i]));
            }
        }
        modify(tx, edit.mesh, |editable| {
            editable.form = form;
            (
                (),
                Edited {
                    moved: touched,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Insets the selected faces as one region, leaving the inner faces selected. Args:
/// `{"width": <number>}` (default 0, for a frontend to widen interactively by moving the inner
/// rim along [`mishmesh_mesh::polygon::PolygonMesh::inset_offsets`]). No selected faces, nothing
/// changes.
struct Inset;

impl Command for Inset {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.inset",
            label: "Inset",
            menu: Some("Mesh"),
            shortcuts: &["I"],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::length("width", "Width", 0.0)] }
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
        let width =
            match args.get("width") {
                None => 0.0,
                Some(width) => width.as_f64().filter(|w| w.is_finite()).ok_or_else(|| {
                    CommandError::InvalidArguments("width must be a number".into())
                })? as f32,
            };
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let mut form = editable.form.clone();
        let Some(mut touched) = form.inset_selected() else {
            return Ok(());
        };
        if width != 0.0 {
            for (point, offset) in form.inset_offsets() {
                let at = form.position(point);
                form.set_position(point, [0, 1, 2].map(|i| at[i] + offset[i] * width));
                touched.push(point);
            }
        }
        modify(tx, edit.mesh, |editable| {
            editable.form = form;
            (
                (),
                Edited {
                    moved: touched,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Cuts evenly spaced edge loops across the ring of quads through an edge, selecting them. Args:
/// `{"edge": <edge id>, "cuts": <count, default 1>}`. A frontend picks the edge under the mouse.
struct LoopCut;

impl Command for LoopCut {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.loop_cut",
            label: "Loop Cut",
            menu: Some("Mesh"),
            shortcuts: &["Ctrl+R"],
        }
    }

    fn params(&self) -> &'static [Param] {
        const { &[Param::count("cuts", "Cuts", 1, 1, 100)] }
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
        let number = |key: &str| {
            args.get(key)
                .map(|v| {
                    v.as_u64()
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or_else(|| {
                            CommandError::InvalidArguments(format!("{key} must be a count"))
                        })
                })
                .transpose()
        };
        let edge = number("edge")?
            .ok_or_else(|| CommandError::InvalidArguments("loop cut needs an edge".into()))?;
        let cuts = number("cuts")?.unwrap_or(1).clamp(1, 100);
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let mut form = editable.form.clone();
        if !form.is_edge(edge) {
            return Err(CommandError::InvalidArguments(format!("no edge {edge}")));
        }
        let Some(new) = form.loop_cut(edge, cuts) else {
            return Ok(());
        };
        modify(tx, edit.mesh, |editable| {
            editable.form = form;
            (
                (),
                Edited {
                    moved: new,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum MergeKind {
    Center,
    Collapse,
    Distance,
}

/// Merges the selected points (see [`mishmesh_mesh::polygon::PolygonMesh::merge_at_center`] and
/// its siblings), selecting what they merged into. By distance takes `{"distance": <number>}`
/// (default 0.0001). Nothing to merge, nothing changes.
struct Merge(MergeKind);

/// Merge by distance's default reach, Blender's.
const MERGE_DISTANCE: f64 = 1e-4;

impl Command for Merge {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            MergeKind::Center => ("mesh.merge_center", "Merge at Center"),
            MergeKind::Collapse => ("mesh.merge_collapse", "Collapse"),
            MergeKind::Distance => ("mesh.merge_distance", "Merge by Distance"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Mesh/Merge"),
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        match self.0 {
            MergeKind::Distance => {
                const { &[Param::length("distance", "Distance", MERGE_DISTANCE)] }
            }
            MergeKind::Center | MergeKind::Collapse => &[],
        }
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
        let distance = match args.get("distance") {
            None => MERGE_DISTANCE,
            Some(d) => d
                .as_f64()
                .filter(|d| d.is_finite() && *d >= 0.0)
                .ok_or_else(|| {
                    CommandError::InvalidArguments("distance must be a number ≥ 0".into())
                })?,
        };
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let mut form = editable.form.clone();
        let merged = match self.0 {
            MergeKind::Center => form.merge_at_center(),
            MergeKind::Collapse => form.merge_collapse(),
            MergeKind::Distance => form.merge_by_distance(distance as f32),
        };
        let Some(touched) = merged else {
            return Ok(());
        };
        modify(tx, edit.mesh, |editable| {
            editable.form = form;
            (
                (),
                Edited {
                    moved: touched,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// Dissolves the selected elements of the current select domain, joining the faces around them
/// (see [`mishmesh_mesh::polygon::PolygonMesh::dissolve_selected`]). Nothing to dissolve, nothing
/// changes.
struct Dissolve;

impl Command for Dissolve {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.dissolve",
            label: "Dissolve",
            menu: Some("Mesh"),
            shortcuts: &["Ctrl+X"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let mut form = editable.form.clone();
        let Some(touched) = form.dissolve_selected(edit.domain) else {
            return Ok(());
        };
        modify(tx, edit.mesh, |editable| {
            editable.form = form;
            (
                (),
                Edited {
                    moved: touched,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}
