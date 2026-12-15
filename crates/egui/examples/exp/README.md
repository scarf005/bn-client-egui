# Rust server adapter

The `exp` example runs the fork's normal egui app and uses a child process for the simulation.
It uses protocol v1 with the `Desktop` request. The default executable still uses the upstream
JSON-RPC client. The public fork builds without the external server or game data.

## Running

Supply paths to an external `bn-server` built with desktop support and an orchard scenario.
Omit `--bn-root` for ASCII. With a game root, the client searches for the external
`UNDEAD_PEOPLE_BASE` tileset. The optional `--state` path saves and resumes a local session.
An existing save takes priority over the scenario. Use a server that includes the
`Desktop.readouts`, `history` and `bearings` fields. The client reads the game's palette and
Terminus font when available. Its built-in fonts handle standalone ASCII and CJK text.

```sh
cargo run --release --locked -p bn-client-egui --example exp -- \
  --server /path/to/bn-server --scenario /path/to/orchard.json \
  --bn-root /path/to/Cataclysm-BN --state ./orchard.state
```

The orchard bindings use arrows or h/j/k/l for walking, i and @ to toggle the inventory and
character sheet, . to wait, S to sleep for up to a day, and R to branch from the beginning.
Both windows can remain open during movement. Click an inventory or ground row to transfer
an unworn item by stable ID. The orchard also offers d for inventory, g to pick up a single
item, o or c for one adjacent door, E to eat and D to drink when the server offers them.

The gameplay view follows BN's `labels` and `labels-narrow` layouts in `src/panels.cpp`.
The right edge holds 44 or 32 columns of status, a scrolling message history, compass
and a pixel map of the current viewport. It does not reserve a top bar or permanent
item lists. Press } to change the width, toggle sections or reverse the message order
for this session. Ctrl+P opens actions. Right-click the sidebar to access either menu.
The log starts empty and follows the current branch. The compass counts actors in the viewport.
It has no overmap or visibility simulation. Missing states such as weather remain absent.
The default JSON-RPC executable keeps its upstream layout.

## Data flow

The startup sequence is Hello, Query, Open if necessary, then Desktop. A worker owns the
stdio pipes and reads a fresh view after each accepted Submit. A command carries the session,
actor, epoch and expected revision from the displayed frame. While it runs, at most 32 bound
key presses wait in order. Each uses the latest bindings when it reaches the front.
Returning to a branch invalidates the map cache. The previous view supplies cells only if
their world coordinates, terrain, actor, labels and palette still agree. Player and dropped
item cells always rebuild. The adapter does not depend on an engine crate or a C++ library.

## Reproducing the scale checks

From the workspace root, provide the server, scenario and graphics root in the environment.
The live checks use an offscreen wgpu adapter. Set `SHOT_DIR` for PNGs or `EXP_FRAMES` to
write the English orchard sequence when using an English-language scenario.

```sh
export EXP_SERVER=/path/to/bn-server
export EXP_SCENARIO=/path/to/orchard.json
export EXP_ROOT=/path/to/Cataclysm-BN
cargo test --release --locked -p bn-client-egui --test it --features fake live_exp:: \
  -- --ignored --nocapture --test-threads=1
cargo test --release --locked -p bn-client-egui --test it --features fake perf_items:: \
  -- --include-ignored --nocapture --test-threads=1
```

The sidebar benchmark uses a synthetic 256 × 256 grid, 1,000 to 1,000,000 prebuilt strings,
a 1440 × 960 viewport and 100 measured egui steps. It includes layout and accessibility.
Lists over 128 rows use fixed-height visible rows and shortened labels. Models should supply
`item_ids` for the requested range. The compatibility fallback allocates all IDs.

The crowded check generates a 63 × 63 view of 3,072 NPCs, 768 monsters, a free lane and
256 carried items. It verifies 100 alternating steps with both panels visible. Timings report
UI construction and key-to-applied-view latency separately. Neither includes physical display
presentation. The dense view measures the input and rendering path with stationary actors.
The movement and camp simulation benchmarks run in the server project.
