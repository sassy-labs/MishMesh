# 0049 — Typed values and Adjust Last Operation

- Status: Accepted
- Date: 2026-12-09

## Context

Modelling tools were set only by eye:
- bevel, inset and extrude follow the pointer
- loop cut takes its cuts from the wheel
- the Add menu's shapes always come out at Blender's default sizes
- decimate asked for its ratio in a modal dialog

Nothing let you say "bevel 5 mm" or "make that cube 0.5 m". Afterwards, the only way to change
the result was to undo and do it again by hand.

Blender has two answers:
- **Numeric input:** while a modal operator runs, typed digits set its value. The value shows
  in the header, far from the pointer.
- **Adjust Last Operation:** a panel in the view's bottom left lists the last operator's
  properties. Changing one re-runs the operator. The panel starts collapsed, is easy to miss,
  and F9 brings it up at the pointer.

The user asked for both, "maybe with slightly improved UX".

## Decision

1. **Commands declare their parameters.** `Command::params()` lists the arguments worth a field:
   `Param { name, label, kind, default, min, max }`. The kinds are:
   - **Length:** in the mesh's units, metres in glTF.
   - **Count:** a whole number.
   - **Factor:** 0 to 1, shown as a percentage.
   - **Vector:** three lengths.

   Frontends and Python read them with `command_params`. The commands that have them so far:

   | Command | Parameters |
   | --- | --- |
   | Add → Mesh shapes | sizes, radii, segment counts |
   | Bevel | width |
   | Inset | width |
   | Extrude | offset (a new argument) |
   | Loop Cut | cuts |
   | Subdivide, Subdivide Smooth | levels |
   | Decimate | ratio |
   | Merge by Distance | distance |

   Arguments without a field, such as a loop cut's edge, are carried over when the command runs
   again.

2. **Typed values read units and arithmetic.** `runtime::units` reads typed text:
   - `5cm`, `1m 20cm` (adds up), `2*0.1` and `(1+1)/8 in`
   - mm, cm, m, km, in or `"`, and ft or `'`
   - for a factor, a bare number is a percentage
   - a comma works as a decimal point

   The field formatter and the viewport readout use the same rules, so a value always reads
   back the same way it was typed.

3. **Typing while a tool runs sets its value**, as in Blender:
   - bevel's and inset's width
   - extrude's distance along the selection's normal
   - loop cut's number of cuts

   Typed keys override menu shortcuts while a tool runs, so E, I, C and Backspace type. With
   the value typed, the pointer stops changing it. Backspace takes back a character, and with
   nothing typed the pointer takes over again. Return or a click confirms, Esc or a right click
   cancels.

   **The improvement over Blender:** the value is drawn in the view, next to the pointer, all
   the time. The pointer's value shows before anything is typed. Typed text shows in amber,
   and in red while it doesn't read as a value yet. The text and the readout live in the core
   viewport (`Viewport::type_value`, `tool_value`), so any frontend gets them.

4. **The document remembers the last operation.** Any command with parameters is remembered
   when it runs. A modal tool calls `remember_operation` with the value it ended on, after its
   interaction closes.

   `Document::last_operation()` returns the operation while it can still be adjusted:
   - its undo step is still the last one (`Store::undo_serial` hasn't changed)
   - the node selection and edit mode are the same as it left them
   - no interaction is open

   `adjust_last(args)` undoes the step and runs the command again with `args` laid over the
   old arguments, from the same placement and view, as one undo step. If the new run fails,
   the old result comes back.

   A tool whose interaction recorded nothing isn't remembered. Otherwise adjusting it would undo
   whatever came before.

5. **The Adjust panel sits in the active view's bottom left corner** and shows whenever there's a
   last operation:
   - One field per parameter. Fields take the same typed units and arithmetic.
   - A change re-runs the operation when editing finishes (Return, leaving the field, or a
     step), not on every keystroke.
   - Its title folds it down. Its × hides it until the next operation.
   - **Edit → Adjust Last Operation (F9)** shows it and puts the cursor in its first field.

   **The improvements over Blender:**
   - It isn't collapsed by default.
   - It keeps its fields when the same operation is adjusted again, so you can keep typing.
   - It goes away as soon as anything else changes the document.

   Widgets can't sit over the view's native surface, so the panel is a frameless tool window
   that follows the view's corner as the window moves or resizes.

6. **Decimate no longer asks first.** It runs at 50%, and the panel changes the ratio, as Blender
   does. Decimate was the only command with its own value dialog.

## Alternatives considered

- **A strip under the views** for the fields instead of a floating panel. Showing and hiding it
  would resize the views and make the scene jump. A permanent strip costs space for something
  shown only after some operations.
- **A section in the Properties panel.** It's out of the way, and the panels can be hidden.
- **Blender's header text for typed values.** It's far from where you're looking, and needs a
  header MishMesh doesn't have.
- **Only typed values, no panel**, or the other way round. Each covers what the other can't. A
  dialog before every operation would slow down the common case.
- **A generic run-again that compares stores** instead of an undo serial. It's more costly, and
  the serial already says exactly what's needed.

## Consequences

- **Please weigh in:**
  - **F9 has no macOS counterpart.** F keys need fn on Mac keyboards, and I didn't find a
    convention to copy. I added F9 and the Edit menu item only, which breaks the
    every-shortcut-gets-a-Mac-key rule. Cmd+Shift+R is a possible Mac key if you want one.
    *2026-12-10: Option-Command-L (for "last") added as the Mac key, shown first in the
    menu on macOS.*
  - **Typed keys override single-key shortcuts while a tool runs.** That's Blender's behaviour,
    but it means no shortcut works mid-tool except Return, Esc, Tab and modified keys.
  - **Selecting other nodes, or entering or leaving edit mode, ends the last operation.** Neither
    is undoable, and adjusting afterwards would act on the wrong object.
- **Extrude's panel shows an offset vector** in the mesh's space, which is exact but less direct
  than a distance along the normal. The typed value during the tool is that distance.
- **The panel is a separate tool window.** On macOS it hides when the app isn't active. Keys go
  to it while one of its fields has focus; Esc gives them back to the main window.
- **Not covered yet:**
  - typed values for gizmo moves, rotations and scales (Blender's G 2 Enter)
  - bevel segments and rounded bevels, which the mesh code doesn't do yet
  - Tab between two values of one tool
  - dragging a field's label to scrub its value
- Python gets `Document.command_params`, `last_operation` and `adjust_last(**args)`.
- Tests: `runtime/tests/adjusting.rs`, `runtime::units` unit tests, and the viewport's
  `typed_values_set_a_tool_and_it_can_be_adjusted_afterwards`.
