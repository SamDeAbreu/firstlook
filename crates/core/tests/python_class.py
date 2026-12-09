"""Fuzz test of the FirstLook class in copied Python: random chains of operations
at random steps (single, lists with gaps, ranges, slices, negative) must equal
the whole-domain result at those steps, and misuse must stop with a message.
python3 python_class.py CLASS N SEED (run in an empty directory)."""
import sys, os, random, traceback, warnings
import numpy as np, netCDF4

CLS, N, SEED = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
warnings.simplefilter("ignore")
rng = None


def render(path, sphere=True):
    out, mode = [], None
    for l in open(path):
        t = l.strip()
        if t in ("#> sphere", "#> flat", "#> end"):
            mode = None if t == "#> end" else t[3:]
            continue
        if mode is None or (mode == "sphere") == sphere:
            out.append(l)
    return "".join(out)


def make():
    rng = np.random.default_rng(1)
    # flat: (time, z, y, x), x periodic, z non-uniform, NaN islands, int16 packed var, group var
    ds = netCDF4.Dataset("flat.nc", "w")
    nt, nz, ny, nx = 7, 9, 23, 31
    for d, n in (("time", nt), ("z", nz), ("y", ny), ("x", nx), ("one", 1)): ds.createDimension(d, n)
    ds.createVariable("time", "f8", ("time",))[:] = np.cumsum(rng.uniform(0.5, 2, nt))
    ds.createVariable("z", "f8", ("z",))[:] = np.cumsum(rng.uniform(5, 50, nz))
    ds.createVariable("y", "f8", ("y",))[:] = np.arange(ny) * 1000.0
    ds.createVariable("x", "f8", ("x",))[:] = np.arange(nx) * 1000.0
    T, Z, Y, X = np.meshgrid(np.arange(nt), np.arange(nz), np.arange(ny), np.arange(nx), indexing="ij")
    f = np.sin(2*np.pi*X/nx + 0.3*T) * np.cos(0.2*Y) + 0.01*Z**2 + 0.1*rng.standard_normal(X.shape)
    f[:, 3:5, 10:13, 7:9] = np.nan
    f[2, :, 0, :] = np.nan
    v = ds.createVariable("b", "f4", ("time", "z", "y", "x"), fill_value=np.float32(-9e9)); v[:] = np.where(np.isnan(f), -9e9, f)
    g = np.cos(2*np.pi*X/nx) * np.sin(0.15*Y + 0.2*T) + 0.05*rng.standard_normal(X.shape)
    v = ds.createVariable("w", "f8", ("time", "z", "y", "x")); v[:] = g
    p = ds.createVariable("p", "i2", ("time", "z", "y", "x"), fill_value=np.int16(-32767))
    p.scale_factor = 0.01; p.add_offset = 5.0; p[:] = np.round(f * 10, 2)
    ds.createVariable("h", "f4", ("y", "x"))[:] = rng.standard_normal((ny, nx))
    ds.createVariable("s", "f4", ("one", "y", "x"))[:] = rng.standard_normal((1, ny, nx))
    grp = ds.createGroup("sub"); grp.createVariable("q", "f4", ("time", "y", "x"))[:] = rng.standard_normal((nt, ny, nx))
    ds.close()
    # sphere: (time, lat, lon) with lat descending, non-uniform, NaNs
    ds = netCDF4.Dataset("sphere.nc", "w")
    nt, ny, nx = 6, 25, 40
    for d, n in (("time", nt), ("lat", ny), ("lon", nx)): ds.createDimension(d, n)
    ds.createVariable("time", "f8", ("time",))[:] = np.arange(nt) * 6.0
    lat = np.sort(rng.uniform(-80, 80, ny))[::-1]; ds.createVariable("lat", "f8", ("lat",))[:] = lat
    ds.createVariable("lon", "f8", ("lon",))[:] = np.arange(nx) * 9.0
    T, Y, X = np.meshgrid(np.arange(nt), np.deg2rad(lat), np.deg2rad(np.arange(nx) * 9.0), indexing="ij")
    u = 10*np.cos(Y) + 3*np.sin(3*X - 0.2*T)*np.cos(Y)**2 + 0.1*rng.standard_normal(X.shape); u[:, 5:8, 10:14] = np.nan
    v = 4*np.cos(3*X - 0.2*T)*np.sin(2*Y) + 0.1*rng.standard_normal(X.shape); v[1, 12, :3] = np.nan
    ds.createVariable("u", "f8", ("time", "lat", "lon"), fill_value=9.96921e36)[:] = np.where(np.isnan(u), 9.96921e36, u)
    ds.createVariable("v", "f8", ("time", "lat", "lon"), fill_value=9.96921e36)[:] = np.where(np.isnan(v), 9.96921e36, v)
    ds.close()


make()


def load(sphere):
    ns = {"np": np, "warnings": warnings}
    exec(render(CLS, sphere), ns)
    return ns["FirstLook"]


