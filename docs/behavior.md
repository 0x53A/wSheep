# User Behavior Spec

This document defines user-visible wSheep behavior. It is intentionally written
independently of the current implementation. Where the original eSheep behavior is
known, wSheep follows it unless Wayland or multi-monitor support requires a change.

## Starting and stopping

* Starting wSheep creates exactly one sheep after the first monitor is ready.
* wSheep does not grow the flock automatically over time.
* Choosing **Quit** from the tray menu, or pressing Ctrl-C once, closes wSheep.
* A second Ctrl-C forces shutdown if clean shutdown is stuck.
* A safety limit prevents more than 120 visible sheep and effects in total. Reaching
  it must discard an effect before it discards a normal sheep.

The desktopPet revival supports a configured startup count. wSheep currently
chooses one fixed startup sheep because it has no settings UI yet.

## Creating sheep

* Activating the tray/taskbar icon creates one sheep on the monitor containing the
  activation coordinates.
* If the desktop reports unusable activation coordinates, wSheep uses a deterministic
  fallback monitor.
* Choosing **New sheep** creates one sheep, cycling through connected monitors.
* Every normal sheep uses the weighted spawn definitions in `animations.xml`.
  Depending on the selected definition, it may walk in from a side, fall in from
  above, or start a special entrance. It must not be snapped to an edge before it
  has entered the monitor.
* Child sprites defined by the model are effects belonging to an animation. They do
  not count as user-created sheep and cannot be dragged.

## Interaction

* Clicking and holding a normal sheep grabs it. Moving the pointer drags it.
* Releasing a sheep makes it fall from the release position.
* The transparent parts of the overlay remain click-through.

## Monitors

* Sheep positions use one global desktop coordinate space.
* Sheep can be dragged between monitors.
* Sheep can move naturally between monitors whose visible areas touch. At a shared
  edge, a sheep continues onto compatible ground or falls toward the neighboring
  monitor's ground; the monitor edge is not treated as a window ledge.
* A sheep may be drawn partly on two monitors while crossing their boundary.
* Animation expressions such as `screenW`, `screenH`, and `areaH` keep the dimensions
  of the monitor on which that sheep was created. Moving to another monitor does not
  resize an animation already in progress.
* Disconnecting a monitor must not crash wSheep. Sheep left outside all remaining
  monitors are moved to the nearest remaining monitor. A drag originating on the
  disconnected surface is released first.

## Edges, windows, and panels

* The top of a visible normal window is walkable where it is not covered by another
  window.
* A sheep reaching a window edge follows the eSheep animation model: it may turn,
  climb, look down, jump, or fall. Transition animations must be allowed to finish
  while airborne.
* Screen sides are walls for sheep already inside a monitor, but not for sheep whose
  spawn animation is entering from outside.
* The screen top stops upward climbing but does not stop a sheep falling in from
  above.
* Visible bottom panels/taskbars are walkable. Fullscreen windows hide ledges behind
  them but do not create a walkable ledge at the screen top.

Detailed window classification and occlusion rules live in
[`window-physics.md`](window-physics.md). That document includes target-state design
which may not yet be fully implemented.

## Open specification questions

* Should the startup sheep count become configurable, matching the revival?
* Should **New sheep** use the pointer's current monitor instead of round-robin? The
  tray menu callback does not currently provide pointer coordinates.
* When a sheep walks across monitors of different heights, should it fall to the
  lower monitor, stop at the seam, or treat each monitor as a separate world?
* When the 120-object safety limit is all normal sheep, should a new request be
  ignored or should the oldest sheep be removed?
