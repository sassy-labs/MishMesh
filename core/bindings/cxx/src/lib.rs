//! The C++ bridge of the MishMesh core, built with cxx, for the Qt frontend.
//!
//! One of the core's binding crates (`core/bindings/*`). Bindings are leaf crates: they depend on
//! the core crates, never the other way round. Python, WASM and C bindings will be siblings.
//!
//! The bridge module below is the whole boundary: shared structs, Rust types exposed as opaque
//! C++ classes, and free functions. CMake generates the matching C++ header with Corrosion's
//! `corrosion_add_cxxbridge`, so the two sides can't drift apart.
//!
//! Rules (see `docs/architecture/05-frontend-boundary.md`): no Qt types cross the bridge,
//! recoverable errors are `Result` (a `rust::Error` exception in C++), and every function
//! documents its thread affinity.

use std::cell::{Ref, RefCell, RefMut};
use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use mishmesh_document::Node;
use mishmesh_runtime::math::euler_degrees_from_quat;
use mishmesh_runtime::progress::Progress;
use mishmesh_runtime::{OutlinerKind, SelectMode, pack, unpack};
use mishmesh_runtime::{images, occlusion};
use mishmesh_store::{Handle, Read};
use mishmesh_viewport::{Button, GizmoMode, Modifiers, NativeSurface};

