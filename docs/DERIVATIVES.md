# Derivatives in FirstLook: finite differences or spectral?

FirstLook will compute nth-order spatial and temporal derivatives, gradients, divergence and curl on the fly, locally or on the remote agent. This note compares the two families of methods against the data FirstLook is built for and records the decision.

## The data the method has to handle

| Property of typical files | Finite differences | Spectral (FFT / spherical harmonics) |
|---|---|---|
| Missing values (land/ocean masks, sea ice, terrain below pressure levels) | Handled: stencils switch to one-sided near gaps, and cells without enough neighbours become missing | Breaks: a single gap must be filled first, and the fill pollutes the whole field (Gibbs ringing at coastlines) |
| Non-periodic axes (latitude, regional domains, depth, time) | Natural | FFT assumes periodicity; edges need windowing or extension, which biases values near the boundary |
| Non-uniform spacing (Gaussian latitudes, stretched depth or sigma levels, irregular time steps such as calendar months) | Natural: stencils use the actual spacing | Needs interpolation to a uniform grid first |
| Curvilinear and unstructured grids (ROMS, NEMO, MPAS, ICON) | Works with metric terms or per-cell least squares | Not applicable |
| Lazy, chunked, remote reading | Needs only a thin halo around the visible window | Needs the whole axis (or whole globe) in memory, even to show a small region |
| Noise at high order | Moderate amplification | Amplifies by k^n; needs a low-pass filter for n ≥ 2 |
| Accuracy on smooth, periodic, gap-free fields | 2nd or 4th order | Exponentially accurate |

## Decision

1. **Finite differences are the default** for every derivative. Centred stencils of 2nd order, with a 4th-order option, use the true coordinate spacing. They become one-sided at domain edges and next to missing values, and repeated or mixed derivatives compose. This fits lazy and remote reading: a derivative request reads the visible window plus a halo of n to 2n cells, so it stays fast on 10+ GB files and over SSH.
2. **Spectral is optional and offered only when it is valid**: a periodic, uniformly spaced axis with no missing values in the slice. Global longitude on a regular grid and periodic simulation boxes qualify. When it is selected, FirstLook reads the whole axis, applies the FFT derivative with an optional spectral filter, and says so in the plot title. It is never chosen automatically when it isn't valid.
3. **Spherical geometry.** On longitude/latitude grids, derivatives are taken in metres on the sphere (a·cos φ·dλ east, a·dφ north, with a = 6,371,229 m by default and overridable). Divergence and curl include the metric terms. Curvilinear and unstructured grids use a per-cell least-squares fit instead (milestone 7, below).
4. **Curl.**
   - Vertical vorticity ζ = ∂v/∂x − ∂u/∂y comes from any pair of horizontal vector components. FirstLook pairs u and v automatically through `standard_name` (eastward/northward wind, current, stress) and also lets you pick them by hand.
   - The full 3-D curl is available when a vertical component and a vertical coordinate exist.
   - Divergence and gradient magnitude come with the same machinery.
5. **Units** follow from the inputs: K per metre, s⁻¹ for vorticity, per day for time derivatives on daily data. Time derivatives use the decoded calendar, so a `noleap` month is 365/12 days, not 30.4375.

Both methods get unit tests against analytic fields (e.g. sin λ cos φ on the sphere, Rossby–Haurwitz waves for vorticity) and convergence tests that check the order of accuracy.

## Agreed scope

The full set: nth-order derivatives along any spatial or time axis, mixed partials (such as ∂²/∂x∂t), gradient, divergence, vertical vorticity from (u, v), and full 3-D curl when a vertical component exists. All are in physical units on the sphere.

## As built (milestone 4)

Everything below is in `crates/core/src/analysis/`. The tests are in `crates/core/tests/derived.rs` and the unit tests of `fd.rs`, `spectral.rs` and `units.rs`.

### Operators

| Operator | Formula on a longitude/latitude grid | Units (example) |
|---|---|---|
| Derivative, any order along any axis | ∂ⁿf/∂xⁿ = (a cos φ)⁻ⁿ ∂ⁿf/∂λⁿ, ∂ⁿf/∂yⁿ = a⁻ⁿ ∂ⁿf/∂φⁿ, ∂ⁿf/∂tⁿ in the file's calendar | K m-1, K m-2, K day-1 |
| Mixed partials (up to four steps, e.g. ∂²/∂x∂t) | the steps applied in turn, each to the previous result | K m-1 h-1 |
| Gradient component, gradient magnitude | ∂f/∂x, ∂f/∂y, √((∂f/∂x)² + (∂f/∂y)²) | K m-1 |
| Divergence | (∂u/∂λ + ∂(v cos φ)/∂φ) / (a cos φ) | s-1 |
| Vertical vorticity | (∂v/∂λ − ∂(u cos φ)/∂φ) / (a cos φ) | s-1 |
| 3-D curl, one component | (∂w/∂y − ∂v/∂z, ∂u/∂z − ∂w/∂x, ζ), with the shallow-atmosphere approximation (no 1/r terms) | s-1, or m s-1 Pa-1 on pressure levels |
| Mean along a dimension | NaN-skipping mean; the dimension keeps length 1 | as input |
| Anomaly | f − mean along a dimension (the mean is cached as a hidden variable) | as input |
| Difference | a − b, b from the same file or another open file on the same machine | as a |
| Unit conversion | scale · f + offset, with presets (K → °C, Pa → hPa, kg m-2 s-1 → mm day-1, …) | chosen |

