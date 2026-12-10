//! The `mishmesh` Python module (ADR-0008, ADR-0014).
//!
//! Python reads any table generically and changes the document only through commands:
//!
//! ```python
//! import mishmesh
//!
//! doc = mishmesh.Document.open("Duck.glb")
//! for node in doc.table("Node"):
//!     print(node.handle, node.name, node.translation)
//! doc.run("node.add", name="Box")
//! box = doc.row(doc.selection[-1])
//! box.translation = [0, 1, 0]          # runs `table.set`: one undo step
//! doc.undo()
//! doc.save("Duck with a box.glb")
//! ```
//!
//! Values come back as Python values: numbers, strings, lists, dicts for structured values,
//! [`Handle`]s for references to rows, and `{"$data": kind, ...}` summaries for bulk data.
//!
//! Scripts hear about changes, and add commands of their own:
//!
//! ```python
//! def changed(changes):
//!     for node in changes.tables.get("Node", mishmesh.TableChanges()).inserted:
//!         print("new node", node)
//!
//! subscription = doc.subscribe(changed, tables=["Node"])
//!
//! @mishmesh.command("tools.add_row", label="Add Row", menu="Tools")
//! def add_row(doc, count=3):
//!     for i in range(count):
//!         doc.run("node.add", name=f"Box {i}")   # all of it one undo step, "Add Row"
//!
//! doc.run("tools.add_row", count=5)
//! ```
//!
//! Callbacks run after each change (post-commit, ADR-0005), when the call that made it returns
//! control; they may change the document themselves. An exception in one is reported as
//! unraisable and doesn't undo anything. A Python command that raises is rolled back.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

use mishmesh_runtime::reflect::to_json;
use mishmesh_runtime::{
    Command, CommandError as RuntimeError, CommandInfo as RuntimeInfo, Context, SelectMode,
};
use mishmesh_store::{CursorId, CursorRead, Dynamic, Read, RowRef, TableId, Transaction};
use pyo3::create_exception;
use pyo3::exceptions::{PyAttributeError, PyException, PyKeyError, PyOSError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use serde_json::{Map, Value};

create_exception!(
    mishmesh,
    CommandError,
    PyException,
    "A command was refused: unknown, unavailable now, given bad arguments, or pointed at a row \
     that's gone."
);

fn command_error(error: RuntimeError) -> PyErr {
    CommandError::new_err(error.to_string())
}

/// A document shared between owners: a Python `Document`, and in the Qt app the cxx bridge too.
pub type SharedDocument = Rc<RefCell<mishmesh_runtime::Document>>;

/// A command written in Python, as `@mishmesh.command` registered it. Its strings live as long
/// as the process, as command info needs.
struct ScriptCommand {
    info: RuntimeInfo,
    function: Py<PyAny>,
}

/// Every Python command, for every document, and a version that changes with each registration.
static SCRIPTS: Mutex<(Vec<ScriptCommand>, u64)> = Mutex::new((Vec::new(), 0));

/// What a document's registry holds for a Python command, so menus and `commands()` list it. It
/// runs through the Python module (see `PyDocument::run`), which can hand it the document.
struct ScriptStub(RuntimeInfo);

impl Command for ScriptStub {
    fn info(&self) -> RuntimeInfo {
        self.0
    }

    fn run(
        &self,
        _tx: &mut Transaction<'_>,
        _context: &Context,
        _args: &Value,
    ) -> Result<(), RuntimeError> {
        Err(RuntimeError::InvalidArguments(format!(
            "{} is a Python command; run it through mishmesh",
            self.0.id
        )))
    }
}

/// Every table Python defined (ADR-0015), for every document, and a version that changes with
/// each definition.
static TABLES: Mutex<(Vec<mishmesh_store::TableSpec>, u64)> = Mutex::new((Vec::new(), 0));

struct Listener {
    id: u64,
    cursor: CursorId,
    /// The tables it hears about.
    tables: Vec<TableId>,
    callback: Py<PyAny>,
}

/// An open document: the scene data, its undo history and the commands that change it.
#[pyclass(name = "Document", module = "mishmesh", unsendable)]
pub struct PyDocument {
    document: SharedDocument,
    subscriptions: Vec<Listener>,
    next_subscription: u64,
    /// Callbacks are running: changes they make are picked up by the same dispatch.
    dispatching: bool,
    /// The `SCRIPTS` version this document's registry has.
    scripts: u64,
    /// The `TABLES` version this document has, and why a definition didn't fit it (a table saved
    /// in its file that differs), by table name.
    tables: u64,
    table_errors: Vec<(String, String)>,
}

impl PyDocument {
    fn wrap(document: mishmesh_runtime::Document) -> Self {
        Self::shared(Rc::new(RefCell::new(document)))
    }

    /// A Python document for one that's shared, the Qt app's (see [`embed`]).
    fn shared(document: SharedDocument) -> Self {
        Self {
            document,
            subscriptions: Vec::new(),
            next_subscription: 0,
            dispatching: false,
            scripts: u64::MAX,
            tables: u64::MAX,
            table_errors: Vec::new(),
        }
    }

    /// Brings Python commands registered and tables defined since into the document.
    fn sync_scripts(&mut self) {
        let scripts = SCRIPTS.lock().expect("scripts lock");
        if self.scripts != scripts.1 {
            for script in &scripts.0 {
                self.document
                    .borrow_mut()
                    .add_command(ScriptStub(script.info))
                    .expect("Python command ids were checked when registered");
            }
            self.scripts = scripts.1;
        }
        drop(scripts);

        let tables = TABLES.lock().expect("tables lock");
        if self.tables == tables.1 {
            return;
        }
        self.table_errors.clear();
        for spec in &tables.0 {
            if let Err(error) = self.document.borrow_mut().define_table(spec) {
                self.table_errors
                    .push((spec.name.clone(), error.to_string()));
            }
        }
        self.tables = tables.1;
    }

    fn table_id(&self, name: &str) -> PyResult<TableId> {
        self.document
            .borrow()
            .store()
            .table_named(name)
            .ok_or_else(|| PyKeyError::new_err(format!("no table {name}")))
    }

    /// Column index by name.
    fn column(&self, table: TableId, name: &str) -> Option<u16> {
        let doc = self.document.borrow();
        let store = doc.store();
        let info = store.schema().find(|t| t.id == table)?;
        info.columns
            .iter()
            .position(|c| c.name() == name)
            .map(|i| i as u16)
    }

    fn table_name(&self, table: TableId) -> &'static str {
        self.document
            .borrow()
            .store()
            .schema()
            .find(|t| t.id == table)
            .expect("table ids come from this store")
            .name
    }

    fn run_json(&mut self, id: &str, args: &Value) -> PyResult<()> {
        self.document
            .borrow_mut()
            .run(id, args)
            .map_err(command_error)?;
        self.document.borrow_mut().maintain();
        Ok(())
    }
}

#[pymethods]
impl PyDocument {
    /// A new, empty document.
    #[new]
    fn new() -> Self {
        Self::wrap(mishmesh_runtime::Document::new())
    }

    /// Opens a `.gltf` or `.glb` file.
    #[staticmethod]
    fn open(path: PathBuf) -> PyResult<Self> {
        mishmesh_runtime::files::open(&path)
            .map(|mut document| {
                document.maintain();
                Self::wrap(document)
            })
            .map_err(PyOSError::new_err)
    }

