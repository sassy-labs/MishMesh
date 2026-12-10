use std::collections::HashSet;

use mishmesh_document::{Asset, Mesh, Node, Primitive, Scene, SceneRoot};
use mishmesh_gltf::{GltfFiles, ImportError};
use mishmesh_store::{
    ColumnMask, CursorId, CursorRead, Handle, Read, Revision, RowRef, Store, TableId, Transaction,
};
use serde_json::Value;

use crate::anim;
use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::edit::{self, EditMode, EditState, Edited};
use crate::selection::{self, SelectMode};
use crate::session::{OutlinerKind, OutlinerRow, SelectedNode};
use mishmesh_document::{EditableMesh, derive_mesh};
use mishmesh_mesh::polygon::SelectOp;
use std::sync::Arc;

/// What changed since the last [`Document::update`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Anything in the document itself (saved, undoable data).
    pub document: bool,
    /// The outliner rows were rebuilt.
    pub outliner: bool,
    pub selection: bool,
    /// What's shown changed without the document changing (another frame or animation, another
    /// material variant): redraw.
    pub pose: bool,
    /// An edit deleted objects that the document's `KHR_interactivity` graphs may name by index,
    /// so they may now name others (ADR-0019): warn. Undo and redo don't count.
    pub interactivity: bool,
}

/// Tables of the objects interactivity graphs name by index: deleting one shifts the indices of
/// those after it in the saved file.
const GRAPH_TABLES: &[&str] = &["Node", "Material", "Mesh", "Light", "Camera", "Animation"];

/// An open document: the store with the document and session tables, the command registry, and
/// the view models frontends read. Frontends call [`Document::update`] after changing it (or on
/// a timer) and refresh what the returned [`Changes`] name.
pub struct Document {
    store: Store,
    commands: Registry,
    cursor: CursorId,
    /// The tables and columns the outliner reads; other edits (transforms) leave it alone.
    outliner_tables: Vec<(TableId, ColumnMask)>,
    /// Session tables whose changes count as selection changes: node selection, edit mode.
    selection_tables: [TableId; 2],
    /// Tables the animation pose depends on: playback state and animation data.
    pose_inputs: [TableId; 5],
    /// Derived tables `maintain` writes itself: outliner rows, the pose.
    ignored: [TableId; 3],
    /// Temporary pose changes and the shown material variant: they change what's shown, not the
    /// document.
    pose_override: TableId,
    shown_variant: TableId,
    /// The scene the editor shows: viewing state that changes what's drawn and the outliner.
    viewed_scene: TableId,
    modified: bool,
    /// Open interactions: only the outermost opens and closes the undo group.
    interactions: u32,
    /// The open interaction's brush stroke: the primitives its dabs update in place, and whether
    /// it moved points (so its quads are triangulated again once it ends).
    stroke: Option<(mishmesh_document::Derived, bool)>,
    /// Changes [`Document::maintain`] saw that [`Document::update`] hasn't reported yet.
    unreported: Changes,
    /// Where commands add new objects (frontends set it to the active view's orbit target).
    placement: [f32; 3],
    /// The active view, which cameras are made from (frontends set it with the placement).
    view: Option<crate::command::ViewPose>,
    /// The running physics simulation, if any (ADR-0029), and the table its poses go in.
    simulation: Option<Box<crate::physics::Simulation>>,
    physics_pose: TableId,
    /// The last command with parameters that ran, for Adjust Last Operation (ADR-0049).
    last: Option<Remembered>,
    /// The undo serial when the outermost interaction began, so a modal tool that changed
    /// nothing isn't remembered.
    interaction_serial: u64,
}

/// The last operation, as frontends show it for adjusting (ADR-0049).
#[derive(Clone, Debug, PartialEq)]
pub struct LastOperation {
    pub id: &'static str,
    pub label: &'static str,
    /// The arguments it ran with.
    pub args: Value,
    pub params: &'static [crate::command::Param],
}

/// A run worth adjusting, and what has to be unchanged for adjusting it to make sense.
#[derive(Clone, Debug)]
struct Remembered {
    operation: LastOperation,
    /// The store's undo serial right after it: any other undoable change since ends it.
    undo_serial: u64,
    /// The selection and edit mode it ran with, which aren't undoable themselves.
    selection: Vec<Handle<Node>>,
    edit: Option<EditState>,
    placement: [f32; 3],
    view: Option<crate::command::ViewPose>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// An empty document with one scene.
    pub fn new() -> Self {
        let mut store = Self::new_store();
        let mut tx = store.begin("New document");
        let scene = tx.insert_row(Scene {
            name: Some("Scene".to_owned()),
            ..Scene::default()
        });
        tx.insert_row(Asset {
            default_scene: Some(scene),
            ..Asset::default()
        });
        tx.commit();
        Self::from_store(store)
    }

