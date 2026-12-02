"""The `mishmesh` module: documents, tables, rows and commands (ADR-0014)."""

from pathlib import Path

import pytest

import mishmesh

SAMPLES = Path(__file__).parents[3] / "crates/gltf/tests/samples"
DUCK = SAMPLES / "Duck/Duck.glb"


def test_commands_change_the_document_and_undo():
    doc = mishmesh.Document()
    assert not doc.modified
    doc.run("node.add", name="Box")
    assert doc.modified
    assert doc.undo_label == "Add Empty"
    [box] = doc.selection
    assert box.table == "Node"
    assert doc.row(box).name == "Box"
    assert doc.undo()
    assert doc.selection == []
    assert len(doc.table("Node")) == 0
    assert doc.redo()
    assert doc.row(box).name == "Box"


def test_refused_commands_raise():
    doc = mishmesh.Document()
    with pytest.raises(mishmesh.CommandError, match="unknown command"):
        doc.run("no.such.command")
    with pytest.raises(mishmesh.CommandError, match="isn't available"):
        doc.run("node.delete")
    assert not doc.can_run("node.delete")
    ids = {info.id for info in doc.commands()}
    assert {"node.add", "mesh.extrude", "table.set"} <= ids
    extrude = next(info for info in doc.commands() if info.id == "mesh.extrude")
    assert (extrude.label, extrude.menu, extrude.shortcuts) == ("Extrude", "Mesh", ["E"])


def test_rows_read_and_write_their_columns():
    doc = mishmesh.Document()
    doc.run("node.add", name="Box")
    box = doc.row(doc.selection[0])
    assert box.translation == [0.0, 0.0, 0.0]
    assert box["rotation"] == [0.0, 0.0, 0.0, 1.0]
    box.translation = (1, 2, 3.5)
    assert box.translation == [1.0, 2.0, 3.5]
    assert doc.undo_label == "Set Value"
    box.name = "Crate"
    assert doc.table("Node").rows()[0].name == "Crate"
    doc.undo()
    assert box.name == "Box"

    with pytest.raises(AttributeError, match="no column colour"):
        box.colour
    with pytest.raises(mishmesh.CommandError, match="expected a string"):
        box.name = 5
    with pytest.raises(mishmesh.CommandError, match="set by its own commands"):
        box.parent = None
    with pytest.raises(TypeError):
        box.name = object()
    assert set(box.to_dict()) == set(doc.table("Node").columns)


def test_any_table_reads_generically():
    doc = mishmesh.Document.open(DUCK)
    assert {"Node", "Mesh", "Primitive", "Material", "SelectedNode"} <= set(doc.tables())
    assert doc.table("Node").kind == "authored"
    assert doc.table("SelectedNode").kind == "session"
    for name in doc.tables():
        for row in doc.table(name):
            row.to_dict()

    primitive = doc.table("Primitive").rows()[0]
    # References are handles; bulk data is a summary.
    assert primitive.material.table == "Material"
    assert doc.row(primitive.material).alpha_mode == "Opaque"
    positions = dict(primitive.attributes)["POSITION"]
    assert positions["$data"] == "accessor"
    assert positions["type"] == "VEC3"
    assert positions["count"] > 0


def test_handles_point_at_rows_and_compare():
    doc = mishmesh.Document.open(DUCK)
    mesh_node = next(n for n in doc.table("Node") if n.mesh is not None)
    assert doc.row(mesh_node.handle) == mesh_node
    assert mesh_node.handle == mishmesh.Handle("Node", mesh_node.handle.id)
    assert len({mesh_node.handle, mishmesh.Handle("Node", mesh_node.handle.id)}) == 1
    assert repr(mesh_node.handle).startswith("Handle('Node', ")

    # Commands take handles; editing a mesh from Python is the same commands the app runs.
    doc.select([mesh_node.handle])
    doc.run("mesh.edit")
    doc.run("mesh.select_all")
    doc.run("mesh.merge_distance", distance=0.0)
    mesh = doc.row(mesh_node.mesh)
    assert mesh.polygons["$data"] == "polygons"
    assert mesh.polygons["faces"] > 0


def test_saving_and_opening(tmp_path):
    doc = mishmesh.Document()
    doc.run("node.add", name="Box")
    for name in ("box.glb", "box.gltf"):
        path = tmp_path / name
        doc.save(path)
        assert not doc.modified
        assert [n.name for n in mishmesh.Document.open(path).table("Node")] == ["Box"]
    assert doc.export_glb()[:4] == b"glTF"
    with pytest.raises(OSError):
        mishmesh.Document.open(tmp_path / "missing.glb")


def test_exporting_compressed_copies(tmp_path):
    doc = mishmesh.Document.open(DUCK)
    plain = tmp_path / "duck.glb"
    doc.save(plain)
    for compression in ("meshopt", "draco"):
        path = tmp_path / f"duck-{compression}.glb"
        doc.export(path, compression=compression)
        assert path.stat().st_size < plain.stat().st_size
        copy = mishmesh.Document.open(path)
        assert len(copy.table("Primitive").rows()) == len(doc.table("Primitive").rows())
    # Lossless meshopt gives back the document exactly.
    lossless = tmp_path / "duck-lossless.glb"
    doc.export(lossless, compression="meshopt", quantize=False)
    assert mishmesh.Document.open(lossless).export_glb() == doc.export_glb()
    doc.run("node.add", name="Box")
    doc.export(tmp_path / "copy.glb")
    assert doc.modified, "an exported copy doesn't save the document"
    with pytest.raises(ValueError, match="unknown compression"):
        doc.export(tmp_path / "x.glb", compression="zip")


def test_rows_of_deleted_nodes_are_gone():
    doc = mishmesh.Document()
    doc.run("node.add", name="Box")
    box = doc.row(doc.selection[0])
    doc.run("node.delete")
    assert not box.alive
    with pytest.raises(mishmesh.CommandError, match="no longer exists"):
        box.name
    with pytest.raises(mishmesh.CommandError, match="no longer exists"):
        box.name = "Ghost"


def test_new_objects_from_python():
    import base64

    doc = mishmesh.Document.open(DUCK)
    primitive = doc.table("Primitive").rows()[0]
    doc.run(
        "object.new",
        table="Material",
        name="Brass",
        assign={"table": "Primitive", "row": primitive.handle.id, "column": "material"},
    )
    assert doc.row(doc.table("Primitive").rows()[0].material).name == "Brass"
    png = base64.b64decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP438AAAAQBAYDFKhhdAAAAAElFTkSuQmCC"
    )
    doc.run("object.new", table="Texture", image={"data": base64.b64encode(png).decode(), "name": "dot"})
    assert "dot" in [t.name for t in doc.table("Texture")]