    /// Saves as `.glb` or `.gltf`, by the path's extension.
    fn save(&mut self, path: PathBuf) -> PyResult<()> {
        mishmesh_runtime::files::save(&mut self.document.borrow_mut(), &path)
            .map_err(PyOSError::new_err)
    }

    /// Writes a copy as `.glb` or `.gltf` (by the path's extension), optionally compressed:
    /// `compression` is `None`, `"meshopt"` (lossless unless `quantize`) or `"draco"` (always
    /// quantized). The bits say what quantization keeps. `textures` is `None` (as Save writes) or
    /// KTX2 (`KHR_texture_basisu`): `"ktx2"` (ETC1S for colour, UASTC for other data),
    /// `"ktx2-etc1s"` or `"ktx2-uastc"`; `texture_fallback` keeps the original images too.
    /// `tangents` writes MikkTSpace tangents where materials need them and primitives have none.
    /// The document isn't marked saved.
    #[pyo3(signature = (
        path, compression=None, quantize=true, position_bits=14, normal_bits=10,
        texcoord_bits=12, color_bits=8, generic_bits=12, textures=None, texture_fallback=false,
        tangents=false
    ))]
    #[allow(clippy::too_many_arguments)]
    fn export(
        &self,
        path: PathBuf,
        compression: Option<&str>,
        quantize: bool,
        position_bits: u8,
        normal_bits: u8,
        texcoord_bits: u8,
        color_bits: u8,
        generic_bits: u8,
        textures: Option<&str>,
        texture_fallback: bool,
        tangents: bool,
    ) -> PyResult<()> {
        use mishmesh_runtime::{
            Compression, ExportOptions, Ktx2Mode, Quantization, TextureCompression,
        };
        let quantization = Quantization {
            position: position_bits,
            normal: normal_bits,
            texcoord: texcoord_bits,
            color: color_bits,
            generic: generic_bits,
        };
        let compression = match compression {
            None => Compression::None,
            Some("meshopt") => Compression::Meshopt {
                quantization: quantize.then_some(quantization),
            },
            Some("draco") => Compression::Draco { quantization },
            Some(other) => {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "unknown compression {other:?}: use None, \"meshopt\" or \"draco\""
                )));
            }
        };
        let ktx2 = |mode| TextureCompression::Ktx2 {
            mode,
            fallback: texture_fallback,
        };
        let textures = match textures {
            None => TextureCompression::Keep,
            Some("ktx2") => ktx2(Ktx2Mode::Automatic),
            Some("ktx2-etc1s") => ktx2(Ktx2Mode::Etc1s),
            Some("ktx2-uastc") => ktx2(Ktx2Mode::Uastc),
            Some(other) => {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "unknown textures {other:?}: use None, \"ktx2\", \"ktx2-etc1s\" or \"ktx2-uastc\""
                )));
            }
        };
        mishmesh_runtime::files::export(
            &self.document.borrow(),
            &path,
            &ExportOptions {
                compression,
                textures,
                tangents,
                ..Default::default()
            },
        )
        .map_err(PyOSError::new_err)
    }

    /// The document as `.glb` bytes.
    fn export_glb<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.document.borrow().export_glb())
    }

    /// Whether it changed since it was opened or last saved.
    #[getter]
    fn modified(&self) -> bool {
        self.document.borrow().is_modified()
    }

    /// Every registered command, Python ones included.
    fn commands(&mut self) -> Vec<CommandInfo> {
        self.sync_scripts();
        self.document
            .borrow()
            .commands()
            .map(|info| CommandInfo {
                id: info.id.to_owned(),
                label: info.label.to_owned(),
                menu: info.menu.map(str::to_owned),
                shortcuts: info.shortcuts.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect()
    }

    /// The glTF extensions the document uses, as export lists them (MishMesh's own left out):
    /// dicts with `name`, `required` and `supported`. Remove one with
    /// `run("document.remove_extension", extension=name)`.
    fn extensions(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let document = self.document.borrow();
        let list: Vec<Value> = mishmesh_runtime::extensions_in_use(document.store())
            .into_iter()
            .map(|e| serde_json::json!({ "name": e.name, "required": e.required, "supported": e.supported }))
            .collect();
        json_to_py(py, &Value::Array(list))
    }

    /// Whether a command can run now.
    fn can_run(&mut self, id: &str) -> bool {
        self.sync_scripts();
        self.document.borrow().can_run(id)
    }

    /// For a mode or toggle command (edit mode, a select mode), whether it's on; None otherwise.
    fn checked(&mut self, id: &str) -> Option<bool> {
        self.sync_scripts();
        self.document.borrow().checked(id)
    }

    /// Runs a command with keyword arguments, e.g. `run("node.add", name="Box")`. Raises
    /// `CommandError` if it's refused. A Python command gets the document and the arguments as
    /// they are; what it runs is one undo step, rolled back if it raises.
    #[pyo3(signature = (id, /, **args))]
    fn run(slf: &Bound<'_, Self>, id: &str, args: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
        let py = slf.py();
        slf.borrow_mut().sync_scripts();
        let script = {
            let scripts = SCRIPTS.lock().expect("scripts lock");
            scripts
                .0
                .iter()
                .find(|s| s.info.id == id)
                .map(|s| (s.function.clone_ref(py), s.info.label))
        };
        let result = match script {
            Some((function, label)) => {
                slf.borrow().document.borrow_mut().begin_interaction(label);
                let result = function.call(py, (slf.clone(),), args);
                let document = slf.borrow();
                if result.is_ok() {
                    document.document.borrow_mut().end_interaction();
                } else {
                    document.document.borrow_mut().cancel_interaction();
                }
                document.document.borrow_mut().maintain();
                result.map(drop)
            }
            None => {
                let args = match args {
                    Some(args) => py_to_json(args.as_any(), Handles::AsIds)?,
                    None => Value::Object(Map::new()),
                };
                slf.borrow_mut().run_json(id, &args)
            }
        };
        notify(slf);
        result
    }

    /// The arguments command `id` offers fields for: a list of dicts with `name`, `label`,
    /// `kind` (length, count, factor or vector), `default`, `min` and `max` (ADR-0049).
    fn command_params(&self, py: Python<'_>, id: &str) -> PyResult<Py<PyAny>> {
        let params: Vec<Value> = self
            .document
            .borrow()
            .command_params(id)
            .iter()
            .map(mishmesh_runtime::Param::to_json)
            .collect();
        json_to_py(py, &Value::Array(params))
    }

    /// The last operation, if it can still be adjusted: a dict with `id`, `label` and `args`;
    /// None otherwise (ADR-0049).
    fn last_operation(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let document = self.document.borrow();
        let Some(last) = document.last_operation() else {
            return Ok(None);
        };
        let value = serde_json::json!({"id": last.id, "label": last.label, "args": last.args});
        json_to_py(py, &value).map(Some)
    }

    /// Adjust Last Operation: undoes the last operation and runs it again with these keyword
    /// arguments over its own, as one undo step, e.g. `adjust_last(width=0.2)` after a bevel.
    #[pyo3(signature = (**args))]
    fn adjust_last(slf: &Bound<'_, Self>, args: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
        let args = match args {
            Some(args) => py_to_json(args.as_any(), Handles::AsIds)?,
            None => Value::Object(Map::new()),
        };
        let result = {
            let document = slf.borrow();
            let result = document
                .document
                .borrow_mut()
                .adjust_last(&args)
                .map_err(command_error);
            document.document.borrow_mut().maintain();
            result
        };
        notify(slf);
        result
    }

    /// Undoes the last step; returns whether there was one.
    fn undo(slf: &Bound<'_, Self>) -> bool {
        let done = {
            let document = slf.borrow();
            let done = document.document.borrow_mut().undo();
            document.document.borrow_mut().maintain();
            done
        };
        notify(slf);
        done
    }

    fn redo(slf: &Bound<'_, Self>) -> bool {
        let done = {
            let document = slf.borrow();
            let done = document.document.borrow_mut().redo();
            document.document.borrow_mut().maintain();
            done
        };
        notify(slf);
        done
    }

    /// Calls `callback(changes)` after every change from now on: to rows of the named tables
    /// only, if `tables` is given. Returns a `Subscription`; `cancel()` it to stop.
    #[pyo3(signature = (callback, tables = None))]
    fn subscribe(
        slf: &Bound<'_, Self>,
        callback: Py<PyAny>,
        tables: Option<Vec<String>>,
    ) -> PyResult<Subscription> {
        let mut document = slf.borrow_mut();
        let tables = tables
            .map(|names| {
                names
                    .iter()
                    .map(|name| document.table_id(name))
                    .collect::<PyResult<Vec<_>>>()
            })
            .transpose()?
            // Everything: document and editor data, not caches (the outliner's rows).
            .unwrap_or_else(|| {
                document
                    .document
                    .borrow()
                    .store()
                    .schema()
                    .filter(|t| t.class != mishmesh_store::TableClass::Derived)
                    .map(|t| t.id)
                    .collect()
            });
        let cursor = document.document.borrow_mut().open_cursor(Some(&tables));
        let id = document.next_subscription;
        document.next_subscription += 1;
        document.subscriptions.push(Listener {
            id,
            cursor,
            tables,
            callback,
        });
        Ok(Subscription {
            document: slf.clone().unbind(),
            id,
        })
    }

    #[getter]
    fn undo_label(&self) -> Option<String> {
        self.document.borrow().undo_label().map(str::to_owned)
    }

    #[getter]
    fn redo_label(&self) -> Option<String> {
        self.document.borrow().redo_label().map(str::to_owned)
    }

    /// The names of every table.
    fn tables(&mut self) -> Vec<&'static str> {
        self.sync_scripts();
        self.document
            .borrow()
            .store()
            .schema()
            .map(|t| t.name)
            .collect()
    }

    /// A table by name, e.g. `table("Node")`.
    fn table(slf: &Bound<'_, Self>, name: &str) -> PyResult<Table> {
        slf.borrow_mut().sync_scripts();
        if let Some((_, error)) = slf.borrow().table_errors.iter().find(|(n, _)| n == name) {
            return Err(CommandError::new_err(error.clone()));
        }
        let id = slf.borrow().table_id(name)?;
        Ok(Table {
            document: slf.clone().unbind(),
            id,
        })
    }

    /// The row a handle points at.
    fn row(slf: &Bound<'_, Self>, handle: &Handle) -> PyResult<Row> {
        slf.borrow_mut().sync_scripts();
        let table = slf.borrow().table_id(&handle.table)?;
        Ok(Row {
            document: slf.clone().unbind(),
            table,
            row: row_ref(handle.id),
        })
    }

    /// Selected nodes, the active one last.
    #[getter]
    fn selection(&self) -> Vec<Handle> {
        self.document
            .borrow()
            .selection()
            .into_iter()
            .map(|node| Handle {
                table: "Node".to_owned(),
                id: node.to_bits(),
            })
            .collect()
    }

    /// Selects nodes: `mode` is "replace" (default), "add" or "toggle".
    #[pyo3(signature = (nodes, mode = "replace"))]
    fn select(slf: &Bound<'_, Self>, nodes: Vec<Handle>, mode: &str) -> PyResult<()> {
        let mode = match mode {
            "replace" => SelectMode::Replace,
            "add" => SelectMode::Add,
            "toggle" => SelectMode::Toggle,
            other => return Err(PyKeyError::new_err(format!("no select mode {other}"))),
        };
        let nodes: Vec<_> = nodes
            .iter()
            .map(|h| {
                if h.table == "Node" {
                    Ok(mishmesh_store::Handle::from_bits(h.id))
                } else {
                    Err(PyTypeError::new_err(format!(
                        "{} isn't a node",
                        h.__repr__()
                    )))
                }
            })
            .collect::<PyResult<_>>()?;
        {
            let document = slf.borrow();
            document.document.borrow_mut().select(&nodes, mode);
            document.document.borrow_mut().maintain();
        }
        notify(slf);
        Ok(())
    }

    fn __repr__(&self) -> String {
        let doc = self.document.borrow();
        let store = doc.store();
        let nodes = store
            .table_named("Node")
            .map_or(0, |table| store.rows_of(table).count());
        format!("<mishmesh.Document: {nodes} nodes>")
    }
}