    /// Opens a `.gltf` or `.glb` file; `resolve` loads the files it references.
    pub fn open(
        bytes: &[u8],
        resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Self, ImportError> {
        let mut store = Self::new_store();
        mishmesh_gltf::import(bytes, resolve, &mut store)?;
        Ok(Self::from_store(store))
    }

    fn new_store() -> Store {
        let mut store = Store::new();
        mishmesh_document::register(&mut store);
        store.register::<SelectedNode>();
        store.register::<EditMode>();
        store.register::<edit::ValueEdit>();
        store.register::<crate::morph::MorphEdit>();
        store.register::<crate::brush::BrushState>();
        store.register::<crate::proportional::ProportionalState>();
        store.register::<crate::physics::PhysicsPose>();
        store.register::<OutlinerRow>();
        store.register::<anim::Playback>();
        store.register::<anim::NodePose>();
        store.register::<anim::PropertyPose>();
        store.register::<anim::PoseOverride>();
        store.register::<crate::variants::ShownVariant>();
        store.cascade_delete(crate::variants::ShownVariant::VARIANT);
        store.register::<crate::scenes::ViewedScene>();
        store.cascade_delete(crate::scenes::ViewedScene::SCENE);
        store.cascade_delete(SelectedNode::NODE);
        store.cascade_delete(anim::NodePose::NODE);
        store.cascade_delete(anim::PoseOverride::NODE);
        store
    }

    fn from_store(mut store: Store) -> Self {
        store.clear_undo();
        // Every table, those Python defines later included; `maintain` sorts the changes out.
        let cursor = store.open_cursor(None);
        let mut commands = Registry::default();
        crate::commands::register(&mut commands);
        edit::register(&mut commands);
        crate::reflect::register(&mut commands);
        crate::inspector::register(&mut commands);
        crate::extensions::register(&mut commands);
        crate::cleanup::register(&mut commands);
        crate::attributes::register(&mut commands);
        anim::register(&mut commands);
        crate::sheet::register(&mut commands);
        crate::transfer::register(&mut commands);
        crate::occlusion::register(&mut commands);
        crate::physics::register(&mut commands);
        crate::variants::register(&mut commands);
        crate::scenes::register(&mut commands);
        crate::drop::register(&mut commands);
        crate::duplicate::register(&mut commands);
        crate::clipboard::register(&mut commands);
        crate::import::register(&mut commands);
        crate::restructure::register(&mut commands);
        crate::parenting::register(&mut commands);
        crate::transforms::register(&mut commands);
        crate::cameras::register(&mut commands);
        crate::keyframes::register(&mut commands);
        crate::retarget::register(&mut commands);
        crate::uv::register(&mut commands);
        crate::bake::register(&mut commands);
        crate::images::register(&mut commands);
        crate::modeling::register(&mut commands);
        crate::transform_by::register(&mut commands);
        crate::fitting::register(&mut commands);
        crate::morph::register(&mut commands);
        crate::brush::register(&mut commands);
        crate::proportional::register(&mut commands);
        crate::skinning::register(&mut commands);
        let mut document = Self {
            outliner_tables: vec![
                (
                    store.table_id::<Node>(),
                    [
                        Node::NAME.index(),
                        Node::PARENT.index(),
                        Node::ORDER.index(),
                        Node::MESH.index(),
                        Node::CAMERA.index(),
                        Node::SKIN.index(),
                    ]
                    .into_iter()
                    .fold(0, |mask, column| mask | 1 << column),
                ),
                (store.table_id::<Scene>(), ColumnMask::MAX),
                (store.table_id::<SceneRoot>(), ColumnMask::MAX),
                // Component rows: their names and users, and the default scene.
                (
                    store.table_id::<mishmesh_document::Asset>(),
                    ColumnMask::MAX,
                ),
                (store.table_id::<mishmesh_document::Mesh>(), ColumnMask::MAX),
                (
                    store.table_id::<mishmesh_document::Light>(),
                    ColumnMask::MAX,
                ),
                (
                    store.table_id::<mishmesh_document::NodeLight>(),
                    ColumnMask::MAX,
                ),
                (
                    store.table_id::<mishmesh_document::Camera>(),
                    ColumnMask::MAX,
                ),
                (store.table_id::<mishmesh_document::Skin>(), ColumnMask::MAX),
            ],
            selection_tables: [
                store.table_id::<SelectedNode>(),
                store.table_id::<EditMode>(),
            ],
            pose_inputs: [
                store.table_id::<anim::Playback>(),
                store.table_id::<mishmesh_document::Animation>(),
                store.table_id::<mishmesh_document::AnimationSampler>(),
                store.table_id::<mishmesh_document::AnimationChannel>(),
                store.table_id::<mishmesh_document::ChannelPointer>(),
            ],
            ignored: [
                store.table_id::<OutlinerRow>(),
                store.table_id::<anim::NodePose>(),
                store.table_id::<anim::PropertyPose>(),
            ],
            pose_override: store.table_id::<anim::PoseOverride>(),
            physics_pose: store.table_id::<crate::physics::PhysicsPose>(),
            simulation: None,
            last: None,
            interaction_serial: 0,
            shown_variant: store.table_id::<crate::variants::ShownVariant>(),
            viewed_scene: store.table_id::<crate::scenes::ViewedScene>(),
            store,
            commands,
            cursor,
            modified: false,
            interactions: 0,
            stroke: None,
            unreported: Changes::default(),
            placement: [0.0; 3],
            view: None,
        };
        document.rebuild_outliner();
        document
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn revision(&self) -> Revision {
        self.store.revision()
    }

    /// Whether the document changed since it was opened or [`Document::mark_saved`].
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    pub fn mark_saved(&mut self) {
        self.modified = false;
    }

    pub fn export_glb(&self) -> Vec<u8> {
        mishmesh_gltf::export_glb(&self.store)
    }

    pub fn export_gltf(&self, bin_uri: &str) -> GltfFiles {
        mishmesh_gltf::export_gltf(&self.store, bin_uri)
    }

    pub fn export_glb_with(&self, options: &mishmesh_gltf::ExportOptions) -> Vec<u8> {
        mishmesh_gltf::export_glb_with(&self.store, options)
    }

    pub fn export_gltf_with(
        &self,
        bin_uri: &str,
        options: &mishmesh_gltf::ExportOptions,
    ) -> GltfFiles {
        mishmesh_gltf::export_gltf_with(&self.store, bin_uri, options)
    }

    // --- Commands ---------------------------------------------------------------------------

    pub fn commands(&self) -> impl Iterator<Item = CommandInfo> + '_ {
        self.commands.iter().map(|command| command.info())
    }

    /// Submenus with shortcuts that pop them up.
    pub fn menus(&self) -> impl Iterator<Item = crate::command::MenuInfo> + '_ {
        self.commands.menus()
    }

