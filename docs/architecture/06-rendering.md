# 06 — Viewport rendering

Decision: [ADR-0007 — wgpu viewport in the core](../adr/0007-wgpu-viewport-in-core.md)

## API & backends

- **WebGPU through `wgpu`** (Rust). Native backends: **Metal** (macOS), **Vulkan** (Linux) and
  **DX12** (Windows; Vulkan isn't used there, as drivers can refuse to present to Qt's Direct3D
  windows). wgpu's GL/GLES backend is **compiled out** (feature disabled), so OpenGL is never
  used, not even as a fallback.
- Shaders are written in **WGSL**.
- **Dawn** was considered. It is an excellent implementation, but it is C++, heavy to build, and would
  sit awkwardly in a Rust core. wgpu and Dawn implement the same WebGPU semantics and WGSL, so shaders
  and render code would carry over if we ever had to switch. (wgpu-native even exposes the standard
  `webgpu.h`.)

## Surfaces: the Qt app provides a window, the core renders into it

```
frontend-qt                          core (mishmesh-viewport)
───────────                          ────────────────────────
QWindow (MetalSurface on macOS,  ──►  SurfaceHandle { platform, window, display }   (cxx bridge)
  Direct3DSurface on Windows)         → wgpu::Surface (raw-window-handle)
  Windows: HWND
  macOS:   NSView* (CAMetalLayer)
  X11/XWayland: xcb_window_t + xcb_connection_t*
resize / DPI change            ──►  Viewport::resize(w, h)   physical pixels
input events                   ──►  Viewport::input(event)  → tools, gizmos, camera nav
"needs redraw" wake            ◄──  journal / interaction state
```

- **Qt:** the viewport widget wraps a `QWindow` through `QWidget::createWindowContainer`, which is the
  most reliable way to get a native surface on every platform. Native **Wayland** isn't supported:
  vcpkg's Qt is built with `xcb` only, so on a Wayland desktop the app runs under XWayland.
- **Web (later):** a WASM binding could hand wgpu an HTML canvas and use the browser's WebGPU. The
  renderer needs no changes for that, as long as it sticks to the WebGPU feature set.
- **Many viewports, one `wgpu::Device`.** GPU resources (meshes, textures, materials) are shared across
  viewports. Each viewport owns its camera, overlays and render targets.

### Current state (M0)

- **macOS works.** `frontend-qt`'s `ViewportWindow` is a `QWindow` with `QSurface::MetalSurface`,
  embedded through `createWindowContainer`. Its `winId()` (the `NSView*`) goes through the bridge as a
  `SurfaceHandle { AppKit, window }`. The core creates the surface, picks an sRGB format, and clears
  to the viewport background on expose, resize, device-pixel-ratio change and `requestUpdate()`.
- **One `Gpu`** (instance, adapter, device, queue) is created in `main()` and outlives every
  viewport. `Gpu::new()` is `async` for WASM; the cxx binding blocks on it with `pollster`.
- **Headless Qt platforms** (`offscreen`, `minimal`) never get a viewport. Their window IDs aren't
  native views, so the app shows a placeholder instead and doesn't open a GPU device.
- **Windows works.** The same `QWindow`, with `QSurface::Direct3DSurface`; its `winId()` is the
  `HWND`, passed as `SurfaceHandle { Win32, window }`. The `Gpu` uses only DX12 there: Vulkan
  drivers can refuse to present to Qt's Direct3D windows, which have no redirection bitmap.
- **Linux works on X11**, under XWayland too. The `QWindow` keeps its default surface type; its
  `winId()` is the `xcb_window_t` and Qt's `QX11Application` native interface gives the
  `xcb_connection_t*`, passed together as `SurfaceHandle { Xcb, window, display }`. The `Gpu` uses
  Vulkan there.
- **Not yet:** native Wayland. vcpkg's Qt is built without `qtwayland`, so Qt always picks `xcb`.

### Current state (M4)