On other grids (projected x/y, model levels, depth) the same operators use the coordinate values: lengths are converted to metres (m, km, cm, mm) and pressures to pascals (Pa, hPa, mbar, dbar, bar). Other coordinates are used in their own units, and dimensions without a coordinate variable use the index. Every operator composes with every other: a derived variable can be the input of the next one, such as the anomaly of a vorticity or a conversion of a gradient.

### Finite differences

- Weights come from Fornberg's algorithm on the actual coordinate values, so non-uniform grids (Gaussian latitudes, stretched levels, calendar months) are handled exactly. On uniform axes one set of weights is shared.
- A derivative of order n at accuracy p (2, 4 or 6) uses the centred stencil of 2⌊(n+1)/2⌋ − 1 + p points.
- Near an edge or a missing value the stencil slides to one side, keeping its size. If no window fits, an (n+1)-point stencil is tried, and otherwise the result is missing. Missing values therefore stay local: only points whose every possible stencil touches a gap become missing.
- The choice of stencil for a point depends only on data within `halo = stencil − 1` points of it. Each block is computed from its input plus that halo, so tiles match a whole-field computation (`blocks_and_sub_windows_agree_with_whole_reads`).
- On a global, uniformly spaced longitude axis the halo wraps around the date line, so there is no seam (`periodic_longitude_has_no_seam`).
- Time positions are seconds since the epoch counted in the file's calendar (`noleap`, `360_day`, …), so monthly means in a 365-day calendar are spaced by their real lengths. The time unit of the result is per day for daily or coarser data, per hour for hourly data, and per second otherwise.

### Spectral

Offered only when every differentiated axis is periodic and uniformly spaced; the dialog greys it out otherwise and says why. The whole axis is read and transformed with an FFT (`rustfft`). Lines containing missing values become missing: they are never filled. For odd orders on even-length lines the Nyquist mode is dropped. The optional filter is σ(η) = exp(−36 η³⁶), η = |k|/k_max.

### Accuracy and precision

Tests compare against analytic fields:
- sin λ cos φ and its first and second derivatives on a 2° sphere;
- solid-body rotation (ζ = 2U sin φ / a, zero divergence) and a divergent wind;
- the Rossby–Haurwitz wave of Williamson et al. (1992), test case 6;
- linear-in-time fields on `noleap` monthly axes;
- 3-D curl of rotations in a Cartesian box;
- fields with masked "continents".

The observed order of accuracy is checked to be 2, 4 and 6 (±0.3) on smooth fields.

Inputs pass through the block cache as 32-bit floats, as most files store them. Rounding (about 6·10⁻⁸ relative) is amplified by 1/hⁿ for an n-th derivative. On a 2° grid a second derivative carries about 10⁻⁴ relative error from rounding alone, which is below what plots show.

### Performance

Derived variables are computed block by block on the tile workers. Each block reads its input blocks, plus halo blocks, through the shared block cache. On the benchmark machine, the cold overview of ∂/∂x of the 800 MB-per-step plane takes 2.8 s (first tile 0.28 s), against 1.2 s for the field itself (see [BENCHMARKS.md](BENCHMARKS.md)). For remote files the agent computes derived variables next to the data, so only tiles cross the network.

## As built (milestone 7): curvilinear and unstructured grids

On grids whose cells are not a longitude × latitude product (curvilinear ocean grids such as ROMS and NEMO, cubed-sphere tiles, UGRID, MPAS and ICON meshes), the dimensions only index the cells. A derivative "along `nCells`" or "along `xi_rho`" therefore has no physical meaning, so FirstLook refuses it and explains why. The gradient, |∇f|, divergence, vorticity and the vertical component of the curl are taken over the cells instead. Derivatives along the other dimensions (time, level) work as before.

The code is in `crates/core/src/analysis/mesh_ops.rs`. The tests are in `crates/core/tests/meshes.rs` and `public_samples.rs`.

### Method

For each cell, its neighbours are the cells sharing a corner with it:
- **Curvilinear grids:** the 8 surrounding cells, plus cells across cubed-sphere tile edges, matched by their snapped shared corners.
- **Unstructured meshes:** cells found through the connectivity or the bounds.