/// Reads every subscription's cursor and calls the callbacks with what changed, until nothing
/// more does (callbacks may change the document). Nested calls, from a callback's own changes,
/// leave it to the dispatch already running.
fn notify(document: &Bound<'_, PyDocument>) {
    let py = document.py();
    {
        let mut d = document.borrow_mut();
        if d.dispatching || d.subscriptions.is_empty() {
            return;
        }
        d.dispatching = true;
    }
    // A callback that keeps changing what it listens to would loop forever; stop eventually.
    for _ in 0..100 {
        let batches: Vec<(Py<PyAny>, Changes)> = {
            let d = document.borrow();
            let subscriptions: Vec<(CursorId, Vec<TableId>, Py<PyAny>)> = d
                .subscriptions
                .iter()
                .map(|s| (s.cursor, s.tables.clone(), s.callback.clone_ref(py)))
                .collect();
            subscriptions
                .into_iter()
                .filter_map(|(cursor, tables, callback)| {
                    let read = d.document.borrow_mut().read_cursor(cursor);
                    changes(&d, read, &tables).map(|changes| (callback, changes))
                })
                .collect()
        };
        if batches.is_empty() {
            break;
        }
        for (callback, changes) in batches {
            if let Err(error) = callback.call1(py, (changes,)) {
                error.write_unraisable(py, Some(callback.bind(py)));
            }
        }
    }
    document.borrow_mut().dispatching = false;
}

