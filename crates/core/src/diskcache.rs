//! On-disk cache of overview tiles (levels 1 and coarser), so reopening a
//! huge file, or going back to a time step, shows its overview without
//! decoding the whole plane again.
//!
//! - **What.** Tiles of variables stored in a local file (sources say so
//!   with [`DataSource::cache_file`]; derived variables, remote and
//!   in-memory data are not cached). Full-resolution tiles are not: they
//!   would copy the file.
//! - **Key.** The file's canonical path, size and modification time, the
//!   variable's path and a hash of its metadata, the plane (fixed indices),
//!   level and tile position. A file that changes gets new keys; its old
//!   entries age out.
//! - **Format.** Lossless: the floats (and the valid counts of tiles with
//!   missing values) byte-shuffled and LZ4-compressed, with a checksum.
//!   Hover values come from the overview tiles, so a lossy format would
//!   show its error there.
//! - **Where.** `FIRSTLOOK_CACHE_DIR`, else the user's cache directory
//!   (`~/.cache/firstlook` on Linux, `~/Library/Caches/firstlook` on macOS,
//!   `%LOCALAPPDATA%\firstlook` on Windows), in `tiles-v1/`. At most
//!   `FIRSTLOOK_DISK_CACHE_MB` (default 2048) MB: the least recently used
//!   files (by modification time, refreshed on use) go first.
//!   `FIRSTLOOK_NO_DISK_CACHE=1` turns it off.
//! - **Safety.** Entries are written to a temporary file and renamed, so
//!   other processes never see half a file; entries that fail to parse or
//!   whose checksum is wrong are deleted.

use crate::model::Variable;
use crate::source::DataSource;
use crate::tiles::{Counts, Tile, TileKey, TileStats};
use parking_lot::Mutex;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

const MAGIC: &[u8; 4] = b"FLT1";
/// Default size limit: 2 GB.
pub const DEFAULT_CAP_BYTES: u64 = 2 << 30;

/// The on-disk tile cache.
pub struct DiskCache {
    dir: PathBuf,
    cap: u64,
    /// Bytes on disk as far as this process knows (`None`: not counted yet).
    used: Mutex<Option<u64>>,
    tmp: AtomicU64,
    hits: AtomicU64,
    stores: AtomicU64,
}

/// What a plane's tiles are keyed by: the file and the variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity(String);

impl DiskCache {
    /// A cache in `dir` (created when first written) of at most `cap` bytes.
    pub fn new(dir: impl Into<PathBuf>, cap: u64) -> DiskCache {
        DiskCache {
            dir: dir.into(),
            cap,
            used: Mutex::new(None),
            tmp: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            stores: AtomicU64::new(0),
        }
    }

    /// The cache the environment asks for (see the module docs), shared by
    /// everything in this process; `None` when turned off or unavailable.
    pub fn from_env() -> Option<Arc<DiskCache>> {
        static CACHE: std::sync::OnceLock<Option<Arc<DiskCache>>> = std::sync::OnceLock::new();
        CACHE
            .get_or_init(|| {
                if cfg!(target_arch = "wasm32")
                    || std::env::var_os("FIRSTLOOK_NO_DISK_CACHE").is_some_and(|v| v != "0")
                {
                    return None;
                }
                let root = std::env::var_os("FIRSTLOOK_CACHE_DIR")
                    .map(PathBuf::from)
                    .or_else(user_cache_dir)?;
                let cap = std::env::var("FIRSTLOOK_DISK_CACHE_MB")
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map_or(DEFAULT_CAP_BYTES, |mb| mb << 20);
                Some(Arc::new(DiskCache::new(root.join("tiles-v1"), cap)))
            })
            .clone()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// (hits, tiles written) since this cache was made.
    pub fn counters(&self) -> (u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.stores.load(Ordering::Relaxed),
        )
    }

    /// The key prefix of `var`'s tiles, if its values come from a local
    /// file that can be identified.
    pub fn identity(&self, src: &dyn DataSource, var: &Variable) -> Option<Identity> {
        let (file, extra) = src.cache_identity(&var.path)?;
        let file = std::fs::canonicalize(file).ok()?;
        let meta = std::fs::metadata(&file).ok()?;
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(Identity(format!(
            "{}\n{}\n{mtime}\n{}\n{:016x}{}",
            file.display(),
            meta.len(),
            var.path,
            fnv(format!("{var:?}").as_bytes(), FNV_OFFSET),
            if extra.is_empty() {
                String::new()
            } else {
                format!("\n{extra}")
            }
        )))
    }

