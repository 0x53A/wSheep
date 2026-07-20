# Runtime Architecture

wSheep has one state-owning loop and several event producers. This is deliberately
actor-like at the boundaries without introducing an async actor framework.

```text
Hyprland IPC thread ─┐
KWin Tokio/DBus thread ──> latest window snapshot ─┐
                                                  │
Wayland dispatcher ─────────> dispatch token ─────┼─> main owner loop
                                                  │      ├─ physics scheduler
tray / Ctrl-C ──────────────> commands/flags ─────┘      └─ Wayland + egui render
```

## Main owner loop

The main thread exclusively owns:

* output and layer-surface state,
* the current tracked-window snapshot,
* all pet and drag state,
* physics stepping,
* egui rendering and Wayland input-region updates.

It waits until either a producer wakes it or the next 16 ms physics deadline
arrives. Physics is scheduled directly by this loop; ticks are not queued. If the
thread stalls, it performs one elapsed-time step (capped at 100 ms) and schedules
the next deadline from the current time. This avoids a burst of obsolete tick
messages after a slow render or compositor stall.

A Wayland dispatch token is expanded into compositor events first. Output changes
are reconciled before physics, then those events are passed to each affected egui
surface for input and rendering. egui requests another repaint after 16 ms, but
render callbacks only apply pointer dragging; they never advance physics.

## Window tracker

`tracker/` owns compositor detection and the two backends:

* Hyprland uses one blocking IPC thread. Socket read timeouts provide the 150 ms
  move/resize polling cadence, while relevant socket events trigger immediate
  refreshes. A disconnected event socket is retried.
* KWin uses one background Tokio runtime for its D-Bus service and injected KWin
  script. It watches KWin's unique D-Bus owner and retries initialization after
  failures or compositor restarts.

Both publish complete immutable snapshots. The boundary is a one-slot,
latest-value mailbox: rapid geometry reports replace an older pending report, and
only one wake-up is queued. The main loop takes the latest snapshot and becomes
its sole owner. This preserves actor-style message passing without allowing
window-drag events to grow an unbounded queue.

On shutdown, the main loop gives the tracker a bounded cleanup window. KWin
unloads its injected script and removes the runtime script file; Hyprland closes
after its next socket event or read timeout.

## Physics and rendering

Physics reads a `Desktop` assembled by `app/world.rs` from the latest window
snapshot and output geometries. It advances pets, handles spawn requests, and
removes expired effects. No tracker or render thread can mutate a pet.

Each output has its own transparent layer surface and `SheepApp`, but all of them
borrow the same main-thread world. A surface transforms global pet coordinates
into output-local coordinates, handles pointer dragging, draws intersecting pets,
and publishes a narrow Wayland input region.

## Why no full actor framework?

The state that must stay coherent—outputs, pets, dragging, physics, and egui—is
already constrained to one non-`Send` main thread. Splitting those pieces into
separate actors would add synchronization and ordering problems without enabling
safe parallel work. The compositor trackers are natural actors because they
perform blocking external I/O and communicate only through replaceable snapshots.