FS, FF = load(True), load(False)
ds_f = netCDF4.Dataset("flat.nc"); ds_s = netCDF4.Dataset("sphere.nc")
grid_f = {"time": ("t", ds_f["time"][:], None), "z": ("z", ds_f["z"][:], None),
          "y": ("y", ds_f["y"][:], None), "x": ("x", ds_f["x"][:], 31000.0), "one": ("", np.arange(1), None)}
grid_s = {"R": 6371229.0, "time": ("t", ds_s["time"][:], None),
          "lat": ("lat", np.deg2rad(ds_s["lat"][:]), None), "lon": ("lon", np.deg2rad(ds_s["lon"][:]), 2*np.pi)}
R = random.Random(SEED)

def expr(fl, plan):
    """Rebuild an expression from a plan (nested tuples) on fl."""
    op, *a = plan
    sub = [expr(fl, x) if isinstance(x, tuple) else x for x in a]
    if op == "read": return fl.read(sub[0])
    if op == "d": return fl.d(sub[0], sub[1], sub[2], sub[3])
    if op in ("ddx", "ddy", "ddz", "ddt", "laplacian"): return getattr(fl, op)(sub[0], acc=sub[1])
    if op == "gradmag": return fl.gradmag(sub[0], acc=sub[1])
    if op in ("vort", "div"): return getattr(fl, op)(sub[0], sub[1], acc=sub[2])
    if op == "mean": return fl.mean(sub[0], sub[1])
    if op == "reduce": return fl.reduce(sub[0], sub[1], sub[2], sub[3])
    if op == "+": return sub[0] + sub[1]
    if op == "*": return sub[0] * sub[1]
    if op == "-": return sub[0] - 2.5 * sub[1]
    if op == "sq": return np.sqrt(np.abs(sub[0])) ** 1.5
    if op == "where": return fl.where(sub[0] > 0, sub[0], sub[1])
    if op == "bool": return fl.boolean(sub[0] > sub[1], sub[0], sub[1])
    if op == "fill": return fl.fillnan(sub[0], 0.5)
    raise ValueError(op)

def plan(sphere, depth):
    dims = ["time", "lat", "lon"] if sphere else ["time", "z", "y", "x"]
    vars_ = ["u", "v"] if sphere else ["b", "w", "p"]
    acc = lambda: R.choice([None, 2, 4, 6])
    if depth == 0 or R.random() < 0.25:
        return ("read", R.choice(vars_))
    f = lambda: plan(sphere, depth - 1)
    c = R.choice(["d", "ddx", "ddy", "zt", "lap", "gm", "vd", "mean", "reduce", "+", "*", "-", "sq", "where", "bool", "fill"])
    if c == "d": return ("d", f(), R.choice(dims), R.choice([1, 1, 2, 3]), acc())
    if c in ("ddx", "ddy"): return (c, f(), acc())
    if c == "zt": return (R.choice(["ddt"] if sphere else ["ddz", "ddt"]), f(), acc())
    if c == "lap": return ("laplacian", f(), R.choice([None, 2, 4]))
    if c == "gm": return ("gradmag", f(), acc())
    if c == "vd": return (R.choice(["vort", "div"]), f(), f(), acc())
    if c == "mean": return ("mean", f(), R.choice(dims))
    if c == "reduce":
        d = R.choice(dims); n = {"time": 6 if sphere else 7, "lat": 25, "lon": 40, "z": 9, "y": 23, "x": 31}[d]
        a = R.randrange(0, n - 1); b = R.randrange(a + 1, n + (6 if d in ("lon", "x") else 0) + 1)
        b = min(b, n) if d not in ("lon", "x") else b
        return ("reduce", f(), d, R.choice(["mean", "sum", "min", "max", "std", "median", "integral"]), R.choice([None, range(a, b)]))
    if c in ("+", "*", "-", "where", "bool"): return (c, f(), f())
    return ({"sq": "sq", "fill": "fill"}[c], f())

def steps_for(sphere):
    sizes = {"time": 6, "lat": 25, "lon": 40} if sphere else {"time": 7, "z": 9, "y": 23, "x": 31}
    st = {}
    for d, n in sizes.items():
        r = R.random()
        if r < 0.3: continue
        if r < 0.5: st[d] = R.randrange(-n, n)
        elif r < 0.7: st[d] = sorted(R.sample(range(n), R.randint(1, min(5, n)))) if R.random() < .5 else R.sample(range(n), R.randint(1, min(5, n)))
        elif r < 0.85: a = R.randrange(0, n - 1); st[d] = range(a, R.randrange(a + 1, n + 1))
        else: a = R.randrange(0, n - 1); st[d] = slice(a, R.randrange(a + 1, n + 1), R.choice([None, 1, 2]))
    return st

def sel(steps, d, n):
    s = steps.get(d)
    if s is None: return np.arange(n), False
    if isinstance(s, int): return np.array([s % n]), True
    if isinstance(s, slice): return np.arange(n)[s], False
    return np.unique(np.array(list(s)) % n), False