#[cxx::bridge(namespace = "mishmesh")]
mod ffi {
    /// Semantic version of the core library.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Version {
        major: u32,
        minor: u32,
        patch: u32,
    }

    /// Kind of native window in a `SurfaceHandle`. More platforms join as they're tested.
    enum SurfacePlatform {
        /// macOS: `window` is an `NSView*`.
        AppKit,
        /// Windows: `window` is an `HWND`.
        Win32,
        /// X11 (also under XWayland): `window` is an `xcb_window_t`, `display` the
        /// `xcb_connection_t*` it belongs to.
        Xcb,
    }

    /// A native window to render into, as the platform hands it out (`QWindow::winId()`).
    struct SurfaceHandle {
        platform: SurfacePlatform,
        window: usize,
        /// The display connection, where the platform has one (X11); 0 elsewhere.
        display: usize,
    }

    /// How File → Export… compresses (ADR-0018).
    enum ExportCompression {
        /// What Save writes. (Not `None`, which X11 headers define as a macro.)
        Uncompressed,
        /// `EXT_meshopt_compression`; lossless unless `quantize`.
        Meshopt,
        /// `KHR_draco_mesh_compression`; always quantized.
        Draco,
    }

    /// How File → Export… writes the images textures show (ADR-0033).
    enum ExportTextures {
        /// As Save writes them.
        Keep,
        /// KTX2 (`KHR_texture_basisu`): ETC1S for colour, UASTC for other data.
        Ktx2Automatic,
        /// KTX2, ETC1S everywhere: smallest.
        Ktx2Etc1s,
        /// KTX2, UASTC everywhere: highest quality.
        Ktx2Uastc,
    }

    /// File → Export…'s options. The bits apply when quantizing.
    struct ExportSettings {
        compression: ExportCompression,
        textures: ExportTextures,
        /// With KTX2 textures, keep the original images for viewers without the extension.
        texture_fallback: bool,
        /// Write MikkTSpace tangents where materials need them and primitives have none
        /// (ADR-0034).
        tangents: bool,
        /// Write `.glb` files as GLBv3, the glTF 2.1 draft's container (ADR-0062).
        glb_v3: bool,
        quantize: bool,
        /// Only the selected nodes, with what they need (ADR-0048).
        selection_only: bool,
        position_bits: u8,
        normal_bits: u8,
        texcoord_bits: u8,
        color_bits: u8,
        generic_bits: u8,
    }

    /// One outliner row, in display order.
    struct OutlinerRow {
        depth: u32,
        /// 0: scene, 1: node in a scene, 2: node outside any scene, 3: a node's component.
        kind: u8,
        /// Packed node handle (a component's node); 0 for scene rows.
        node: u64,
        /// Packed scene handle, for scene rows.
        scene: u64,
        label: String,
        has_children: bool,
        /// A component's table and packed row, to inspect it.
        table: String,
        row: u64,
        /// For a scene row, whether it's the default scene.
        default_scene: bool,
        /// For a scene row, whether the editor shows it (ADR-0020).
        viewed: bool,
    }

    /// The properties panel's view of a node.
    struct NodeProperties {
        /// False if the node no longer exists.
        exists: bool,
        name: String,
        translation: [f32; 3],
        /// Euler angles in degrees, XYZ (see `mishmesh_runtime::math`).
        rotation_euler: [f32; 3],
        scale: [f32; 3],
        /// Whether the node is stored and written as a matrix rather than TRS (ADR-0064).
        matrix: bool,
    }

    /// The properties panel's view of the light a node places (`KHR_lights_punctual`).
    struct LightProperties {
        /// False if the node places no light.
        exists: bool,
        /// The light's packed handle, for `table.set` on the `Light` table.
        light: u64,
        /// 0 directional (sun), 1 point, 2 spot.
        kind: u8,
        color: [f32; 3],
        intensity: f32,
        has_range: bool,
        range: f32,
        inner_cone_degrees: f32,
        outer_cone_degrees: f32,
    }

    /// A command, for menus and shortcuts.
    struct CommandInfo {
        id: String,
        label: String,
        /// Empty if it has no menu entry.
        menu: String,
        /// Portable shortcut texts, the one menus show first; empty if it has none.
        shortcuts: Vec<String>,
        enabled: bool,
        /// For a mode or toggle, whether it's on (`has_check` says whether it is one).
        has_check: bool,
        checked: bool,
    }

    /// A submenu whose shortcuts pop it up at the pointer.
    struct MenuInfo {
        /// As commands' `menu` names it, e.g. `Mesh/Merge`.
        path: String,
        shortcuts: Vec<String>,
    }

    /// One animation, for the timeline.
    /// A material variant (`KHR_materials_variants`).
    /// Where an object dragged over a viewport would land (see `Viewport::drop_at`).
    struct DropPoint {
        /// The node under the pointer, packed; 0 if none.
        node: u64,
        /// The point dropped on, in world space.
        x: f32,
        y: f32,
        z: f32,
    }

    struct VariantInfo {
        /// Packed handle.
        id: u64,
        /// Empty if it has none.
        name: String,
    }

    struct AnimationInfo {
        /// Packed handle.
        id: u64,
        /// Empty if it has none.
        name: String,
        /// Seconds: its last key's time.
        duration: f32,
    }

    /// The playback state (ADR-0016).
    struct PlaybackInfo {
        /// Packed handle of the active animation; 0 for the rest pose.
        animation: u64,
        /// Seconds.
        time: f32,
        playing: bool,
        /// Frames per second the timeline counts in.
        frame_rate: f32,
    }

    /// Decoded pixels, rows top first, four bytes each.
    struct ImagePixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    }

    /// A file's bytes and the extension they call for (`png`, `csv`, …), empty when there's
    /// nothing to write.
    struct FileBytes {
        bytes: Vec<u8>,
        extension: String,
    }

    /// What changed since the last `Document::update`.
    struct Changes {
        document: bool,
        outliner: bool,
        selection: bool,
        /// The animation pose changed (another frame): redraw.
        pose: bool,
        /// An edit deleted objects the file's interactivity graphs may name by index (ADR-0019).
        interactivity: bool,
    }

    extern "Rust" {
        /// An open document. Model thread.
        type Document;

        /// An empty document with one scene.
        fn new_document() -> Box<Document>;

        /// Opens a `.gltf` or `.glb` file; referenced files load from its directory.
        fn open_document(path: &str) -> Result<Box<Document>>;
        /// A `.gltf` or `.glb` file, with the files it references, packed into one glTF binary for
        /// `import.model` and `import.materials` (ADR-0043).
        fn package_gltf_file(path: &str) -> Result<Vec<u8>>;

        /// Saves as `.glb` or `.gltf` (by extension). A `.gltf` gets its `.bin` and external
        /// images written next to it.
        fn save(self: &mut Document, path: &str) -> Result<()>;

        /// Writes a copy as `.glb` or `.gltf` (by extension) with export options. The document
        /// isn't marked saved.
        fn export_to(self: &Document, path: &str, settings: &ExportSettings) -> Result<()>;

        /// The default export options: no compression, with the default bits filled in.
        fn default_export_settings() -> ExportSettings;

        fn is_modified(self: &Document) -> bool;

        /// Whether the file carries `KHR_interactivity` graphs, kept but not run (ADR-0019).
        fn has_interactivity(self: &Document) -> bool;

        /// Changes with every commit, from anywhere (Python scripts included): compare it to see
        /// whether the document changed behind the UI's back.
        fn revision(self: &Document) -> u64;

        /// Reads what changed since the last call and updates the view models.
        fn update(self: &mut Document) -> Changes;

        fn outliner(self: &Document) -> Vec<OutlinerRow>;

        /// The inspector's sections for a row of a table, as JSON (ADR-0020).
        fn inspect(self: &Document, table: &str, row: u64) -> String;

        /// The rows of a table a reference can point at, as JSON: `[{"row", "title"}]`.
        fn rows(self: &Document, table: &str) -> String;

        /// The content browser's collections, as JSON (ADR-0020).
        fn assets(self: &Document) -> String;

        /// Selected nodes (packed handles), the active one last.
        fn selection(self: &Document) -> Vec<u64>;

        /// `mode`: 0 replace, 1 add, 2 toggle.
        fn select(self: &mut Document, nodes: &[u64], mode: u8);

        /// The physics simulation (ADR-0029): whether it runs, starting it from where the
        /// bodies are, advancing it by `seconds` (false if it isn't running), stopping it.
        fn physics_running(self: &Document) -> bool;
        fn physics_start(self: &mut Document);
        fn physics_step(self: &mut Document, seconds: f32) -> bool;
        fn physics_stop(self: &mut Document);

        fn node_properties(self: &Document, node: u64) -> NodeProperties;
        fn light_properties(self: &Document, node: u64) -> LightProperties;

        /// The document's material variants, in document order.
        fn material_variants(self: &Document) -> Vec<VariantInfo>;
        /// The shown variant's packed handle; 0 when the default materials show.
        fn shown_variant(self: &Document) -> u64;

        /// The document's animations, in document order.
        fn animations(self: &Document) -> Vec<AnimationInfo>;
        /// What's playing, for the timeline.
        fn playback(self: &Document) -> PlaybackInfo;
        /// The times (seconds) of the selected nodes' keys in the active animation, sorted.
        fn selected_key_times(self: &Document) -> Vec<f32>;

        fn commands(self: &Document) -> Vec<CommandInfo>;
        /// Whether a mode or toggle command is on now (false for ordinary commands).
        fn checked_command(self: &Document, id: &str) -> bool;
        fn menus(self: &Document) -> Vec<MenuInfo>;

        /// Runs a command; `args_json` is a JSON object (`"{}"` for none).
        fn run(self: &mut Document, id: &str, args_json: &str) -> Result<()>;
        /// Whether the command can run now.
        fn can_run(self: &Document, id: &str) -> bool;
        /// The arguments command `id` offers fields for (ADR-0049), as a JSON array of
        /// `{"name", "label", "kind", "default", "min", "max"}`; kind is length, count, factor,
        /// vector (three lengths), angle (degrees) or scale (three factors).
        fn command_params(self: &Document, id: &str) -> String;
        /// The last operation, if it can still be adjusted (ADR-0049), as JSON: `{"id", "label",
        /// "args", "params"}`; empty if there's none.
        fn last_operation(self: &Document) -> String;
        /// Undoes the last operation and runs it again with `args_json` over its arguments, as one
        /// undo step (ADR-0049).
        fn adjust_last(self: &mut Document, args_json: &str) -> Result<()>;

        fn undo(self: &mut Document) -> bool;
        fn redo(self: &mut Document) -> bool;
        /// Empty if there's nothing to undo.
        fn undo_label(self: &Document) -> String;
        fn redo_label(self: &Document) -> String;

        /// A continuous edit: commands until `end_interaction` undo as one step.
        fn begin_interaction(self: &mut Document, label: &str);
        fn end_interaction(self: &mut Document);
        fn cancel_interaction(self: &mut Document);
        /// Whether one is open (the controller's, or a viewport drag's or brush stroke's).
        fn interacting(self: &Document) -> bool;
    }

    // The embedded Python interpreter (ADR-0008), main thread only. Scripts see the app's
    // document as `mishmesh.app_document()` (and `doc` in the console).
    extern "Rust" {
        /// Whether this build has Python.
        fn python_available() -> bool;
        /// Starts the interpreter with `document` as the app's; `paths` go first on `sys.path`.
        fn python_start(document: &Document, paths: Vec<String>) -> Result<()>;
        /// Makes `document` the app's document (after opening another file).
        fn python_set_document(document: &Document);
        /// Runs console input; returns what it printed, its value or its traceback.
        fn python_run(source: &str) -> String;
        /// Completions for the end of console line `line`, as JSON: `{"start", "items": [{"text",
        /// "kind", "signature", "doc"}]}`.
        fn python_complete(line: &str) -> String;
        /// Runs a script file as `python path` would.
        fn python_run_file(path: &str) -> Result<()>;
        /// Runs code in a fresh namespace; an exception becomes the error, with its traceback.
        fn python_exec(source: &str) -> Result<()>;
        /// Changes whenever a Python command is registered (from any script, at any time), after
        /// bringing the app document's registry up to date: compare it to refresh the menus.
        fn python_commands_version() -> u64;
    }

    extern "Rust" {
        /// The GPU device, shared by all viewports.
        type Gpu;
        /// One viewport rendering into one native window.
        type Viewport;
        /// A long task running off the model thread, such as a bake; the toolbar shows its
        /// progress. Dropping it cancels it.
        type Task;

        /// Returns the core library version. Any thread.
        fn version() -> Version;

        /// Returns the core library version as text, e.g. `0.1.0`. Any thread.
        fn version_string() -> String;

        /// How objects of `table` drop onto the scene (`object.drop`): 0 not at all, 1 onto a
        /// node under the pointer (materials, textures), 2 anywhere, as a new node (meshes,
        /// cameras, lights).
        fn drop_kind(table: &str) -> u8;
        /// Whether objects of `table` dropped onto a node in the outliner or the properties
        /// panel become its components (`object.drop` with `attach`).
        fn attaches_to_node(table: &str) -> bool;

        /// Opens the GPU device; blocks until it's ready. Model thread.
        fn create_gpu() -> Result<Box<Gpu>>;

        /// Adapter name and backend, e.g. `Apple M3 Pro (Metal)`. Any thread.
        fn adapter_summary(self: &Gpu) -> String;
        /// Lights every viewport with an equirectangular HDR image (`.hdr`, `.exr` bytes); an empty
        /// slice brings back the studio. Throws if the image can't be read.
        fn set_environment(self: &Gpu, image: &[u8]) -> Result<()>;

        /// An asset's preview (ADR-0020): `size` × `size` RGBA8 pixels, rows top to bottom, of a
        /// material on a sphere or a mesh on its own; empty for other objects. Leaves the document
        /// as it was. Blocks until the GPU is done. Model thread.
        fn render_preview(
            self: &Gpu,
            document: &Document,
            table: &str,
            row: u64,
            size: u32,
        ) -> Vec<u8>;
        /// `render_preview` with the camera turned `yaw` and `pitch` radians further about the
        /// object, for a larger preview the pointer turns. Model thread.
        fn render_preview_turned(
            self: &Gpu,
            document: &Document,
            table: &str,
            row: u64,
            size: u32,
            yaw: f32,
            pitch: f32,
        ) -> Vec<u8>;
        /// Starts baking ambient occlusion or thickness (`bake.occlusion`'s arguments) in the
        /// background (ADR-0028): on the GPU, or the CPU's cores if the GPU fails. Throws if the
        /// arguments are wrong. Model thread.
        fn start_occlusion_bake(
            self: &Gpu,
            document: &Document,
            args_json: &str,
        ) -> Result<Box<Task>>;

        /// Starts converting several images, or every one (`image.convert`'s arguments without
        /// `image`), on other threads. Throws if the arguments are wrong. Model thread.
        fn start_image_conversion(document: &Document, args_json: &str) -> Result<Box<Task>>;

        /// Whether objects of `table` have previews.
        fn previewable(table: &str) -> bool;

        /// What the task does, e.g. `Baking Ambient Occlusion`. Any thread.
        fn label(self: &Task) -> String;
        /// What it did once it's done, e.g. `Ambient Occlusion Baked`. Any thread.
        fn outcome(self: &Task) -> String;
        /// From 0 to 1. Any thread.
        fn progress(self: &Task) -> f32;
        /// Whether it has stopped, done or cancelled, and `finish` won't wait.
        fn finished(self: &Task) -> bool;
        /// Asks it to stop soon.
        fn cancel(self: &Task);
        /// Waits for the task and puts its result into the document as one undo step. False if
        /// it was cancelled; throws if the result no longer fits (the mesh was deleted). Model
        /// thread.
        fn finish(self: &mut Task, document: &mut Document) -> Result<bool>;

        /// What the document holds, as JSON: `{"scenes", "nodes", "meshes", "triangles",
        /// "materials", "textures", "animations"}`.
        fn document_stats(document: &Document) -> String;
        /// The sculpt and weight paint brush, as JSON: `{"mode", "tool", "radius", "strength",
        /// "symmetry", "joint", "joints"}` (see `mishmesh_runtime::brush::describe`).
        fn brush_state(document: &Document) -> String;
        /// Proportional editing, as JSON: `{"enabled", "radius", "falloff", "falloffs"}` (see
        /// `mishmesh_runtime::proportional::describe`).
        fn proportional_state(document: &Document) -> String;
        /// An image's (or a texture's image's) size and format, as JSON: `{"image", "width",
        /// "height", "format", "bytes", "name", "uri"}`, or `null`.
        fn image_info(document: &Document, table: &str, row: u64) -> String;
        /// An image's (or a texture's image's) pixels at full size, RGBA, sRGB; empty when it
        /// can't be read.
        fn image_pixels(document: &Document, table: &str, row: u64) -> ImagePixels;
        /// An image's (or a texture's image's) own bytes, to save as a file (ADR-0048).
        fn image_file(document: &Document, table: &str, row: u64) -> FileBytes;
        /// One accessor's data as a `csv` or `bin` file (ADR-0048). `at` is JSON
        /// `{"table", "row", "column", "name"?, "target"?}`.
        fn accessor_file(document: &Document, at: &str, format: &str) -> Result<Vec<u8>>;

        /// A typed value for a parameter of `kind` (length, count, factor or vector), read with
        /// units and arithmetic (ADR-0049): `5cm`, `0.1*2`, `50%`. NaN if it doesn't read.
        fn parse_value(text: &str, kind: &str) -> f64;
        /// How a value of `kind` reads in a field: `0.1 m`, `50%`, `3`.
        fn format_value(value: f64, kind: &str) -> String;

        /// Creates a viewport for a native window at `width` × `height` physical pixels. The
        /// window must stay alive until the viewport is destroyed. Model thread.
        unsafe fn create_viewport(
            self: &Gpu,
            surface: SurfaceHandle,
            width: u32,
            height: u32,
        ) -> Result<Box<Viewport>>;

        /// Resizes to `width` × `height` physical pixels; zero sizes are ignored. Model thread.
        fn resize(self: &mut Viewport, width: u32, height: u32);

        /// Renders the document and presents the frame. `false` if the frame was skipped
        /// (occluded window, timeout); render again on the next update. Model thread.
        fn render(self: &mut Viewport, document: &Document) -> Result<bool>;

        /// Points the camera at the document's geometry. False if there's none.
        fn frame_scene(self: &mut Viewport, document: &Document) -> bool;

        /// Pointer input in physical pixels. `button`: 0 left, 1 middle, 2 right. `modifiers`:
        /// bit 0 shift, bit 1 ctrl, bit 2 alt. Left clicks select, left drags on a gizmo
        /// handle move the selection and left drags elsewhere orbit, so these may edit the
        /// document: call `Document::update` afterwards. Each returns whether to redraw.
        fn pointer_down(
            self: &mut Viewport,
            document: &mut Document,
            x: f32,
            y: f32,
            button: u8,
            modifiers: u8,
        ) -> bool;
        fn pointer_move(self: &mut Viewport, document: &mut Document, x: f32, y: f32) -> bool;
        fn pointer_up(self: &mut Viewport, document: &mut Document, button: u8) -> bool;
        /// Abandons the current gesture; a gizmo drag is rolled back. Returns whether one
        /// was in progress.
        fn cancel(self: &mut Viewport, document: &mut Document) -> bool;
        /// Confirms a modal tool (Return). Returns whether one was running.
        fn confirm(self: &mut Viewport, document: &mut Document) -> bool;
        /// The running modal tool's value (ADR-0049), as JSON: `{"label", "kind", "value",
        /// "typed"?, "valid"}`; empty when no tool with a value runs.
        fn tool_value(self: &Viewport) -> String;
        /// Whether no drag, modal tool or flight is running, so a right click may open the
        /// view's context menu rather than cancel something.
        fn idle(self: &Viewport) -> bool;
        /// Typing while a modal tool runs: `text` adds to the typed value, `erase` takes back a
        /// character. Returns whether the tool took it (redraw); if not, the key is the app's.
        fn type_value(
            self: &mut Viewport,
            document: &mut Document,
            text: &str,
            erase: bool,
        ) -> bool;
        /// Starts command `id`'s modal tool (inset, so far) with the pointer at `x`, `y`.
        /// Returns whether it started; if not, run the command as usual.
        fn start_tool(
            self: &mut Viewport,
            document: &mut Document,
            id: &str,
            x: f32,
            y: f32,
        ) -> bool;

        /// Wheel notches (positive zooms in, or sizes a running tool); returns whether to redraw.
        fn wheel(self: &mut Viewport, document: &mut Document, steps: f32) -> bool;
        /// A trackpad's two-finger move, in physical pixels: pans, or with `orbit` turns, the
        /// view (the wheel's while a drag or tool runs). Returns whether to redraw.
        fn scroll(
            self: &mut Viewport,
            document: &mut Document,
            dx: f32,
            dy: f32,
            orbit: bool,
        ) -> bool;
        /// A trackpad pinch, `scale` 0.1 for 10% closer: zooms (the wheel's while a drag or
        /// tool runs). Returns whether to redraw.
        fn pinch(self: &mut Viewport, document: &mut Document, scale: f32) -> bool;

        fn grid_visible(self: &Viewport) -> bool;
        /// Shows or hides the ground grid; returns whether that changed (redraw if so).
        fn set_grid_visible(self: &mut Viewport, visible: bool) -> bool;
        /// Makes orbiting arcball (tumbling and rolling the view freely) or turntable (+Y up).
        fn set_arcball(self: &mut Viewport, arcball: bool);

        /// Whether the document's punctual lights light the scene.
        fn scene_lights(self: &Viewport) -> bool;
        /// Turns the document's lights on or off; returns whether that changed (redraw if so).
        fn set_scene_lights(self: &mut Viewport, on: bool) -> bool;
        /// Whether the studio environment lights the scene.
        fn studio_environment(self: &Viewport) -> bool;
        /// Turns the studio environment on or off; returns whether that changed.
        fn set_studio_environment(self: &mut Viewport, on: bool) -> bool;
        /// Whether the environment shows behind the scene.
        fn environment_background(self: &Viewport) -> bool;
        /// Shows the environment behind the scene, or the plain background; returns whether
        /// that changed.
        fn set_environment_background(self: &mut Viewport, on: bool) -> bool;

        /// Whether edges show over the surfaces (the wireframe overlay).
        fn wireframe(self: &Viewport) -> bool;
        /// Returns whether that changed (redraw if so).
        fn set_wireframe(self: &mut Viewport, on: bool) -> bool;
        /// Whether only edges show, seen through (wireframe shading).
        fn wireframe_only(self: &Viewport) -> bool;
        fn set_wireframe_only(self: &mut Viewport, on: bool) -> bool;
        /// Whether surfaces show a UV checker instead of their base colour.
        fn uv_checker(self: &Viewport) -> bool;
        fn set_uv_checker(self: &mut Viewport, on: bool) -> bool;

        /// Makes this view's orbit target where commands add new objects (call before running
        /// a command from this view's window).
        fn place_at_target(self: &Viewport, document: &mut Document);

        /// What an object dropped at `x`, `y` (physical pixels) lands on.
        fn drop_at(self: &Viewport, document: &Document, x: f32, y: f32) -> DropPoint;
        /// Highlights the node a dragged object would land on (0 for none); returns whether to
        /// redraw.
        fn set_drop_target(self: &mut Viewport, node: u64) -> bool;

        /// The gizmo mode: 0 move, 1 rotate, 2 scale.
        fn gizmo_mode(self: &Viewport) -> u8;
        /// Switches the gizmo mode (see `gizmo_mode`); ignored mid-drag. Returns whether it
        /// changed, i.e. whether to redraw.
        fn set_gizmo_mode(self: &mut Viewport, mode: u8) -> bool;

        /// Pixels per point (the window's device pixel ratio), which sizes the navigation cube
        /// and the camera preview. Returns whether that changed.
        fn set_ui_scale(self: &mut Viewport, scale: f32) -> bool;
        fn orthographic(self: &Viewport) -> bool;
        /// Switches between perspective and orthographic; returns whether that changed.
        fn set_orthographic(self: &mut Viewport, orthographic: bool) -> bool;
        /// The axis view the camera looks along (`Front`, `Back`, `Right`, `Left`, `Top`,
        /// `Bottom`), or empty.
        fn axis_view(self: &Viewport) -> String;
        /// Looks from the named axis view's side, turning there over a few frames if `animate`
        /// (render again while `animating`). False for an unknown name.
        fn view_from(self: &mut Viewport, name: &str, animate: bool) -> bool;
        /// Whether the view is turning and needs more frames.
        fn animating(self: &Viewport) -> bool;
        /// Starts fly mode (ADR-0057); returns whether it started (redraw). Return, Esc and the
        /// wheel end it or set its speed through `confirm`, `cancel` and `wheel`.
        fn start_fly(self: &mut Viewport) -> bool;
        fn flying(self: &Viewport) -> bool;
        /// A fly key going down or up: 1 forwards, 2 back, 4 left, 8 right, 16 down, 32 up,
        /// 64 faster (Shift), 128 slower (Option/Alt). Returns whether flying took it.
        fn fly_key(self: &mut Viewport, key: u8, down: bool) -> bool;
        /// The pointer moving while flying, in pixels: looks around.
        fn fly_look(self: &mut Viewport, dx: f32, dy: f32) -> bool;
        /// The camera node the view looks through, packed; 0 if none.
        fn looking_through(self: &Viewport) -> u64;
        /// Looks through a camera node's camera (0 stops) until the view is navigated. Returns
        /// whether that changed.
        fn look_through(self: &mut Viewport, node: u64) -> bool;
        /// The camera node the camera preview is pinned to; 0 if none.
        fn pinned_camera(self: &Viewport) -> u64;
        /// Pins the camera preview to a camera node (0 unpins); returns whether that changed.
        fn pin_camera(self: &mut Viewport, node: u64) -> bool;
        /// Frames the selection (in edit mode the selected elements); false if nothing is selected.
        fn frame_selection(self: &mut Viewport, document: &Document) -> bool;
        /// Pans the view to centre the selection, to orbit around it; false if nothing is selected.
        fn center_on_selection(self: &mut Viewport, document: &Document) -> bool;
        /// Whether the camera preview is folded down to its title bar.
        fn preview_collapsed(self: &Viewport) -> bool;
        fn set_preview_collapsed(self: &mut Viewport, collapsed: bool) -> bool;
        /// Names the view in its top left corner, a button for a menu of views (empty: none).
        /// Returns whether to redraw.
        fn set_view_label(self: &mut Viewport, label: &str) -> bool;
        /// Whether a point (physical pixels) is over the view's label.
        fn view_label_at(self: &Viewport, x: f32, y: f32) -> bool;
        /// The label's bottom left corner (physical pixels), where its menu opens.
        fn view_label_anchor(self: &Viewport) -> [f32; 2];
        /// Outlines the view in an sRGB colour (0xRRGGBB), the active one of several; a negative
        /// value for none. Returns whether to redraw.
        fn set_highlight(self: &mut Viewport, rgb: i32) -> bool;
        /// The pointer left the view; returns whether to redraw.
        fn pointer_leave(self: &mut Viewport) -> bool;
        /// Shows the button in the bottom right corner that brings the bottom panel back;
        /// returns whether to redraw.
        fn set_corner_button(self: &mut Viewport, on: bool) -> bool;
        /// Whether a point (physical pixels) is over that button.
        fn corner_button_at(self: &Viewport, x: f32, y: f32) -> bool;
        /// Whether the gizmo's axes are the node's own (the selection's normal in edit mode)
        /// rather than the world's; returns whether that changed.
        fn set_local_orientation(self: &mut Viewport, local: bool) -> bool;
        /// The keys held now (as `pointer_down`'s bits): Shift slows drags, Ctrl snaps them.
        fn set_modifiers(self: &mut Viewport, modifiers: u8);
        /// The shown scene's camera nodes, packed, for choosing one to look through.
        fn scene_cameras(document: &Document) -> Vec<u64>;
        /// Whether the view is a UV editor (ADR-0023); returns whether that changed.
        fn uv_editor(self: &Viewport) -> bool;
        fn set_uv_editor(self: &mut Viewport, on: bool) -> bool;
        /// The UV set the UV editor shows.
        fn uv_set(self: &Viewport) -> u32;
        fn set_uv_set(self: &mut Viewport, set: u32) -> bool;
        /// The texture behind the UV editor's UVs, packed; 0 shows a checkerboard.
        fn uv_texture(self: &Viewport) -> u64;
        fn set_uv_texture(self: &mut Viewport, texture: u64) -> bool;
        /// What the UV editor offers for the mesh it shows, as JSON: `{"mesh": id|null, "sets":
        /// [n], "textures": [{"texture": id, "label", "set"}]}` (ids as strings).
        fn uv_choices(document: &Document) -> String;
        /// What baking `mesh`'s textures onto UV set `to` involves, as JSON (see
        /// `mishmesh_runtime::bake::bake_plan`).
        fn uv_bake_plan(document: &Document, mesh: u64, to: u32) -> String;
        /// The timeline's dope sheet of the active animation, as JSON (see
        /// `mishmesh_runtime::sheet::sheet`).
        fn timeline_sheet(document: &Document, only_selected: bool) -> String;
        /// A glTF binary holding `row` of `table` and what it needs, for another document to
        /// receive (`object.receive`); empty if it can't go (see `mishmesh_runtime::transfer`).
        fn package_object(document: &Document, table: &str, row: u64) -> Vec<u8>;
        /// What Copy puts on the clipboard (ADR-0042): a glTF binary holding the selected nodes
        /// with their subtrees and what they need; empty if no node is selected.
        fn package_selection(document: &Document) -> Vec<u8>;
        /// How the active animation animates a node's translation, rotation and scale: 0 not, 1
        /// animated, 2 keyed at the current frame, 3 changed since.
        fn node_animation(document: &Document, node: u64) -> Vec<u8>;
        /// What the selected objects can animate, or only the `table` row `row` if `table` isn't
        /// empty, as JSON (see `mishmesh_runtime::sheet::tracks`).
        fn timeline_tracks(document: &Document, table: &str, row: u64) -> String;
        /// Texture slot `slot` of `material` baked from set `from` onto set `to`, `size` texels
        /// square, RGBA8; empty if there's nothing to bake.
        fn uv_bake_preview(
            document: &Document,
            mesh: u64,
            from: u32,
            to: u32,
            material: u64,
            slot: u32,
            size: u32,
        ) -> Vec<u8>;
    }
}

