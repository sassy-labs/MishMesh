//! Selection: a session table of selected nodes, ordered by `sequence` (active node last).

use mishmesh_document::Node;
use mishmesh_store::{Handle, Read, Transaction};

use crate::session::SelectedNode;

/// How a selection request combines with the current selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectMode {
    Replace,
    Add,
    Toggle,
}

/// Selected nodes that still exist, active (most recently selected) last.
pub fn selected(read: &impl Read) -> Vec<Handle<Node>> {
    let mut rows: Vec<(u64, Handle<Node>)> = read
        .rows::<SelectedNode>()
        .filter_map(|row| {
            let node = (*read.get(SelectedNode::NODE, row).ok()?)?;
            let sequence = *read.get(SelectedNode::SEQUENCE, row).ok()?;
            read.contains(node).then_some((sequence, node))
        })
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, node)| node).collect()
}

pub(crate) fn replace(tx: &mut Transaction<'_>, nodes: &[Handle<Node>]) {
    apply(tx, nodes, SelectMode::Replace);
}

pub(crate) fn apply(tx: &mut Transaction<'_>, nodes: &[Handle<Node>], mode: SelectMode) {
    let rows: Vec<Handle<SelectedNode>> = tx.rows().collect();
    let mut sequence = rows
        .iter()
        .filter_map(|&row| tx.get(SelectedNode::SEQUENCE, row).ok().copied())
        .max()
        .unwrap_or(0);
    let row_of =
        |tx: &Transaction<'_>, node: Handle<Node>| tx.rows_by(SelectedNode::NODE, node).next();
    if mode == SelectMode::Replace {
        for row in rows {
            tx.delete(row).expect("listed rows are live");
        }
    }
    for &node in nodes {
        if !tx.contains(node) {
            continue;
        }
        match (mode, row_of(tx, node)) {
            (SelectMode::Toggle, Some(row)) => tx.delete(row).expect("listed rows are live"),
            (_, Some(row)) => {
                // Re-selecting makes the node active.
                sequence += 1;
                tx.set(SelectedNode::SEQUENCE, row, sequence)
                    .expect("listed rows are live");
            }
            (_, None) => {
                sequence += 1;
                tx.insert_row(SelectedNode {
                    node: Some(node),
                    sequence,
                });
            }
        }
    }
}