    /// Defines a table at run time (an extension's, ADR-0015), or extends one defined before
    /// (opened from a file, say). Not undoable: the table stays, empty, if its rows are undone.
    pub fn define_table(
        &mut self,
        spec: &mishmesh_store::TableSpec,
    ) -> Result<TableId, CommandError> {
        self.store
            .define_table(spec)
            .map_err(|e| CommandError::InvalidArguments(e.to_string()))
    }

    /// Adds a command at run time (an extension's). It may replace an earlier added command with
    /// the same id, but not a built-in one.
    pub fn add_command(&mut self, command: impl Command) -> Result<(), CommandError> {
        self.commands.add(command)
    }

    pub fn can_run(&self, id: &str) -> bool {
        self.commands
            .get(id)
            .is_some_and(|command| command.poll(&self.context()))
    }

    /// Whether a mode or toggle command is on now; `None` for ordinary or unknown commands.
    pub fn checked(&self, id: &str) -> Option<bool> {
        self.commands.get(id)?.checked(&self.context())
    }

    /// Runs a command as one transaction (one undo step, or part of the open interaction).
    pub fn run(&mut self, id: &str, args: &Value) -> Result<(), CommandError> {
        let command = self
            .commands
            .get(id)
            .ok_or_else(|| CommandError::UnknownCommand(id.to_owned()))?;
        let context = self.context();
        let info = command.info();
        if !command.poll(&context) {
            return Err(CommandError::Disabled(info.id));
        }
        let mut tx = self.store.begin(info.label);
        command.run(&mut tx, &context, args)?;
        tx.commit();
        if !command.params().is_empty() {
            self.remember(info, command.params(), args.clone(), context);
        }
        Ok(())
    }

    fn remember(
        &mut self,
        info: crate::command::CommandInfo,
        params: &'static [crate::command::Param],
        args: Value,
        context: Context,
    ) {
        self.last = Some(Remembered {
            operation: LastOperation {
                id: info.id,
                label: info.label,
                args,
                params,
            },
            undo_serial: self.store.undo_serial(),
            // As the command left them.
            selection: selection::selected(&self.store),
            edit: edit::current(&self.store),
            placement: context.placement,
            view: context.view,
        });
    }

