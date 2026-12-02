# 0011 — Bindings are leaf crates; the Qt frontend uses cxx

- Status: Accepted (supersedes the C-ABI part of [ADR-0001](0001-rust-core-cpp-qt-frontend.md))
- Date: 2026-10-26

## Context

ADR-0001 chose a plain C ABI, mainly because a SwiftUI frontend could import a C header. SwiftUI is
gone and Qt (C++) is the only frontend. The core may still be used without the app, though: as a
standalone Python module, possibly in a WASM build for a simplified web app, and possibly through a
C wrapper for other languages. Each of these has a better idiomatic tool than one shared C ABI.

## Decision

1. **Core crates expose plain Rust APIs** and know nothing about any binding.
2. **Each consumer gets its own binding crate** under `core/bindings/`. Bindings are leaf crates:
   they depend on core crates, never the other way round, and never on each other.

   | Binding | Crate | Tool | When |
   |---|---|---|---|
   | Qt frontend | `bindings/cxx` → `mishmesh-cxx` | [cxx](https://cxx.rs) | now |
   | Python module | `bindings/python` → `mishmesh-python` | PyO3 (abi3 wheel) | M6 |
   | Web / WASM | `bindings/wasm` → `mishmesh-wasm` | wasm-bindgen | when a web app is planned |
   | C API | `bindings/c` → `mishmesh-c` | cbindgen | only if another language needs it |

3. **The Qt bridge is cxx.** The `#[cxx::bridge(namespace = "mishmesh")]` module in
   `bindings/cxx/src/lib.rs` is the whole boundary. CMake generates its C++ side with Corrosion's
   `corrosion_add_cxxbridge` as the `mishmesh_core` target (`#include <mishmesh_core/lib.h>`), so
   the two sides can't drift apart.
4. **Core crates stay WASM-compatible** (`wasm32-unknown-unknown`):
   - no direct `std::thread` (parallelism goes behind a cargo feature or an executor trait),
   - no file paths (I/O works on byte buffers plus a resolver trait for external resources, such as
     a glTF's external buffers and images),
   - no OS APIs outside the viewport's surface creation.

   Once the core has real code, CI adds a `cargo check --target wasm32-unknown-unknown` job for the
   core crates.

## Alternatives considered

- **One C ABI for every consumer** (ADR-0001 as written): language-neutral, but every consumer
  then wraps a lowest-common-denominator API by hand. A C binding stays available as a leaf crate if
  some language needs it.
- **CXX-Qt** for Rust-side Qt models: less C++ adapter code, but it ties a Rust crate's build to
  Qt's qmake. It can be added later as an extra binding without changing this decision.

## Consequences

- No ABI version check. Both sides of the cxx bridge are generated from one source in one build.
- cxx turns `Result` into a C++ `rust::Error` exception. The Qt side catches it at the event-handler
  boundary, because exceptions must not unwind through Qt's event loop. A Rust panic in a bridged
  function aborts, so recoverable errors must be `Result`.
- Shared structs, `rust::String`, `rust::Slice`, `rust::Vec` and opaque `Box<T>` types are usable
  from C++ with RAII, with no hand-written wrappers.
- The WASM rule limits what core crates may use. Threads, file systems and platform APIs live in
  bindings or behind features.
