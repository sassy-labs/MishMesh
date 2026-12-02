"""Change subscriptions and commands written in Python."""

import pytest

import mishmesh


def test_subscribers_hear_what_changed():
    doc = mishmesh.Document()
    heard = []
    subscription = doc.subscribe(heard.append)
    doc.run("node.add", name="Box")
    [changes] = heard
    assert changes.labels == ["Add Empty"]
    [box] = changes.tables["Node"].inserted
    assert box == doc.selection[0]
    assert "SelectedNode" in changes.tables

    doc.row(box).translation = [1, 2, 3]
    assert heard[-1].tables["Node"].updated == [(box, ["translation"])]

    doc.undo()
    assert heard[-1].tables["Node"].updated[0][0] == box

    subscription.cancel()
    assert not subscription.active
    doc.run("node.add")
    assert len(heard) == 3
    subscription.cancel()  # twice is fine


def test_subscriptions_can_watch_some_tables():
    doc = mishmesh.Document()
    nodes, selection = [], []
    doc.subscribe(nodes.append, tables=["Node"])
    doc.subscribe(selection.append, tables=["SelectedNode"])
    doc.run("node.add", name="Box")
    doc.select([])
    assert len(nodes) == 1 and set(nodes[0].tables) == {"Node"}
    assert len(selection) == 2
    with pytest.raises(KeyError):
        doc.subscribe(print, tables=["Nope"])


def test_callbacks_may_change_the_document_and_failures_dont_stop_others(monkeypatch):
    doc = mishmesh.Document()
    unraisable = []
    monkeypatch.setattr("sys.unraisablehook", unraisable.append)

    def name_new_nodes(changes):
        for node in changes.tables.get("Node", mishmesh.TableChanges()).inserted:
            row = doc.row(node)
            if row.alive and row.name == "Node":
                row.name = "Named by a script"

    def broken(changes):
        raise RuntimeError("callback bug")

    doc.subscribe(broken)
    doc.subscribe(name_new_nodes)
    doc.run("node.add")
    assert doc.row(doc.selection[0]).name == "Named by a script"
    assert [str(u.exc_value) for u in unraisable] == ["callback bug"] * 2, "both changes"


def test_python_commands_are_one_undo_step():
    @mishmesh.command("tests.add_row", label="Add Row", menu="Tools", shortcuts=["Ctrl+Shift+R"])
    def add_row(doc, count=3, prefix="Box"):
        for i in range(count):
            doc.run("node.add", name=f"{prefix} {i}")
            doc.select([])

    doc = mishmesh.Document()
    info = next(c for c in doc.commands() if c.id == "tests.add_row")
    assert (info.label, info.menu, info.shortcuts) == ("Add Row", "Tools", ["Ctrl+Shift+R"])
    assert doc.can_run("tests.add_row")

    heard = []
    doc.subscribe(heard.append, tables=["Node"])
    doc.run("tests.add_row", count=2, prefix="Crate")
    assert [n.name for n in doc.table("Node")] == ["Crate 0", "Crate 1"]
    assert doc.undo_label == "Add Row"
    assert heard, "subscribers hear a Python command's changes"
    doc.undo()
    assert len(doc.table("Node")) == 0


def test_a_python_command_that_raises_is_rolled_back():
    @mishmesh.command("tests.half_done")
    def half_done(doc):
        doc.run("node.add", name="Orphan")
        raise ValueError("changed my mind")

    doc = mishmesh.Document()
    doc.run("node.add", name="Keep")
    with pytest.raises(ValueError, match="changed my mind"):
        doc.run("tests.half_done")
    assert [n.name for n in doc.table("Node")] == ["Keep"]
    assert doc.undo_label == "Add Empty"


def test_python_commands_nest_and_can_be_replaced():
    @mishmesh.command("tests.one", label="One")
    def one(doc):
        doc.run("node.add", name="one")

    @mishmesh.command("tests.two", label="Two")
    def two(doc):
        doc.run("tests.one")
        doc.run("tests.one")

    doc = mishmesh.Document()
    doc.run("tests.two")
    assert len(doc.table("Node")) == 2
    assert doc.undo_label == "Two"
    doc.undo()
    assert len(doc.table("Node")) == 0

    # Registering again (a reloaded script) replaces it, in documents opened before too.
    @mishmesh.command("tests.one", label="One again")
    def one_again(doc):
        doc.run("node.add", name="again")

    doc.run("tests.one")
    assert [n.name for n in doc.table("Node")] == ["again"]
    assert doc.undo_label == "One again"
    assert next(c for c in doc.commands() if c.id == "tests.one").label == "One again"


def test_built_in_ids_are_refused():
    with pytest.raises(mishmesh.CommandError, match="built-in"):
        mishmesh.command("node.add")
    with pytest.raises(TypeError):
        mishmesh.command("tests.not_a_function")(42)


def test_outside_the_app_there_is_no_app_document():
    assert mishmesh.app_document() is None