    fn key_text(id: &Identity, key: &TileKey) -> String {
        let p = &key.plane;
        format!(
            "{}\n{} {} {:?}\n{} {} {}",
            id.0, p.x_dim, p.y_dim, p.fixed, key.level, key.tx, key.ty
        )
    }

    fn path_for(&self, text: &str) -> PathBuf {
        let a = fnv(text.as_bytes(), FNV_OFFSET);
        let b = fnv(text.as_bytes(), FNV_OFFSET ^ 0x9e37_79b9_7f4a_7c15);
        let name = format!("{a:016x}{b:016x}");
        self.dir
            .join(&name[..2])
            .join(format!("{}.flt", &name[2..]))
    }

    /// A cached tile, if there is a valid entry (a broken one is deleted).
    pub fn load(&self, id: &Identity, key: &TileKey) -> Option<Tile> {
        let text = Self::key_text(id, key);
        let path = self.path_for(&text);
        let bytes = std::fs::read(&path).ok()?;
        match decode(&bytes, &text, key) {
            Some(t) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                // Recently used: pruned last.
                if let Ok(f) = std::fs::File::options().append(true).open(&path) {
                    let _ = f.set_modified(SystemTime::now());
                }
                Some(t)
            }
            None => {
                log::warn!("dropping a broken overview cache entry {}", path.display());
                let _ = std::fs::remove_file(&path);
                None
            }
        }
    }

    /// Keep `tile` (errors are logged and otherwise ignored).
    pub fn store(&self, id: &Identity, tile: &Tile) {
        let text = Self::key_text(id, &tile.key);
        let path = self.path_for(&text);
        let bytes = encode(tile, &text);
        match self.write(&path, &bytes) {
            Ok(()) => {
                self.stores.fetch_add(1, Ordering::Relaxed);
                self.grew(bytes.len() as u64);
            }
            Err(e) => log::debug!("overview cache: cannot write {}: {e}", path.display()),
        }
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(&self.dir);
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            self.tmp.fetch_add(1, Ordering::Relaxed)
        ));
        let res = (|| {
            // Closed before the rename.
            std::fs::File::create(&tmp)?.write_all(bytes)?;
            std::fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    /// Count new bytes, and prune when over the limit.
    fn grew(&self, bytes: u64) {
        let mut used = self.used.lock();
        let now = match *used {
            Some(u) => u + bytes,
            None => entries(&self.dir).iter().map(|e| e.2).sum(),
        };
        *used = Some(now);
        if now > self.cap {
            *used = Some(self.prune(self.cap / 10 * 8));
        }
    }

    /// Delete the least recently used entries (and stale temporary files)
    /// until at most `target` bytes are left; returns the bytes left.
    pub fn prune(&self, target: u64) -> u64 {
        let mut all = entries(&self.dir);
        let mut total: u64 = all.iter().map(|e| e.2).sum();
        all.sort_by_key(|e| e.1);
        for (path, _, size) in all {
            if total <= target {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= size;
            }
        }
        total
    }
}

/// Every entry under `dir`: (path, modification time, size). Temporary
/// files older than an hour are deleted on the way (a crashed writer's).
fn entries(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let mut out = vec![];
    let Ok(subs) = std::fs::read_dir(dir) else {
        return out;
    };
    for sub in subs.flatten() {
        let Ok(files) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for f in files.flatten() {
            let Ok(m) = f.metadata() else { continue };
            let t = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let name = f.file_name();
            if name.to_string_lossy().starts_with(".tmp-") {
                if t.elapsed().is_ok_and(|e| e.as_secs() > 3600) {
                    let _ = std::fs::remove_file(f.path());
                }
                continue;
            }
            out.push((f.path(), t, m.len()));
        }
    }
    out
}

fn user_cache_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Caches"))
    } else {
        env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache")))
    }?;
    Some(base.join("firstlook"))
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Byte planes of `n` elements of `size` bytes each (compresses better).
fn shuffle(bytes: &[u8], size: usize, out: &mut Vec<u8>) {
    let n = bytes.len() / size;
    for b in 0..size {
        out.extend((0..n).map(|i| bytes[i * size + b]));
    }
}

