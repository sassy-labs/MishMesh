# 0003 — glTF conventions are the internal conventions

- Status: Accepted
- Date: 2026-10-26

## Context

Much of the friction when moving assets between DCC tools and engines comes from convention
mismatches: Blender is Z-up, some engines are left-handed, matrices may be row- or column-major, and
units and colour spaces vary. Being "glTF-native" should mean none of that happens between us and
glTF.

## Decision

Internally, MishMesh uses glTF 2.0's conventions without exception:

| Aspect | Convention |
|---|---|
| Handedness / axes | Right-handed. **+Y up**, +Z is the asset's front, −X is right |
| Units | Metres for distance, radians for angles, seconds for time |
| Rotations | Unit quaternions, `(x, y, z, w)` |
| Matrices | Column-major; local transform = T · R · S |
| Node transforms | Always stored as TRS; `matrix` is decomposed on import (glTF requires it to be decomposable) |
| Front faces | Counter-clockwise winding |
| UV origin | (0, 0) is the top-left of the image |
| Colour | Factors are linear; base colour and emissive textures are sRGB-encoded; others are linear |
| Materials | PBR metallic-roughness is the core material model; no node graphs |
| Morph targets / skins | glTF semantics (additive deltas; up to N joint/weight sets of 4) |

## Consequences

- Import and export involve no coordinate or unit conversion.
- Users coming from Blender will see Y-up. View navigation and gizmos present this naturally. A
  "Z-up display" option might be added later, but it would only ever be a view setting, never a data
  setting.
- Importers for other formats (FBX, OBJ, USD), if they ever exist, convert at the boundary.
