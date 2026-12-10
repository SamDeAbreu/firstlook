class Field(np.ndarray):
    """A numpy array that knows its dimensions, so arithmetic between Fields lines
    them up by name. idx: the indices held along each (None: length 1, broadcast)."""

    def __new__(cls, a, dims, idx):
        f = np.asarray(a).view(cls)
        f.dims, f.idx = tuple(dims), dict(idx)
        return f

    def __array_finalize__(self, obj):
        self.dims = None  # what numpy makes from a Field is a plain array

    def __array_ufunc__(self, uf, method, *args, **kw):
        if any(isinstance(a, Lazy) for a in args):
            return NotImplemented
        out = kw.get("out")
        if out:
            kw["out"] = tuple(np.asarray(o) for o in out)
        dims, idx, args = Field.common(*args)
        r = getattr(uf, method)(*args, **kw)
        if out:
            return out[0] if len(out) == 1 else out
        if method == "__call__" and dims is not None and np.ndim(r) == len(dims):
            return Field(r, dims, idx)
        return r

    @staticmethod
    def common(*args):
        """The arguments as plain arrays, lined up on the union of their dimensions."""
        fs = [a for a in args if isinstance(a, Field) and a.dims is not None]
        plain = [np.asarray(a) if isinstance(a, Field) else a for a in args]
        if not fs:
            return None, None, plain
        dims, idx = Lazy.dims_of(*fs), {}
        for d in dims:
            ks = [f.idx[d] for f in fs if d in f.dims and f.idx[d] is not None]
            idx[d] = ks[0] if ks else None
            for k in ks[1:]:
                if not np.array_equal(idx[d], k):
                    idx[d] = np.intersect1d(idx[d], k)
        for i, a in enumerate(args):
            if isinstance(a, Field) and a.dims is not None:
                x = plain[i]
                for j, d in enumerate(a.dims):
                    if a.idx[d] is not None and not np.array_equal(a.idx[d], idx[d]):
                        x = np.take(x, np.searchsorted(a.idx[d], idx[d]), axis=j)
                x = np.transpose(x, [a.dims.index(d) for d in dims if d in a.dims])
                n = iter(x.shape)
                plain[i] = x.reshape([next(n) if d in a.dims else 1 for d in dims])
        return dims, idx, plain


class Lazy(np.lib.mixins.NDArrayOperatorsMixin):
    """A value computed when used (fl.at(v, dims), np.asarray(v), a plot), from
    just the indices needed. Arithmetic and numpy ufuncs on it give more of them."""

    def __init__(self, fl, dims, fn):
        self.fl, self.dims, self.fn = fl, tuple(dims), fn

    def ev(self, want):
        """The Field holding at least indices want = {dim: sorted indices} (others whole)."""
        key = (id(self), tuple(sorted((d, k.tobytes()) for d, k in want.items())))
        if key not in self.fl._memo:
            self.fl._memo[key] = (self, self.fn(want))
        return self.fl._memo[key][1]

    def __array_ufunc__(self, uf, method, *args, **kw):
        if method != "__call__" or kw:  # np.sum, out=...: on the computed values
            args = [np.asarray(a) if isinstance(a, Lazy) else a for a in args]
            return getattr(uf, method)(*args, **kw)
        return self.fl._lazy(Lazy.dims_of(*args), uf, *args)

    def __array__(self, dtype=None, copy=None):
        return np.asarray(self.fl.at(self), dtype=dtype)

    def __bool__(self):
        return bool(np.asarray(self))

    def __getitem__(self, key):
        raise TypeError("compute it first: fl.at(v)[...] or np.asarray(v)[...]")

    def __len__(self):
        raise TypeError("compute it first: len(fl.at(v))")

    @property
    def shape(self):
        raise AttributeError("compute it first: fl.at(v).shape")

    def __repr__(self):
        return f"<{', '.join(self.dims)}: computed when used>"

    @staticmethod
    def dims_of(*args):
        """The union of the arguments' dimensions, in the order of the one with most."""
        dims = []
        for a in sorted(args, key=lambda a: -len(getattr(a, "dims", None) or ())):
            dims += [d for d in getattr(a, "dims", None) or () if d not in dims]
        return dims