    /// The parameters command `id` offers fields for (ADR-0049); empty for unknown commands.
    pub fn command_params(&self, id: &str) -> &'static [crate::command::Param] {
        self.commands
            .get(id)
            .map_or(&[], |command| command.params())
    }

    /// The last operation, if it can still be adjusted: a command with parameters whose undo
    /// step is still the last one, with the same selection, and no interaction open (ADR-0049).
    pub fn last_operation(&self) -> Option<&LastOperation> {
        let last = self.last.as_ref()?;
        let still = self.interactions == 0
            && last.undo_serial == self.store.undo_serial()
            && last.selection == selection::selected(&self.store)
            && last.edit == edit::current(&self.store);
        still.then_some(&last.operation)
    }

    /// Records a modal tool's result as the last operation, as if command `id` had run with
    /// `args` (ADR-0049): after the tool's interaction ends, so adjusting it undoes the whole
    /// interaction and runs `id` once. The tool's interaction should have started from the same
    /// selection. Does nothing for a command without parameters, or if the interaction recorded
    /// no change.
    pub fn remember_operation(&mut self, id: &str, args: &Value) {
        let Some(command) = self.commands.get(id) else {
            return;
        };
        // Nothing recorded since the interaction began: there's no step to adjust.
        if command.params().is_empty() || self.store.undo_serial() == self.interaction_serial {
            return;
        }
        let context = self.context();
        self.remember(command.info(), command.params(), args.clone(), context);
    }

    /// Adjust Last Operation (ADR-0049): undoes the last operation and runs it again with `args`
    /// over the ones it had (so arguments without a field, such as a loop cut's edge, stay), from
    /// the same placement and view, as one undo step. If the new run fails the old result comes
    /// back and the error is returned.
    pub fn adjust_last(&mut self, args: &Value) -> Result<(), CommandError> {
        let Some(operation) = self.last_operation().cloned() else {
            return Err(CommandError::InvalidArguments(
                "there's no last operation to adjust".into(),
            ));
        };
        let remembered = self.last.clone().expect("checked above");
        let mut merged = operation.args.clone();
        match (&mut merged, args) {
            (Value::Object(merged), Value::Object(args)) => {
                for (key, value) in args {
                    merged.insert(key.clone(), value.clone());
                }
            }
            (merged, args) => *merged = args.clone(),
        }
        let (placement, view) = (self.placement, self.view);
        self.placement = remembered.placement;
        self.view = remembered.view;
        self.store.undo();
        let result = self.run(operation.id, &merged);
        self.placement = placement;
        self.view = view;
        if let Err(error) = result {
            self.store.redo();
            // Still the same step as before.
            self.last = Some(Remembered {
                undo_serial: self.store.undo_serial(),
                ..remembered
            });
            return Err(error);
        }
        Ok(())
    }

    fn context(&self) -> Context {
        Context {
            selection: selection::selected(&self.store),
            scene: crate::scenes::shown_scene(&self.store),
            edit: edit::current(&self.store),
            active_mesh: selection::selected(&self.store)
                .last()
                .and_then(|&node| *self.store.get(Node::MESH, node).ok()?),
            animations: self.store.count::<mishmesh_document::Animation>() > 0,
            placement: self.placement,
            view: self.view,
            value_edit: edit::value_edit(&self.store),
            active_has_values: selection::selected(&self.store)
                .last()
                .is_some_and(|&node| edit::has_values(&self.store, node)),
            brush: crate::brush::mode(&self.store),
            proportional: crate::proportional::state(&self.store).enabled,
        }
    }

    /// Whether the physics simulation is running (ADR-0029).
    pub fn physics_running(&self) -> bool {
        self.simulation.is_some()
    }

    /// Starts simulating the shown scene's rigid bodies from where they are (restarting if it
    /// runs). Frontends then call [`Document::step_physics`] as time passes.
    pub fn start_physics(&mut self) {
        self.stop_physics();
        self.simulation = Some(Box::new(crate::physics::Simulation::new(&self.store)));
    }

    /// Advances the simulation by `seconds` and shows where it moved the nodes. False if it
    /// isn't running.
    pub fn step_physics(&mut self, seconds: f32) -> bool {
        let Some(simulation) = self.simulation.as_mut() else {
            return false;
        };
        simulation.advance(seconds);
        let poses = simulation.poses();
        let mut tx = self.store.begin("Simulate");
        crate::physics::write_poses(&mut tx, &poses);
        tx.commit();
        true
    }

    /// Stops the simulation; the nodes show their own transforms again.
    pub fn stop_physics(&mut self) {
        self.simulation = None;
        if self.store.count::<crate::physics::PhysicsPose>() > 0 {
            let mut tx = self.store.begin("Stop Simulation");
            crate::physics::write_poses(&mut tx, &[]);
            tx.commit();
        }
    }

    /// Where commands add new objects, in world space.
    pub fn placement(&self) -> [f32; 3] {
        self.placement
    }

    /// Sets where commands add new objects: frontends pass the active view's orbit target.
    pub fn set_placement(&mut self, placement: [f32; 3]) {
        self.placement = placement;
    }

    /// Sets the active view, which Camera From View and Align Active Camera to View use.
    pub fn set_view(&mut self, view: Option<crate::command::ViewPose>) {
        self.view = view;
    }

    /// Runs `edit` as one transaction (one undo step). For core code and tools that work below
    /// the command level, such as importers and tests; frontends run commands instead.
    pub fn with_transaction<R>(
        &mut self,
        label: &str,
        edit: impl FnOnce(&mut Transaction<'_>) -> R,
    ) -> R {
        let mut tx = self.store.begin(label);
        let result = edit(&mut tx);
        tx.commit();
        result
    }

    /// Runs `edit` as one undo step if it succeeds, leaving the document as it was if it fails:
    /// for results computed off the model thread, such as a bake's.
    pub fn try_transaction<R, E>(
        &mut self,
        label: &str,
        edit: impl FnOnce(&mut Transaction<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        let mut tx = self.store.begin(label);
        match edit(&mut tx) {
            Ok(result) => {
                tx.commit();
                Ok(result)
            }
            Err(error) => {
                tx.rollback();
                Err(error)
            }
        }
    }

    /// Runs `look` on a transaction that's rolled back afterwards: for showing what the document
    /// would look like with a change, such as a preview scene, without changing it.
    pub fn with_scratch<R>(&mut self, look: impl FnOnce(&mut Transaction<'_>) -> R) -> R {
        let mut tx = self.store.begin("Scratch");
        let result = look(&mut tx);
        tx.rollback();
        result
    }

    // --- Undo and interactions --------------------------------------------------------------

    /// Undoes the last step. An open interaction is closed first.
    pub fn undo(&mut self) -> bool {
        self.interactions = 0;
        self.store.undo().is_some()
    }

    pub fn redo(&mut self) -> bool {
        self.interactions = 0;
        self.store.redo().is_some()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.store.undo_label()
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.store.redo_label()
    }

    /// Starts a continuous edit (a slider or gizmo drag): every command until
    /// [`Document::end_interaction`] commits on its own, so the UI updates live, but they undo
    /// as one step labelled `label`. Interactions nest (a script command running another): the
    /// outermost one makes the undo step and names it.
    pub fn begin_interaction(&mut self, label: &str) {
        if self.interactions == 0 {
            self.store.begin_undo_group(label);
            self.interaction_serial = self.store.undo_serial();
            self.stroke = None;
        }
        self.interactions += 1;
    }

    pub fn end_interaction(&mut self) {
        match self.interactions {
            0 => {}
            1 => {
                self.interactions = 0;
                if let Some((derived, true)) = self.stroke.take() {
                    let mut tx = self.store.begin("Stroke");
                    let _ = derive_mesh(&mut tx, derived.mesh);
                    tx.commit();
                }
                self.store.end_undo_group();
            }
            _ => self.interactions -= 1,
        }
    }

    /// Reverts the open interaction (Esc during a drag). A nested one can't be reverted on its
    /// own: it just ends, and its edits stay part of the outer one, which can still be cancelled.
    pub fn cancel_interaction(&mut self) {
        match self.interactions {
            0 => {}
            1 => {
                self.interactions = 0;
                self.stroke = None;
                self.store.cancel_undo_group();
            }
            _ => self.interactions -= 1,
        }
    }

    /// Whether an interaction is open.
    pub fn interacting(&self) -> bool {
        self.interactions > 0
    }

    // --- Journal cursors, for bindings' change subscriptions -------------------------------

    /// Opens a cursor that sees every change from now on, to `tables` only if given.
    pub fn open_cursor(&mut self, tables: Option<&[TableId]>) -> CursorId {
        self.store.open_cursor(tables)
    }

    pub fn read_cursor(&mut self, cursor: CursorId) -> CursorRead {
        self.store.read_cursor(cursor)
    }

    pub fn close_cursor(&mut self, cursor: CursorId) {
        self.store.close_cursor(cursor);
    }

    // --- Selection --------------------------------------------------------------------------

    /// Selected nodes, the active one last.
    pub fn selection(&self) -> Vec<Handle<Node>> {
        selection::selected(&self.store)
    }

    pub fn select(&mut self, nodes: &[Handle<Node>], mode: SelectMode) {
        let mut tx = self.store.begin("Select");
        selection::apply(&mut tx, nodes, mode);
        tx.commit();
    }

    // --- Edit mode --------------------------------------------------------------------------

    /// The mesh in edit mode, if any.
    pub fn edit_mode(&self) -> Option<EditState> {
        edit::current(&self.store)
    }

    /// The polygon form of the mesh in edit mode.
    pub fn editable(&self) -> Option<Arc<EditableMesh>> {
        edit::editable(&self.store, self.edit_mode()?.mesh)
    }

    /// Selects elements of the current edit-mode domain (an undo step, or part of the open
    /// interaction). Returns false outside edit mode.
    pub fn select_elements(&mut self, ids: &[u32], op: SelectOp) -> bool {
        let Some(state) = self.edit_mode() else {
            return false;
        };
        if op == SelectOp::Replace
            && ids.is_empty()
            && !self
                .editable()
                .is_some_and(|e| e.form.has_selection() || e.form.soft_column().is_some())
        {
            return false;
        }
        let mut tx = self.store.begin("Select");
        let done = edit::modify(&mut tx, state.mesh, |editable| {
            editable.form.select(state.domain, ids, op);
            ((), Edited::default())
        });
        tx.commit();
        matches!(done, Ok(Some(())))
    }

    /// Sets soft selection amounts (0 to 1) of points of the mesh in edit mode (ADR-0055): a
    /// paint dab, as an undo step or part of the open interaction. Selected points stay selected.
    /// Returns false outside edit mode.
    pub fn set_soft_amounts(&mut self, amounts: &[(u32, f32)]) -> bool {
        let Some(state) = self.edit_mode() else {
            return false;
        };
        let mut tx = self.store.begin("Soft Select");
        let done = edit::modify(&mut tx, state.mesh, |editable| {
            for &(point, amount) in amounts {
                if editable.form.is_point(point) {
                    editable.form.set_soft(point, amount);
                }
            }
            ((), Edited::default())
        });
        tx.commit();
        matches!(done, Ok(Some(())))
    }

    /// Moves points of the mesh in edit mode to new mesh-space positions, recomputing the
    /// normals around them and deriving the primitives again. Returns false outside edit mode.
    pub fn move_points(&mut self, positions: &[(u32, [f32; 3])]) -> bool {
        let Some(state) = self.edit_mode() else {
            return false;
        };
        let mut tx = self.store.begin("Move");
        let edit = |editable: &mut EditableMesh| {
            let mut moved = Vec::with_capacity(positions.len());
            for &(point, position) in positions {
                if editable.form.is_point(point) {
                    editable.form.set_position(point, position);
                    moved.push(point);
                }
            }
            (
                (),
                Edited {
                    moved,
                    geometry: true,
                },
            )
        };
        // Within an interaction (a brush stroke or a drag), dabs update the derived primitives.
        let done = if self.interactions > 0 {
            let mut derived = self.stroke.take().map(|(derived, _)| derived);
            let done = edit::modify_stroke(
                &mut tx,
                state.mesh,
                &mut derived,
                &["POSITION", "NORMAL"],
                edit,
            );
            self.stroke = derived.map(|derived| (derived, true));
            done
        } else {
            edit::modify(&mut tx, state.mesh, edit)
        };
        tx.commit();
        matches!(done, Ok(Some(())))
    }

    /// Sets `joint`'s skin weight at points of the edited mesh, the others rescaled to make up
    /// the rest (a weight paint dab). False outside edit mode.
    pub fn paint_joint_weights(&mut self, joint: u32, weights: &[(u32, f32)]) -> bool {
        let Some(state) = self.edit_mode() else {
            return false;
        };
        let mut tx = self.store.begin("Paint Weights");
        let edit = |editable: &mut EditableMesh| {
            for &(point, weight) in weights {
                if editable.form.is_point(point) {
                    crate::skinning::set_joint_weight(&mut editable.form, point, joint, weight);
                }
            }
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        };
        let done = if self.interactions > 0 {
            let moved = matches!(self.stroke, Some((_, true)));
            let mut derived = self.stroke.take().map(|(derived, _)| derived);
            let done = edit::modify_stroke(
                &mut tx,
                state.mesh,
                &mut derived,
                &["JOINTS_0", "WEIGHTS_0"],
                edit,
            );
            self.stroke = derived.map(|derived| (derived, moved));
            done
        } else {
            edit::modify(&mut tx, state.mesh, edit)
        };
        tx.commit();
        matches!(done, Ok(Some(())))
    }

    // --- View models ------------------------------------------------------------------------

    /// The outliner rows, in display order.
    pub fn outliner(&self) -> Vec<OutlinerRow> {
        let mut rows: Vec<OutlinerRow> = self
            .store
            .rows::<OutlinerRow>()
            .map(|row| self.store.get_row(row).expect("listed rows are live"))
            .collect();
        rows.sort_by_key(|row| row.position);
        rows
    }

    /// Reads what changed since the last call, and brings the view models up to date.
    /// Keeps the document consistent after changes and reports what changed since the last
    /// call: for the frontend. Others that change the document (scripts) call
    /// [`Document::maintain`] instead, so the frontend still hears about their changes.
    pub fn update(&mut self) -> Changes {
        self.maintain();
        std::mem::take(&mut self.unreported)
    }

    /// Brings derived state up to date with the latest changes (selection, edit mode, the outliner,
    /// the modified flag) and keeps them for the next [`Document::update`].
    pub fn maintain(&mut self) {
        let mut changes = Changes::default();
        let mut pose = false;
        match self.store.read_cursor(self.cursor) {
            CursorRead::Resync => {
                changes = Changes {
                    document: true,
                    outliner: true,
                    selection: true,
                    pose: true,
                    interactivity: false,
                };
                pose = true;
            }
            CursorRead::Changes(sets) => {
                let tables = sets
                    .iter()
                    .flat_map(|set| set.tables.iter().map(move |t| (set.origin, t)));
                for (origin, table) in tables {
                    if self.ignored.contains(&table.table) {
                        continue;
                    }
                    if origin == mishmesh_store::Origin::Edit && !table.deleted.is_empty() {
                        changes.interactivity |= self
                            .store
                            .schema()
                            .find(|t| t.id == table.table)
                            .is_some_and(|t| GRAPH_TABLES.contains(&t.name));
                    }
                    pose |= self.pose_inputs.contains(&table.table);
                    changes.pose |= table.table == self.pose_override
                        || table.table == self.shown_variant
                        || table.table == self.physics_pose;
                    if table.table == self.viewed_scene {
                        changes.pose = true;
                        changes.outliner = true;
                    }
                    let authored = self
                        .store
                        .schema()
                        .find(|t| t.id == table.table)
                        .is_some_and(|t| t.class == mishmesh_store::TableClass::Authored);
                    if self.selection_tables.contains(&table.table) {
                        changes.selection = true;
                    } else if authored {
                        // Document data; editor state (playback, extensions' session tables)
                        // doesn't make the file modified.
                        changes.document = true;
                        changes.outliner |= self.outliner_tables.iter().any(|&(id, columns)| {
                            id == table.table
                                && (!table.inserted.is_empty()
                                    || !table.deleted.is_empty()
                                    || table.updated.iter().any(|(_, mask)| mask & columns != 0))
                        });
                    }
                }
            }
        }
        if changes.document {
            self.modified = true;
            // Undo can remove selected nodes without running delete observers, and undoing a
            // promotion leaves edit mode without a polygon form.
            if self.prune_selection() | self.prune_edit_mode() {
                changes.selection = true;
                let _ = self.store.read_cursor(self.cursor);
            }
        }
        if changes.outliner {
            self.rebuild_outliner();
        }
        if pose {
            let mut tx = self.store.begin("Pose");
            anim::rebuild_pose(&mut tx);
            tx.commit();
            changes.pose = true;
        }
        self.unreported.pose |= changes.pose;
        self.unreported.document |= changes.document;
        self.unreported.outliner |= changes.outliner;
        self.unreported.selection |= changes.selection;
        self.unreported.interactivity |= changes.interactivity && self.has_interactivity();
    }

    /// Whether the file carries `KHR_interactivity` behaviour graphs, kept but not run
    /// (ADR-0019).
    pub fn has_interactivity(&self) -> bool {
        self.store.rows::<Asset>().next().is_some_and(|asset| {
            self.store
                .get(Asset::ROOT_EXTENSIONS, asset)
                .ok()
                .and_then(Option::as_ref)
                .is_some_and(|e| e.contains_key("KHR_interactivity"))
        })
    }

    fn prune_selection(&mut self) -> bool {
        let stale: Vec<Handle<SelectedNode>> = self
            .store
            .rows::<SelectedNode>()
            .filter(|&row| {
                self.store
                    .get(SelectedNode::NODE, row)
                    .ok()
                    .and_then(|node| *node)
                    .is_none_or(|node| !self.store.contains(node))
            })
            .collect();
        if stale.is_empty() {
            return false;
        }
        let mut tx = self.store.begin("Prune selection");
        for row in stale {
            tx.delete(row).expect("listed rows are live");
        }
        tx.commit();
        true
    }

    fn prune_edit_mode(&mut self) -> bool {
        if edit::current(&self.store).is_some() {
            return false;
        }
        let rows: Vec<Handle<EditMode>> = self.store.rows().collect();
        if rows.is_empty() {
            return false;
        }
        let mut tx = self.store.begin("Leave edit mode");
        for row in rows {
            tx.delete(row).expect("listed rows are live");
        }
        tx.commit();
        true
    }

    fn rebuild_outliner(&mut self) {
        let rows = outliner_rows(&self.store);
        let mut tx = self.store.begin("Update outliner");
        let old: Vec<Handle<OutlinerRow>> = tx.rows().collect();
        for row in old {
            tx.delete(row).expect("listed rows are live");
        }
        for row in rows {
            tx.insert_row(row);
        }
        tx.commit();
    }
}

/// Scenes with their node trees, then nodes outside any scene.
fn outliner_rows(read: &impl Read) -> Vec<OutlinerRow> {
    let mut rows = Vec::new();
    let mut shown = HashSet::new();
    let label = |name: Option<&String>, kind: &str, index: u32| {
        name.filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("{kind} {index}"))
    };
    let viewed = crate::scenes::shown_scene(read);
    for scene in read.rows::<Scene>() {
        let roots = read.rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER);
        rows.push(OutlinerRow {
            position: rows.len() as u32,
            depth: 0,
            kind: OutlinerKind::Scene,
            scene: Some(scene),
            node: None,
            label: label(
                read.get(Scene::NAME, scene).ok().and_then(Option::as_ref),
                "Scene",
                scene.index(),
            ),
            has_children: !roots.is_empty(),
            default_scene: read
                .rows::<mishmesh_document::Asset>()
                .next()
                .and_then(|a| {
                    read.get(mishmesh_document::Asset::DEFAULT_SCENE, a)
                        .ok()
                        .copied()
                })
                .flatten()
                == Some(scene),
            viewed: viewed == Some(scene),
            ..OutlinerRow::default()
        });
        for root in roots {
            if let Some(node) = read.get(SceneRoot::NODE, root).ok().copied().flatten() {
                push_tree(
                    read,
                    node,
                    1,
                    OutlinerKind::Node,
                    Some(scene),
                    &mut rows,
                    &mut shown,
                    &label,
                );
            }
        }
    }
    let orphans: Vec<Handle<Node>> = read
        .rows::<Node>()
        .filter(|&node| {
            !shown.contains(&node)
                && read
                    .get(Node::PARENT, node)
                    .ok()
                    .is_some_and(Option::is_none)
        })
        .collect();
    for node in orphans {
        push_tree(
            read,
            node,
            0,
            OutlinerKind::Orphan,
            None,
            &mut rows,
            &mut shown,
            &label,
        );
    }
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position as u32;
    }
    rows
}

