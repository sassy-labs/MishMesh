"""Tables an extension defines from Python (ADR-0015)."""

import pytest

import mishmesh


def define_tags():
    mishmesh.define_table(
        "tests.Tag",
        {
            "node": mishmesh.Ref("Node", cascade=True),
            "tag": str,
            "weight": float,
            "colour": mishmesh.Vector(3),
            "notes": "json",
        },
    )


def test_rows_go_in_and_out_through_commands():
    define_tags()
    doc = mishmesh.Document()
    doc.run("node.add", name="Box")
    box = doc.selection[0]
    tags = doc.table("tests.Tag")
    assert tags.kind == "authored"
    assert tags.columns == ["node", "tag", "weight", "colour", "notes"]

    red = tags.insert(node=box, tag="red", weight=2)
    assert doc.undo_label == "Add Row"
    assert (red.tag, red.weight, red.colour, red.notes) == ("red", 2.0, [0.0, 0.0, 0.0], None)
    assert red.node == box
    red.colour = (1, 0, 0)
    red.notes = {"by": "a test", "tags": [1, 2]}
    assert red.colour == [1.0, 0.0, 0.0]
    assert red.notes == {"by": "a test", "tags": [1, 2]}

    big = tags.insert(node=box, tag="big")
    assert len(tags) == 2
    big.delete()
    assert not big.alive and len(tags) == 1
    doc.undo()
    assert len(tags) == 2

    with pytest.raises(mishmesh.CommandError, match="expected a string"):
        tags.insert(tag=3)
    with pytest.raises(mishmesh.CommandError, match="3 numbers"):
        red.colour = [1, 2]
    with pytest.raises(mishmesh.CommandError, match="core table"):
        doc.table("Node").insert(name="nope")


def test_tags_go_with_their_node_and_save_with_the_document(tmp_path):
    define_tags()
    doc = mishmesh.Document()
    doc.run("node.add", name="Box")
    tags = doc.table("tests.Tag")
    tags.insert(node=doc.selection[0], tag="red", colour=[1, 0, 0])

    path = tmp_path / "tagged.glb"
    doc.save(path)
    opened = mishmesh.Document.open(path)
    [tag] = opened.table("tests.Tag")
    assert (tag.tag, tag.colour) == ("red", [1.0, 0.0, 0.0])
    assert opened.row(tag.node).name == "Box"

    doc.run("node.delete")
    assert len(tags) == 0, "the tag went with its node"


def test_definitions_can_grow_and_are_checked():
    mishmesh.define_table("tests.Grow", {"a": int})
    doc = mishmesh.Document()
    row = doc.table("tests.Grow").insert(a=1)
    mishmesh.define_table("tests.Grow", {"a": int, "b": "floats"})
    assert row.b == [], "existing rows get the new column's default"
    with pytest.raises(mishmesh.CommandError, match="type differs"):
        mishmesh.define_table("tests.Grow", {"a": str, "b": "floats"})
    with pytest.raises(mishmesh.CommandError, match="named like"):
        mishmesh.define_table("NoDot", {"a": int})
    with pytest.raises(mishmesh.CommandError, match="no table"):
        mishmesh.define_table("tests.Dangling", {"x": mishmesh.Ref("tests.Nope")})
    with pytest.raises(TypeError, match="column type"):
        mishmesh.define_table("tests.Bad", {"x": list})
    with pytest.raises(KeyError):
        mishmesh.define_table("tests.Bad", {"x": int}, kind="derived")


def test_session_tables_arent_saved(tmp_path):
    mishmesh.define_table("tests.Scratch", {"n": int}, kind="session")
    doc = mishmesh.Document()
    doc.table("tests.Scratch").insert(n=1)
    path = tmp_path / "scratch.glb"
    doc.save(path)
    # Not in the file: the reopened document has only Python's definition, empty.
    assert len(mishmesh.Document.open(path).table("tests.Scratch")) == 0


def test_a_file_whose_table_differs_reports_it(tmp_path):
    import json

    mishmesh.define_table("tests.Clash", {"a": int})
    doc = mishmesh.Document()
    doc.table("tests.Clash").insert(a=7)
    path = tmp_path / "clash.gltf"
    doc.save(path)
    # Another version of the extension saved column a as a string.
    data = json.loads(path.read_text())
    [table] = [t for t in data["extensions"]["MISHMESH_tables"]["tables"] if t["name"] == "tests.Clash"]
    table["columns"][0]["type"] = "string"
    table["rows"] = [["seven"]]
    path.write_text(json.dumps(data))

    opened = mishmesh.Document.open(path)
    with pytest.raises(mishmesh.CommandError, match="type differs"):
        opened.table("tests.Clash")
    # The file's data is untouched, and saved again as it was.
    again = tmp_path / "again.gltf"
    opened.save(again)
    [kept] = [t for t in json.loads(again.read_text())["extensions"]["MISHMESH_tables"]["tables"] if t["name"] == "tests.Clash"]
    assert kept["rows"] == [["seven"]]


def test_columns_can_say_how_they_are_shown(tmp_path):
    import json

    mishmesh.define_table(
        "tests.Lamp",
        {
            "tint": mishmesh.Color(),
            "glow": mishmesh.Color(alpha=True),
            "spread": mishmesh.Angle(),
            "mode": mishmesh.Choice(["soft", "hard"]),
        },
    )
    doc = mishmesh.Document()
    lamps = doc.table("tests.Lamp")
    lamps.insert(tint=[1, 0.5, 0], glow=[1, 1, 1, 0.5], spread=0.3, mode="soft")
    with pytest.raises(mishmesh.CommandError):
        lamps.insert(tint=[1, 0.5])
    # The hints travel with the table in the file.
    path = tmp_path / "lamp.gltf"
    doc.save(path)
    tables = json.loads(path.read_text())["extensions"]["MISHMESH_tables"]["tables"]
    [table] = [t for t in tables if t["name"] == "tests.Lamp"]
    hints = {c["name"]: c.get("hint") for c in table["columns"]}
    assert hints == {
        "tint": "color",
        "glow": "color",
        "spread": "angle",
        "mode": {"choices": ["soft", "hard"]},
    }
