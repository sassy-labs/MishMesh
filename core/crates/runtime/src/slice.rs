//! Slicing the edited mesh: the knife (`mesh.knife`, K or Cmd+K) and bisect (`mesh.bisect`), as
//! in Blender (see [`mishmesh_mesh::polygon::PolygonMesh::knife`] and
//! [`mishmesh_mesh::polygon::PolygonMesh::bisect`]). Frontends draw the path or the line
//! interactively and run the command once with the result; positions and directions are in the
//! mesh's own space.
//!
//! - `mesh.knife`: `{"path": [<cut point>, …], "eye": [x, y, z]?, "direction": [x, y, z]?}`.
//!   A cut point is `{"point": id}`, `{"edge": id, "t": 0..1}` (from the edge's first point) or
//!   `{"face": id, "at": [x, y, z]}` (snapped to the face's points and edges when within a
//!   hair). Between path points the cut runs in the plane through both and `eye`, or along
//!   `direction` (orthographic views); with neither, across the surface.
//! - `mesh.bisect`: `{"point": [x, y, z], "normal": [x, y, z], "clear_inner": bool?,
//!   "clear_outer": bool?}` cuts the selected faces with the plane, removing what lies behind it
//!   (inner) or in front (outer) if asked.
//!
//! Both select the cut's edges. A cut that changes nothing stores nothing, not even an undo step.

use glam::Vec3;
use mishmesh_mesh::polygon::{BisectClear, CutPoint, KnifeView};
use mishmesh_store::Transaction;
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Param, Registry, floats_arg};
use crate::edit::{Edited, editable, modify};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Knife);
    registry.register(Bisect);
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidArguments(message.into())
}

/// A required `[x, y, z]` argument.
fn vector(args: &Value, name: &str) -> Result<Vec3, CommandError> {
    let v = floats_arg::<3>(args, name)?.ok_or_else(|| invalid(format!("`{name}` is needed")))?;
    let v = Vec3::from(v);
    if v.is_finite() {
        Ok(v)
    } else {
        Err(invalid(format!("`{name}` must be finite")))
    }
}

/// Reads one knife path point (see the module docs).
fn cut_point(
    form: &mishmesh_mesh::polygon::PolygonMesh,
    value: &Value,
) -> Result<CutPoint, CommandError> {
    let id = |key: &str| {
        value
            .get(key)
            .map(|v| {
                v.as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| invalid(format!("`{key}` must be an id")))
            })
            .transpose()
    };
    let point = if let Some(p) = id("point")? {
        CutPoint::Point(p)
    } else if let Some(e) = id("edge")? {
        let t = value
            .get("t")
            .and_then(Value::as_f64)
            .filter(|t| (0.0..=1.0).contains(t))
            .ok_or_else(|| invalid("an edge point's `t` must be 0 to 1"))?;
        if !form.is_edge(e) {
            return Err(invalid(format!("no edge {e}")));
        }
        CutPoint::Edge(e, t as f32)
    } else if let Some(f) = id("face")? {
        if !form.is_face(f) {
            return Err(invalid(format!("no face {f}")));
        }
        form.snap_cut_point(f, vector(value, "at")?)
    } else {
        return Err(invalid("a path point needs a `point`, `edge` or `face`"));
    };
    if form.is_cut_point(point) {
        Ok(point)
    } else {
        Err(invalid(format!("no such element: {value}")))
    }
}

/// Cuts the edited mesh along a path of points on its surface (see the module docs).
struct Knife;

impl Command for Knife {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.knife",
            label: "Knife",
            menu: Some("Mesh"),
            // Blender's K; Ctrl+K becomes Cmd+K on macOS.
            shortcuts: &["K", "Ctrl+K"],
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
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let path = args
            .get("path")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("the knife needs a `path` of points"))?
            .iter()
            .map(|value| cut_point(&editable.form, value))
            .collect::<Result<Vec<_>, _>>()?;
        let view = if args.get("eye").is_some() {
            KnifeView::Eye(vector(args, "eye")?)
        } else if args.get("direction").is_some() {
            KnifeView::Direction(vector(args, "direction")?)
        } else {
            KnifeView::Surface
        };
        let mut form = editable.form.clone();
        let Some(touched) = form.knife(&path, view) else {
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

/// Cuts the selected faces with a plane (see the module docs).
struct Bisect;

impl Command for Bisect {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.bisect",
            label: "Bisect",
            menu: Some("Mesh"),
            // Blender has no key for it either: it's a tool you draw a line with.
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        // Adjust Last Operation's, as Blender's bisect panel: the plane comes from the drag.
        const {
            &[
                Param::toggle("clear_inner", "Clear Inner", false),
                Param::toggle("clear_outer", "Clear Outer", false),
            ]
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
        let point = vector(args, "point")?;
        let normal = vector(args, "normal")?;
        if normal.length_squared() < 1e-12 {
            return Err(invalid("`normal` must not be zero"));
        }
        let flag = |key: &str| match args.get(key) {
            None => Ok(false),
            Some(v) => v
                .as_bool()
                .ok_or_else(|| invalid(format!("`{key}` must be true or false"))),
        };
        let clear = BisectClear {
            inner: flag("clear_inner")?,
            outer: flag("clear_outer")?,
        };
        let Some(editable) = editable(tx, edit.mesh) else {
            return Ok(());
        };
        let mut form = editable.form.clone();
        let Some(touched) = form.bisect(point, normal, clear) else {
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
