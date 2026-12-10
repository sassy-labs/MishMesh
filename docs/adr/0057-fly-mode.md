# 0057 — Fly mode

- Status: Accepted
- Date: 2026-12-10

## Context

The view orbits around a target, pans and zooms. Inside large scenes (rooms, levels) it's easier
to move like a game camera. The roadmap asked for Blender's fly mode (Shift+`): WASD to move, the
mouse to look, Q/E down and up, the wheel for speed.

## Decision

1. **View → Viewpoint → Fly**, with Blender's Shift+` (and ~, which that key types on many
   layouts), and Option+Shift+F as the Mac-native key, beside Option+F's Orbit Around Selection.
   It flies the active view. *2026-12-10: on macOS the menu shows Option+Shift+F (a menu shows
   only an action's first key, and Shift+` wasn't reachable on a MacBook: macOS reports it as
   Shift+~, now accepted too).*
2. **Keys, held:** W, A, S, D (or the arrow keys) move forwards, left, back and right along the
   view; Q and E (or Page Down and Up) move straight down and up. Shift goes four times as fast,
   Option/Alt a quarter. Every other key does nothing while flying, menu shortcuts included.
3. **The pointer looks around**, turning the view about the eye and keeping it level. The
   pointer is hidden and put back in the middle of the view before it reaches the edge.
4. **Speed** starts at one view distance a second, so it suits the scale being looked at. Each
   wheel notch makes it a quarter faster or slower. Moves follow time, not frames.
5. **Ending:** a click, Return or Space keeps the view where it got to; Esc or a right click puts
   it back where it was. Switching to another window keeps it too.
6. **The status bar** shows the keys while flying.
7. The view stays an orbit about a target in front of the eye, so orbiting, panning and zooming
   carry on from where flying left it.

## Alternatives considered

- **Blender's walk mode** (gravity, jumping, the floor). It is for walking through
  architecture. Flying with Q and E does the same without collisions.
- **Blender's older fly mode, where the pointer's distance from the middle sets the turn speed.**
  Looking with the pointer, as in games and walk mode, is what most people expect now.
- **Holding the right button to fly, as Unity and Unreal do.** The right button already opens
  menus here; a key that starts and a click that ends keeps the rest of the viewport as it is.

## Consequences

- The keys go by the letter typed, so on AZERTY layouts W and A aren't where they are on QWERTY;
  following key positions instead could come later.
- Putting the pointer back uses `QCursor::setPos`; on macOS that needs no permission.
- Checked in the app: the menu item starts flying (the pointer hides, the status bar shows the
  keys) and Esc ends it. Moving and looking are checked by tests only: background input can't
  hold keys or move the pointer.
- Tests in the viewport crate: `fly::tests::keys_move_the_view_and_the_pointer_turns_it_about_the_eye`
  and `fly::tests::esc_puts_the_view_back_and_a_click_keeps_it`.
