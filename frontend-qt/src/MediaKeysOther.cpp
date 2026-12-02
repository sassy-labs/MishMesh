#include "MediaKeys.hpp"

// Without a system Now Playing session, Qt delivers media keys as key presses.
namespace mediakeys {

bool systemSession()
{
    return false;
}

void install(Handlers)
{
}

void update(bool, const QString&, double, double, bool)
{
}

} // namespace mediakeys