class FirstLook:
    """Read a netCDF file's variables and compute with them as FirstLook does.

    fl = FirstLook(ds, grid, time=5) works at time step 5 (an index); time=(2, 3, 4)
    or range(2, 10) at those steps (gaps allowed). Dimensions not named are whole.
    acc: the accuracy
    of derivatives (2: second order). fl.read and the operations only note what
    to compute; fl.at(v, dims) or np.asarray(v) computes it, reading just what
    each operation needs (a derivative's neighbours, all steps for a mean).
#> sphere
    grid holds, per dimension, (kind, positions, period): kind "lon" or "lat"
    (positions in radians, on a sphere of radius grid["R"] metres), "x", "y", "z",
    "t" or "". NaN marks missing values.
#> flat
    grid holds, per dimension, (kind, positions, period): kind "x", "y", "z", "t"
    or "". NaN marks missing values.
#> end
    """

#> sphere
    X, Y = ("lon", "x"), ("lat", "y")
    R = property(lambda self: self._grid("R", "the planet radius in metres"))
#> flat
    X, Y = ("x",), ("y",)
#> end

    def __init__(self, ds, grid, acc=2, **steps):
        self.ds, self.grid, self.acc, self._memo = ds, grid, self._acc(acc), {}
        self.steps = {d: self._step(d, s) for d, s in steps.items()}

    def read(self, name, ds=None):
        """Variable name (of file ds, by default the one given here)."""
        v = ds or self.ds
        try:
            for g in name.strip("/").split("/")[:-1]:
                v = v.groups[g]
            v = v.variables[name.split("/")[-1]]
        except KeyError:
            raise KeyError(f"no variable {name} in the file") from None
        return Lazy(self, v.dimensions, lambda w: self._read(v, w))

    def pos(self, dim, k=None):
        """Positions along dim (at indices k, which may run past the ends of a
        periodic dimension)."""
        p = np.ma.filled(np.ma.asarray(self._grid(dim)[1], dtype=np.float64), np.nan)
        if k is None:
            return p
        return p[k % len(p)] + (k // len(p)) * (self.grid[dim][2] or 0.0)

    def d(self, f, dim, order=1, acc=None):
        """d^order f / d dim^order by finite differences: centred, accurate to order
        acc (2: second order, the default; 4 or 6 use more points), with weights
        for the actual spacing (Fornberg 1988), one-sided at the edges and next
        to missing values.
#> sphere
        Per metre along longitude and latitude, else per unit of the positions."""
#> flat
        Per unit of the positions in grid."""
#> end
        acc = self.acc if acc is None else self._acc(acc)
        if order < 1:
            raise ValueError("order must be 1 or more")
        self._grid(dim)
        h = 2 * ((order + 1) // 2) - 2 + acc  # neighbours a point's stencils reach
        return self._lazy(f.dims, lambda f: self._d(f, dim, order, acc), f,
                          need=lambda w: self._pad(w, {dim: h}))

    def ddx(self, f, acc=None):
        return self.d(f, self._dim(f, *self.X), 1, acc)

    def ddy(self, f, acc=None):
        return self.d(f, self._dim(f, *self.Y), 1, acc)

    def ddz(self, f, acc=None):
        return self.d(f, self._dim(f, "z"), 1, acc)

    def ddt(self, f, acc=None):
        return self.d(f, self._dim(f, "t"), 1, acc)

    def gradmag(self, f, x=None, y=None, acc=None):
        """|grad f|. x and y: the dimensions (by default of those kinds in grid;
        False: leave that direction out)."""
        x, y = self._xy(f, x, y)
        if not (x and y):
            return np.abs(self.d(f, x or y, 1, acc))
        return np.hypot(self.d(f, x, 1, acc), self.d(f, y, 1, acc))

    def div(self, u, v, x=None, y=None, acc=None):
        """du/dx + dv/dy (x or y False: leave that term out)."""
        x, y = self._xy(u, x, y)
        return self._dv(u, v, x, y, self.acc if acc is None else self._acc(acc), 1.0)

    def vort(self, u, v, x=None, y=None, acc=None):
        """dv/dx - du/dy (x or y False: leave that term out)."""
        x, y = self._xy(u, x, y)
        return self._dv(v, u, x, y, self.acc if acc is None else self._acc(acc), -1.0)

    def laplacian(self, f, acc=None):
        return self.div(self.ddx(f, acc), self.ddy(f, acc), acc=acc)

    def reduce(self, f, dim, kind="mean", rng=None):
        """mean, sum, min, max, std, var, median or integral of f along dim, over
        indices rng (a range or list; all by default; past the end wraps round a
        periodic dimension), skipping missing values. dim stays, with length 1."""
        kr = None if rng is None else np.unique(np.asarray(list(rng), dtype=np.int64))

        def run(f):
            a, j = self._along(f, dim)
            k = f.idx[dim]
            if kr is not None and k is not None:
                a, k = np.take(a, self._find(dim, k, kr), axis=j), kr
            r = self._reduce(a, j, kind, self.pos(dim, k) if kind == "integral" else None)
            if kind == "integral":
                r = r * self._metric(f, dim, r.ndim, True)
            return Field(r, f.dims, {**f.idx, dim: None})
        return self._lazy(f.dims, run, f, need=lambda w: {
            **self._drop(w, dim), **({dim: kr} if kr is not None else {})})

    def mean(self, f, dim, rng=None):
        return self.reduce(f, dim, "mean", rng)

    def section(self, f, x, y, a, b, n, dim):
        """Values along the straight line from a to b (fractional indices along x
        and y, cell i spanning [i, i + 1)), bilinear between the four cells around
        each point, missing cells left out. The line becomes dimension dim."""
        dims = [d for d in f.dims if d not in (x, y)]

        def run(f):
            t = np.arange(n) / (n - 1) if n > 1 else np.zeros(1)
            g = np.moveaxis(np.asarray(f), (f.dims.index(x), f.dims.index(y)), (-2, -1))
            nx, ny = g.shape[-2:]

            def corner(p, size):
                if size < 2:
                    return np.zeros(len(p), int), np.zeros(len(p))
                u = np.clip(p - 0.5, 0, size - 1)
                i0 = np.minimum(np.floor(u).astype(int), size - 2)
                return i0, u - i0

            i0, fx = corner(a[0] + (b[0] - a[0]) * t, nx)
            j0, fy = corner(a[1] + (b[1] - a[1]) * t, ny)
            i1, j1 = np.minimum(i0 + 1, nx - 1), np.minimum(j0 + 1, ny - 1)
            s = w = 0.0
            for i, j, wt in ((i0, j0, (1 - fx) * (1 - fy)), (i1, j0, fx * (1 - fy)),
                             (i0, j1, (1 - fx) * fy), (i1, j1, fx * fy)):
                v = g[..., i, j]
                ok = np.isfinite(v) & (wt > 0)
                s = s + np.where(ok, v * wt, 0.0)
                w = w + np.where(ok, wt, 0.0)
            with np.errstate(all="ignore"):
                r = np.where(w > 1e-9, s / np.where(w > 1e-9, w, 1.0), np.nan)
            return Field(r, dims + [dim], {**{d: f.idx[d] for d in dims}, dim: np.arange(n)})
        return self._lazy(dims + [dim], run, f, need=lambda w: self._drop(w, x, y, dim))

    def cells(self, f, dims, idx, dim):
        """Values at a list of mesh cells (idx: each cell's indices along dims, one
        list per dimension). The cells become dimension dim."""
        rest = [d for d in f.dims if d not in dims]
        n = len(idx[0])

        def run(f):
            g = np.moveaxis(np.asarray(f), [f.dims.index(d) for d in dims],
                            list(range(-len(dims), 0)))
            r = g[(Ellipsis, *[np.asarray(i, dtype=np.int64) for i in idx])]
            return Field(r, rest + [dim], {**{d: f.idx[d] for d in rest}, dim: np.arange(n)})
        return self._lazy(rest + [dim], run, f, need=lambda w: self._drop(w, *dims, dim))

    @staticmethod
    def given(values, dim):
        """Values given in the script, along dimension dim."""
        v = np.asarray(values, dtype=float)
        return Field(v, [dim], {dim: np.arange(len(v))})

    def distance(self, x, y, a, b, n, dim, metres=False):
        """Distance from the start at each point of the section from a to b:
#> sphere
        km on longitude/latitude (great circle) or on x/y in metres, else cells."""
#> flat
        km on x/y in metres, else cells."""
#> end
        t = np.arange(n) / (n - 1) if n > 1 else np.zeros(1)
        px, py = a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t

        def at(d, f):
            p = self.pos(d)
            if len(p) == 1:
                return np.full(len(f), p[0])
            u = np.clip(f - 0.5, 0, len(p) - 1)
            i = np.minimum(np.floor(u).astype(int), len(p) - 2)
            return p[i] * (1 - (u - i)) + p[i + 1] * (u - i)

#> sphere
        if {self.grid[x][0], self.grid[y][0]} == {"lon", "lat"}:
            u, v = at(x, px), at(y, py)
            lon, lat = (u, v) if self.grid[x][0] == "lon" else (v, u)
            h = np.sin(np.diff(lat) / 2) ** 2 + np.cos(lat[:-1]) * np.cos(lat[1:]) * np.sin(np.diff(lon) / 2) ** 2
            step = 2 * self.R / 1000 * np.arcsin(np.minimum(np.sqrt(h), 1))
        elif metres:
#> flat
        if metres:
#> end
            step = np.hypot(np.diff(at(x, px)), np.diff(at(y, py))) / 1000
        else:
            step = np.hypot(np.diff(px), np.diff(py))
        r = Field(np.concatenate([[0.0], np.cumsum(step)]), (dim,), {dim: np.arange(n)})
        return Lazy(self, (dim,), lambda w: r)

    def align(self, f, tables):
        """f interpolated onto another grid: per (dim, new dim, i0, i1, w, none), the
        two neighbours and the weight of i1 at each point of the new dimension
        (none: outside it). Missing neighbours are left out while half the
        weight remains."""
        new = {t[0]: t[1] for t in tables}

        def run(f):
            x = np.asarray(f)
            ok = ~np.isnan(x)
            s, wsum = np.where(ok, x, 0.0), ok.astype(np.float64)
            dims, idx = list(f.dims), dict(f.idx)
            for dim, nd, i0, i1, w, none in tables:
                j = dims.index(dim)
                shape = [1] * x.ndim
                shape[j] = -1
                keep, ww = (~np.asarray(none)).reshape(shape), np.asarray(w).reshape(shape)
                s = (np.take(s, i0, axis=j) * (1 - ww) + np.take(s, i1, axis=j) * ww) * keep
                wsum = (np.take(wsum, i0, axis=j) * (1 - ww) + np.take(wsum, i1, axis=j) * ww) * keep
                dims[j] = nd
                del idx[dim]
                idx[nd] = np.arange(len(i0))
            with np.errstate(all="ignore"):
                r = np.where(wsum >= 0.5 - 1e-12, s / np.where(wsum > 0, wsum, 1.0), np.nan)
            return Field(r, dims, idx)
        return self._lazy([new.get(d, d) for d in f.dims], run, f,
                          need=lambda w: self._drop(w, *new, *new.values()))

    def rename(self, f, old, new):
        """f with dimension old called new."""
        def run(f):
            idx = {(new if d == old else d): k for d, k in f.idx.items()}
            return Field(np.asarray(f), [new if d == old else d for d in f.dims], idx)
        return self._lazy([new if d == old else d for d in f.dims], run, f, need=lambda w: {
            (old if d == new else d): r for d, r in w.items() if d != old})

    def lift(self, fn, *args):
        """fn on plain arrays of the arguments, lined up by dimension."""
        def run(*args):
            dims, idx, plain = Field.common(*args)
            r = fn(*plain)
            return r if dims is None else Field(r, dims, idx)
        return self._lazy(Lazy.dims_of(*args), run, *args)

    def where(self, c, a, b):
        """a where c is not 0, else b; missing where c is."""
        return self.lift(lambda c, a, b: np.where(np.isnan(c), np.nan, np.where(c != 0, a, b)), c, a, b)

    def boolean(self, c, *args):
        """c as 1 or 0, missing where an input is."""
        def f(c, *args):
            bad = np.zeros(np.shape(c), bool)
            for a in args:
                bad = bad | np.isnan(a)
            return np.where(bad, np.nan, np.asarray(c, dtype=np.float64))
        return self.lift(f, c, *args)

    def fillnan(self, x, v):
        return self.lift(lambda x, v: np.where(np.isnan(x), v, x), x, v)

    @staticmethod
    def round(x):
        """Halves away from zero."""
        return np.copysign(np.floor(np.abs(x) + 0.5), x)

    def at(self, f, dims=None):
        """f computed at the steps set here, with its dimensions in the order of
        dims. A dimension at one step is dropped, so it need not be listed."""
        if isinstance(f, Lazy):
            fls = {id(self): self, id(f.fl): f.fl}.values()
            try:
                f = f.ev({d: np.atleast_1d(s) for d, s in self.steps.items()})
            finally:
                for g in fls:
                    g._memo = {}
        if not isinstance(f, Field) or f.dims is None:
            return np.asarray(f)
        dims = (dims,) if isinstance(dims, str) else f.dims if dims is None else dims
        for d in dims:
            if d not in f.dims and d not in self.grid and d not in self.steps:
                raise ValueError(f"{d} is not a dimension of this value {f.dims}")
        dims = [d for d in dims if not self._one(d)]
        a, keep, idx = np.asarray(f), [], {}
        for d in f.dims:
            s, k = self.steps.get(d), f.idx[d]
            if self._one(d) or (k is None and d not in dims):
                a = np.take(a, 0 if k is None else int(np.searchsorted(k, s)), axis=len(keep))
                continue
            if d not in dims:
                raise ValueError(f"{d} has {len(k)} steps here: list it in dims")
            if s is not None and k is not None:
                a, k = np.take(a, np.searchsorted(k, s), axis=len(keep)), s
            keep.append(d)
            idx[d] = k
        a = np.transpose(a, [keep.index(d) for d in dims if d in keep])
        n = iter(a.shape)
        a = a.reshape([next(n) if d in keep else 1 for d in dims])
        return Field(a, dims, {d: idx.get(d) for d in dims})

    def var(self, fn, dims):
        """fn(fl) indexed like a netCDF4 variable with dimensions dims: v[5, :, 10:20]
        computes only that step and range."""
        fl = self

        class Var:
            def __getitem__(self, key):
                key = key if isinstance(key, tuple) else (key,)
                if Ellipsis in key:
                    k = key.index(Ellipsis)
                    key = key[:k] + (slice(None),) * (len(dims) - len(key) + 1) + key[k + 1:]
                if len(key) > len(dims):
                    raise IndexError(f"{len(key)} indices for {len(dims)} dimensions {dims}")
                at = {}
                for d, i in zip(dims, key):
                    if not isinstance(i, slice) or i != slice(None):
                        at[d] = i
                g = FirstLook(fl.ds, fl.grid, fl.acc, **at)
                with np.errstate(all="ignore"), warnings.catch_warnings():
                    warnings.simplefilter("ignore", RuntimeWarning)
                    r = g.at(fn(g), dims)
                return np.ma.masked_invalid(np.asarray(r))

        return Var()

    def _lazy(self, dims, fn, *args, need=None):
        """fn of the arguments' values, holding need(want) when it holds want."""
        return Lazy(self, dims, lambda w: fn(*[
            a.ev(need(w) if need else w) if isinstance(a, Lazy) else a for a in args]))

    @staticmethod
    def _pad(w, pads):
        """want with h more indices either side of each along the dimensions in pads."""
        return {d: np.unique(k[:, None] + np.arange(-pads[d], pads[d] + 1)) if d in pads else k
                for d, k in w.items()}

    @staticmethod
    def _drop(w, *dims):
        return {d: r for d, r in w.items() if d not in dims}

    def _find(self, dim, k, want):
        """Where the indices want are in k (or, round a periodic dimension, their
        equivalents)."""
        n = len(self.grid[dim][1]) if self.grid.get(dim, (0, 0, None))[2] else 0
        at = {int(v): i for i, v in enumerate(k)}
        at.update({int(v) % n: i for i, v in enumerate(k) if n and int(v) % n not in at})
        if any(int(v) not in at and not (n and int(v) % n in at) for v in want):
            raise IndexError(f"{dim}: indices {list(want)} are not all in the values given")
        return np.array([at[int(v)] if int(v) in at else at[int(v) % n] for v in want])

    def _one(self, d):
        return isinstance(self.steps.get(d), (int, np.integer))

    def _grid(self, key, what="(kind, positions, period)"):
        if key not in self.grid:
            raise KeyError(f"{key} is not in grid: add grid[{key!r}] = {what}")
        return self.grid[key]

    @staticmethod
    def _acc(acc):
        if int(acc) != acc or acc < 1:
            raise ValueError(f"acc must be a whole number from 1 (2: second order), not {acc}")
        return int(acc)

    def _size(self, d):
        """Length of dimension d, from grid or the file (None if neither has it)."""
        if d in self.grid:
            return len(self.grid[d][1])
        g = [self.ds]
        while g:
            if d in g[0].dimensions:
                return g[0].dimensions[d].size
            g += list(getattr(g.pop(0), "groups", {}).values())
        return None

    def _step(self, d, s):
        """Step(s) s along d as an index or sorted indices, negatives from the end."""
        n = self._size(d)
        if n is None:
            raise ValueError(f"{d} is not a dimension of the file or grid")
        if isinstance(s, slice):
            s = range(*s.indices(n))
        if np.ndim(s) == 0:
            if int(s) != s:
                raise ValueError(f"{d}={s}: steps are indices (whole numbers)")
            return int(s) + n if s < 0 else int(s)
        k = np.asarray(list(s), dtype=np.int64)
        return np.unique(np.where(k < 0, k + n, k))

    def _read(self, v, w):
        key, dims, idx, take = [], [], {}, []
        for d, n in zip(v.dimensions, v.shape):
            k = None
            if n > 1:
                k = w.get(d, np.arange(n))
                if self.grid.get(d, (0, 0, None))[2] is None:
                    k = k[(k >= 0) & (k < n)]
                if k.size == 0:
                    raise IndexError(f"no step of {d} in 0..{n - 1}")
            dims.append(d)
            idx[d] = k
            if k is None:
                key.append(slice(None))
            elif k[0] >= 0 and k[-1] < n and k[-1] - k[0] + 1 == k.size:
                key.append(slice(int(k[0]), int(k[-1]) + 1))
            elif k[0] >= 0 and k[-1] < n:
                key.append(k.tolist())
            else:  # around the end of a periodic dimension
                key.append(slice(None))
                take.append((len(dims) - 1, k % n))
        a = np.ma.filled(np.ma.asarray(v[tuple(key)], dtype=np.float64), np.nan)
        for j, k in take:
            a = np.take(a, k, axis=j)
        return Field(a, dims, idx)

    def _d(self, f, dim, order, acc):
        a, j = self._along(f, dim)
        r = self._deriv(a, j, self.pos(dim, f.idx[dim]), order, acc, self._period(dim, f.idx[dim]))
        return Field(r * self._metric(f, dim, r.ndim) ** order, f.dims, f.idx)

    def _along(self, f, dim):
        if dim not in f.dims:
            raise ValueError(f"{dim} is not a dimension of {f.dims}")
        return np.asarray(f), f.dims.index(dim)

    def _xy(self, f, x, y):
        x = self._dim(f, *self.X) if x is None else x
        y = self._dim(f, *self.Y) if y is None else y
        if not (x or y):
            raise ValueError("give x or y")
        return x, y

    def _dim(self, f, *kinds):
        for d in f.dims:
            if self.grid.get(d, ("",))[0] in kinds:
                return d
        raise ValueError(f"none of {f.dims} is of kind {' or '.join(kinds)} in grid")

    def _period(self, dim, k):
        n = len(self.grid[dim][1])
        return self.grid[dim][2] if k is not None and len(k) == n and k[0] == 0 else None

#> sphere
    def _metric(self, f, dim, ndim, integral=False):
        """Metres per unit of position along dim (per radian on the sphere)."""
        kind = self.grid[dim][0]
        if kind not in ("lon", "lat"):
            return 1.0
        c = self._coslat(f, ndim) if kind == "lon" else None
        if integral:
            return self.R if c is None else self.R * c
        return 1.0 / self.R if c is None else self._inv(self.R * c)

    def _coslat(self, f, ndim):
        for j, d in enumerate(f.dims):
            if self.grid.get(d, ("",))[0] == "lat" and f.idx[d] is not None:
                shape = [1] * ndim
                shape[j] = -1
                return np.cos(self.pos(d, f.idx[d])).reshape(shape)
        return None

    @staticmethod
    def _inv(x):
        with np.errstate(divide="ignore"):
            return np.where(np.abs(x) < 1e-6, np.nan, 1.0 / x)

    def _dv(self, fx, fy, x, y, acc, sign):
        """dfx/dx + sign dfy/dy; on longitude/latitude
        (dfx/dlon + sign d(fy cos lat)/dlat) / (R cos lat)."""
        if not y:
            return self.d(fx, x, 1, acc)
        if self.grid[y][0] != "lat" or (x and self.grid[x][0] != "lon"):
            if not x:
                return sign * self.d(fy, y, 1, acc)
            return self.d(fx, x, 1, acc) + sign * self.d(fy, y, 1, acc)

        def run(fx, fy):
            if x:
                self._along(fx, x)
            self._along(fy, y)
            if (x and fx.idx[x] is None) or fy.idx[y] is None:  # reduced away: no metric terms
                return (self._d(fx, x, 1, acc) if x else 0.0) + sign * self._d(fy, y, 1, acc)
            dims, idx, (a, b) = Field.common(fx, fy)
            j = dims.index(y)
            shape = [1] * len(dims)
            shape[j] = -1
            c = np.cos(self.pos(y, idx[y])).reshape(shape)
            db = self._deriv(b * c, j, self.pos(y, idx[y]), 1, acc, self._period(y, idx[y]))
            if x:
                db = self._deriv(a, dims.index(x), self.pos(x, idx[x]), 1, acc,
                                 self._period(x, idx[x])) + sign * db
            else:
                db = sign * db
            return Field(db * self._inv(self.R * c), dims, idx)
        pad = {x: acc, y: acc} if x else {y: acc}
        return self._lazy(Lazy.dims_of(fx, fy), run, fx, fy, need=lambda w: self._pad(w, pad))
#> flat
    def _metric(self, f, dim, ndim, integral=False):
        return 1.0

    def _dv(self, fx, fy, x, y, acc, sign):
        if not (x and y):
            return self.d(fx, x, 1, acc) if x else sign * self.d(fy, y, 1, acc)
        return self.d(fx, x, 1, acc) + sign * self.d(fy, y, 1, acc)
#> end

    @staticmethod
    def _fornberg(x0, x, m):
        """Weights of the derivatives 0..m at x0 from values at x (Fornberg 1988)."""
        n = len(x)
        c = np.zeros((m + 1, n))
        c[0, 0] = 1.0
        c1, c4 = 1.0, x[0] - x0
        for i in range(1, n):
            mn, c2, c5, c4 = min(i, m), 1.0, c4, x[i] - x0
            for j in range(i):
                c3 = x[i] - x[j]
                c2 *= c3
                if j == i - 1:
                    for k in range(mn, 0, -1):
                        c[k, i] = c1 * (k * c[k - 1, i - 1] - c5 * c[k, i - 1]) / c2
                    c[0, i] = -c1 * c5 * c[0, i - 1] / c2
                for k in range(mn, 0, -1):
                    c[k, j] = (c4 * c[k, j] - k * c[k - 1, j]) / c3
                c[0, j] = c4 * c[0, j] / c3
            c1 = c2
        return c

    @staticmethod
    def _weights(pos, s, at, size, order):
        """Weights of the stencils pos[s:s+size] at pos[at], one row per point,
        computed once per distinct (scaled) stencil shape."""
        x = pos[s[:, None] + np.arange(size)] - pos[at][:, None]
        scale = np.abs(x).max(axis=1, keepdims=True)
        uniq, inv = np.unique(np.round(x / scale, 9), axis=0, return_inverse=True)
        w = np.array([FirstLook._fornberg(0.0, u, order)[order] for u in uniq])
        return w[np.reshape(inv, -1)] / scale**order

    @staticmethod
    def _deriv(f, axis, pos, order, acc, period=None):
        """d^order f / dpos^order along axis. Each point takes the centred stencil of
        2 * ceil(order / 2) - 1 + acc points, or the nearest shifted one with no
        missing value, then the smallest stencil that fits."""
        f = np.moveaxis(np.asarray(f, dtype=np.float64), axis, -1)
        pos = np.asarray(pos, dtype=np.float64)
        n = f.shape[-1]
        m = 2 * ((order + 1) // 2) - 1 + acc
        h = m - 1
        if period is not None:
            k = np.arange(-h, n + h)
            f = f[..., k % n]
            pos = pos[k % n] + (k // n) * period
        big = f.shape[-1]
        out = np.full(f.shape, np.nan)
        done = np.zeros(f.shape, bool)
        i = np.arange(big)
        sizes = [min(m, big)]
        if order + 1 != sizes[0]:
            sizes.append(order + 1)
        need = np.ones(big, bool)
        passes = [] if sizes[0] < order + 1 else [
            (size, d, shift)
            for size in sizes if size <= big
            for d in range(size)
            for shift in ((0,) if d == 0 else (-d, d))
        ]
        for size, d, shift in passes:
            s = i - (size - 1) // 2 + shift
            at = np.nonzero(need & (s >= 0) & (s + size <= big) & (s <= i) & (s + size > i))[0]
            if at.size == 0:
                continue
            w = FirstLook._weights(pos, s[at], at, size, order)
            # A NaN result means the stencil touched a missing value: the point
            # waits for the next stencil.
            if at[-1] - at[0] + 1 == at.size:
                a0, b0 = at[0], s[at[0]]
                val = w[:, 0] * f[..., b0:b0 + at.size]
                for k in range(1, size):
                    val += w[:, k] * f[..., b0 + k:b0 + k + at.size]
                o, dn = out[..., a0:a0 + at.size], done[..., a0:a0 + at.size]
                fill = ~dn & ~np.isnan(val)
                np.copyto(o, val, where=fill)
                dn |= fill
            else:
                val = w[:, 0] * f[..., s[at]]
                for k in range(1, size):
                    val += w[:, k] * f[..., s[at] + k]
                o, dn = out[..., at], done[..., at]
                fill = ~dn & ~np.isnan(val)
                np.copyto(o, val, where=fill)
                dn |= fill
                out[..., at], done[..., at] = o, dn
            need = ~done.reshape(-1, big).all(axis=0)
            if not need.any():
                break
        if period is not None:
            out = out[..., h:h + n]
        return np.moveaxis(out, -1, axis)

    @staticmethod
    def _reduce(f, axis, kind, pos=None):
        valid = ~np.isnan(f)
        some = valid.any(axis=axis, keepdims=True)
        with np.errstate(all="ignore"), warnings.catch_warnings():
            warnings.simplefilter("ignore", RuntimeWarning)
            if kind != "integral":
                r = getattr(np, "nan" + kind)(f, axis=axis, keepdims=True)
            else:  # trapezoids between neighbouring valid points
                g = np.moveaxis(f, axis, -1)
                n = g.shape[-1]
                ok = ~np.isnan(g)
                last = np.maximum.accumulate(np.where(ok, np.arange(n), -1), axis=-1)
                prev = np.concatenate([np.full(g.shape[:-1] + (1,), -1), last[..., :-1]], axis=-1)
                p = np.clip(prev, 0, None)
                gp = np.take_along_axis(g, p, axis=-1)
                seg = np.where(ok & (prev >= 0), np.abs(pos - pos[p]) * (g + gp) / 2, 0.0)
                r = np.moveaxis(seg.sum(axis=-1, keepdims=True), -1, axis)
        return np.where(some, r, np.nan)
