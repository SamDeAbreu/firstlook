# FirstLook architecture

## Two rules

- **Read only what is on screen.** A plot asks for one hyperslab. Large axes are read with a stride that fits the GPU, and milestone 2 replaces this with chunk-aligned multi-resolution tiles and an LRU cache.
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
open (worker) ──▶ DataSource::metadata() ──▶ Data tree + default variable
                                              │
select variable ──▶ Plot::new: VarCf::analyze (axes, decoder) ──▶ coordinates load (worker)
                                              │
every frame: Plot::slice_key() ── new key? ──▶ cancel old read, spawn read_slice (worker)
                                              │   DataSource::read_f32 (blocked, cancellable)
                                              │   Decoder::apply_f32 (fill → NaN, unpack)
                                              │   transpose to rows=y, stats, 2–98 % range
                                              ▼
                       Loaded slice (Grid2D, version) ──▶ HeatmapPaint callback
                                              │   prepare(): upload texture if version changed
                                              │   paint(): one triangle, shader colors it
                                              ▼
                       axes, hover card, colorbar (egui painter)
```

The UI thread never blocks. Results return through a channel and wake the UI. A read whose key is no longer wanted is dropped, and the old picture stays on screen until the new one arrives.

## Coordinates and orientation

The canvas works in *source index space*: cell `i` spans `[i, i+1)`. A `Mapping` converts between screen points and indices with per-axis signs, so that coordinates always grow rightward and upward whatever their storage order. Tick labels are computed in coordinate space (calendar-aware for time, degree-friendly for lon/lat) and placed through `Coord::index_of`.

## Thread safety

netCDF-C is not thread-safe. Every call holds its global re-entrant lock (`netcdf_sys::libnetcdf_lock`, shared with HDF5), and reads are split into blocks of about a million elements, so other work and cancellation get a turn between blocks.