Each neighbour is placed in the cell's tangent plane, in metres east and north, by gnomonic projection. A weighted least-squares fit (weights 1/distance²) of f(neighbour) − f(cell) then gives the gradient:
- **Quadratic fit** (5 unknowns), when the cell has 6 or more neighbours. This keeps the gradient second-order accurate on irregular and skewed stencils.
- **Linear fit**, otherwise.

The fit's weights are computed once per grid and kept (12 bytes per neighbour entry with the neighbour list, so about 170 bytes per triangle cell with 12 neighbours; a 20-million-cell ICON grid needs about 3.5 GB on the agent). After that, each plane costs one sparse product per field.

| Situation | What happens |
|---|---|
| Missing neighbours (land, masks) | The fit is redone over the neighbours that have values |
| Neighbours on a line (a one-cell-wide channel or inlet) | The gradient across the channel is unknown, so the cell is missing; the spread across must be at least 5 % of the spread along |
| Too few neighbours | Missing |

**Vector operators.** u and v are taken as eastward and northward components at the cell centres. They are turned into 3-D vectors (u ê + v n̂), each Cartesian component's gradient is fitted, and the result is projected back onto the cell's tangent plane:
- div = ê·∂V/∂x + n̂·∂V/∂y
- ζ = n̂·∂V/∂x − ê·∂V/∂y

This is the covariant derivative on the sphere. It equals the usual metric terms (div = ∂u/∂x + ∂v/∂y − v tan φ / a, ζ = ∂v/∂x − ∂u/∂y + u tan φ / a), but has no pole singularity, so cells at or around a pole are handled like any other.

Grid-relative vectors are not rotated yet: ROMS u/v on a rotated grid, and staggered u/v points, which have different shapes. FirstLook pairs only same-shape eastward/northward components.

### Accuracy

The synthetic files from `scripts/gen_meshes.py` hold the Rossby–Haurwitz wave (Williamson et al. 1992, test case 6) and a smooth scalar. Each grid type has a test:

| Grid (test file) | Cells | ζ relative RMS error | ∂T/∂x, ∂T/∂y relative RMS error | div / ζ (exactly 0) |
|---|---|---|---|---|
| UGRID triangles | 5,120 | 2.0 % | 1.4 %, 0.5 % | 0.04 % |
| ICON triangles (cell bounds) | 5,120 | 2.0 % | 1.4 %, 0.5 % | 0.04 % |
| MPAS hexagons/pentagons | 2,562 | 2.3 % | 1.6 %, 0.6 % | 0.03 % |
| Cubed sphere, 6 × 24 × 24 | 3,456 | 2.1 % | 1.5 %, 0.6 % | 0.1 % |

These grids are coarse: about 300 km between cell centres. One refinement (spacing halved) cuts every error by 4.0× on every grid, which confirms second-order convergence. At three refinements (about 40 km) the vorticity error is 0.04 %. To repeat this:

```bash
python3 scripts/gen_meshes.py /tmp/finer --level 5 --cube 48
FIRSTLOOK_MESH_DATA=/tmp/finer cargo test -p firstlook-core --test meshes -- --nocapture
```

On the ROMS sample (land masked, 0.65–3 km cells), |∇ζ| is defined for more than 95 % of water cells and stays below 10⁻⁴. One-cell channels are left missing rather than given spurious values; before that check existed, they gave values of 10⁻².

### Performance

On a 4-core machine with 327,680 triangles, the stencils are built and the first vorticity plane computed in 0.6 s; further planes take about 0.25 s. Stencils are built once per grid, in parallel, and shared by every derived variable on that grid. A point time series reads only the picked cell and its neighbours. For remote files all of this runs on the agent.

## Expressions

Calculus functions inside an expression (`ddx`, `ddy`, `ddz`, `ddt`, `d`, `gradmag`, `laplacian`, `div`, `vort`, `curl`) use the same engine as the operations above, at second order. Each call becomes a hidden helper variable. When a call takes a sub-expression (`ddx(u * t)`), that sub-expression is also a hidden helper, so the stencil reads it block by block like a stored variable. Helpers with the same content are shared between expressions, and removed when no derived variable uses them any more. Reductions (`mean`, `sum`, `std`, `var`, `median`, `min`, `max`, `integrate`) work the same way. `integrate` is trapezoidal over the coordinate, in metres along longitude and latitude (with the cos φ factor along longitude).

When the inputs are on different grids and the user agrees to line them up, every input is read on the result's grid. Positions are compared as absolute time (seconds since 1970, in each file's calendar), and as angles for latitude and longitude, with longitude wrap-around. Linear interpolation uses only the corners that have values, and renormalises when they hold at least half the weight; otherwise the point is missing.