/// A cursor read as `Changes` to `watched` tables, or `None` if nothing there changed. (The
/// journal hands over whole change sets that touch a watched table; their other tables are left
/// out here.)
fn changes(document: &PyDocument, read: CursorRead, watched: &[TableId]) -> Option<Changes> {
    let sets = match read {
        CursorRead::Resync => {
            return Some(Changes {
                resync: true,
                labels: Vec::new(),
                tables: Vec::new(),
            });
        }
        CursorRead::Changes(sets) if sets.is_empty() => return None,
        CursorRead::Changes(sets) => sets,
    };
    let doc = document.document.borrow();
    let store = doc.store();
    let mut tables: Vec<(String, TableChanges)> = Vec::new();
    let mut labels = Vec::new();
    for set in &sets {
        let mut touched = false;
        for change in set.tables.iter().filter(|c| watched.contains(&c.table)) {
            touched = true;
            let info = store.schema().find(|t| t.id == change.table)?;
            let handle = |row: RowRef| Handle {
                table: info.name.to_owned(),
                id: bits(row),
            };
            let entry = match tables.iter_mut().position(|(name, _)| name == info.name) {
                Some(i) => &mut tables[i].1,
                None => {
                    tables.push((info.name.to_owned(), TableChanges::default()));
                    &mut tables.last_mut().expect("just pushed").1
                }
            };
            entry
                .inserted
                .extend(change.inserted.iter().map(|&r| handle(r)));
            entry
                .deleted
                .extend(change.deleted.iter().map(|&r| handle(r)));
            entry
                .updated
                .extend(change.updated.iter().map(|&(row, mask)| {
                    let columns = info
                        .columns
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| mask & (1 << i) != 0)
                        .map(|(_, c)| c.name().to_owned())
                        .collect();
                    (handle(row), columns)
                }));
        }
        if touched {
            labels.push(set.label.to_string());
        }
    }
    if labels.is_empty() {
        return None;
    }
    Some(Changes {
        resync: false,
        labels,
        tables,
    })
}

/// What changed since a subscription's last callback.
#[pyclass(module = "mishmesh", frozen)]
pub struct Changes {
    /// The change sets' labels (the commands or undo steps), oldest first.
    #[pyo3(get)]
    labels: Vec<String>,
    tables: Vec<(String, TableChanges)>,
    /// Too much changed to list (the subscriber fell far behind): read the document afresh.
    #[pyo3(get)]
    resync: bool,
}

#[pymethods]
impl Changes {
    /// Per table name, its `TableChanges`.
    #[getter]
    fn tables<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        for (name, changes) in &self.tables {
            dict.set_item(name, changes.clone())?;
        }
        Ok(dict)
    }

    fn __repr__(&self) -> String {
        let names: Vec<&str> = self.tables.iter().map(|(n, _)| n.as_str()).collect();
        format!(
            "<mishmesh.Changes {:?} in {}>",
            self.labels,
            names.join(", ")
        )
    }
}

/// One table's changes: rows inserted, deleted, and updated with the columns written.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone, Default)]
pub struct TableChanges {
    inserted: Vec<Handle>,
    deleted: Vec<Handle>,
    updated: Vec<(Handle, Vec<String>)>,
}

#[pymethods]
impl TableChanges {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    fn __repr__(&self) -> String {
        format!(
            "<mishmesh.TableChanges {} inserted, {} deleted, {} updated>",
            self.inserted.len(),
            self.deleted.len(),
            self.updated.len()
        )
    }
}

/// A change subscription, from `Document.subscribe`.
#[pyclass(module = "mishmesh", unsendable)]
pub struct Subscription {
    document: Py<PyDocument>,
    id: u64,
}

#[pymethods]
impl Subscription {
    /// Stops the callbacks. Cancelling twice does nothing.
    fn cancel(&self, py: Python<'_>) {
        let mut document = self.document.borrow_mut(py);
        if let Some(i) = document.subscriptions.iter().position(|s| s.id == self.id) {
            let subscription = document.subscriptions.remove(i);
            document
                .document
                .borrow_mut()
                .close_cursor(subscription.cursor);
        }
    }

    /// Whether it's still subscribed.
    #[getter]
    fn active(&self, py: Python<'_>) -> bool {
        let document = self.document.borrow(py);
        document.subscriptions.iter().any(|s| s.id == self.id)
    }
}

/// A reference column: a row of `table`, or none. With `cascade`, deleting that row deletes the
/// referencing one too.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone)]
pub struct Ref {
    table: String,
    cascade: bool,
}

#[pymethods]
impl Ref {
    #[new]
    #[pyo3(signature = (table, cascade = false))]
    fn new(table: String, cascade: bool) -> Self {
        Self { table, cascade }
    }
}

/// A column of exactly `size` floats.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone)]
pub struct Vector {
    size: u32,
}

#[pymethods]
impl Vector {
    #[new]
    fn new(size: u32) -> Self {
        Self { size }
    }
}

/// A colour column: linear RGB (or RGBA with `alpha`), shown as an sRGB colour.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone)]
pub struct Color {
    alpha: bool,
}

#[pymethods]
impl Color {
    #[new]
    #[pyo3(signature = (alpha = false))]
    fn new(alpha: bool) -> Self {
        Self { alpha }
    }
}

/// An angle column: a float in radians, shown in degrees.
#[pyclass(module = "mishmesh", frozen)]
#[derive(Clone)]
pub struct Angle;

#[pymethods]
impl Angle {
    #[new]
    fn new() -> Self {
        Self
    }
}

/// A string column holding one of `choices`, chosen from a menu: `mishmesh.Choice(["low",
/// "high"])`.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone)]
pub struct Choice {
    choices: Vec<String>,
}

#[pymethods]
impl Choice {
    #[new]
    fn new(choices: Vec<String>) -> Self {
        Self { choices }
    }
}

/// A column's type and how it's shown.
fn column_spec(
    value: &Bound<'_, PyAny>,
) -> PyResult<(mishmesh_store::ColumnKind, Option<mishmesh_store::Hint>)> {
    use mishmesh_store::{ColumnKind, Hint};
    if let Ok(c) = value.cast::<Color>() {
        let size = if c.get().alpha { 4 } else { 3 };
        return Ok((ColumnKind::Vector(size), Some(Hint::Color)));
    }
    if value.cast::<Angle>().is_ok() {
        return Ok((ColumnKind::Float, Some(Hint::Angle)));
    }
    if let Ok(c) = value.cast::<Choice>() {
        let choices = &c.get().choices;
        return Ok((
            ColumnKind::String,
            Some(Hint::Choices(choices.iter().cloned().collect())),
        ));
    }
    Ok((column_kind(value)?, None))
}

fn column_kind(value: &Bound<'_, PyAny>) -> PyResult<mishmesh_store::ColumnKind> {
    use mishmesh_store::ColumnKind;
    let py = value.py();
    if let Ok(r) = value.cast::<Ref>() {
        let r = r.get();
        return Ok(ColumnKind::Ref {
            table: r.table.clone(),
            cascade: r.cascade,
        });
    }
    if let Ok(v) = value.cast::<Vector>() {
        return Ok(ColumnKind::Vector(v.get().size));
    }
    let builtins = py.import("builtins")?;
    for (name, kind) in [
        ("bool", ColumnKind::Bool),
        ("int", ColumnKind::Int),
        ("float", ColumnKind::Float),
        ("str", ColumnKind::String),
    ] {
        if value.is(&builtins.getattr(name)?) {
            return Ok(kind);
        }
    }
    match value.extract::<String>().ok().as_deref() {
        Some("bool") => Ok(ColumnKind::Bool),
        Some("int") => Ok(ColumnKind::Int),
        Some("float") => Ok(ColumnKind::Float),
        Some("str") => Ok(ColumnKind::String),
        Some("floats") => Ok(ColumnKind::Floats),
        Some("json") => Ok(ColumnKind::Json),
        _ => Err(PyTypeError::new_err(format!(
            "a column type is bool, int, float, str, \"floats\", \"json\", mishmesh.Ref(...), \
             mishmesh.Vector(n), mishmesh.Color(), mishmesh.Angle() or mishmesh.Choice([...]), \
             not {}",
            value.repr()?
        ))),
    }
}