/// The GPU device, shared by all viewports.
pub struct Gpu(mishmesh_viewport::Gpu);

/// One viewport rendering into one native window.
pub struct Viewport(mishmesh_viewport::Viewport);

/// Errors the bridge adds on top of the core's own.
#[derive(Debug)]
enum BridgeError {
    NullWindow,
    UnknownPlatform(u8),
    Viewport(mishmesh_viewport::Error),
    Message(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NullWindow => f.write_str("the native window handle is null"),
            Self::UnknownPlatform(repr) => write!(f, "unknown surface platform {repr}"),
            Self::Viewport(e) => e.fmt(f),
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl From<mishmesh_viewport::Error> for BridgeError {
    fn from(error: mishmesh_viewport::Error) -> Self {
        Self::Viewport(error)
    }
}

/// What a task leaves to do on the model thread once its thread is done: put its result into
/// the document.
type Apply = Box<dyn FnOnce(&mut mishmesh_store::Transaction<'_>) -> Result<(), String> + Send>;

/// Work on another thread (see `Gpu::start_occlusion_bake`, `start_image_conversion`): the
/// thread returns what's left to apply, or `None` if it was cancelled.
pub struct Task {
    label: String,
    outcome: String,
    undo: String,
    progress: Arc<Progress>,
    thread: Option<std::thread::JoinHandle<Option<Apply>>>,
}

impl Task {
    fn spawn(
        label: &str,
        outcome: &str,
        undo: &str,
        progress: Arc<Progress>,
        work: impl FnOnce() -> Option<Apply> + Send + 'static,
    ) -> Result<Box<Task>, String> {
        let thread = std::thread::Builder::new()
            .name(label.into())
            .spawn(work)
            .map_err(|e| e.to_string())?;
        Ok(Box::new(Task {
            label: label.into(),
            outcome: outcome.into(),
            undo: undo.into(),
            progress,
            thread: Some(thread),
        }))
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn outcome(&self) -> String {
        self.outcome.clone()
    }

    fn progress(&self) -> f32 {
        self.progress.fraction()
    }

    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    fn cancel(&self) {
        self.progress.cancel();
    }

    fn finish(&mut self, document: &mut Document) -> Result<bool, String> {
        let Some(thread) = self.thread.take() else {
            return Ok(false);
        };
        let failed = format!("{} failed", self.label);
        let Some(apply) = thread.join().map_err(|_| failed)? else {
            return Ok(false);
        };
        document.doc_mut().try_transaction(&self.undo, apply)?;
        Ok(true)
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.progress.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Gpu {
    fn start_occlusion_bake(
        &self,
        document: &Document,
        args_json: &str,
    ) -> Result<Box<Task>, String> {
        let args: serde_json::Value =
            serde_json::from_str(args_json).map_err(|e| format!("bake arguments: {e}"))?;
        let job = document
            .doc_mut()
            .with_scratch(|tx| occlusion::Job::prepare(tx, &args))
            .map_err(|e| e.to_string())?;
        let progress = Arc::new(Progress::new());
        let tracer = self.0.tracer();
        let (label, outcome) = match job.kind {
            occlusion::Kind::Occlusion => ("Baking Ambient Occlusion", "Ambient Occlusion Baked"),
            occlusion::Kind::Thickness => ("Baking Thickness", "Thickness Baked"),
        };
        let undo = job.label();
        Task::spawn(label, outcome, undo, progress.clone(), move || {
            let values = tracer.trace(&job, &progress).unwrap_or_else(|error| {
                eprintln!("baking on the CPU: the GPU failed ({error})");
                job.trace(&progress)
            })?;
            Some(Box::new(move |tx: &mut mishmesh_store::Transaction<'_>| {
                job.finish(tx, &values).map_err(|e| e.to_string())
            }) as Apply)
        })
    }
}

fn start_image_conversion(document: &Document, args_json: &str) -> Result<Box<Task>, String> {
    let args: serde_json::Value =
        serde_json::from_str(args_json).map_err(|e| format!("conversion arguments: {e}"))?;
    let job = document
        .doc_mut()
        .with_scratch(|tx| images::ConvertJob::prepare(tx, &args))
        .map_err(|e| e.to_string())?;
    let progress = Arc::new(Progress::new());
    let work = progress.clone();
    Task::spawn(
        "Converting Images",
        "Images Converted",
        "Convert Images",
        progress,
        move || {
            let encoded = job.encode(&work)?;
            Some(Box::new(move |tx: &mut mishmesh_store::Transaction<'_>| {
                job.finish(tx, encoded).map_err(|e| e.to_string())
            }) as Apply)
        },
    )
}

fn document_stats(document: &Document) -> String {
    mishmesh_runtime::stats::stats(document.doc().store()).to_string()
}

fn brush_state(document: &Document) -> String {
    mishmesh_runtime::brush::describe(document.doc().store()).to_string()
}

fn proportional_state(document: &Document) -> String {
    mishmesh_runtime::proportional::describe(document.doc().store()).to_string()
}

fn image_info(document: &Document, table: &str, row: u64) -> String {
    mishmesh_runtime::images::info(document.doc().store(), table, row).to_string()
}

fn image_pixels(document: &Document, table: &str, row: u64) -> ffi::ImagePixels {
    let doc = document.doc();
    let read = doc.store();
    let decoded = mishmesh_runtime::images::image_of(read, table, row)
        .and_then(|image| read.get(mishmesh_document::Image::DATA, image).ok())
        .and_then(|data| image::load_from_memory(data).ok())
        .map(|picture| picture.to_rgba8());
    match decoded {
        Some(pixels) => ffi::ImagePixels {
            width: pixels.width(),
            height: pixels.height(),
            rgba: pixels.into_raw(),
        },
        None => ffi::ImagePixels {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        },
    }
}

fn param_kind(kind: &str) -> mishmesh_runtime::ParamKind {
    match kind {
        "count" => mishmesh_runtime::ParamKind::Count,
        "factor" => mishmesh_runtime::ParamKind::Factor,
        "vector" => mishmesh_runtime::ParamKind::Vector,
        "angle" => mishmesh_runtime::ParamKind::Angle,
        "scale" => mishmesh_runtime::ParamKind::Scale,
        "toggle" => mishmesh_runtime::ParamKind::Toggle,
        _ => mishmesh_runtime::ParamKind::Length,
    }
}

fn parse_value(text: &str, kind: &str) -> f64 {
    mishmesh_runtime::units::parse(text, param_kind(kind)).unwrap_or(f64::NAN)
}

fn format_value(value: f64, kind: &str) -> String {
    mishmesh_runtime::units::format(value, param_kind(kind))
}

fn image_file(document: &Document, table: &str, row: u64) -> ffi::FileBytes {
    match mishmesh_runtime::files::image_file(document.doc().store(), table, row) {
        Some((bytes, extension)) => ffi::FileBytes {
            bytes,
            extension: extension.to_owned(),
        },
        None => ffi::FileBytes {
            bytes: Vec::new(),
            extension: String::new(),
        },
    }
}

fn accessor_file(document: &Document, at: &str, format: &str) -> Result<Vec<u8>, String> {
    let at: serde_json::Value = serde_json::from_str(at).map_err(|e| e.to_string())?;
    let doc = document.doc();
    let data = mishmesh_runtime::files::accessor_data(doc.store(), &at)?;
    mishmesh_runtime::files::accessor_file(&data, format)
}

fn previewable(table: &str) -> bool {
    mishmesh_runtime::preview::previewable(table)
}

fn create_gpu() -> Result<Box<Gpu>, mishmesh_viewport::Error> {
    // The core API is async so it also works on WASM; natively we just block.
    pollster::block_on(mishmesh_viewport::Gpu::new()).map(|gpu| Box::new(Gpu(gpu)))
}

impl Gpu {
    fn set_environment(&self, image: &[u8]) -> Result<(), BridgeError> {
        self.0
            .set_environment((!image.is_empty()).then_some(image))
            .map_err(BridgeError::Message)
    }

    fn adapter_summary(&self) -> String {
        self.0.adapter_summary()
    }

    fn render_preview(&self, document: &Document, table: &str, row: u64, size: u32) -> Vec<u8> {
        self.0
            .render_preview(&mut document.doc_mut(), table, row, size)
            .unwrap_or_default()
    }

    fn render_preview_turned(
        &self,
        document: &Document,
        table: &str,
        row: u64,
        size: u32,
        yaw: f32,
        pitch: f32,
    ) -> Vec<u8> {
        self.0
            .render_preview_turned(&mut document.doc_mut(), table, row, size, yaw, pitch)
            .unwrap_or_default()
    }

    /// # Safety
    ///
    /// `surface.window` must be a live native window that outlives the returned viewport.
    unsafe fn create_viewport(
        &self,
        surface: ffi::SurfaceHandle,
        width: u32,
        height: u32,
    ) -> Result<Box<Viewport>, BridgeError> {
        let pointer = |address: usize| {
            NonNull::new(std::ptr::with_exposed_provenance_mut::<c_void>(address))
                .ok_or(BridgeError::NullWindow)
        };
        let target = match surface.platform {
            ffi::SurfacePlatform::AppKit => NativeSurface::AppKit {
                ns_view: pointer(surface.window)?,
            },
            ffi::SurfacePlatform::Win32 => NativeSurface::Win32 {
                hwnd: pointer(surface.window)?,
            },
            ffi::SurfacePlatform::Xcb => NativeSurface::Xcb {
                connection: pointer(surface.display)?,
                window: u32::try_from(surface.window)
                    .ok()
                    .and_then(std::num::NonZeroU32::new)
                    .ok_or(BridgeError::NullWindow)?,
            },
            other => return Err(BridgeError::UnknownPlatform(other.repr)),
        };
        // SAFETY: forwarded from the caller, who guarantees the window outlives the viewport.
        let viewport = unsafe { self.0.create_viewport(target, width, height) }?;
        Ok(Box::new(Viewport(viewport)))
    }
}

fn button(code: u8) -> Button {
    match code {
        1 => Button::Middle,
        2 => Button::Right,
        _ => Button::Left,
    }
}

impl Viewport {
    fn resize(&mut self, width: u32, height: u32) {
        self.0.resize(width, height);
    }

    fn render(&mut self, document: &Document) -> Result<bool, mishmesh_viewport::Error> {
        self.0.render(&document.doc())
    }

    fn frame_scene(&mut self, document: &Document) -> bool {
        self.0.frame_scene(document.doc().store())
    }

    fn pointer_down(
        &mut self,
        document: &mut Document,
        x: f32,
        y: f32,
        code: u8,
        modifiers: u8,
    ) -> bool {
        let modifiers = Modifiers {
            shift: modifiers & 1 != 0,
            ctrl: modifiers & 2 != 0,
            alt: modifiers & 4 != 0,
        };
        self.0
            .pointer_down(&mut document.doc_mut(), x, y, button(code), modifiers)
    }

    fn pointer_move(&mut self, document: &mut Document, x: f32, y: f32) -> bool {
        self.0.pointer_move(&mut document.doc_mut(), x, y)
    }

    fn pointer_up(&mut self, document: &mut Document, code: u8) -> bool {
        self.0.pointer_up(&mut document.doc_mut(), button(code))
    }

    fn cancel(&mut self, document: &mut Document) -> bool {
        self.0.cancel(&mut document.doc_mut())
    }

    fn confirm(&mut self, document: &mut Document) -> bool {
        self.0.confirm(&mut document.doc_mut())
    }

    fn start_tool(&mut self, document: &mut Document, id: &str, x: f32, y: f32) -> bool {
        self.0.start_tool(&mut document.doc_mut(), id, x, y)
    }

    fn tool_value(&self) -> String {
        self.0.tool_value().map_or_else(String::new, |tool| {
            serde_json::json!({
                "label": tool.label,
                "kind": tool.kind.name(),
                "value": tool.value,
                "typed": tool.typed,
                "valid": tool.valid,
            })
            .to_string()
        })
    }

    fn type_value(&mut self, document: &mut Document, text: &str, erase: bool) -> bool {
        self.0.type_value(&mut document.doc_mut(), text, erase)
    }

    fn wheel(&mut self, document: &mut Document, steps: f32) -> bool {
        self.0.wheel(&mut document.doc_mut(), steps)
    }

    fn scroll(&mut self, document: &mut Document, dx: f32, dy: f32, orbit: bool) -> bool {
        self.0.scroll(&mut document.doc_mut(), dx, dy, orbit)
    }

    fn pinch(&mut self, document: &mut Document, scale: f32) -> bool {
        self.0.pinch(&mut document.doc_mut(), scale)
    }

    fn grid_visible(&self) -> bool {
        self.0.grid_visible()
    }

    fn set_grid_visible(&mut self, visible: bool) -> bool {
        self.0.set_grid_visible(visible)
    }

    fn set_arcball(&mut self, arcball: bool) {
        self.0.set_arcball(arcball);
    }

    fn scene_lights(&self) -> bool {
        self.0.lighting().scene_lights
    }

    fn set_scene_lights(&mut self, on: bool) -> bool {
        let lighting = self.0.lighting();
        self.0.set_lighting(mishmesh_viewport::Lighting {
            scene_lights: on,
            ..lighting
        })
    }

    fn wireframe(&self) -> bool {
        self.0.display().wireframe
    }

    fn set_wireframe(&mut self, on: bool) -> bool {
        let display = self.0.display();
        self.0.set_display(mishmesh_viewport::Display {
            wireframe: on,
            ..display
        })
    }

    fn wireframe_only(&self) -> bool {
        self.0.display().wireframe_only
    }

    fn set_wireframe_only(&mut self, on: bool) -> bool {
        let display = self.0.display();
        self.0.set_display(mishmesh_viewport::Display {
            wireframe_only: on,
            ..display
        })
    }

    fn uv_checker(&self) -> bool {
        self.0.display().uv_checker
    }

    fn set_uv_checker(&mut self, on: bool) -> bool {
        let display = self.0.display();
        self.0.set_display(mishmesh_viewport::Display {
            uv_checker: on,
            ..display
        })
    }

    fn studio_environment(&self) -> bool {
        self.0.lighting().studio
    }

    fn set_studio_environment(&mut self, on: bool) -> bool {
        let lighting = self.0.lighting();
        self.0.set_lighting(mishmesh_viewport::Lighting {
            studio: on,
            ..lighting
        })
    }

    fn environment_background(&self) -> bool {
        self.0.lighting().background
    }

    fn set_environment_background(&mut self, on: bool) -> bool {
        let lighting = self.0.lighting();
        self.0.set_lighting(mishmesh_viewport::Lighting {
            background: on,
            ..lighting
        })
    }

    fn drop_at(&self, document: &Document, x: f32, y: f32) -> ffi::DropPoint {
        let (node, [x, y, z]) = self.0.drop_at(document.doc().store(), x, y);
        ffi::DropPoint {
            node: node.map_or(0, pack),
            x,
            y,
            z,
        }
    }

    fn set_drop_target(&mut self, node: u64) -> bool {
        self.0.set_drop_target((node != 0).then(|| unpack(node)))
    }

    fn set_ui_scale(&mut self, scale: f32) -> bool {
        self.0.set_ui_scale(scale)
    }

    fn orthographic(&self) -> bool {
        self.0.orthographic()
    }

    fn set_orthographic(&mut self, orthographic: bool) -> bool {
        self.0.set_orthographic(orthographic)
    }

    fn axis_view(&self) -> String {
        self.0
            .axis_view()
            .map(|view| view.name().to_owned())
            .unwrap_or_default()
    }

    fn view_from(&mut self, name: &str, animate: bool) -> bool {
        match mishmesh_viewport::AxisView::from_name(name) {
            Some(view) => {
                self.0.view_from(view, animate);
                true
            }
            None => false,
        }
    }

    fn animating(&self) -> bool {
        self.0.animating()
    }

    fn start_fly(&mut self) -> bool {
        self.0.start_fly()
    }

    fn flying(&self) -> bool {
        self.0.flying()
    }

    fn idle(&self) -> bool {
        self.0.idle()
    }

    fn fly_key(&mut self, key: u8, down: bool) -> bool {
        self.0.fly_key(key, down)
    }

    fn fly_look(&mut self, dx: f32, dy: f32) -> bool {
        self.0.fly_look(dx, dy)
    }

    fn looking_through(&self) -> u64 {
        self.0.looking_through().map_or(0, pack)
    }

    fn look_through(&mut self, node: u64) -> bool {
        self.0.look_through((node != 0).then(|| unpack(node)))
    }

    fn pinned_camera(&self) -> u64 {
        self.0.pinned_camera().map_or(0, pack)
    }

    fn pin_camera(&mut self, node: u64) -> bool {
        self.0.pin_camera((node != 0).then(|| unpack(node)))
    }

    fn frame_selection(&mut self, document: &Document) -> bool {
        self.0.frame_selection(&document.doc())
    }

    fn center_on_selection(&mut self, document: &Document) -> bool {
        self.0.center_on_selection(&document.doc())
    }

    fn uv_editor(&self) -> bool {
        self.0.uv_editor()
    }

    fn set_uv_editor(&mut self, on: bool) -> bool {
        self.0.set_uv_editor(on)
    }

    fn uv_set(&self) -> u32 {
        self.0.uv_set()
    }

    fn set_uv_set(&mut self, set: u32) -> bool {
        self.0.set_uv_set(set)
    }

    fn uv_texture(&self) -> u64 {
        self.0.uv_texture().map_or(0, pack)
    }

    fn set_uv_texture(&mut self, texture: u64) -> bool {
        self.0
            .set_uv_texture((texture != 0).then(|| unpack(texture)))
    }

    fn preview_collapsed(&self) -> bool {
        self.0.preview_collapsed()
    }

    fn set_preview_collapsed(&mut self, collapsed: bool) -> bool {
        self.0.set_preview_collapsed(collapsed)
    }

    fn set_view_label(&mut self, label: &str) -> bool {
        self.0.set_view_label(label)
    }

    fn view_label_at(&self, x: f32, y: f32) -> bool {
        self.0.view_label_at(x, y)
    }

    fn view_label_anchor(&self) -> [f32; 2] {
        let (x, y) = self.0.view_label_anchor();
        [x, y]
    }

    fn set_highlight(&mut self, rgb: i32) -> bool {
        self.0.set_highlight(
            (rgb >= 0).then(|| [16, 8, 0].map(|shift| ((rgb >> shift) & 0xff) as f32 / 255.0)),
        )
    }

    fn set_local_orientation(&mut self, local: bool) -> bool {
        self.0.set_orientation(if local {
            mishmesh_viewport::Orientation::Local
        } else {
            mishmesh_viewport::Orientation::Global
        })
    }

    fn set_modifiers(&mut self, modifiers: u8) {
        self.0.set_modifiers(Modifiers {
            shift: modifiers & 1 != 0,
            ctrl: modifiers & 2 != 0,
            alt: modifiers & 4 != 0,
        });
    }

    fn set_corner_button(&mut self, on: bool) -> bool {
        self.0.set_corner_button(on)
    }

    fn corner_button_at(&self, x: f32, y: f32) -> bool {
        self.0.corner_button_at(x, y)
    }

    fn pointer_leave(&mut self) -> bool {
        self.0.pointer_leave()
    }

    fn place_at_target(&self, document: &mut Document) {
        let mut document = document.doc_mut();
        document.set_placement(self.0.camera().target.to_array());
        // Cameras are made from the same view (ADR-0046).
        document.set_view(Some(self.0.view_pose()));
    }

    fn gizmo_mode(&self) -> u8 {
        match self.0.gizmo_mode() {
            GizmoMode::Translate => 0,
            GizmoMode::Rotate => 1,
            GizmoMode::Scale => 2,
        }
    }

    fn set_gizmo_mode(&mut self, mode: u8) -> bool {
        self.0.set_gizmo_mode(match mode {
            1 => GizmoMode::Rotate,
            2 => GizmoMode::Scale,
            _ => GizmoMode::Translate,
        })
    }
}

/// An open document, shared with the embedded Python interpreter (ADR-0008): scripts see the same
/// one. Bridge calls borrow it only for their own duration, never across a call into Python.
pub struct Document(Rc<RefCell<mishmesh_runtime::Document>>);

impl Document {
    fn wrap(document: mishmesh_runtime::Document) -> Box<Self> {
        Box::new(Self(Rc::new(RefCell::new(document))))
    }

    fn doc(&self) -> Ref<'_, mishmesh_runtime::Document> {
        self.0.borrow()
    }

    fn doc_mut(&self) -> RefMut<'_, mishmesh_runtime::Document> {
        self.0.borrow_mut()
    }
}

fn new_document() -> Box<Document> {
    Document::wrap(mishmesh_runtime::Document::new())
}

fn open_document(path: &str) -> Result<Box<Document>, String> {
    mishmesh_runtime::files::open(std::path::Path::new(path)).map(Document::wrap)
}

fn package_gltf_file(path: &str) -> Result<Vec<u8>, String> {
    mishmesh_runtime::import::package_file(std::path::Path::new(path))
}

fn default_export_settings() -> ffi::ExportSettings {
    let q = mishmesh_runtime::Quantization::default();
    ffi::ExportSettings {
        compression: ffi::ExportCompression::Uncompressed,
        textures: ffi::ExportTextures::Keep,
        texture_fallback: false,
        tangents: false,
        glb_v3: false,
        quantize: true,
        selection_only: false,
        position_bits: q.position,
        normal_bits: q.normal,
        texcoord_bits: q.texcoord,
        color_bits: q.color,
        generic_bits: q.generic,
    }
}

impl Document {
    fn save(&mut self, path: &str) -> Result<(), String> {
        mishmesh_runtime::files::save(&mut self.doc_mut(), std::path::Path::new(path))
    }

    fn export_to(&self, path: &str, settings: &ffi::ExportSettings) -> Result<(), String> {
        use mishmesh_runtime::{
            Compression, ExportOptions, GlbVersion, Ktx2Mode, Quantization, TextureCompression,
        };
        let quantization = Quantization {
            position: settings.position_bits,
            normal: settings.normal_bits,
            texcoord: settings.texcoord_bits,
            color: settings.color_bits,
            generic: settings.generic_bits,
        };
        let compression = match settings.compression {
            ffi::ExportCompression::Meshopt => Compression::Meshopt {
                quantization: settings.quantize.then_some(quantization),
            },
            ffi::ExportCompression::Draco => Compression::Draco { quantization },
            _ => Compression::None,
        };
        let ktx2 = |mode| TextureCompression::Ktx2 {
            mode,
            fallback: settings.texture_fallback,
        };
        let textures = match settings.textures {
            ffi::ExportTextures::Ktx2Automatic => ktx2(Ktx2Mode::Automatic),
            ffi::ExportTextures::Ktx2Etc1s => ktx2(Ktx2Mode::Etc1s),
            ffi::ExportTextures::Ktx2Uastc => ktx2(Ktx2Mode::Uastc),
            _ => TextureCompression::Keep,
        };
        let options = ExportOptions {
            compression,
            textures,
            tangents: settings.tangents,
            glb: if settings.glb_v3 {
                GlbVersion::V3
            } else {
                GlbVersion::V2
            },
        };
        let path = std::path::Path::new(path);
        if settings.selection_only {
            mishmesh_runtime::files::export_selection(&self.doc(), path, &options)
        } else {
            mishmesh_runtime::files::export(&self.doc(), path, &options)
        }
    }

    fn material_variants(&self) -> Vec<ffi::VariantInfo> {
        let doc = self.doc();
        let store = doc.store();
        store
            .rows::<mishmesh_document::MaterialVariant>()
            .map(|variant| ffi::VariantInfo {
                id: pack(variant),
                name: store
                    .get(mishmesh_document::MaterialVariant::NAME, variant)
                    .ok()
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
            })
            .collect()
    }

    fn shown_variant(&self) -> u64 {
        mishmesh_runtime::variants::shown_variant(self.doc().store()).map_or(0, pack)
    }

    fn animations(&self) -> Vec<ffi::AnimationInfo> {
        let doc = self.doc();
        let store = doc.store();
        store
            .rows::<mishmesh_document::Animation>()
            .map(|animation| ffi::AnimationInfo {
                id: pack(animation),
                name: store
                    .get(mishmesh_document::Animation::NAME, animation)
                    .ok()
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
                duration: mishmesh_runtime::anim::duration(store, animation),
            })
            .collect()
    }

    fn playback(&self) -> ffi::PlaybackInfo {
        let doc = self.doc();
        let store = doc.store();
        let playback = mishmesh_runtime::anim::playback(store).unwrap_or_default();
        ffi::PlaybackInfo {
            animation: playback.animation.map_or(0, pack),
            time: playback.time,
            playing: playback.playing,
            frame_rate: mishmesh_runtime::anim::frame_rate(store),
        }
    }

    fn selected_key_times(&self) -> Vec<f32> {
        let doc = self.doc();
        mishmesh_runtime::anim::key_times(doc.store(), &doc.selection())
    }

    fn revision(&self) -> u64 {
        self.doc().revision().0
    }

    fn is_modified(&self) -> bool {
        self.doc().is_modified()
    }

    fn update(&mut self) -> ffi::Changes {
        #[cfg(feature = "python")]
        let changes = {
            // Python subscribers hear about the app's changes too; what their callbacks change
            // is reported along with the rest.
            self.doc_mut().maintain();
            if mishmesh::embed::started() {
                mishmesh::embed::notify_app();
            }
            self.doc_mut().update()
        };
        #[cfg(not(feature = "python"))]
        let changes = self.doc_mut().update();
        ffi::Changes {
            document: changes.document,
            outliner: changes.outliner,
            selection: changes.selection,
            pose: changes.pose,
            interactivity: changes.interactivity,
        }
    }

    fn rows(&self, table: &str) -> String {
        mishmesh_runtime::inspector::rows(self.doc().store(), table).to_string()
    }

    fn has_interactivity(&self) -> bool {
        self.doc().has_interactivity()
    }

    fn outliner(&self) -> Vec<ffi::OutlinerRow> {
        self.doc()
            .outliner()
            .into_iter()
            .map(|row| ffi::OutlinerRow {
                depth: row.depth,
                kind: match row.kind {
                    OutlinerKind::Scene => 0,
                    OutlinerKind::Node => 1,
                    OutlinerKind::Orphan => 2,
                    OutlinerKind::Component => 3,
                },
                node: row.node.map_or(0, pack),
                scene: row.scene.map_or(0, pack),
                label: row.label,
                has_children: row.has_children,
                table: row.table,
                row: row.row,
                default_scene: row.default_scene,
                viewed: row.viewed,
            })
            .collect()
    }

    fn inspect(&self, table: &str, row: u64) -> String {
        mishmesh_runtime::inspector::inspect(self.doc().store(), table, row).to_string()
    }

    fn assets(&self) -> String {
        mishmesh_runtime::inspector::assets(self.doc().store()).to_string()
    }

    fn selection(&self) -> Vec<u64> {
        self.doc().selection().into_iter().map(pack).collect()
    }

    fn physics_running(&self) -> bool {
        self.doc().physics_running()
    }

    fn physics_start(&mut self) {
        self.doc_mut().start_physics();
    }

    fn physics_step(&mut self, seconds: f32) -> bool {
        self.doc_mut().step_physics(seconds)
    }

    fn physics_stop(&mut self) {
        self.doc_mut().stop_physics();
    }

    fn select(&mut self, nodes: &[u64], mode: u8) {
        let nodes: Vec<Handle<Node>> = nodes.iter().map(|&n| unpack(n)).collect();
        let mode = match mode {
            1 => SelectMode::Add,
            2 => SelectMode::Toggle,
            _ => SelectMode::Replace,
        };
        self.doc_mut().select(&nodes, mode);
    }

    fn node_properties(&self, node: u64) -> ffi::NodeProperties {
        let doc = self.doc();
        let handle = unpack(node);
        match doc.store().get_row::<Node>(handle) {
            // The transform as shown: posed where an animation poses it.
            Ok(node) => {
                let (translation, rotation, scale) =
                    mishmesh_runtime::anim::posed_trs(doc.store(), handle);
                ffi::NodeProperties {
                    exists: true,
                    name: node.name.unwrap_or_default(),
                    translation,
                    rotation_euler: euler_degrees_from_quat(rotation),
                    scale,
                    matrix: node.transform_storage.is_matrix(),
                }
            }
            Err(_) => ffi::NodeProperties {
                exists: false,
                name: String::new(),
                translation: [0.0; 3],
                rotation_euler: [0.0; 3],
                scale: [1.0; 3],
                matrix: false,
            },
        }
    }

    fn light_properties(&self, node: u64) -> ffi::LightProperties {
        let doc = self.doc();
        let light = mishmesh_document::light_of(doc.store(), unpack(node))
            .and_then(|handle| Some((handle, doc.store().get_row(handle).ok()?)));
        match light {
            Some((handle, light)) => {
                let light: mishmesh_document::Light = light;
                ffi::LightProperties {
                    exists: true,
                    light: pack(handle),
                    kind: match light.kind {
                        mishmesh_document::LightKind::Directional => 0,
                        mishmesh_document::LightKind::Point => 1,
                        mishmesh_document::LightKind::Spot => 2,
                    },
                    color: light.color,
                    intensity: light.intensity,
                    has_range: light.range.is_some(),
                    range: light.range.unwrap_or(0.0),
                    inner_cone_degrees: light.inner_cone_angle.to_degrees(),
                    outer_cone_degrees: light.outer_cone_angle.to_degrees(),
                }
            }
            None => ffi::LightProperties {
                exists: false,
                light: 0,
                kind: 1,
                color: [1.0; 3],
                intensity: 1.0,
                has_range: false,
                range: 0.0,
                inner_cone_degrees: 0.0,
                outer_cone_degrees: 45.0,
            },
        }
    }

    fn commands(&self) -> Vec<ffi::CommandInfo> {
        self.doc()
            .commands()
            .map(|info| ffi::CommandInfo {
                id: info.id.to_owned(),
                label: info.label.to_owned(),
                menu: info.menu.unwrap_or_default().to_owned(),
                shortcuts: info.shortcuts.iter().map(|s| (*s).to_owned()).collect(),
                enabled: self.doc().can_run(info.id),
                has_check: self.doc().checked(info.id).is_some(),
                checked: self.doc().checked(info.id).unwrap_or(false),
            })
            .collect()
    }

    fn menus(&self) -> Vec<ffi::MenuInfo> {
        self.doc()
            .menus()
            .map(|menu| ffi::MenuInfo {
                path: menu.path.to_owned(),
                shortcuts: menu.shortcuts.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect()
    }

    fn checked_command(&self, id: &str) -> bool {
        self.doc().checked(id).unwrap_or(false)
    }

    fn can_run(&self, id: &str) -> bool {
        self.doc().can_run(id)
    }

    fn command_params(&self, id: &str) -> String {
        let params: Vec<serde_json::Value> = self
            .doc()
            .command_params(id)
            .iter()
            .map(mishmesh_runtime::Param::to_json)
            .collect();
        serde_json::Value::from(params).to_string()
    }

    fn last_operation(&self) -> String {
        self.doc()
            .last_operation()
            .map_or_else(String::new, |last| {
                let params: Vec<serde_json::Value> = last
                    .params
                    .iter()
                    .map(mishmesh_runtime::Param::to_json)
                    .collect();
                serde_json::json!({
                    "id": last.id,
                    "label": last.label,
                    "args": last.args,
                    "params": params,
                })
                .to_string()
            })
    }

    fn adjust_last(&mut self, args_json: &str) -> Result<(), String> {
        let args: serde_json::Value =
            serde_json::from_str(args_json).map_err(|e| format!("adjusted arguments: {e}"))?;
        self.doc_mut().adjust_last(&args).map_err(|e| e.to_string())
    }

    fn run(&mut self, id: &str, args_json: &str) -> Result<(), String> {
        // A Python command runs in the interpreter, which uses the document itself: it mustn't
        // be borrowed here meanwhile.
        #[cfg(feature = "python")]
        if mishmesh::embed::started() && mishmesh::embed::is_script(id) {
            return mishmesh::embed::run_script(id, args_json);
        }
        let args: serde_json::Value =
            serde_json::from_str(args_json).map_err(|e| format!("arguments of {id}: {e}"))?;
        self.doc_mut().run(id, &args).map_err(|e| e.to_string())
    }

    fn undo(&mut self) -> bool {
        self.doc_mut().undo()
    }

    fn redo(&mut self) -> bool {
        self.doc_mut().redo()
    }

    fn undo_label(&self) -> String {
        self.doc().undo_label().unwrap_or_default().to_owned()
    }

    fn redo_label(&self) -> String {
        self.doc().redo_label().unwrap_or_default().to_owned()
    }

    fn begin_interaction(&mut self, label: &str) {
        self.doc_mut().begin_interaction(label);
    }

    fn interacting(&self) -> bool {
        self.doc().interacting()
    }

    fn end_interaction(&mut self) {
        self.doc_mut().end_interaction();
    }

    fn cancel_interaction(&mut self) {
        self.doc_mut().cancel_interaction();
    }
}

fn python_available() -> bool {
    cfg!(feature = "python")
}

#[cfg(feature = "python")]
fn python_start(document: &Document, paths: Vec<String>) -> Result<(), String> {
    mishmesh::embed::start(document.0.clone(), &paths)
}

#[cfg(feature = "python")]
fn python_set_document(document: &Document) {
    if mishmesh::embed::started() {
        mishmesh::embed::set_document(document.0.clone());
    }
}

#[cfg(feature = "python")]
fn python_run(source: &str) -> String {
    if !mishmesh::embed::started() {
        return "Python isn't running.".to_owned();
    }
    mishmesh::embed::run(source)
}

#[cfg(feature = "python")]
fn python_complete(line: &str) -> String {
    if !mishmesh::embed::started() {
        return r#"{"start":0,"items":[]}"#.to_owned();
    }
    mishmesh::embed::complete(line)
}

#[cfg(feature = "python")]
fn python_run_file(path: &str) -> Result<(), String> {
    if !mishmesh::embed::started() {
        return Err("Python isn't running".to_owned());
    }
    mishmesh::embed::run_file(path)
}

#[cfg(feature = "python")]
fn python_exec(source: &str) -> Result<(), String> {
    if !mishmesh::embed::started() {
        return Err("Python isn't running".to_owned());
    }
    mishmesh::embed::exec(source)
}

#[cfg(feature = "python")]
fn python_commands_version() -> u64 {
    if !mishmesh::embed::started() {
        return 0;
    }
    mishmesh::embed::commands_version()
}

#[cfg(not(feature = "python"))]
fn python_exec(_source: &str) -> Result<(), String> {
    Err("this build has no Python".to_owned())
}

#[cfg(not(feature = "python"))]
fn python_commands_version() -> u64 {
    0
}

#[cfg(not(feature = "python"))]
fn python_start(_document: &Document, _paths: Vec<String>) -> Result<(), String> {
    Err("this build has no Python".to_owned())
}

#[cfg(not(feature = "python"))]
fn python_set_document(_document: &Document) {}

#[cfg(not(feature = "python"))]
fn python_run(_source: &str) -> String {
    "This build has no Python.".to_owned()
}

#[cfg(not(feature = "python"))]
fn python_complete(_line: &str) -> String {
    r#"{"start":0,"items":[]}"#.to_owned()
}

#[cfg(not(feature = "python"))]
fn python_run_file(_path: &str) -> Result<(), String> {
    Err("this build has no Python".to_owned())
}

fn version() -> ffi::Version {
    ffi::Version {
        major: env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
        minor: env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
        patch: env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0),
    }
}

fn drop_kind(table: &str) -> u8 {
    use mishmesh_runtime::drop::{droppable, drops_on_node};
    if drops_on_node(table) {
        1
    } else if droppable(table) {
        2
    } else {
        0
    }
}

fn scene_cameras(document: &Document) -> Vec<u64> {
    mishmesh_viewport::scene_camera_nodes(document.doc().store())
        .into_iter()
        .map(pack)
        .collect()
}

fn package_object(document: &Document, table: &str, row: u64) -> Vec<u8> {
    mishmesh_runtime::transfer::package(document.doc().store(), table, row).unwrap_or_default()
}

fn package_selection(document: &Document) -> Vec<u8> {
    let doc = document.doc();
    mishmesh_runtime::clipboard::package_nodes(doc.store(), &doc.selection()).unwrap_or_default()
}

fn timeline_sheet(document: &Document, only_selected: bool) -> String {
    mishmesh_runtime::sheet::sheet(document.doc().store(), only_selected).to_string()
}

fn node_animation(document: &Document, node: u64) -> Vec<u8> {
    mishmesh_runtime::sheet::node_animation(document.doc().store(), unpack(node)).to_vec()
}

fn timeline_tracks(document: &Document, table: &str, row: u64) -> String {
    let object = (!table.is_empty()).then(|| (table, unpack::<mishmesh_document::Node>(row).row()));
    mishmesh_runtime::sheet::tracks(document.doc().store(), object).to_string()
}

fn uv_bake_plan(document: &Document, mesh: u64, to: u32) -> String {
    mishmesh_runtime::bake::bake_plan(document.doc().store(), unpack(mesh), to).to_string()
}

fn uv_bake_preview(
    document: &Document,
    mesh: u64,
    from: u32,
    to: u32,
    material: u64,
    slot: u32,
    size: u32,
) -> Vec<u8> {
    mishmesh_runtime::bake::bake_preview(
        document.doc().store(),
        unpack(mesh),
        from,
        to,
        unpack(material),
        slot as usize,
        size,
    )
    .unwrap_or_default()
}

fn uv_choices(document: &Document) -> String {
    mishmesh_viewport::uv_choices(&document.doc()).to_string()
}

fn attaches_to_node(table: &str) -> bool {
    mishmesh_runtime::drop::attaches_to_node(table)
}

fn version_string() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_string_matches_struct() {
        let v = version();
        assert_eq!(
            version_string(),
            format!("{}.{}.{}", v.major, v.minor, v.patch)
        );
    }
}
