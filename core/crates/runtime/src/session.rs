//! Editor-state and view-model tables: not part of the document, not undoable.

use mishmesh_document::{Node, Scene};
use mishmesh_store::{Handle, Table};

/// One selected node. `sequence` orders the selection; the highest is the active node.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct SelectedNode {
    #[index]
    pub node: Option<Handle<Node>>,
    pub sequence: u64,
}

/// What an outliner row shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutlinerKind {
    #[default]
    Scene,
    Node,
    /// A node that is neither in a scene nor a descendant of one.
    Orphan,
    /// Something a node uses (its mesh, light, camera or skin), under the node.
    Component,
}

mishmesh_store::reflect_unit_enum!(OutlinerKind {
    Scene,
    Node,
    Orphan,
    Component
});

/// One row of the outliner, in display order (`position`). A view model: rebuilt from the
/// document whenever scenes or nodes change, read by frontends.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Derived)]
pub struct OutlinerRow {
    pub position: u32,
    pub depth: u32,
    pub kind: OutlinerKind,
    pub scene: Option<Handle<Scene>>,
    pub node: Option<Handle<Node>>,
    pub label: String,
    pub has_children: bool,
    /// For a component, its table and row (packed), to inspect it.
    pub table: String,
    pub row: u64,
    /// For a scene, whether it's the default one (the one viewers show).
    pub default_scene: bool,
    /// For a scene, whether the editor shows it.
    pub viewed: bool,
}