/// Defines a table of an extension's own (ADR-0015) in every document: `define_table(
/// "tags.Tag", {"node": mishmesh.Ref("Node", cascade=True), "tag": str, "weight": float})`.
/// `mishmesh.Color()`, `mishmesh.Angle()` and `mishmesh.Choice([...])` are columns of vectors,
/// floats and strings that the inspector shows as a colour, in degrees, and as a menu.
/// Authored tables (the default) are saved with the document and undoable; `kind="session"` ones
/// aren't saved. Defining it again with more columns adds them; changing or dropping a column is
/// refused. A file can bring a table along before its extension defines it; a definition that
/// doesn't fit it is reported by `Document.table`.
#[pyfunction]
#[pyo3(signature = (name, columns, kind = "authored"))]
fn define_table(name: String, columns: &Bound<'_, PyDict>, kind: &str) -> PyResult<()> {
    let class = match kind {
        "authored" => mishmesh_store::TableClass::Authored,
        "session" => mishmesh_store::TableClass::Session,
        other => return Err(PyKeyError::new_err(format!("no table kind {other}"))),
    };
    let mut hints = Vec::new();
    let columns = columns
        .iter()
        .map(|(name, kind)| {
            let name = name.extract::<String>()?;
            let (kind, hint) = column_spec(&kind)?;
            if let Some(hint) = hint {
                hints.push((name.clone(), hint));
            }
            Ok((name, kind))
        })
        .collect::<PyResult<Vec<_>>>()?;
    let spec = mishmesh_store::TableSpec {
        name,
        class,
        columns,
        hints,
    };
    // Mistakes in the definition itself show up here, against a fresh document; references to
    // tables Python defined earlier are fine.
    let mut scratch = mishmesh_runtime::Document::new();
    let mut tables = TABLES.lock().expect("tables lock");
    for earlier in tables.0.iter().filter(|t| t.name != spec.name) {
        let _ = scratch.define_table(earlier);
    }
    if let Some(earlier) = tables.0.iter().find(|t| t.name == spec.name) {
        scratch.define_table(earlier).map_err(command_error)?;
    }
    scratch.define_table(&spec).map_err(command_error)?;
    match tables.0.iter().position(|t| t.name == spec.name) {
        Some(i) => tables.0[i] = spec,
        None => tables.0.push(spec),
    }
    tables.1 += 1;
    Ok(())
}

/// Registers a Python function as a command: `@mishmesh.command("tools.grid", label="Grid",
/// menu="Tools")`. The function gets the document and the keyword arguments `run` was given;
/// everything it runs is one undo step, rolled back if it raises. Registering an id again
/// replaces the earlier function (reloading a script); built-in ids are refused.
#[pyfunction]
#[pyo3(signature = (id, label = None, menu = None, shortcuts = Vec::new()))]
fn command(
    py: Python<'_>,
    id: String,
    label: Option<String>,
    menu: Option<String>,
    shortcuts: Vec<String>,
) -> PyResult<Py<PyAny>> {
    if mishmesh_runtime::Document::new()
        .commands()
        .any(|c| c.id == id)
    {
        return Err(CommandError::new_err(format!("{id} is a built-in command")));
    }
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let info = RuntimeInfo {
        id: leak(id.clone()),
        label: leak(label.unwrap_or_else(|| id.clone())),
        menu: menu.map(leak),
        shortcuts: Box::leak(
            shortcuts
                .into_iter()
                .map(leak)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
    };
    let register = pyo3::types::PyCFunction::new_closure(
        py,
        None,
        None,
        move |args: &Bound<'_, PyTuple>, _kwargs| -> PyResult<Py<PyAny>> {
            let function = args.get_item(0)?;
            if !function.is_callable() {
                return Err(PyTypeError::new_err(
                    "@mishmesh.command decorates a function",
                ));
            }
            let mut scripts = SCRIPTS.lock().expect("scripts lock");
            let script = ScriptCommand {
                info,
                function: function.clone().unbind(),
            };
            match scripts.0.iter().position(|s| s.info.id == info.id) {
                Some(i) => scripts.0[i] = script,
                None => scripts.0.push(script),
            }
            scripts.1 += 1;
            Ok(function.unbind())
        },
    )?;
    Ok(register.into_any().unbind())
}

/// A reference to a row: its table and packed id. Commands take handles as arguments.
#[pyclass(module = "mishmesh", frozen, eq, hash, from_py_object)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Handle {
    #[pyo3(get)]
    table: String,
    #[pyo3(get)]
    id: u64,
}

#[pymethods]
impl Handle {
    #[new]
    fn new(table: String, id: u64) -> Self {
        Self { table, id }
    }

    fn __repr__(&self) -> String {
        let row = row_ref(self.id);
        format!("Handle('{}', {}v{})", self.table, row.index, row.generation)
    }
}

fn row_ref(id: u64) -> RowRef {
    RowRef {
        index: (id >> 32) as u32,
        generation: id as u32,
    }
}

fn bits(row: RowRef) -> u64 {
    (u64::from(row.index) << 32) | u64::from(row.generation)
}

/// One table: its columns and live rows. Iterating gives [`Row`]s.
#[pyclass(module = "mishmesh", unsendable)]
pub struct Table {
    document: Py<PyDocument>,
    id: TableId,
}