fn unshuffle(planes: &[u8], size: usize) -> Vec<u8> {
    let n = planes.len() / size;
    let mut out = vec![0u8; planes.len()];
    for b in 0..size {
        for i in 0..n {
            out[i * size + b] = planes[b * n + i];
        }
    }
    out
}

fn encode(t: &Tile, key: &str) -> Vec<u8> {
    let mut raw = Vec::with_capacity(t.data.len() * 6);
    let data: Vec<u8> = t.data.iter().flat_map(|v| v.to_le_bytes()).collect();
    shuffle(&data, 4, &mut raw);
    let kind = match &t.counts {
        None => 0u8,
        Some(Counts::U16(c)) => {
            let b: Vec<u8> = c.iter().flat_map(|v| v.to_le_bytes()).collect();
            shuffle(&b, 2, &mut raw);
            1
        }
        Some(Counts::U32(c)) => {
            let b: Vec<u8> = c.iter().flat_map(|v| v.to_le_bytes()).collect();
            shuffle(&b, 4, &mut raw);
            2
        }
    };
    let packed = lz4_flex::compress(&raw);
    let mut out = Vec::with_capacity(packed.len() + key.len() + 96);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(key.len() as u32).to_le_bytes());
    out.extend_from_slice(key.as_bytes());
    for v in [t.x0, t.y0, t.w, t.h, t.factor] {
        out.extend_from_slice(&(v as u64).to_le_bytes());
    }
    let s = &t.stats;
    out.extend_from_slice(&s.min.to_le_bytes());
    out.extend_from_slice(&s.max.to_le_bytes());
    out.extend_from_slice(&s.sum.to_le_bytes());
    out.extend_from_slice(&s.valid.to_le_bytes());
    out.extend_from_slice(&s.total.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    out.extend_from_slice(&fnv(&raw, FNV_OFFSET).to_le_bytes());
    out.extend_from_slice(&packed);
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

fn decode(bytes: &[u8], key: &str, tkey: &TileKey) -> Option<Tile> {
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let klen = u32::from_le_bytes(r.take(4)?.try_into().ok()?) as usize;
    if r.take(klen)? != key.as_bytes() {
        return None;
    }
    let [x0, y0, w, h, factor] = [r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()?];
    let stats = TileStats {
        min: r.f32()?,
        max: r.f32()?,
        sum: f64::from_bits(r.u64()?),
        valid: r.u64()?,
        total: r.u64()?,
    };
    let kind = r.take(1)?[0];
    let raw_len = r.u64()? as usize;
    let sum = r.u64()?;
    let n = (w as usize).checked_mul(h as usize)?;
    let csize = match kind {
        0 => 0,
        1 => 2,
        2 => 4,
        _ => return None,
    };
    if raw_len != n * (4 + csize) || factor != 1 << tkey.level {
        return None;
    }
    let raw = lz4_flex::decompress(r.0, raw_len).ok()?;
    if raw.len() != raw_len || fnv(&raw, FNV_OFFSET) != sum {
        return None;
    }
    let data: Arc<[f32]> = unshuffle(&raw[..n * 4], 4)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let counts = match kind {
        1 => Some(Counts::U16(
            unshuffle(&raw[n * 4..], 2)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect(),
        )),
        2 => Some(Counts::U32(
            unshuffle(&raw[n * 4..], 4)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
        )),
        _ => None,
    };
    Some(Tile {
        key: tkey.clone(),
        x0: x0 as usize,
        y0: y0 as usize,
        w: w as usize,
        h: h as usize,
        factor: factor as usize,
        data,
        stats,
        counts,
    })
}

#[cfg(all(test, feature = "netcdf"))]
mod tests {
    use super::*;
    use crate::source::CancelToken;
    use crate::tiles::{PlaneKey, build_tile, get_tile, new_block_cache};

    /// A copy of the analytic fixture in a fresh directory, and a cache
    /// directory next to it.
    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("fl-disk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("a.nc");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/cf_basic.nc"),
            &file,
        )
        .unwrap();
        (file, d.join("cache"))
    }

    fn key(src: &dyn DataSource, t: usize, level: u32) -> TileKey {
        TileKey {
            plane: PlaneKey {
                source: src.uid(),
                var: "/sst".into(),
                x_dim: 2,
                y_dim: 1,
                fixed: vec![t, 0, 0],
            },
            level,
            tx: 0,
            ty: 0,
        }
    }

    fn same(a: &Tile, b: &Tile) {
        assert_eq!(
            (a.x0, a.y0, a.w, a.h, a.factor),
            (b.x0, b.y0, b.w, b.h, b.factor)
        );
        assert!(
            a.data
                .iter()
                .zip(b.data.iter())
                .all(|(x, y)| x.to_bits() == y.to_bits())
        );
        assert_eq!(a.stats, b.stats);
        assert_eq!(a.counts.is_some(), b.counts.is_some());
        if let (Some(x), Some(y)) = (&a.counts, &b.counts) {
            assert!((0..x.len()).all(|i| x.get(i) == y.get(i)));
        }
    }

    #[test]
    fn overview_tiles_survive_a_restart() {
        let (file, dir) = setup("restart");
        let disk = DiskCache::new(&dir, 1 << 30);
        let cancel = CancelToken::new();
        let src = crate::open::open_path(&file).unwrap();
        let meta = src.metadata();
        let var = meta.variable("/sst").unwrap();
        // Step 0 has a missing value: its tile carries counts.
        let k = key(src.as_ref(), 0, 1);
        let built = build_tile(
            src.as_ref(),
            &new_block_cache(1 << 24),
            var,
            &k,
            &cancel,
            Some(&disk),
        )
        .unwrap();
        assert!(built.counts.is_some());
        assert_eq!(disk.counters(), (0, 1));
        // Full resolution is never written.
        let k0 = key(src.as_ref(), 0, 0);
        build_tile(
            src.as_ref(),
            &new_block_cache(1 << 24),
            var,
            &k0,
            &cancel,
            Some(&disk),
        )
        .unwrap();
        assert_eq!(disk.counters(), (0, 1));

        // "Restart": a new source and an empty block cache.
        let src = crate::open::open_path(&file).unwrap();
        let blocks = new_block_cache(1 << 24);
        let k = key(src.as_ref(), 0, 1);
        let again = build_tile(src.as_ref(), &blocks, var, &k, &cancel, Some(&disk)).unwrap();
        same(&built, &again);
        assert_eq!(disk.counters().0, 1);
        assert_eq!(blocks.stats().misses, 0, "read from disk, not the file");
        // The next level up is merged from the level-1 tile on disk.
        let k2 = key(src.as_ref(), 0, 2);
        let merged = build_tile(src.as_ref(), &blocks, var, &k2, &cancel, Some(&disk)).unwrap();
        assert_eq!(blocks.stats().misses, 0);
        let direct = get_tile(src.as_ref(), &blocks, var, &k2, &cancel).unwrap();
        let (a, b) = (merged.stats, direct.stats);
        assert_eq!(
            (a.min, a.max, a.valid, a.total),
            (b.min, b.max, b.valid, b.total)
        );
        assert!((a.sum - b.sum).abs() < 1e-6 * b.sum.abs());
        assert!(
            merged
                .data
                .iter()
                .zip(direct.data.iter())
                .all(|(a, b)| (a - b).abs() < 1e-4 || (a.is_nan() && b.is_nan()))
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_changed_file_misses_and_a_broken_entry_is_dropped() {
        let (file, dir) = setup("change");
        let disk = DiskCache::new(&dir, 1 << 30);
        let cancel = CancelToken::new();
        let src = crate::open::open_path(&file).unwrap();
        let meta = src.metadata();
        let var = meta.variable("/sst").unwrap();
        let k = key(src.as_ref(), 1, 1);
        let blocks = new_block_cache(1 << 24);
        build_tile(src.as_ref(), &blocks, var, &k, &cancel, Some(&disk)).unwrap();
        let id = disk.identity(src.as_ref(), var).unwrap();
        assert!(disk.load(&id, &k).is_some());

        // Damage the entry: it is deleted and the tile built again.
        let all = entries(&dir);
        assert_eq!(all.len(), 1);
        let mut bytes = std::fs::read(&all[0].0).unwrap();
        let n = bytes.len();
        bytes[n - 3] ^= 0x55;
        std::fs::write(&all[0].0, &bytes).unwrap();
        assert!(disk.load(&id, &k).is_none());
        assert!(!all[0].0.exists());
        build_tile(src.as_ref(), &blocks, var, &k, &cancel, Some(&disk)).unwrap();
        assert!(disk.load(&id, &k).is_some());

        // Touch the file: another identity, so the old entry is not used.
        let f = std::fs::File::options().append(true).open(&file).unwrap();
        f.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        let id2 = disk.identity(src.as_ref(), var).unwrap();
        assert_ne!(id, id2);
        assert!(disk.load(&id2, &k).is_none());

        // Data without a file of its own is not cached.
        let mem =
            crate::source::MemSource::new("m", vec![("v", vec![("x", 2)], vec![], vec![1.0, 2.0])]);
        let mvar = mem.metadata().variable("/v").unwrap().clone();
        assert!(disk.identity(&mem, &mvar).is_none());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn derived_variables_are_cached_under_their_definition() {
        use crate::analysis::{DerivedSource, DerivedSpec, Op};
        let (file, dir) = setup("derived");
        let disk = DiskCache::new(&dir, 1 << 30);
        let cancel = CancelToken::new();
        let blocks = new_block_cache(1 << 24);
        let src = DerivedSource::new(crate::open::open_path(&file).unwrap(), blocks.clone(), None);
        let expr = |e: &str| DerivedSpec {
            name: "twice".into(),
            op: Op::Expr {
                src: e.into(),
                units: None,
                align: vec![],
                accuracy: 2,
                axes: Default::default(),
            },
        };
        let v = src.define(&expr("sst * 2")).unwrap();
        let id = disk.identity(&src, &v).unwrap();
        // Same definition, same identity; file variables keep theirs.
        assert_eq!(disk.identity(&src, &v).unwrap(), id);
        let sst = src.metadata().variable("/sst").unwrap().clone();
        let plain = disk.identity(&src, &sst).unwrap();
        assert_ne!(plain, id);
        assert_eq!(
            plain,
            disk.identity(crate::open::open_path(&file).unwrap().as_ref(), &sst)
                .unwrap()
        );

        let mut k = key(&src, 1, 1);
        k.plane.var = v.path.clone();
        let built = build_tile(&src, &blocks, &v, &k, &cancel, Some(&disk)).unwrap();
        let loaded = disk.load(&id, &k).unwrap();
        assert_eq!(loaded.data.len(), built.data.len());

        // Another definition or planet radius: another identity.
        let (v2, _) = src.redefine(&v.path, &expr("sst * 3")).unwrap();
        let id2 = disk.identity(&src, &v2).unwrap();
        assert_ne!(id, id2);
        assert!(disk.load(&id2, &k).is_none());
        src.set_radius(1.0e6).unwrap();
        assert_ne!(disk.identity(&src, &v2).unwrap(), id2);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn the_size_limit_drops_the_least_recently_used() {
        let (file, dir) = setup("prune");
        let cancel = CancelToken::new();
        let src = crate::open::open_path(&file).unwrap();
        let meta = src.metadata();
        let var = meta.variable("/sst").unwrap();
        let big = DiskCache::new(&dir, 1 << 30);
        let blocks = new_block_cache(1 << 24);
        for t in 0..4 {
            let k = key(src.as_ref(), t, 1);
            build_tile(src.as_ref(), &blocks, var, &k, &cancel, Some(&big)).unwrap();
            // Distinct modification times, oldest first.
            let newest = entries(&dir).into_iter().max_by_key(|e| e.1).unwrap();
            let when = SystemTime::now() - std::time::Duration::from_secs(100 - t as u64);
            let f = std::fs::File::options()
                .append(true)
                .open(&newest.0)
                .unwrap();
            f.set_modified(when).unwrap();
        }
        let sizes: Vec<u64> = entries(&dir).iter().map(|e| e.2).collect();
        assert_eq!(sizes.len(), 4);
        let one = *sizes.iter().max().unwrap();
        // Room for about two entries: the two oldest go.
        let left = big.prune(one * 2 + one / 2);
        assert!(left <= one * 2 + one / 2);
        let id = big.identity(src.as_ref(), var).unwrap();
        assert!(big.load(&id, &key(src.as_ref(), 0, 1)).is_none());
        assert!(big.load(&id, &key(src.as_ref(), 3, 1)).is_some());
        // A small cache prunes itself as it is written.
        let small = DiskCache::new(&dir, one * 2);
        for t in 4..6 {
            let k = key(src.as_ref(), t, 1);
            build_tile(src.as_ref(), &blocks, var, &k, &cancel, Some(&small)).unwrap();
        }
        let used: u64 = entries(&dir).iter().map(|e| e.2).sum();
        assert!(used <= one * 2, "{used} > {}", one * 2);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
