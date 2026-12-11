# 02 — Data model & store

Decision: [ADR-0004 — custom columnar store](../adr/0004-custom-columnar-store.md)

## Tables, rows, handles

The store holds **tables**. Each table has a fixed schema of typed **columns**, stored as
struct-of-arrays. This is closer to a relational database than to an archetype ECS:

- A **row** is addressed by a `Handle<T> { index: u32, generation: u32 }`. Slots are reused through a
  free list, and every deletion bumps the slot's generation, so a stale handle is detected rather than
  silently pointing at a new row. That matters because frontends, Python scripts and undo records all
  hold on to handles. Generations never go backwards, not even through rollback or undo: the store
  keeps the highest generation ever issued per slot outside the restorable state, so a handle from an
  undone or rolled-back insert never matches a later row. Redo revives the original row with its
  original handle.
- A **foreign key** is a `Handle<U>` or `Option<Handle<U>>` column.
- Optional or extension data goes in **attached tables** that hold a foreign key to the owner row, which
  is plain relational normalisation. Python extensions add their own attached tables instead of
  modifying core schemas: tables defined at run time, with typed columns of dynamic values and
  references that can cascade, saved in the `MISHMESH_tables` root extension
  ([ADR-0015](../adr/0015-tables-defined-at-run-time.md)).
- **Heterogeneous references** (selection, "what the inspector shows") use
  `AnyHandle { table: TableId, index, generation }`.
- Rows keep their slot position for their whole life (slot arrays, not swap-remove). A slot's
  generation is odd while it holds a row and even while it's free, so liveness needs no separate
  bitset. Stable positions let GPU buffers mirror columns one-to-one ([06](06-rendering.md)).
  Holes are only compacted on save or export, or by an explicit compaction pass.

### Schema declaration

Tables are declared as structs with `#[derive(Table)]` (`mishmesh-store-derive`, re-exported as
`mishmesh_store::Table`). Each field becomes a column, in field order, with a `Column<T, V>`
constant named after it (`Node::PARENT`). `#[index]` marks foreign keys to index, and
`#[table(class = …, chunk_rows = …, name = "…")]` sets the policy. The derive also implements `Row`,
so a whole row can be inserted (`tx.insert_row(Node { … })`) and read (`get_row`) at once. The
example is simplified: `mishmesh-document`'s `Node` uses `Option<String>`, `[f32; 3]` and
`[f32; 4]` (x, y, z, w), and has more columns (`transform_storage`, `weights`, `extras`,
`extensions`):

```rust
#[derive(Table)]
#[table(class = Authored, chunk_rows = 64)]
pub struct Node {
    pub name: Str,
    #[index]
    pub parent: Option<Handle<Node>>,
    pub order: OrderKey,            // fractional index: reordering touches one row
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub mesh: Option<Handle<Mesh>>,
    pub camera: Option<Handle<Camera>>,
    pub skin: Option<Handle<Skin>>,
}
```