#[pymethods]
impl Table {
    #[getter]
    fn name(&self, py: Python<'_>) -> &'static str {
        self.document.borrow(py).table_name(self.id)
    }

    /// Column names, in order.
    #[getter]
    fn columns(&self, py: Python<'_>) -> Vec<&'static str> {
        self.document.borrow_mut(py).sync_scripts();
        let document = self.document.borrow(py);
        let doc = document.document.borrow();
        let store = doc.store();
        let info = store
            .schema()
            .find(|t| t.id == self.id)
            .expect("live table");
        info.columns.iter().map(|c| c.name()).collect()
    }

    /// "authored" (document data), "session" (editor state) or "derived" (caches).
    #[getter]
    fn kind(&self, py: Python<'_>) -> &'static str {
        let document = self.document.borrow(py);
        let doc = document.document.borrow();
        let store = doc.store();
        match store
            .schema()
            .find(|t| t.id == self.id)
            .expect("live table")
            .class
        {
            mishmesh_store::TableClass::Authored => "authored",
            mishmesh_store::TableClass::Session => "session",
            mishmesh_store::TableClass::Derived => "derived",
        }
    }

    /// The live rows, in storage order.
    fn rows(&self, py: Python<'_>) -> Vec<Row> {
        let document = self.document.borrow(py);
        document
            .document
            .borrow()
            .store()
            .rows_of(self.id)
            .map(|row| Row {
                document: self.document.clone_ref(py),
                table: self.id,
                row,
            })
            .collect()
    }

    /// Adds a row (to a table defined at run time) with these column values, the others at their
    /// defaults, and returns it. One undo step.
    #[pyo3(signature = (**values))]
    fn insert(&self, py: Python<'_>, values: Option<&Bound<'_, PyDict>>) -> PyResult<Row> {
        let document = self.document.bind(py);
        let name = document.borrow().table_name(self.id);
        let values = match values {
            Some(values) => py_to_json(values.as_any(), Handles::Tagged)?,
            None => Value::Object(Map::new()),
        };
        // The new row is the one the command inserted: read it from the journal.
        let cursor = document
            .borrow()
            .document
            .borrow_mut()
            .open_cursor(Some(&[self.id]));
        let result = document.borrow_mut().run_json(
            "table.insert",
            &serde_json::json!({ "table": name, "values": values }),
        );
        let read = document.borrow().document.borrow_mut().read_cursor(cursor);
        document.borrow().document.borrow_mut().close_cursor(cursor);
        notify(document);
        result?;
        let row = match read {
            CursorRead::Changes(sets) => sets
                .iter()
                .flat_map(|s| &s.tables)
                .filter(|t| t.table == self.id)
                .flat_map(|t| t.inserted.iter().copied())
                .next_back(),
            CursorRead::Resync => None,
        }
        .ok_or_else(|| CommandError::new_err("the inserted row wasn't found"))?;
        Ok(Row {
            document: self.document.clone_ref(py),
            table: self.id,
            row,
        })
    }

    fn __len__(&self, py: Python<'_>) -> usize {
        let document = self.document.borrow(py);
        document.document.borrow().store().rows_of(self.id).count()
    }

    fn __iter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let rows = PyList::new(py, self.rows(py))?;
        Ok(rows.as_any().try_iter()?.into_any().unbind())
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        format!(
            "<mishmesh.Table {}: {} rows>",
            self.name(py),
            self.__len__(py)
        )
    }
}

/// One row. Columns read as attributes (`row.name`); assigning one runs the `table.set` command.
#[pyclass(module = "mishmesh", unsendable)]
pub struct Row {
    document: Py<PyDocument>,
    table: TableId,
    row: RowRef,
}

impl Row {
    fn get(&self, py: Python<'_>, column: &str) -> PyResult<Py<PyAny>> {
        // Python may have grown the table's definition since.
        self.document.borrow_mut(py).sync_scripts();
        let document = self.document.borrow(py);
        let index = document.column(self.table, column).ok_or_else(|| {
            PyAttributeError::new_err(format!(
                "{} has no column {column}",
                document.table_name(self.table)
            ))
        })?;
        let value = document
            .document
            .borrow()
            .store()
            .reflect(self.table, self.row, index)
            .map_err(|e| CommandError::new_err(e.to_string()))?;
        dynamic_to_py(py, &value)
    }

    fn set(&self, py: Python<'_>, column: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let result = {
            let mut document = self.document.borrow_mut(py);
            document.sync_scripts();
            let table = document.table_name(self.table);
            let args = serde_json::json!({
                "table": table,
                "row": bits(self.row).to_string(),
                "column": column,
                "value": py_to_json(value, Handles::Tagged)?,
            });
            document.run_json("table.set", &args)
        };
        notify(self.document.bind(py));
        result
    }
}

#[pymethods]
impl Row {
    #[getter]
    fn handle(&self, py: Python<'_>) -> Handle {
        Handle {
            table: self.document.borrow(py).table_name(self.table).to_owned(),
            id: bits(self.row),
        }
    }

    /// Deletes the row (of a table defined at run time). One undo step.
    fn delete(&self, py: Python<'_>) -> PyResult<()> {
        let document = self.document.bind(py);
        let name = document.borrow().table_name(self.table);
        let result = document.borrow_mut().run_json(
            "table.delete",
            &serde_json::json!({ "table": name, "row": bits(self.row).to_string() }),
        );
        notify(document);
        result
    }

    /// Whether the row still exists.
    #[getter]
    fn alive(&self, py: Python<'_>) -> bool {
        let document = self.document.borrow(py);
        document
            .document
            .borrow()
            .store()
            .rows_of(self.table)
            .any(|row| row == self.row)
    }

    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.get(py, name)
    }

    fn __setattr__(&self, py: Python<'_>, name: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.set(py, name, value)
    }

    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.get(py, name)
            .map_err(|e| PyKeyError::new_err(e.value(py).to_string()))
    }

    fn __setitem__(&self, py: Python<'_>, name: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.set(py, name, value)
    }

    /// Every column's value, by name.
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let columns: Vec<&'static str> = {
            let document = self.document.borrow(py);
            let doc = document.document.borrow();
            let store = doc.store();
            let info = store
                .schema()
                .find(|t| t.id == self.table)
                .expect("live table");
            info.columns.iter().map(|c| c.name()).collect()
        };
        let dict = PyDict::new(py);
        for column in columns {
            dict.set_item(column, self.get(py, column)?)?;
        }
        Ok(dict)
    }

    fn __eq__(&self, other: &Row) -> bool {
        self.table == other.table && self.row == other.row
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        format!("<mishmesh.Row {}>", self.handle(py).__repr__())
    }
}

/// What a command looks like to frontends: id, label, menu and shortcuts.
#[pyclass(module = "mishmesh", frozen, get_all)]
#[derive(Clone)]
pub struct CommandInfo {
    id: String,
    label: String,
    menu: Option<String>,
    shortcuts: Vec<String>,
}

#[pymethods]
impl CommandInfo {
    fn __repr__(&self) -> String {
        format!("<mishmesh.CommandInfo {} '{}'>", self.id, self.label)
    }
}

/// How handles turn into JSON: as their packed id (command arguments) or tagged with their table
/// (values for `table.set`).
#[derive(Clone, Copy)]
enum Handles {
    AsIds,
    Tagged,
}

fn py_to_json(value: &Bound<'_, PyAny>, handles: Handles) -> PyResult<Value> {
    if value.is_none() {
        return Ok(Value::Null);
    }
    if let Ok(handle) = value.cast::<Handle>() {
        let handle = handle.get();
        return Ok(match handles {
            // A decimal string, which every command accepts and JSON doubles can't mangle.
            Handles::AsIds => Value::String(handle.id.to_string()),
            Handles::Tagged => {
                serde_json::json!({ "$table": handle.table, "$id": handle.id.to_string() })
            }
        });
    }
    if value.is_instance_of::<PyBool>() {
        return Ok(Value::Bool(value.extract()?));
    }
    if value.is_instance_of::<PyInt>() {
        return match value.extract::<i64>() {
            Ok(i) => Ok(Value::from(i)),
            Err(_) => Ok(Value::from(value.extract::<u64>()?)),
        };
    }
    if value.is_instance_of::<PyFloat>() {
        return Ok(
            serde_json::Number::from_f64(value.extract()?).map_or(Value::Null, Value::Number)
        );
    }
    if value.is_instance_of::<PyString>() {
        return Ok(Value::String(value.extract()?));
    }
    if let Ok(dict) = value.cast::<PyDict>() {
        let mut map = Map::new();
        for (key, item) in dict.iter() {
            let key: String = key
                .extract()
                .map_err(|_| PyTypeError::new_err("dict keys must be strings"))?;
            map.insert(key, py_to_json(&item, handles)?);
        }
        return Ok(Value::Object(map));
    }
    if value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>() {
        return value
            .try_iter()?
            .map(|item| py_to_json(&item?, handles))
            .collect::<PyResult<Vec<_>>>()
            .map(Value::Array);
    }
    // Anything else iterable (a NumPy array, a range): as a list.
    if let Ok(items) = value.try_iter() {
        return items
            .map(|item| py_to_json(&item?, handles))
            .collect::<PyResult<Vec<_>>>()
            .map(Value::Array);
    }
    Err(PyTypeError::new_err(format!(
        "can't pass a {} to the document",
        value.get_type().name()?
    )))
}

