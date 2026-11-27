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
3. **Spherical geometry.** On longitude/latitude grids, derivatives are taken in metres on the sphere (a·cos φ·dλ east, a·dφ north, with a = 6,371,229 m by default and overridable). Divergence and curl include the metric terms. Curvilinear grids use their 2-D coordinates through the chain rule (milestone 6).
4. **Curl.**
   - Vertical vorticity ζ = ∂v/∂x − ∂u/∂y comes from any pair of horizontal vector components. FirstLook pairs u and v automatically through `standard_name` (eastward/northward wind, current, stress) and also lets you pick them by hand.
   - The full 3-D curl is available when a vertical component and a vertical coordinate exist.
   - Divergence and gradient magnitude come with the same machinery.
5. **Units** follow from the inputs: K per metre, s⁻¹ for vorticity, per day for time derivatives on daily data. Time derivatives use the decoded calendar, so a `noleap` month is 365/12 days, not 30.4375.

Both methods get unit tests against analytic fields (e.g. sin λ cos φ on the sphere, Rossby–Haurwitz waves for vorticity) and convergence tests that check the order of accuracy.

## Agreed scope

The full set: nth-order derivatives along any spatial or time axis, mixed partials (such as ∂²/∂x∂t), gradient, divergence, vertical vorticity from (u, v), and full 3-D curl when a vertical component exists. All are in physical units on the sphere.