/// An outliner row for something a node uses: `Mesh “Body” ×2` when shared.
fn component_row(
    read: &impl Read,
    table: &str,
    row: RowRef,
    depth: u32,
    scene: Option<Handle<Scene>>,
    node: Handle<Node>,
    has_children: bool,
) -> OutlinerRow {
    let users = crate::inspector::users(read, table, row);
    let name = crate::inspector::name(read, table, row);
    OutlinerRow {
        position: 0,
        depth,
        kind: OutlinerKind::Component,
        scene,
        node: Some(node),
        label: match (name, users > 1) {
            (Some(name), true) => format!("{table} “{name}” ×{users}"),
            (Some(name), false) => format!("{table} “{name}”"),
            (None, true) => format!("{table} ×{users}"),
            (None, false) => table.to_owned(),
        },
        has_children,
        table: table.to_owned(),
        row: u64::from(row.index) << 32 | u64::from(row.generation),
        default_scene: false,
        viewed: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_tree(
    read: &impl Read,
    node: Handle<Node>,
    depth: u32,
    kind: OutlinerKind,
    scene: Option<Handle<Scene>>,
    rows: &mut Vec<OutlinerRow>,
    shown: &mut HashSet<Handle<Node>>,
    label: &dyn Fn(Option<&String>, &str, u32) -> String,
) {
    if !read.contains(node) || depth > 1024 {
        return;
    }
    shown.insert(node);
    let children = read.rows_by_ordered(Node::PARENT, node, Node::ORDER);
    rows.push(OutlinerRow {
        position: rows.len() as u32,
        depth,
        kind,
        scene,
        node: Some(node),
        label: label(
            read.get(Node::NAME, node).ok().and_then(Option::as_ref),
            "Node",
            node.index(),
        ),
        has_children: !children.is_empty(),
        ..OutlinerRow::default()
    });
    // What the node uses, Blender-style, before its children.
    let components = [
        (
            "Mesh",
            read.get(Node::MESH, node)
                .ok()
                .copied()
                .flatten()
                .map(|h| h.row()),
        ),
        (
            "Light",
            mishmesh_document::light_of(read, node).map(|h| h.row()),
        ),
        (
            "Camera",
            read.get(Node::CAMERA, node)
                .ok()
                .copied()
                .flatten()
                .map(|h| h.row()),
        ),
        (
            "Skin",
            read.get(Node::SKIN, node)
                .ok()
                .copied()
                .flatten()
                .map(|h| h.row()),
        ),
    ];
    for (table, row) in components {
        let Some(row) = row else { continue };
        // A mesh's primitives, each with its material, under it.
        let primitives = match table {
            "Mesh" => read.rows_by_ordered(
                Primitive::MESH,
                Handle::<Mesh>::from_row(row),
                Primitive::ORDER,
            ),
            _ => Vec::new(),
        };
        rows.push(component_row(
            read,
            table,
            row,
            depth + 1,
            scene,
            node,
            !primitives.is_empty(),
        ));
        for (index, primitive) in primitives.into_iter().enumerate() {
            let material = read
                .get(Primitive::MATERIAL, primitive)
                .ok()
                .copied()
                .flatten();
            let mut item = component_row(
                read,
                "Primitive",
                primitive.row(),
                depth + 2,
                scene,
                node,
                material.is_some(),
            );
            item.label = format!("Primitive {index}");
            rows.push(item);
            if let Some(material) = material {
                rows.push(component_row(
                    read,
                    "Material",
                    material.row(),
                    depth + 3,
                    scene,
                    node,
                    false,
                ));
            }
        }
    }
    for child in children {
        push_tree(read, child, depth + 1, kind, scene, rows, shown, label);
    }
}