- **Drawing the document:** the viewport draws the shown scene (the default scene, else the first)
  with glTF metallic-roughness: base colour, metallic-roughness, normal, occlusion and emissive
  textures; vertex colours; two UV sets; sampler wrap and filter modes; OPAQUE, MASK and BLEND (sorted
  back to front); double-sided materials; and all seven primitive modes (strips, fans and loops
  become lists; lines and points draw unlit). 4× MSAA with a depth buffer. Since M8 also texture
  transforms (per texture slot, in the material uniform, with their texCoord overrides), emissive
  strength (scaling the emissive colour), and unlit materials (base colour × vertex colour ×
  texture, without lighting or tone mapping). Texture rotation turns the way Khronos'
  TextureTransformTest sample and three.js do; read literally, the extension README's GLSL turns the
  other way.
- **Image-based lighting:** materials are lit by the environment and the scene's punctual lights
  (see below), tone-mapped with Khronos PBR Neutral. The default environment is a procedural studio (`environment.wgsl`): a dark floor, a
  grey horizon and ceiling, a large warm key softbox front-left above, a cool fill on the right, a
  rim strip behind and a strip overhead. Nothing ships as an asset. Once per GPU device, compute
  passes build:
  - the studio as a 256² cube with box-filtered mips (an HDR image's cube instead has faces a
    quarter of its width, rounded up to a power of two and held to 256–1024 texels);
  - diffuse irradiance (a 32² cube, 1024 cosine-weighted samples per texel);
  - specular radiance prefiltered with GGX for six roughness levels (a 128² cube's mips, 512
    samples per texel, with filtered importance sampling);
  - radiance prefiltered with the Charlie sheen lobe (`KHR_materials_sheen`) for the same six
    roughness levels (a 64² cube's mips);
  - the split-sum BRDF table (128²), whose third channel holds the sheen's directional albedo by
    view angle and sheen roughness (clamped to 1, as the estimate slightly overshoots it at
    grazing angles for the sharpest sheen).

  The shader combines them as the glTF Sample Viewer does, including its multiple-scattering
  energy compensation, and applies occlusion textures to this light. The background is flat
  grey unless View → Environment Background draws the environment behind the scene (see
  Environment images). Rotating the environment isn't supported yet.
- **Caching:** each frame re-extracts the scene from the store. GPU meshes, textures, samplers and
  material bind groups are cached by the `Arc`s of their source data (entries hold those `Arc`s, so
  addresses can't be reused while cached), and evicted when a frame doesn't use them. The caches,
  bind group layouts and PBR pipelines live in one `Resources` per `Gpu`, which every viewport
  shares, so a texture is decoded and uploaded once however many viewports show it. Each viewport
  keeps its own frame and per-draw uniforms, overlay pipelines and render targets. All viewports
  show the same scene, so one viewport's eviction never drops what another draws; offscreen
  renders use resources of their own.
- **Multiple viewports:** the Qt app's central area shows one viewport, two side by side, or four
  in a 2×2 grid (View → Layout), separated by splitters. Each has its own orbit camera, and the
  extra views start orthographic: from the front in the split layout, and also from the top and
  the right in the quad layout ([ADR-0021](../adr/0021-viewport-navigation-orthographic-and-camera-views.md)).
  The gizmo mode applies to every viewport (a switch is refused for all of them while one is
  mid-drag). View options such as the grid apply to the active viewport, the last one clicked,
  which is outlined while more than one shows. Edits made in one viewport redraw them all; camera
  moves and hover highlights redraw only their own. Viewports hidden by a smaller layout keep their
  cameras.
- **Input model:** pointer input goes to the core's `Controller` (`input.rs`), which owns the
  orbit camera and the gesture state. A left press first asks the gizmo whether a handle is under
  the pointer. On a handle, it drags the handle; the camera never moves. Elsewhere the press is
  *pending*: released within 4 px it's a click, which picks (select; Shift toggles; clicking empty
  space clears). Moved further, it becomes an orbit (Shift: pan). So the camera only orbits when
  nothing draggable was under the press. Middle drag orbits (Shift: pan), the wheel zooms, F/Home
  frames the scene, and opening a document frames it.
- **Views** (ADR-0021): the orbit camera is perspective or orthographic (as tall at the target
  as the perspective view would show, and seeing behind its eye, so nothing near the target
  clips), and looks from any side, straight down and up included, since its up vector follows the
  pitch rather than being +Y. A navigation cube in the top right corner (`navcube.rs`) turns with
  the view: clicking a face or an axis end turns the view to that side over a few frames,
  dragging on it orbits. A viewport can look through a scene camera (`cameras.rs`), following it
  (animation, edits) until it's navigated: the camera's whole frame fits the viewport and what's
  beyond it is dimmed. Selecting a camera, or pinning one, shows a preview of what it sees in the
  bottom right corner, drawn by a second renderer into a texture copied into the frame; clicking
  it looks through the camera, and its chevron folds it to its title bar. Cameras draw as Blender draws them (a pyramid out to a frame of
  their aspect, a triangle on top) and are picked by their lines, as lights are by their circles.
  The cube, the preview's frame, the passepartout, the view's name in the top left corner (a
  button whose clicks the frontend turns into a menu of views) and the active view's outline are
  a screen-space overlay (`hud.rs`) drawn last, with a small stroke font for their labels.
- **Environment images:** `Gpu::set_environment` replaces the studio with an equirectangular
  image (`.hdr` or `.exr`; images wider than 4096 texels are scaled down first): an extra compute
  pass (`from_equirect`) fills the radiance cube from it, with texels above 64 held to that
  ceiling so the prefiltered cubes don't sparkle, and the same irradiance and prefilter passes
  follow. Renderers rebuild their frame and background bind groups when the environment's
  generation changes.
- **Environment background** (`background.wgsl`; View → Environment Background, per viewport, off
  by default; dropping an HDR or EXR on the window turns it on): a full-screen triangle drawn first
  in the scene pass, without depth test or write. It samples the mipmapped radiance cube along
  each pixel's ray and tone-maps with PBR Neutral, as surfaces are; orthographic views use the
  perspective field of view. It is also drawn, not tone-mapped, into the transmission pass, so it
  shows through glass.
- **Pass order:** a transmission pass, only when surfaces refract (background, then opaque
  surfaces); then the scene pass: background, opaque and transmissive surfaces, grid, splats,
  blended surfaces, wires, the edit overlay, the world overlay and the screen HUD.
- **UV editor** (ADR-0023, `uvview.rs`): a viewport can show a mesh's UV set in UV space
  instead of the scene: the texture chosen (or a checkerboard) on the unit square, drawn by its
  own small pipeline (`uv.wgsl`, mipmapped, 4× multisampled), then the grid, the UV edges and the
  selected islands as screen-space triangles with the view's name and outline. It shows the mesh
  being edited, else the active node's: its polygon form, or the form its primitives would
  promote to, so no edit is needed to look. Islands come from `mishmesh_mesh::polygon::uv`;
  clicks select them, drags run `uv.translate` inside one interaction.
- **Picking:** a CPU ray cast against the drawn triangles (two-sided, in each node's local space),
  nearest hit wins. Fine for now; a BVH or GPU ID buffer comes when scenes get big.
- **Transform gizmo:** sits at the active node's world origin and keeps a constant size on screen.
  G, R and S (Blender's grab, rotate and scale keys; or the toolbar) switch between three modes;
  it can't be switched mid-drag.
  - *Move* (world axes): axis arrows, plane squares, and a centre handle that drags in the view
    plane. Hit priority is centre, then planes, then axes. Planes seen edge-on and axes seen
    end-on can't be grabbed.
  - *Rotate* (world axes): a ring per axis, of which only the half facing the camera is drawn and
    hit, plus an outer ring that rotates about the view direction. Rings seen face-on turn with
    the pointer around the centre and count full turns; rings seen nearly edge-on are dragged
    along their tangent. A world rotation R becomes the local rotation P⁻¹·R·P·q, where P is the
    parent's world rotation.
  - *Scale* (the node's own axes, because glTF scale is per local axis): axis handles with cube
    tips, plane squares that scale both of their axes, and a centre cube that scales uniformly
    (doubling per gizmo length dragged right or up). Dragging through the origin mirrors, but
    factors never reach zero.

  Hovered handles highlight. Each drag is one `Document` interaction ("Move", "Rotate" or
  "Scale"), so it undoes as one step, and Esc rolls it back. Move deltas are mapped into the
  parent's space, so parented nodes follow the pointer. Ctrl snaps drags (moves to the grid
  step, turns to 5°, scale to tenths; with Shift a tenth of each). Global or Local orientation
  (`,`): Local follows the active node's axes, or in edit mode the selection's normal. Not yet:
  view orientation.
- **Ground grid:** a large quad on the y = 0 plane around the orbit target, with anti-aliased lines
  computed in the fragment shader (`grid.wgsl`). Cells are powers of ten that follow the zoom: 1
  unit at a camera distance of 8, with the finer level fading out as the next one takes over.
  Lines also fade where cells get too dense, with distance, and at grazing angles. The X and Z
  axes are drawn red and blue, like the gizmo. Orthographic views from the front, back or a side
  draw it in the plane they face instead (XY or YZ, with Y in green), as Blender does. It's depth-tested without writing depth, after
  opaque meshes and before blended ones. View → Grid toggles it for the active viewport; offscreen
  renders leave it out.
- **Edit mode:** the edited mesh draws shaded as usual, plus its edges (black, 1.5 px; selected
  orange), its points in point select mode (black dots; selected orange and larger) and its
  selected faces (an orange tint). Points and edges use vertex pulling (`edit.rs`, `edit.wgsl`):
  storage buffers mirror the polygon form's position, edge and selection columns slot for slot,
  and each frame re-uploads only the 4096-element chunks whose `Arc` changed since the last
  upload, so a drag re-sends the positions chunk it touched. Free slots are skipped in the shader
  through a live flag. Everything is nudged 0.2% towards the camera so it wins against its own
  surface but stays hidden behind others. The selection highlight is off in edit mode.
  Clicks pick the nearest visible point or edge within 10 px, or the nearest face under the
  pointer; the gizmo sits at the selected points' centre on the world axes and transforms them.
- **Modal tools:** some commands are tools that follow the pointer until a click
  (`Viewport::start_tool`: inset, bevel, extrude, loop cut, knife, bisect, box select and
  paint select). A running tool draws its own overlay in place of
  the gizmo (loop cut's preview: 2 px yellow bands across the ring, over everything), and takes
  the wheel while it wants it (loop cut's number of cuts). The frontend offers each menu or shortcut command to the
  active viewport first and runs it as usual if no tool starts. A tool's edits run inside one
  interaction, so a left click or Return confirms them as one undo step and a right click or Esc
  rolls them back; the gizmo mode can't change meanwhile.
- **Selection highlight:** selected meshes get an orange tint and rim, brighter for the active node.
  Overlays (the gizmo) draw last, without depth testing, in a separate alpha-blended pipeline.
- **Offscreen:** `Gpu::render_image` renders to RGBA pixels, used by the render tests (a lit
  triangle, back-face culling) and an opt-in sample render (`tests/sample_renders.rs`).
- **Textures:** decoded to RGBA8 and given a full mip chain, generated on the GPU by drawing
  each level from the one above (`mipmap.rs`). sRGB textures average in linear light. Samplers
  follow glTF's filters: the four mipmap modes as specified, plain NEAREST and LINEAR
  minification reading only the top level, and undefined filters getting trilinear filtering with
  16× anisotropy.
- **Animation** ([ADR-0016](../adr/0016-animation-pose-layer-and-keying.md)): the runtime
  evaluates the active animation at the current time into a derived pose (`anim::NodePose`), and
  every transform the viewport reads (world matrices, bounds, picking, the gizmo's place) goes
  through `anim::posed_trs`, which prefers the pose to the node's own (rest) transform. The
  playback state (`anim::Playback`: animation, time, playing) is a session table, so scrubbing and
  playing don't touch the document; the change report's `pose` flag makes viewports redraw. The
  Qt **Timeline** (in the bottom panel) picks the animation ("Rest pose" for none), plays and pauses (Space), and
  scrubs by frame at the document's frame rate (30 by default, saved in `MISHMESH_timeline`);
  while playing it moves the time in real time and loops.
- **Keying** (ADR-0016): Insert Keyframe (`anim.insert_key`, I outside edit mode) keys the
  selected nodes' translation, rotation and scale as shown, and their morph weights if their mesh
  has targets, at the current frame of the active animation (creating one if there's none). It
  adds a key to each channel's sampler (flat tangents in cubic splines) or replaces the one on
  that frame, or makes a linear sampler and channel. Delete Keyframe (`anim.delete_key`, Alt+I)
  removes the selected nodes' keys on the current frame, and a sampler's last key takes its
  channels with it. Moving a property the active animation animates (`node.set_transform`, so
  the gizmo and the properties panel) changes a temporary `anim::PoseOverride` instead of the
  rest pose, shown until it's keyed or the frame changes; the gizmo starts from, and the
  properties panel shows, the values as shown. The timeline marks the selected nodes' keys.
- **Skinning and morph targets** (`deform.rs`, `pbr.wgsl`): the vertex shader applies morph
  targets, then skinning, glTF's order. Each mesh uploads its targets' position and normal deltas
  to a storage buffer the shader reads by vertex index. Each frame, a storage buffer holds every
  skin's joint matrices (each joint's posed world matrix times its inverse bind matrix, each skin
  once) and another every draw's morph weights (posed, else the node's, else the mesh's
  defaults); a draw's uniforms say where its slice starts. A skinned mesh's own node transform
  doesn't apply, as glTF specifies. `JOINTS_0`/`WEIGHTS_0` only (four influences); normals are
  skinned with the blended joint matrix. Picking and bounds deform the same way on the CPU
  (`deform::world_positions`), so clicking and framing follow the shape as shown.
- **Punctual lights** (`KHR_lights_punctual`; `lights.rs`, `pbr.wgsl`): each frame, the lights
  the shown scene's nodes place go into a storage buffer in the frame's bind group (world
  position, the node's -Z as direction, colour times intensity, range, the spot cone's falloff),
  with their count in the frame uniform. The fragment shader adds each light's contribution
  through the spec's reference BRDF, with the extension's falloff: inverse square, smoothly cut
  off at the range, and the spot cone's suggested angular falloff. Intensities are used in the
  extension's units (candela, lux) as they are, as Khronos's sample viewer does; occlusion
  textures don't dim them. They add to the studio environment; View → Scene Lights and View →
  Environment Light switch each off for the active viewport, as Blender's Material Preview does
  with its scene lights and world. No shadows yet.
- **GPU instancing** (`EXT_mesh_gpu_instancing`): extraction turns an instanced node's mesh into
  one draw item per instance, at the node's world transform times the instance's translation ×
  rotation × scale, and none for the mesh itself, as the extension says. Selection highlight,
  picking (any instance selects the node) and framing follow from that. Each instance is its own
  draw call for now; real instanced draws (one call, an instance buffer) are a later
  optimisation for large counts.
- **Shader variants** (ADR-0018; `variants.rs`): `pbr.wgsl` has `#if FEATURE` / `#else` /
  `#endif` blocks, which a small preprocessor resolves per *feature set* (the PBR material
  extensions a material uses that need textures or code of their own). Each variant has its own
  shader, material bind group layout and pipeline layout, made on first use, and pipelines are
  cached per format, topology, blending, sidedness and variant. The material bind group holds
  the uniform, four samplers and the variant's textures:
  - Textures keep a fixed binding per slot (`5 + slot`) in every variant that has them.
    `variants.rs` generates their declarations from its slot list, and `pbr.wgsl` guards each
    slot's sampling with `#if <SLOT>_TEXTURE`.
  - Textures with the same glTF sampler share one of the four samplers. The uniform says which
    sampler each slot uses, along with its UV set and transform. A material with more than four
    distinct samplers has the rest use its first. Metal and many WebGPU adapters allow only 16
    samplers per stage, which one sampler per slot would pass.
  - The device asks for the adapter's own limit on sampled textures per stage (96 on Apple
    silicon) rather than the default 16. A variant needing more than the device allows, the
    environment's four included, leaves out its last extension textures. Those render with
    their factors alone, and this is reported once.
  - A test validates every variant, with and without its extension textures, with naga.
- **Lighting model:** both lighting terms follow glTF's BRDF as the glTF Sample Viewer layers
  it: a dielectric (diffuse under a specular lobe, blended per channel by its Fresnel) mixed with
  a metal by `metallic`. The dielectric's reflectance at normal incidence comes from the index of
  refraction (`KHR_materials_ior`, 0.04 at the default 1.5), times the specular colour, and its
  strength from the specular factor (`KHR_materials_specular`, textures in the `SPECULAR`
  variant). Materials without the extensions shade as before.
- **Clearcoat and sheen** (`KHR_materials_clearcoat`, `_sheen`; the `CLEARCOAT` and `SHEEN`
  variants) layer over the base as their specs and the glTF Sample Viewer do:
  - The sheen adds the Charlie lobe (with Estevez and Kulla's visibility) from the punctual lights
    and the sheen-prefiltered environment. It dims everything under it by its albedo, taken from
    the view direction.
  - The clearcoat is a GGX dielectric of IOR 1.5 with its own strength, roughness and normal map.
    Without a normal map it uses the geometry's normal, not the base's normal map. It covers
    everything under it, emission included, by its strength times its Fresnel.
  - The clearcoat's normal map uses the tangent frame derived from the base normal texture's UVs.
  - The sheen functions live in `brdf.wgsl`, which is prepended to both `pbr.wgsl` and
    `environment.wgsl`.
- **Anisotropy and iridescence** (`KHR_materials_anisotropy`, `_iridescence`; the `ANISOTROPY`
  and `IRIDESCENCE` variants), as the glTF Sample Viewer implements them:
  - Anisotropy stretches the GGX lobe along a direction in the tangent frame: the texture's
    direction (red and green), turned by the rotation. It's (1, 0) without a texture; the slot
    falls back to a texel meaning that, not to white. Punctual lights use the anisotropic GGX
    distribution and visibility. The environment is reflected about a normal bent away from the
    direction.
  - Iridescence replaces the Fresnel of both the dielectric and the metal with a thin film's
    (Belcour and Barla's model). It's weighted by the iridescence strength, at the texture's
    thickness between the minimum and maximum, or the maximum without a texture.
- **Transmission, volume and dispersion** (`KHR_materials_transmission`, `_volume`,
  `_dispersion`; the `TRANSMISSION` and `VOLUME` variants), in screen space as the glTF Sample
  Viewer renders them:
  - In frames with opaque transmissive surfaces, the opaque draws first go into a single-sampled,
    mipmapped `Rgba16Float` texture with the frame flagged for linear output. That output has no
    tone mapping or selection highlight.
    - That pass's frame bind group has a placeholder where the main one binds this texture.
    - It's cleared to the light that tone-maps to the viewport background, so the background
      looks the same through glass as around it.
    - The transmissive surfaces then draw after the other opaque ones in the main pass, which is
      otherwise unchanged.
  - A transmissive surface replaces that share of the dielectric's diffuse light with light from
    behind.
    - From the scene, that's the texture sampled where the refracted ray leaves the volume
      (thickness times the mesh's scale; none for thin walls). It's blurred by roughness the
      more the IOR bends light, absorbed by Beer's law over the distance travelled, and tinted
      by the base colour. With dispersion, each channel refracts by its own IOR.
    - From punctual lights, including those behind the surface, it's a GGX lobe around the
      light's mirror image.
  - Diffuse transmission (`KHR_materials_diffuse_transmission`, the `DIFFUSE_TRANSMISSION`
    variant) replaces that share of the diffuse light with light scattered through from behind.
    That's a Lambertian BTDF of the diffuse transmission colour: punctual lights on the far side,
    and the irradiance in the direction opposite the normal. A volume absorbs it over its
    thickness at the mesh's average scale. Transmission then replaces its own share of what's
    left.
  - Transmissive surfaces don't see each other or blended surfaces. Light seen through them is
    tone-mapped once, so unlit colours, which skip tone mapping, look slightly different
    through glass than around it.
- **Gaussian splats** (`KHR_gaussian_splatting`; `splats.rs`, `splat.wgsl`): extraction hands
  splat primitives to their own pipeline instead of drawing points.
  - Each primitive's splats go into a storage buffer once: centre, opacity, rotation, scale, and
    the harmonic coefficients up to the highest degree the primitive has in full.
  - Each frame they're sorted back to front by view depth on the CPU, which is fine for moderate
    counts. A GPU radix sort can come later.
  - They're drawn as one instanced quad per splat after the opaque surfaces and the grid, with
    depth testing but no depth writes, in premultiplied alpha.
  - The vertex shader projects the 3D covariance (view × model × rotation × scale) through the
    perspective Jacobian, adds 3D Gaussian Splatting's 0.3-pixel blur, and sizes the quad to the
    ellipse's 3σ.
  - Colour comes from the spherical harmonics (3DGS's evaluation, Condon–Shortley phase), with
    the view direction turned into the splats' own frame, which stands in for rotating the
    coefficients. It's display-referred: not lit or tone-mapped, and decoded from sRGB when the
    colour space says so. Blending then happens in the target's linear space rather than in the
    data's own.
  - Splats can't be clicked yet.
- **Material variants** (`KHR_materials_variants`): extraction gives each primitive the shown
  variant's material where the variant maps it, its own otherwise. View → Material Variant
  lists Default and the document's variants and switches every viewport.
- **Light drawings and picking:** lights draw over the scene, Blender-style and sized in pixels:
  a circle facing the viewer (two for point lights), a line the way suns and spots shine, and a
  spot's cone outline; grey, or the selection colours when selected. A click within a light's
  circle selects its node before any mesh behind it; the gizmo then moves and turns it.
- **Tangents (ADR-0034):** normal maps, clearcoat normal maps and anisotropy use the vertex
  tangent frame: the primitive's `TANGENT`, or MikkTSpace tangents generated on upload from its
  normals and the UV set the material's tangent frame reads (its bitangent sign flipped for
  glTF's downward V). Without vertex normals, the frame comes from screen-space derivatives, as
  the glTF Sample Viewer's fallback does.
- **Not yet:** a second set of joints and weights (`JOINTS_1`/`WEIGHTS_1`) and morphed tangents
  (morph targets' `TANGENT` deltas), and decoding textures off the UI thread.

## Frame flow

```
store snapshot ──► extract (every frame) ──► GPU scene ──► passes ──► surface
                     │                           │
                     │ WorldTransform, meshes,   │ buffers, textures, bind groups
                     │ Material, Selection, ...  │ cached by their source data's Arcs
```

- **Extraction:** today each frame re-extracts the shown scene, and GPU resources are cached by
  their source data's `Arc`s (see Caching). The target design is a system
  ([03](03-transactions-and-change-tracking.md)) that drains a journal cursor and updates only
  the GPU resources whose source rows changed.
- **Render on demand.** A frame is drawn only when something visible changed, or while playback or
  interaction is running. An idle editor uses almost no GPU.
- **Threading:** rendering starts on the model/UI thread, which is simplest. Snapshots let us move it
  to a render thread later without changing the API.

## Shading

- **glTF PBR metallic-roughness**, implemented to the spec's reference BRDF (appendix B), so what you
  see matches conformant engines and viewers. Image-based lighting comes from a default environment
  (a procedural studio; see the current state above), plus the document's punctual lights.
- **Tone mapping:** Khronos PBR Neutral, the only operator for now. Colour factors are
  linear. Base colour and emissive textures are sampled as sRGB.
- **Overlays:** grid; selection tint and rim; gizmos; wireframe over surfaces, wireframe-only
  shading and a UV checker (View menu); edit-mode points, edges and the selected faces' tint;
  light, camera and collider drawings (`lights.rs`, `cameras.rs`, `colliders.rs`) and their edit
  handles (`handles.rs`, ADR-0027); brush rings (`brushes.rs`); the navigation cube and HUD
  (`hud.rs`). Not yet: face dots, normals display.
- **Navigation:** turntable or arcball orbiting (ADR-0056) and fly mode (`fly.rs`, ADR-0057).
- **Baking:** ambient occlusion and thickness are traced on the GPU (`occlusion.rs`,
  `occlusion.wgsl`, ADR-0028).

## Edit-mode rendering: vertex pulling from slot columns

The polygon form's slot columns ([04](04-mesh-representation.md)) are mirrored **one-to-one** into GPU
storage buffers, holes included. Vertex shaders fetch positions and attributes by index (vertex
pulling). WebGPU allows read-only storage buffers in the vertex stage. As a result:

- No compaction or repacking while editing. A slot's position on the CPU is its position on the GPU.
- Changed chunks are found by comparing each chunk's `Arc` with the one last uploaded, and only those
  byte ranges are uploaded with `queue.write_buffer`.
- (Planned) Corner-domain attributes (UVs, split normals) drawn by treating *corners* as GPU
  vertices of the triangulated faces, positions fetched through `corner.point`. Today the edit
  overlay draws points and edges, and selected faces are triangulated on the CPU.

Object-mode rendering uses the derived primitive form, with ordinary vertex and index buffers.
