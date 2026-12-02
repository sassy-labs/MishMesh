# 0007 — wgpu (not Dawn) viewport inside the core

- Status: Accepted
- Date: 2026-10-26

## Context

The viewport should render through WebGPU, not OpenGL, with Dawn suggested as the implementation.
The Qt side should stay thin, and the core should work without Qt (Python, tests, maybe a web build).

## Decision

- Render with **`wgpu`** (Rust) on Vulkan, Metal and DX12. The **GL/GLES backend is compiled out**.
- The renderer is the **`mishmesh-viewport` crate in the core**, not Qt code. The Qt app passes a
  native surface handle and input events through the cxx bridge ([06](../architecture/06-rendering.md)).

## Alternatives considered

- **Dawn:** the reference-quality implementation used by Chrome. It is C++ with a heavy build, so in a
  Rust core it would sit behind a second FFI layer. It is the natural choice *if* the core were C++
  ([ADR-0001](0001-rust-core-cpp-qt-frontend.md)). Both share WebGPU semantics and WGSL, so switching
  later would be work but not a redesign.
- **Renderer in the Qt app** (e.g. Qt RHI): ties rendering to Qt, can't be used from Python or a web
  build, and Qt RHI isn't WebGPU.

## Consequences

- One renderer, independent of Qt. A later WASM build could reuse it on a browser canvas.
- Embedding native surfaces is per platform. **Wayland** is the riskiest and gets an early spike.
- We follow wgpu's release cadence (v29 in 2026, breaking changes between majors). We pin the
  version and upgrade deliberately.
