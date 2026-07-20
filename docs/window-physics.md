# Window Physics Spec

This document defines how wSheep turns compositor window geometry into walkable
surfaces. It is the reference for ledge, occlusion, fullscreen, and taskbar
behavior.

## Goals

Window physics should match what the user can see on screen:

* Sheep can walk on exposed window top edges.
* Sheep should fall when a ledge is hidden behind another window.
* Fullscreen windows should hide ledges behind them, even though their own top edge
  is not walkable.
* Taskbars and panels should remain walkable when visible.
* Multi-monitor coordinates should be treated as global compositor coordinates.

## World Model

A `surface` is a horizontal support segment:

```text
(x0, x1, y, kind)
```

`kind` is one of:

* `Taskbar`: a non-floor dock/panel ledge, always supportable.
* `Window`: normal window top edge, supportable only if visually exposed.
* `Floor`: an output's absolute effective bottom boundary. This is the top of a
  bottom taskbar/panel when one is tracked, otherwise the physical output bottom.

Sheep stand on the support under their feet span, not under the full sprite width.
This avoids support from invisible sprite padding or non-foot pixels.

## Window Roles

The geometry builder records independent roles for each compositor window:

* `can_be_ledge`: its top edge may become walkable.
* `can_occlude`: its body may hide ledges behind it.
* `is_dock`: it participates in panel-specific stacking and support rules.
* `is_floor`: it replaces an output's physical bottom boundary.

These roles must be separate. A fullscreen window usually cannot be a ledge,
because its top edge is at the screen top, but it must still occlude normal window
ledges behind it.

## Window Inclusion

A compositor window is included in the geometry snapshot if:

* it is visible,
* it is not minimized or hidden,
* it has a sane positive size,
* it belongs to the active workspace/output according to the tracker backend.

The geometry builder also discards wSheep's own overlay before creating or
occluding ledges.

Own-overlay filtering should use stable compositor app/class identity. Window
titles are not stable enough because terminal and editor titles may contain
`wSheep`.

## Ledge Creation

A window creates a walkable ledge when:

* `can_be_ledge` is true,
* its top edge is below the screen top by a small epsilon,
* it is not nearly fullscreen,
* its exposed segment is at least half a sheep wide.

Docks and panels are special:

* Non-floor docks can be ledges.
* Bottom-anchored wide docks define `work_bottom` and replace that output's
  physical-bottom floor with a full-width floor at the dock top.
* They are not occluded by normal windows for sheep physics, because compositor
  panel layers are visually above normal windows.

## Occlusion

For each candidate ledge window `w`, subtract every occluder `o` where:

* `o.can_occlude` is true,
* `o.id != w.id`,
* `o` is visually in front of `w`,
* `o` is not a dock/panel,
* `o`'s body vertically covers `w`'s ledge `y`,
* `o` horizontally overlaps the ledge segment.

Fullscreen and nearly-fullscreen windows should still be occluders. Their top
edge is ignored for ledge creation, but their body can hide all covered ledges.

## Visual Front Ordering

Do not rely on one raw compositor stacking index. Alt-Tab, fullscreen transitions,
and compositor-specific event timing can make raw `z` stale or insufficient.

Define a `visual_rank(window)` and compare that for occlusion. Suggested order:

1. Docks/panels are handled as a special layer for taskbar behavior, but do not
   occlude normal window ledges.
2. Active fullscreen or active nearly-fullscreen normal window.
3. Active normal window.
4. Higher compositor stacking index.
5. Stable tie-breaker, such as tracker input order.

This means Alt-Tab to a fullscreen window should immediately make that window
hide ledges behind it, even if the compositor has not reported a useful restack.

## Sheep Response

If the ledge under a sheep disappears because of occlusion:

* On the next physics tick, `support()` should return none.
* If the current animation has a gravity transition, the sheep should enter fall.
* The sheep should not teleport to another support.

Swept collision against moving windows is not implemented. Window updates can add
or remove support, but they do not push a sheep upward when a window moves into it.

## Debug Requirements

Periodic debug logs include the current `work_bottom`, dock count, ledge heights,
and the first pet's position and animation. For a fullscreen occlusion bug, verify:

* the fullscreen window is present in the tracker snapshot,
* it is marked active if focused,
* it is classified as an occluder,
* its visual rank is above the old ledge window,
* its body overlaps the old ledge's y coordinate.

## Implementation Shape

`app/world.rs` builds the desktop snapshot in explicit phases:

1. classify the supplied window snapshot into `WindowRole` values,
2. compute per-output floors and `work_bottom`,
3. create candidate ledges,
4. trim each ledge by occluders,
5. return `Desktop`.

Keeping these phases separate makes fullscreen, active-window behavior, docks,
own-overlay filtering, and multi-monitor behavior easier to reason about.