fn dynamic_to_py(py: Python<'_>, value: &Dynamic) -> PyResult<Py<PyAny>> {
    Ok(match value {
        Dynamic::None => py.None(),
        Dynamic::Bool(b) => PyBool::new(py, *b).to_owned().into_any().unbind(),
        Dynamic::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
        Dynamic::Float(f) => f.into_pyobject(py)?.into_any().unbind(),
        Dynamic::String(s) => s.into_pyobject(py)?.into_any().unbind(),
        Dynamic::List(items) => PyList::new(
            py,
            items
                .iter()
                .map(|item| dynamic_to_py(py, item))
                .collect::<PyResult<Vec<_>>>()?,
        )?
        .into_any()
        .unbind(),
        Dynamic::Map(fields) => {
            let dict = PyDict::new(py);
            for (key, item) in fields {
                dict.set_item(key, dynamic_to_py(py, item)?)?;
            }
            dict.into_any().unbind()
        }
        Dynamic::Handle { table, id } => Handle {
            table: (*table).to_owned(),
            id: *id,
        }
        .into_pyobject(py)?
        .into_any()
        .unbind(),
        Dynamic::Data { .. } => json_to_py(py, &to_json(value))?,
    })
}

fn json_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    Ok(match value {
        Value::Null => py.None(),
        Value::Bool(b) => PyBool::new(py, *b).to_owned().into_any().unbind(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into_pyobject(py)?.into_any().unbind(),
            None => n.as_f64().into_pyobject(py)?.into_any().unbind(),
        },
        Value::String(s) => s.into_pyobject(py)?.into_any().unbind(),
        Value::Array(items) => PyList::new(
            py,
            items
                .iter()
                .map(|item| json_to_py(py, item))
                .collect::<PyResult<Vec<_>>>()?,
        )?
        .into_any()
        .unbind(),
        Value::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, json_to_py(py, item)?)?;
            }
            dict.into_any().unbind()
        }
    })
}

