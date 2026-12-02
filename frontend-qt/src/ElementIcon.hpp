#pragma once

#include <QIcon>

// Edit mode's select-mode icons, drawn like Blender's: a cube outline with its points, one edge or
// one face picked out. They're drawn in the palette's text colour when painted, so they follow the
// appearance as SF Symbols do.
namespace elementicon {

enum Kind { Point, Edge, Face };

QIcon icon(Kind kind);

} // namespace elementicon
