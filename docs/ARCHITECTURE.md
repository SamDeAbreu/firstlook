# FirstLook architecture

## Two rules

- **Read only what is on screen.** A map asks for 256×256 tiles of the plane it shows, at the level whose cells match the screen's pixels. Tiles are built from chunk-aligned blocks decoded once into a bounded LRU cache.
- **Color on the GPU.** Values are uploaded once per slice as an `R32Float` texture. Normalization (linear, log, symmetric log, levels) and the colormap lookup happen in `heatmap.wgsl`, so style changes never touch the data.

## Crates

| Crate | Role |
|---|---|
| `firstlook-core` | Format-neutral model (`DatasetMeta`, `Group`, `Variable`, `Attribute`), CF interpretation (`cf::VarCf`, `cf::Decoder`, `cf::CfTime`), hyperslab selections, statistics, and the `DataSource` trait. Feature `netcdf` adds the netCDF-C/HDF5 reader (native only). |
| `firstlook-protocol` | Versioned, transport-agnostic binary API (milestone 3). Carries the core types, which are all `serde`-serializable. |
| `firstlook-render` | wgpu renderers that live in egui-wgpu's callback resources, the colormap registry and its GPU atlas, and normalization. |
| `firstlook-app` | The egui interface. It reaches data only through `DataSource`, so a local file, a remote agent and the browser look the same. |
| `firstlook-agent` | `firstlook agent --stdio`: serves the protocol next to the data (milestone 3). |
| `firstlook` (desktop) | The binary: GUI, `info`, `agent`. |

## Data flow

```text
open (worker) ──▶ DataSource::metadata() ──▶ Data tree + default variable ──▶ map pane
                                                                              │
map pane, every frame (ui/map_view.rs)                                        ▼
  view ──▶ level L (≈1 cell per pixel) and overview level L0 (whole plane fits)
       ──▶ want: all L0 tiles (priority 0), visible L tiles centre-out (1),
                 a ring of neighbours (2), the next time step (3–4)
       ──▶ TileStore::want: skip cached/pending, mark pending as still wanted
app, end of frame: pump_tiles ── most urgent first, up to N in flight ──▶ tile workers
                   end_frame  ── cancel pending tiles no pane wanted this frame
tile worker: tiles::get_tile ──▶ blocks covering the tile (chunk-aligned)
                                   └─ BlockCache (LRU, byte budget) ── miss ──▶ DataSource::read_f32
                                                                               + Decoder (fill→NaN, unpack)
            ──▶ mean-downsample 2^L × 2^L, full-resolution min/max/sum ──▶ Tile
map pane draws: previous step underneath while a step loads, then levels L0 → L
                ──▶ HeatmapPaint { tiles } ──▶ renderer: upload once per tile, ring-buffer
                    uniforms (dynamic offsets), draw coarse to fine, LRU-evict textures
```

The UI thread never blocks. Statistics and the automatic color range come from the overview tiles: full-resolution min/max, and a robust range from the overview values. Hover values come from the finest tile loaded under the pointer.

## Blocks, tiles and caches

| Cache | Holds | Budget |
|---|---|---|
| `tiles::BlockCache` (core) | decoded chunk-aligned blocks (f32, NaN for missing) | 1 GiB default, `--cache-mb`, **Cache** menu; persisted |
| `TileStore` (app) | finished tiles at every level | 384 MiB |
| `HeatmapRenderer` (render) | GPU textures of tiles drawn recently | 512 MiB |

`tiles::block_shape` starts from the storage chunks, merges tiny chunks along the trailing dimensions, and splits huge ones, leading dimensions first. A block that spans several time steps serves all of them, which makes stepping and animation cheap. The block cache deduplicates concurrent loads: two tiles needing the same block wait for one read. The agent (milestone 3) uses the same `get_tile`, so remote and local reads share the code. Only tiles cross the network.

## Panes

The center of the window is an `egui_tiles` tree of panes (`panes.rs`, `ui/layout.rs`). Every pane gets a tab bar, which is its header: drag the tab to move the pane, and use the buttons for link, split and close.

- A **map pane** shows a plane of one variable.
- A **line pane** holds series: a profile (follows the pane's sliders), a point picked on a map, or an area mean (`core::series`). Time axes are placed in seconds since 1970 of each series' own calendar, so files with different time units line up by date.

Panes report what they want as `Action`s, and the app applies them after drawing. Linked panes step together through `set_index`: the matching dimension is found by name or kind (time, vertical), and the index is translated by coordinate value (`panes::translate_index`).

## Coordinates and orientation

The canvas works in *source index space*: cell `i` spans `[i, i+1)`. A `Mapping` converts between screen points and indices with per-axis signs, so that coordinates always grow rightward and upward whatever their storage order. Tick labels are computed in coordinate space (calendar-aware for time, degree-friendly for lon/lat) and placed through `Coord::index_of`.

## Thread safety

netCDF-C is not thread-safe. Every call holds its global re-entrant lock (`netcdf_sys::libnetcdf_lock`, shared with HDF5), and reads are split into blocks of about a million elements, so other work and cancellation get a turn between blocks.