#[pymodule]
fn mishmesh(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyDocument>()?;
    m.add_class::<Handle>()?;
    m.add_class::<Table>()?;
    m.add_class::<Row>()?;
    m.add_class::<CommandInfo>()?;
    m.add_class::<Changes>()?;
    m.add_class::<TableChanges>()?;
    m.add_class::<Subscription>()?;
    m.add_function(wrap_pyfunction!(command, m)?)?;
    m.add_function(wrap_pyfunction!(app_document, m)?)?;
    m.add_function(wrap_pyfunction!(define_table, m)?)?;
    m.add_class::<Ref>()?;
    m.add_class::<Vector>()?;
    m.add_class::<Color>()?;
    m.add_class::<Angle>()?;
    m.add_class::<Choice>()?;
    m.add("CommandError", m.py().get_type::<CommandError>())?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

/// The Qt app's side (ADR-0008): it starts the interpreter with `mishmesh` built in, shares its
/// document (`mishmesh.app_document()`), runs console input and scripts, runs Python commands its
/// menus offer, and tells subscribers about changes it made. Main thread only, like the app's
/// document.
pub mod embed {
    use std::cell::RefCell;
    use std::sync::Once;

    use pyo3::prelude::*;
    use pyo3::types::{PyDict, PyModule};

    use super::{PyDocument, SCRIPTS, SharedDocument, json_to_py, notify};

    thread_local! {
        /// The app's document as Python sees it.
        static APP: RefCell<Option<Py<PyDocument>>> = const { RefCell::new(None) };
        /// The console's globals, kept between inputs.
        static CONSOLE: RefCell<Option<Py<PyDict>>> = const { RefCell::new(None) };
    }

    /// Runs console input: an expression's value is printed as the REPL would, anything printed
    /// is captured, and an exception becomes its traceback.
    const CONSOLE_CODE: &std::ffi::CStr = cr#"
import io, sys, traceback

def run(source, namespace):
    out = io.StringIO()
    saved = sys.stdout, sys.stderr
    sys.stdout = sys.stderr = out
    try:
        try:
            code = compile(source, "<console>", "eval")
        except SyntaxError:
            exec(compile(source, "<console>", "exec"), namespace)
        else:
            value = eval(code, namespace)
            if value is not None:
                print(repr(value))
    except BaseException as error:
        # Leave out this function's own frame.
        traceback.print_exception(type(error), error, error.__traceback__.tb_next)
    finally:
        sys.stdout, sys.stderr = saved
    return out.getvalue()
"#;

    /// Completes console input: the dotted name before the cursor, from the console's names (and
    /// keywords and built-ins), each with what it is, its signature and its documentation's
    /// first paragraph.
    const COMPLETE_CODE: &std::ffi::CStr = cr#"
import builtins, inspect, json, keyword, re, rlcompleter

def _resolve(name, namespace):
    parts = name.split(".")
    if parts[0] in namespace:
        value = namespace[parts[0]]
    elif hasattr(builtins, parts[0]):
        value = getattr(builtins, parts[0])
    else:
        raise LookupError(name)
    for part in parts[1:]:
        value = getattr(value, part)
    return value

def _describe(value):
    if inspect.ismodule(value):
        kind = "module"
    elif inspect.isclass(value):
        kind = "class"
    elif inspect.isbuiltin(value):
        owner = getattr(value, "__self__", None)
        kind = "function" if owner is None or inspect.ismodule(owner) else "method"
    elif inspect.ismethod(value) or inspect.ismethoddescriptor(value) or type(value).__name__ == "method-wrapper":
        kind = "method"
    elif callable(value):
        kind = "function"
    else:
        kind = type(value).__name__
    signature = ""
    if callable(value):
        try:
            signature = str(inspect.signature(value))
        except (TypeError, ValueError):
            text = getattr(value, "__text_signature__", None)
            signature = text.replace("$self, ", "").replace("$self", "") if text else "(…)"
    doc = ""
    if kind in ("module", "class", "method", "function"):
        doc = inspect.getdoc(value) or ""
    elif not isinstance(value, (int, float, str, bytes, bool, list, dict, tuple, set, type(None))):
        doc = inspect.getdoc(type(value)) or ""
    return kind, signature, doc.split("\n\n")[0].strip()

def complete(line, namespace):
    match = re.search(r"[A-Za-z_][\w.]*$", line)
    text = match.group(0) if match else ""
    start = match.start() if match else len(line)
    completer = rlcompleter.Completer(namespace)
    private = text.rsplit(".", 1)[-1].startswith("_")
    items, seen = [], set()
    index = 0
    while len(items) < 200:
        try:
            found = completer.complete(text, index)
        except Exception:
            break
        index += 1
        if found is None:
            break
        name = found.rstrip("( ")
        if name in seen:
            continue
        seen.add(name)
        if not private and name.rsplit(".", 1)[-1].startswith("_"):
            continue
        if keyword.iskeyword(name) or keyword.issoftkeyword(name):
            items.append({"text": name, "kind": "keyword", "signature": "", "doc": ""})
            continue
        try:
            kind, signature, doc = _describe(_resolve(name, namespace))
        except Exception:
            kind, signature, doc = "name", "", ""
        # A property: what it is, by its own documentation.
        if "." in name:
            owner_name, attribute = name.rsplit(".", 1)
            try:
                static = inspect.getattr_static(_resolve(owner_name, namespace), attribute)
            except Exception:
                static = None
            if isinstance(static, property) or type(static).__name__ == "getset_descriptor":
                kind = "property"
                doc = (inspect.getdoc(static) or doc).split("\n\n")[0].strip()
        items.append({"text": name, "kind": kind, "signature": signature, "doc": doc})
    return json.dumps({"start": start, "items": items})
"#;

    static START: Once = Once::new();

    /// Whether [`start`] ran: until then nothing here may touch Python.
    pub fn started() -> bool {
        START.is_completed()
    }

    /// Starts the interpreter (once), with `mishmesh` as a built-in module, `paths` added to
    /// `sys.path`, and `document` as the app's document.
    pub fn start(document: SharedDocument, paths: &[String]) -> Result<(), String> {
        START.call_once(|| {
            pyo3::append_to_inittab!(mishmesh_module);
            Python::initialize();
        });
        Python::attach(|py| -> PyResult<()> {
            let sys_path = py.import("sys")?.getattr("path")?;
            for path in paths.iter().rev() {
                sys_path.call_method1("insert", (0, path))?;
            }
            let namespace = PyDict::new(py);
            namespace.set_item("mishmesh", py.import("mishmesh")?)?;
            namespace.set_item("__name__", "__console__")?;
            CONSOLE.with(|c| *c.borrow_mut() = Some(namespace.unbind()));
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        set_document(document);
        Ok(())
    }

    /// Makes `document` the app's document (after opening another file). Python documents that
    /// scripts kept from before still work on the old one, which lives as long as they do.
    pub fn set_document(document: SharedDocument) {
        Python::attach(|py| {
            let app = Py::new(py, PyDocument::shared(document)).expect("allocating a Document");
            CONSOLE.with(|c| {
                if let Some(namespace) = c.borrow().as_ref() {
                    let _ = namespace.bind(py).set_item("doc", app.clone_ref(py));
                }
            });
            APP.with(|a| *a.borrow_mut() = Some(app));
        });
        sync_commands();
    }

    /// Brings Python commands registered since into the app document's registry, so the app's
    /// menus can list them.
    fn sync_commands() {
        Python::attach(|py| {
            if let Some(app) = app_document(py) {
                app.bind(py).borrow_mut().sync_scripts();
            }
        });
    }

    pub(super) fn app_document(py: Python<'_>) -> Option<Py<PyDocument>> {
        APP.with(|a| a.borrow().as_ref().map(|d| d.clone_ref(py)))
    }

    /// Runs console input (`doc` is the app's document, `mishmesh` is imported) and returns what
    /// it printed, its value or its traceback.
    pub fn run(source: &str) -> String {
        let output = Python::attach(|py| {
            let result = (|| -> PyResult<String> {
                let console = PyModule::from_code(py, CONSOLE_CODE, c"<console>", c"_console")?;
                let namespace = CONSOLE
                    .with(|c| c.borrow().as_ref().map(|n| n.clone_ref(py)))
                    .ok_or_else(|| pyo3::exceptions::PyRuntimeError::new_err("not started"))?;
                console
                    .getattr("run")?
                    .call1((source, namespace))?
                    .extract()
            })();
            result.unwrap_or_else(|e| e.to_string())
        });
        sync_commands();
        output
    }

    /// Completions for the console line `line` (completing its end), as JSON: `{"start": the
    /// replaced text's start, in characters, "items": [{"text", "kind", "signature", "doc"}]}`.
    pub fn complete(line: &str) -> String {
        Python::attach(|py| {
            let result = (|| -> PyResult<String> {
                let module = PyModule::from_code(py, COMPLETE_CODE, c"<complete>", c"_complete")?;
                let namespace = CONSOLE
                    .with(|c| c.borrow().as_ref().map(|n| n.clone_ref(py)))
                    .ok_or_else(|| pyo3::exceptions::PyRuntimeError::new_err("not started"))?;
                module
                    .getattr("complete")?
                    .call1((line, namespace))?
                    .extract()
            })();
            result.unwrap_or_else(|_| r#"{"start":0,"items":[]}"#.to_owned())
        })
    }

    /// Runs a script file, as `python path` would (its `__name__` is `"__main__"`).
    pub fn run_file(path: &str) -> Result<(), String> {
        let result = Python::attach(|py| -> PyResult<()> {
            py.import("runpy")?
                .call_method1("run_path", (path, py.None(), "__main__"))?;
            Ok(())
        })
        .map_err(|e| Python::attach(|py| traceback(py, e)));
        sync_commands();
        result
    }

    /// Runs code in a fresh namespace; an exception becomes the error, with its traceback.
    pub fn exec(source: &str) -> Result<(), String> {
        let source = std::ffi::CString::new(source).map_err(|e| e.to_string())?;
        let result = Python::attach(|py| -> PyResult<()> {
            let globals = PyDict::new(py);
            py.run(&source, Some(&globals), None)
        })
        .map_err(|e| Python::attach(|py| traceback(py, e)));
        sync_commands();
        result
    }

    /// Changes whenever a Python command is registered; brings the app document's registry up to
    /// date first.
    pub fn commands_version() -> u64 {
        sync_commands();
        SCRIPTS.lock().expect("scripts lock").1
    }

    /// Whether `id` is a command written in Python.
    pub fn is_script(id: &str) -> bool {
        SCRIPTS
            .lock()
            .expect("scripts lock")
            .0
            .iter()
            .any(|s| s.info.id == id)
    }

    /// Runs a Python command on the app's document, with JSON arguments as the app passes them.
    /// The document mustn't be borrowed meanwhile: the command uses it.
    pub fn run_script(id: &str, args_json: &str) -> Result<(), String> {
        Python::attach(|py| -> PyResult<()> {
            let app = app_document(py)
                .ok_or_else(|| pyo3::exceptions::PyRuntimeError::new_err("no app document"))?;
            let args: serde_json::Value = serde_json::from_str(args_json)
                .map_err(|e| pyo3::exceptions::PyValueError::new_err(e.to_string()))?;
            let kwargs = json_to_py(py, &args)?;
            let kwargs = kwargs.bind(py).cast::<PyDict>().ok().cloned();
            PyDocument::run(app.bind(py), id, kwargs.as_ref())
        })
        .map_err(|e| Python::attach(|py| traceback(py, e)))
    }

    /// Calls the app document's subscribers with what changed since they last heard. The app
    /// calls it after its own changes (commands from menus, gizmo drags).
    pub fn notify_app() {
        Python::attach(|py| {
            if let Some(app) = app_document(py) {
                notify(app.bind(py));
            }
        });
    }

    fn traceback(py: Python<'_>, error: PyErr) -> String {
        let formatted = (|| -> PyResult<String> {
            let lines = py
                .import("traceback")?
                .call_method1("format_exception", (error.clone_ref(py).into_value(py),))?;
            Ok(lines.extract::<Vec<String>>()?.concat())
        })();
        formatted.unwrap_or_else(|_| error.to_string())
    }

    use super::mishmesh as mishmesh_module;
}

/// The app's document, when running inside the MishMesh app; `None` in plain Python.
#[pyfunction]
fn app_document(py: Python<'_>) -> Option<Py<PyDocument>> {
    embed::app_document(py)
}
