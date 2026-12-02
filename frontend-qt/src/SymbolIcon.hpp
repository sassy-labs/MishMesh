#pragma once

#include <QIcon>
#include <QString>

// Stand-ins for SF Symbols where the platform has none (Windows, Linux): Lucide icons saved under
// the symbol's name in resources/icons (fetched by scripts/fetch-icons.py), drawn in the palette's
// text colour like a template image.
namespace symbolicon {

// The bundled icon for SF Symbol `name`, or a null icon if there is none.
QIcon icon(const QString& name);

} // namespace symbolicon