fails = 0
for it in range(N):
    sphere = R.random() < 0.5
    FL, ds, grid = (FS, ds_s, grid_s) if sphere else (FF, ds_f, grid_f)
    p, st = plan(sphere, R.randint(1, 4)), steps_for(sphere)
    try:
        ref_fl = FL(ds, grid)
        ref_e = expr(ref_fl, p)
        full = ref_fl.at(ref_e)
        fl = FL(ds, grid, **st)
        got = fl.at(expr(fl, p))
        idx, keep = [], []
        for j, d in enumerate(full.dims):
            n = full.shape[j]
            if full.idx[d] is None:  # reduced: length 1
                k, one = np.array([0]), isinstance(st.get(d), int)
            else:
                k, one = sel(st, d, n)
            idx.append(k); keep.append(not one)
        want = full[np.ix_(*idx)] if idx else np.asarray(full)
        want = want.reshape([len(k) for k, kp in zip(idx, keep) if kp])
        g = np.asarray(got)
        ok = g.shape == want.shape and np.allclose(g, want, rtol=1e-9, atol=1e-12 * max(1, np.nanmax(np.abs(want)) if np.isfinite(want).any() else 1), equal_nan=True)
        if not ok:
            fails += 1
            bad = "shape" if g.shape != want.shape else int(np.sum(~np.isclose(g, want, rtol=1e-9, equal_nan=True)))
            print(f"MISMATCH #{it} sphere={sphere} steps={st}\n  plan={p}\n  got {g.shape} want {want.shape} bad={bad}")
    except Exception as e:
        fails += 1
        print(f"ERROR #{it} sphere={sphere} steps={st}\n  plan={p}\n  {type(e).__name__}: {e}")
        traceback.print_exc(limit=-2)
print(f"{N} cases, {fails} failures")
assert fails == 0, f"{fails} failures"

# Misuse stops with a message that says what to do; easy things just work.
ds = netCDF4.Dataset("flat.nc")
grid = {"time": ("t", ds["time"][:], None), "z": ("z", ds["z"][:], None),
        "y": ("y", ds["y"][:], None), "x": ("x", ds["x"][:], 31000.0)}
fl = FF(ds, grid, time=2)
b = fl.read("b")
bad = [
    (lambda: bool(b > 0), ValueError, "ambiguous"),
    (lambda: FF(ds, grid, levl=3), ValueError, "levl is not a dimension"),
    (lambda: FF(ds, grid, time=2.5), ValueError, "whole numbers"),
    (lambda: (lambda g: g.at(g.read("b")))(FF(ds, grid, time=50)), IndexError, "no step of time"),
    (lambda: fl.ddx(b, acc=0), ValueError, "acc must be"),
    (lambda: fl.d(b, "x", 0), ValueError, "order must be"),
    (lambda: fl.d(fl.read("s"), "one"), KeyError, "add grid['one']"),
    (lambda: fl.at(b, ("z", "y", "xx")), ValueError, "xx is not a dimension"),
    (lambda: FF(ds, grid, time=(1, 2)).at(fl.read("b"), ("z", "y", "x")), ValueError, "list it in dims"),
    (lambda: fl.read("nope"), KeyError, "no variable nope"),
    (lambda: fl.ddz(fl.read("h")), ValueError, "of kind z"),
    (lambda: b[0], TypeError, "compute it first"),
    (lambda: FF(ds, grid).var(lambda g: g.read("b"), ("time", "z", "y", "x"))[1, 2, 3, 4, 5], IndexError, "5 indices"),
    (lambda: (lambda g: g.at(g.ddx(g.read("u"))))(FS(ds_s, {k: v for k, v in grid_s.items() if k != "R"}, time=1)),
     KeyError, "planet radius"),
]
for f, err, text in bad:
    try:
        f()
    except err as e:
        assert text in str(e), (text, str(e))
    else:
        raise AssertionError(f"no {err.__name__} ({text})")
good = [
    (lambda: fl.at(FF(ds, grid, time=2.0).read("b")).shape, (9, 23, 31)),
    (lambda: fl.at(fl.read("y") * b).shape, (9, 23, 31)),
    (lambda: fl.at(fl.read("h") + b).shape, (9, 23, 31)),
    (lambda: np.shape(np.sum(b)), ()),
    (lambda: np.add(b, b, out=np.empty((9, 23, 31))).shape, (9, 23, 31)),
    (lambda: (lambda g: g.at(g.read("b"), "x").shape)(FF(ds, grid, time=1, z=1, y=1)), (31,)),
    (lambda: fl.at(fl.read("sub/q")).shape, (23, 31)),
    (lambda: FF(ds, grid).var(lambda g: g.ddx(g.read("b")), ("time", "z", "y", "x"))[-1, ..., ::3].shape, (9, 23, 11)),
    (lambda: FF(ds, grid).var(lambda g: g.ddx(g.read("b")), ("time", "z", "y", "x"))[[1, 3], 2].shape, (2, 23, 31)),
    (lambda: (lambda g: g.at(g.ddx(g.read("s"))).shape)(FF(ds, grid, one=0)), (23, 31)),
]
for f, want in good:
    assert f() == want, (f(), want)
print("misuse checks passed")
