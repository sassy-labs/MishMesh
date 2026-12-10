# 0028 — Ambient occlusion and thickness baked by ray tracing

- Status: Accepted
- Date: 2026-10-31

## Context

glTF materials take an occlusion texture (red channel) and, with `KHR_materials_volume`, a
thickness texture (green channel) that viewers use for refraction and absorption. Authoring
tools bake both from geometry: Blender's Cycles bakes AO, Substance and Marmoset bake AO and
thickness. MishMesh could rebake textures between UV sets (ADR-0023) but not make these.

## Decision

1. **`bake.occlusion`** bakes one mesh into one of its UV sets: every texel a triangle covers is
   a point on the mesh with its interpolated normal. Ambient occlusion casts rays over the
   hemisphere around the normal (cosine weighted, stratified, the pattern turned per texel so it
   doesn't band) and counts those hitting the mesh within a reach (by default a fifth of the
   mesh's size). Thickness casts them into the mesh, around the inverted normal, and averages how
   far they go before leaving, as a fraction of the deepest distance. Islands' edges grow by a
   margin as other bakes do (ADR-0023).
2. **It runs on the GPU, in the background** (amended 2026-10-31: the CPU bake was too slow,
   and blocked the app). A wgpu compute shader with nothing to shade, only rays to count, casts
   each texel's rays through a bounding volume hierarchy of the mesh's triangles (median splits,
   four triangles a leaf) kept in storage buffers. It is plain compute, not wgpu's ray queries,
   so it runs wherever wgpu does. It works in passes of about four million rays, so progress
   shows and no dispatch runs long enough for the system to reset the GPU. The work splits into
   three steps:
   - *prepare* reads the mesh and lists the texels' points on the model thread;
   - *trace* runs on another thread, on the GPU, or on all the CPU's cores if the GPU fails;
   - *finish* applies the result as one undo step, refusing it if the mesh was deleted meanwhile.

   The `bake.occlusion` command, for scripts and tests, traces on the CPU and waits. Both
   tracers use the same sample pattern and agree texel for texel, give or take rays that graze
   an edge.
3. **The result is used at once**: a PNG texture becomes each of the mesh's materials' occlusion
   texture, or their `KHR_materials_volume` thickness texture with the deepest distance as the
   thickness factor (the extension added where missing). A material other meshes use is copied
   for this one first, so their look doesn't change. One undo step.
4. The UV editor's menu offers Bake Ambient Occlusion… and Bake Thickness… for the shown set,
   with the size, rays per texel and reach.

## Alternatives considered

- **The CPU only**: simpler, but a 1024² bake took a second even on all cores, and far longer in
  a debug build.
- **wgpu's ray queries** (hardware ray tracing): faster still, but not available everywhere wgpu
  runs; the compute shader's own hierarchy works on any adapter.
- **Rasterised hemicubes**: fast, but resolution-bound, and thickness doesn't map to them.
- **Occlusion from the whole scene** (other objects shading this one): more realistic in place,
  but wrong once the asset moves; only the mesh itself for now.
- **A ray-casting crate** (parry3d): solid, but the hierarchy is small and dependency-free, and
  the physics engine may bring parry later anyway.

## Consequences

- A bake runs in the background: the toolbar's status panel shows its progress and can stop
  it, and the document stays editable meanwhile. One task runs at a time.
- Meshes without UVs can't bake (pack a set first).

## Updates, 2026-12-10

- Retitled: occlusion traces on the GPU (decision 2), with the CPU as the fallback and for the command.
- Rapier, which builds on parry, is now a dependency (ADR-0029), but the baker keeps its own BVH, which the GPU tracer mirrors.

## Updates, 2026-12-10

- The background task is no longer the bake's alone: a task's thread hands back what's left to
  apply on the model thread, so other slow work shares the tool bar's progress, cancelling and
  one-undo-step ending. File → Convert Images To is the second: it reads the images, encodes them
  on every core, and puts them back as "Convert Images" (images deleted meanwhile are passed
  over). The `image.convert` command still converts at once, through the same job.