Together with the store, this gives **runtime reflection**: table name, class, column names and value
type names (`Read::schema`), and how to show each value (`Hint`: colour, angle, index, optional,
or an enum's variants as choices; ADR-0020). Docs come later. Reflection is a core requirement, not
an extra. The bindings (cxx for Qt, Python), generic property editors, serialisation and the undo
history display all work from it.

### Column value types

Any type implementing `Reflect` (and `Clone + Default + Send + Sync`) can be a column value
(`Value`). Reflection shows it as a `Dynamic`: none, bool, integer, float, string, list, a map of
named fields, a handle (table and packed id), or a summary of bulk data (accessor values, image
bytes, polygon forms), which is read whole through dedicated readers. Colours are always linear.
`extras` and `extensions` are JSON (`Arc<serde_json::Value>`).

## Table classes

Each table has a class that sets its persistence and undo policy. All classes share one store and one
transaction, so an operation like "delete node and drop it from the selection" stays atomic.

| Class       | Saved in document | Undoable | Journaled | Examples                                              |
|-------------|-------------------|----------|-----------|-------------------------------------------------------|
| `Authored`  | yes               | yes      | yes       | Node, Mesh, Material, Animation …                     |
| `Session`   | no (maybe a sidecar workspace file) | configurable per table | yes | Selection, active tool, viewport cameras, panel state |
| `Derived`   | no                | no       | yes       | WorldTransform, Bounds, mesh render form, outliner rows, decoded image pixels |

Derived tables are written only by systems, through the same transaction and journal machinery. The
renderer reacts to "world transform changed" just as the transform system reacts to "local TRS changed".

## Storage: chunked copy-on-write columns

Each column is a list of fixed-size **chunks** behind `Arc`:

```
column: [Arc<Chunk>, Arc<Chunk>, Arc<Chunk>, …]     chunk = N contiguous values + revision stamp
```

- **Write:** `Arc::make_mut` clones a chunk only when someone else (a snapshot or undo record) still
  shares it. The first write to a chunk in a transaction pays the copy, and later writes to it are free.
- **Snapshot:** clone the chunk lists, which only copies pointers. Readers on other threads see a
  consistent, immutable state without locks.
- **Undo and rollback:** a transaction keeps each touched table's state from before its first write
  to it. On commit that state becomes the undo record; on rollback it's put back. Because a table
  state shares every chunk nobody has written to, the record's memory cost is proportional to the
  chunks that changed, not to the document.
- **Dirty tracking:** each chunk carries the revision of its last write. "What changed since revision
  R?" becomes a scan over chunk stamps, which bulk consumers such as GPU upload can use without reading
  the journal row by row.

Chunk size is set per table or column: small (around 64 rows) for document tables, large (around 4 K
elements or 64 KiB) for mesh element data. Benchmarks will pick the actual numbers.

## Relationships, ordering, indexes

- **Hierarchy:** `Node.parent` (indexed) plus an `order: OrderKey` column. glTF requires a strict tree
  (no node has two parents), which this enforces naturally. Ordered children are
  `rows_by_ordered(Node::PARENT, parent, Node::ORDER)`.
- **Ordered 1:N lists** (scene roots, skin joints, mesh material slots) are link tables with an
  indexed owner key and an `OrderKey`.
- **`OrderKey`** is a fractional index (base-256 digits). `OrderKey::between(a, b)` always exists, so
  inserting or moving an element writes one row and never renumbers siblings.
- **Indexes** are declared on the schema and maintained by the store inside the transaction, so they
  are always consistent when a transaction commits. Today: foreign-key indexes over
  `Option<Handle<U>>` columns (`IndexDef`, `rows_by`), in slot order. They're part of the table state
  (copy-on-write), so rollback, undo and snapshots keep them consistent. Ordered views sort the
  index's rows by their `OrderKey` on read.
- **Referential actions** run as delete observers: `cascade_delete(column)` deletes rows whose foreign
  key referenced a deleted row. The store doesn't validate foreign keys on write; a key may point at a
  deleted row.
- **Queries** are typed Rust iterators over table columns, with index lookups and handle joins. They
  are not SQL. A small query builder for the bindings comes later.

## Document schema: glTF mapping

| glTF                         | Store representation                                                                  |
|------------------------------|----------------------------------------------------------------------------------------|
| `asset`                      | `Asset` singleton row: version, generator, copyright, min version, default scene, `extensionsUsed`/`Required`, the root object's extras and extensions, where a saved `.gltf` keeps its buffer (`buffer_storage`: a file or a data URI; `buffer_uri`, ADR-0036), and the timeline's `frame_rate` (ADR-0016). The versions are kept as opened (a 2.1 `minVersion` opens); export writes `minVersion` only when it's "2.0" (ADR-0062) |
| `scenes`, `scene`            | `Scene` + `SceneRoot(scene, node, order)`; `Asset.default_scene`. The scene the editor shows is viewing state, a session `ViewedScene` row (ADR-0020) |
| `nodes`                      | `Node` (above). A `matrix` is decomposed to TRS on import, which the glTF spec guarantees is possible, and `transform_storage` remembers it, so Save writes a matrix again (TRS for animated nodes, ADR-0045). A glTF 2.1 `externalAsset` is merged on open: the external file's scene roots become the node's children (ADR-0062) |
| `node.weights`               | `Node.weights` column (`Option`, so "not set" stays distinct from empty)                |
| `meshes`                     | `Mesh` (name, default weights, and the polygon form once promoted) → mesh data, see [04](04-mesh-representation.md) |
| `meshes[].primitives`        | `Primitive(mesh, order, mode, material, indices, attributes, targets)`, the mesh's *primitive form*. For a mesh with a polygon form its rows are derived again on every edit, in the same transaction ([04](04-mesh-representation.md)) |
| `accessors` / `bufferViews` / `buffers` | **Not stored.** Decoded into typed columns on import, with *encoding hints* (component type, normalised, quantisation) kept for export. Compressed buffer views (`EXT_`/`KHR_meshopt_compression`) are decoded first, through meshoptimizer, and save uncompressed (ADR-0017). Normals and tangents out of meshopt's octahedral filter are normalized again; 8-bit ones save as 16-bit, since 8 bits can't keep them unit length enough for validators. Draco-compressed primitives (`KHR_draco_mesh_compression`) decode through draco-oxide into the encodings their accessors declare, and save uncompressed too. File → Export… can compress a copy with either (ADR-0018, `gltf::Compression`) |
| `materials`                  | `Material`: PBR metallic-roughness factors, `TextureRef`s (texture, texCoord set, scale/strength, optional `KHR_texture_transform`), alpha mode/cutoff, double-sided, emissive |
| `textures`, `samplers`, `images` | `Texture(sampler, source)`, `Sampler` (GL enum values), `Image(name, mime, storage, uri, data)`: the file's bytes, and where Save keeps them (`Buffer`, a `File` named by `uri`, made safe and unique on save, or a `DataUri`; ADR-0036). Pixels are decoded on demand, not stored. KTX2 images (`KHR_texture_basisu`) are transcoded on open through basisu and kept as PNG (a `.ktx2` URI becomes `.png`); a texture's KTX2 source wins over its fallback (ADR-0017). File → Export… can encode them to KTX2 again (ADR-0033) |
| `cameras`                    | `Camera` (perspective or orthographic parameters)                                      |
| PBR material extensions      | One attached table per extension, a row per material that uses it, with the extension's factors and `TextureRef`s (ADR-0018): `MaterialIor`, `MaterialSpecular`, `MaterialClearcoat` (its normal texture's scale in `clearcoat_normal_scale`), `MaterialSheen`, `MaterialTransmission`, `MaterialVolume` (no `attenuation_distance` is infinite), `MaterialIridescence`, `MaterialAnisotropy`, `MaterialDispersion`, `MaterialDiffuseTransmission`. glTF I/O reads and writes them from one field-by-field description per extension (`gltf/src/materials.rs`), through reflection |
| `KHR_lights_punctual`        | `Light` (kind, linear colour, intensity in candela or lux, optional range, spot cone angles) from the root extension's list, and `NodeLight(node, light)` for each node that places one; deleting the node or the light deletes the link (ADR-0017) |
| `EXT_mesh_gpu_instancing`    | `MeshInstances(node, attributes)`: the node's instance attributes (`TRANSLATION`, `ROTATION`, `SCALE`, custom `_` ones) as bulk data in their encodings, all one value per instance; the node's mesh is then drawn once per instance instead of once |
| `KHR_materials_variants`     | `MaterialVariant(name)` from the root extension's list, and `VariantMapping(mesh, primitive, variant, material, name)`: one row per variant a primitive's mapping lists, the primitive named by its mesh and position (which survives re-deriving an edited mesh's primitives). Which variant shows is viewing state, a session `ShownVariant` row (`variant.show`): not undoable or saved, so files open on their default materials |
| `KHR_node_visibility`, `_selectability`, `_hoverability` | `NodeVisibility(node, visible)`, `NodeSelectability(node, selectable)`, `NodeHoverability(node, hoverable)`: a row per node whose extension the file has (true by default). The viewport doesn't draw, light with or pick a hidden node or its descendants. Selectability and hoverability are hints for viewers; the editor still selects such nodes |
| `KHR_xmp_json_ld`            | `XmpPacket(packet)`: each metadata packet (JSON-LD) from the root's list, in order, and one reference table per kind of object that can point to one: `AssetXmp`, `SceneXmp`, `NodeXmp`, `MeshXmp`, `MaterialXmp`, `ImageXmp`, `AnimationXmp` (`owner`, `packet`). Deleting a packet deletes the references; export writes the packets in order and references by position |
| `EXT_texture_webp`           | `TextureWebp(texture, source)`: the texture's WebP image. The texture's own source stays its fallback; the viewport shows the fallback when there is one, the WebP image (decoded by the image crate) otherwise. Export requires the extension for textures without a fallback |
| `skins`                      | `Skin(skeleton)` + `SkinJoint(skin, node, order, inverse_bind)`                        |
| `animations`                 | `Animation`, `AnimationChannel(target node, path)`, `AnimationSampler(interpolation, times, values)`. Times and values are bulk columns |
| `KHR_gaussian_splatting`     | `PrimitiveSplats(primitive, kernel, color_space, projection, sorting_method, extensions)` for each points primitive that's a set of 3D Gaussian splats; the splats themselves are the primitive's attributes (`KHR_gaussian_splatting:ROTATION`, `:SCALE`, `:OPACITY`, `:SH_DEGREE_l_COEF_m`), kept in their encodings like any attribute. Points primitives aren't promoted to the polygon form, so the primitive handle is stable |
| `KHR_animation_pointer`      | `ChannelPointer(channel, node \| material \| light \| camera, path)`: a pointer channel's (path `pointer`) property, by its owner and its path below the owner in glTF's object model (such as `pbrMetallicRoughness/baseColorFactor`). `gltf::pointer` maps a path to the column it names (with fields within the value, such as a texture reference's transform) for every property the object model lets animate, core and extension ones. Export writes the pointer with the owner's index in the saved file; a deleted owner leaves the row naming nothing, and export leaves its channel out. Pointers MishMesh can't resolve stay in the channel's target extensions. Playback writes node transforms and weights into the pose as other channels do, and everything else into derived `PropertyPose(table, row, column, fields, value)` rows; `runtime::posed::Posed`, a `Read` that overlays them on their columns, is how the viewport (drawing, lights, picking) reads the document |
| `KHR_implicit_shapes`, `KHR_physics_rigid_bodies` | `Shape` (box, sphere, capsule, cylinder, plane), `PhysicsMaterial`, `CollisionFilter` and `PhysicsJoint` from the root lists; per node `RigidBody`, `Collider`, `Trigger` and `NodeJoint`. A collider's or trigger's geometry is a shape or a mesh (ADR-0061). Rapier simulates the bodies as viewing state; applying the simulation writes node transforms (ADR-0029) |
| `KHR_materials_pbrSpecularGlossiness` | Converted to metallic-roughness on import, factors and textures (`gltf/src/spec_gloss.rs`); not written back |
| `KHR_interactivity`          | Kept as JSON and saved unchanged; edits that delete objects its graphs may name by index are reported (ADR-0019) |
| `extras`                     | An `extras` JSON column on every table (plus extra columns for nested objects such as `pbrMetallicRoughness` and channel targets) |
| supported `extensions`       | Typed data (ADR-0017), taken out of the owner's `extensions` JSON on import and written back on export, which lists them in `extensionsUsed` where the document uses them: `KHR_texture_transform` as `TextureRef.transform` (offset, rotation, scale, texCoord override); `KHR_materials_emissive_strength` as `MaterialEmissiveStrength(material, strength)`; `KHR_materials_unlit` as `MaterialUnlit(material)`; `KHR_mesh_quantization` as the accessors' encodings, so it's required on export when a position, normal, tangent or texture coordinate is stored in an encoding core glTF doesn't allow |
| unknown `extensions`         | An `extensions` JSON column next to every `extras`, written back on export (ADR-0012) |

The tables are `#[derive(Table)]` structs in `mishmesh-document`; each struct's `Default` uses glTF's defaults, and `register()` adds the cascades (a node's subtree, a mesh's primitives, and so on).

**Session** tables (in `mishmesh-runtime`): `SelectedNode(node, sequence)` (the active node has
the highest sequence), `EditMode`, `ValueEdit`, `MorphEdit`, `BrushState`, `ProportionalState`,
`Playback`, `PoseOverride`, `ShownVariant`, `ViewedScene` and `PhysicsPose`. View cameras belong to
each `Viewport`, not to a table. **Derived** tables: `OutlinerRow` (the outliner's view model),
`NodePose` and `PropertyPose` (the animation pose), rebuilt from the journal by
`Document::update` and `maintain`. Later: `WorldTransform`, `WorldBounds`.

## Why not an off-the-shelf ECS or database?

See [ADR-0004](../adr/0004-custom-columnar-store.md). In short: we need transactions with rollback,
journaled change capture, cheap snapshots, undo and runtime reflection all working together. `bevy_ecs`,
`flecs`, SQLite and DuckDB each cover one or two of these. The store is the heart of the application, so
owning it is worth the cost, as long as we keep it small.
