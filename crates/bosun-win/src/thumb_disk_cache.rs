//! 缩略图的磁盘缓存（W1）：只缓存 IconVariant::Thumb 生成的真缩略图。
//!
//! 诚实边界：它 best-effort、只由后台图标线程调用、失败一律当 miss；内存 LRU 是第一层。
//! 文件是本进程可验证的扁平格式：魔数 + 长度 + CRC32 + 完整 key 字段 + RGBA。
//! 文件名只取 FNV-1a 哈希（不是唯一真相来源），读取必须逐字段核对 key。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::shell_icons::{IconBitmap, IconKind, IconKey, IconVariant};

pub const DEFAULT_MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"BSTHUM01";
const FORMAT_OVERHEAD: usize = 20;
const MAX_HEADER: usize = 64 * 1024;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PIXELS: u32 = 512;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbDiskStats {
    pub hits: u64,
    pub misses: u64,
    pub writes: u64,
    pub write_failures: u64,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiskKey {
    path: String,
    modified: u64,
    size: u64,
    pixels: u32,
}

impl DiskKey {
    fn from_icon_key(key: &IconKey) -> Option<Self> {
        let IconKey::File { variant: IconVariant::Thumb, path, modified, size, pixels } = key else {
            return None;
        };
        if *pixels > MAX_PIXELS {
            return None;
        }
        Some(Self { path: path.clone(), modified: *modified, size: *size, pixels: *pixels })
    }
}

#[derive(Default)]
struct DiskState {
    loaded: bool,
    bytes: u64,
    files: u64,
}

pub struct ThumbDiskCache {
    root: PathBuf,
    max_bytes: u64,
    state: Mutex<DiskState>,
    hits: AtomicU64,
    misses: AtomicU64,
    writes: AtomicU64,
    write_failures: AtomicU64,
}

impl ThumbDiskCache {
    pub fn new(root: PathBuf, max_bytes: u64) -> Self {
        Self {
            root,
            max_bytes,
            state: Mutex::new(DiskState::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            write_failures: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DiskState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 哈希只用于定位文件；找到后仍逐字段比对。任何读/CRC/长度失败都当 miss。
    fn path_for(&self, key: &DiskKey) -> PathBuf {
        let mut hash = 0xcbf29ce484222325_u64;
        for byte in key.path.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        for value in [key.modified, key.size, u64::from(key.pixels)] {
            for byte in value.to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        let hex = format!("{hash:016x}");
        self.root.join(&hex[..2]).join(format!("{hex}.bin"))
    }

    /// 只看磁盘：不碰内存 LRU，不影响 IconCache 的 hits/misses。由图标 worker 调用。
    pub fn lookup(&self, key: &IconKey) -> Option<IconBitmap> {
        let Some(disk_key) = DiskKey::from_icon_key(key) else {
            return None;
        };
        {
            let mut state = self.lock();
            self.ensure_loaded_locked(&mut state);
        }
        let path = self.path_for(&disk_key);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        let byte_len = bytes.len() as u64;
        match decode(&bytes, &disk_key) {
            Some(bitmap) => {
                if let Ok(file) = OpenOptions::new().write(true).open(&path) {
                    let _ = file.set_modified(SystemTime::now());
                }
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(bitmap)
            }
            None => {
                if fs::remove_file(&path).is_ok() {
                    let mut state = self.lock();
                    state.bytes = state.bytes.saturating_sub(byte_len);
                    state.files = state.files.saturating_sub(1);
                }
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// 写回磁盘。仅接收真缩略图（IconKind::Thumbnail），且受尺寸与像素上限约束。
    pub fn store(&self, key: &IconKey, bitmap: &IconBitmap) -> bool {
        let Some(disk_key) = DiskKey::from_icon_key(key) else {
            return false;
        };
        if bitmap.kind != IconKind::Thumbnail
            || bitmap.width == 0
            || bitmap.height == 0
            || bitmap.width.max(bitmap.height) > MAX_PIXELS
        {
            return false;
        }
        let Some(bytes) = encode(&disk_key, bitmap.width, bitmap.height, &bitmap.rgba) else {
            self.write_failures.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        let target = self.path_for(&disk_key);
        let Some(parent) = target.parent() else {
            self.write_failures.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        let mut state = self.lock();
        self.ensure_loaded_locked(&mut state);
        if fs::create_dir_all(parent).is_err() {
            self.write_failures.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let old_len = fs::metadata(&target).ok().map(|meta| meta.len());
        let temp = parent.join(format!(
            ".{}.{}.tmp",
            target.file_stem().and_then(|stem| stem.to_str()).unwrap_or("thumb"),
            uuid::Uuid::new_v4().simple()
        ));
        let written = (|| -> std::io::Result<()> {
            let mut file = File::create(&temp)?;
            file.write_all(&bytes)?;
            file.flush()?;
            drop(file);
            fs::rename(&temp, &target)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&temp);
            self.write_failures.fetch_add(1, Ordering::Relaxed);
            return false;
        }

        if let Some(old) = old_len {
            state.bytes = state.bytes.saturating_sub(old);
        }
        state.bytes = state.bytes.saturating_add(bytes.len() as u64);
        state.files = state.files.saturating_add(if old_len.is_some() { 0 } else { 1 });
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.evict_locked(&mut state);
        true
    }

    fn ensure_loaded_locked(&self, state: &mut DiskState) {
        if state.loaded {
            return;
        }
        state.loaded = true;
        if let Ok(entries) = walk_cache_files(&self.root) {
            state.files = entries.len() as u64;
            state.bytes = entries.iter().map(|(_, len, _)| *len).sum();
        }
    }

    /// 超出预算时按 mtime 最旧优先删到约 90%。缓存目录损坏不影响返回值。
    fn evict_locked(&self, state: &mut DiskState) {
        if state.bytes <= self.max_bytes {
            return;
        }
        let target = self.max_bytes.saturating_mul(9) / 10;
        let Ok(entries) = walk_cache_files(&self.root) else { return; };
        let mut entries = entries;
        entries.sort_by_key(|(modified, _, _)| *modified);
        for (_, len, path) in entries {
            if state.bytes <= target {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                state.bytes = state.bytes.saturating_sub(len);
                state.files = state.files.saturating_sub(1);
            }
        }
    }

    pub fn stats(&self) -> ThumbDiskStats {
        let state = self.lock();
        ThumbDiskStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
            write_failures: self.write_failures.load(Ordering::Relaxed),
            bytes: state.bytes,
            files: state.files,
        }
    }
}

static GLOBAL: OnceLock<ThumbDiskCache> = OnceLock::new();

/// 由 app 在 dataDir 就绪后调用一次；root = <dataDir>/thumb-cache-v1。
/// 只建立配置，不建目录，也不扫描旧缓存（首次 store 才做，避免卡 UI）。
pub fn init(data_dir: &Path) -> bool {
    let root = data_dir.join("thumb-cache-v1");
    GLOBAL.set(ThumbDiskCache::new(root, DEFAULT_MAX_BYTES)).is_ok()
}

pub fn lookup(key: &IconKey) -> Option<IconBitmap> {
    GLOBAL.get()?.lookup(key)
}

pub fn store(key: &IconKey, bitmap: &IconBitmap) -> bool {
    let Some(cache) = GLOBAL.get() else { return false; };
    cache.store(key, bitmap)
}

pub fn stats() -> ThumbDiskStats {
    GLOBAL.get().map(ThumbDiskCache::stats).unwrap_or_default()
}

fn walk_cache_files(root: &Path) -> std::io::Result<Vec<(SystemTime, u64, PathBuf)>> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue; };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue; };
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((modified, meta.len(), path));
            }
        }
    }
    Ok(out)
}

fn encode(key: &DiskKey, width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if rgba.len() != (width as usize).checked_mul(height as usize)?.checked_mul(4)? {
        return None;
    }
    let path = key.path.as_bytes();
    let mut header = Vec::with_capacity(32 + path.len());
    put_u32(&mut header, u32::try_from(path.len()).ok()?);
    header.extend_from_slice(path);
    header.extend_from_slice(&key.modified.to_le_bytes());
    header.extend_from_slice(&key.size.to_le_bytes());
    put_u32(&mut header, key.pixels);
    put_u32(&mut header, width);
    put_u32(&mut header, height);
    if header.len() > MAX_HEADER || rgba.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut body = Vec::with_capacity(header.len() + rgba.len());
    body.extend_from_slice(&header);
    body.extend_from_slice(rgba);
    let mut out = Vec::with_capacity(FORMAT_OVERHEAD + body.len());
    out.extend_from_slice(MAGIC);
    put_u32(&mut out, header.len() as u32);
    put_u32(&mut out, rgba.len() as u32);
    put_u32(&mut out, crc32(&body));
    out.extend_from_slice(&body);
    Some(out)
}

fn decode(bytes: &[u8], expected: &DiskKey) -> Option<IconBitmap> {
    if bytes.len() < FORMAT_OVERHEAD || &bytes[..8] != MAGIC {
        return None;
    }
    let header_len = read_u32(bytes, 8)? as usize;
    let payload_len = read_u32(bytes, 12)? as usize;
    let crc = read_u32(bytes, 16)?;
    if header_len > MAX_HEADER
        || payload_len > MAX_IMAGE_BYTES
        || bytes.len() != FORMAT_OVERHEAD.checked_add(header_len)?.checked_add(payload_len)?
    {
        return None;
    }
    if crc32(&bytes[FORMAT_OVERHEAD..]) != crc {
        return None;
    }
    let header = &bytes[FORMAT_OVERHEAD..FORMAT_OVERHEAD + header_len];
    let (path, rest) = split_header_path(header)?;
    let (modified, rest) = take_8(rest)?;
    let (size, rest) = take_8(rest)?;
    let pixels = read_u32(rest, 0)?;
    let width = read_u32(rest, 4)?;
    let height = read_u32(rest, 8)?;
    if rest.len() != 12
        || path != expected.path
        || u64::from_le_bytes(modified) != expected.modified
        || u64::from_le_bytes(size) != expected.size
        || pixels != expected.pixels
    {
        return None;
    }
    if width == 0 || height == 0 || width.max(height) > MAX_PIXELS {
        return None;
    }
    if (width as usize).checked_mul(height as usize)?.checked_mul(4)? != payload_len {
        return None;
    }
    let rgba = bytes[FORMAT_OVERHEAD + header_len..].to_vec();
    Some(IconBitmap { width, height, rgba, kind: IconKind::Thumbnail })
}

fn split_header_path(header: &[u8]) -> Option<(&str, &[u8])> {
    let len = read_u32(header, 0)? as usize;
    let end = 4usize.checked_add(len)?;
    let path = std::str::from_utf8(header.get(4..end)?).ok()?;
    Some((path, header.get(end..)?))
}

fn take_8(bytes: &[u8]) -> Option<([u8; 8], &[u8])> {
    let arr: [u8; 8] = bytes.get(..8)?.try_into().ok()?;
    Some((arr, bytes.get(8..)?))
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let arr: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

/// 小表 CRC32（IEEE 0xEDB88320）；只防本地半写/损坏，不是防篡改。
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb_key(modified: u64) -> IconKey {
        IconKey::File {
            variant: IconVariant::Thumb,
            path: "C:\\photo\\a.jpg".into(),
            modified,
            size: 12345,
            pixels: 64,
        }
    }

    fn bitmap() -> IconBitmap {
        IconBitmap { width: 2, height: 2, rgba: vec![1,2,3,4, 5,6,7,8, 9,10,11,12, 13,14,15,16], kind: IconKind::Thumbnail }
    }

    #[test]
    fn roundtrip_and_key_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbDiskCache::new(dir.path().to_path_buf(), 1_000_000);
        let key = thumb_key(100);
        assert!(cache.store(&key, &bitmap()));
        let loaded = cache.lookup(&key).expect("roundtrip");
        assert_eq!(loaded.width, 2);
        assert_eq!(loaded.height, 2);
        assert_eq!(loaded.rgba, bitmap().rgba);
        assert_eq!(loaded.kind, IconKind::Thumbnail);
        let reopened = ThumbDiskCache::new(dir.path().to_path_buf(), 1_000_000);
        assert_eq!(reopened.lookup(&key).expect("reopen").rgba, bitmap().rgba);
        assert!(cache.lookup(&thumb_key(101)).is_none());
        assert_eq!(cache.stats().writes, 1);
        assert_eq!(cache.stats().hits, 1);
        assert!(cache.stats().misses >= 1);
    }

    #[test]
    fn corrupt_file_is_a_miss_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbDiskCache::new(dir.path().to_path_buf(), 1_000_000);
        let key = thumb_key(100);
        assert!(cache.store(&key, &bitmap()));
        let path = cache.path_for(&DiskKey::from_icon_key(&key).unwrap());
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&path, bytes).unwrap();
        assert!(cache.lookup(&key).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn non_thumbnail_and_oversize_are_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbDiskCache::new(dir.path().to_path_buf(), 1_000_000);
        let key = thumb_key(100);
        let mut icon = bitmap();
        icon.kind = IconKind::Icon;
        assert!(!cache.store(&key, &icon));
        let big = IconBitmap { width: 600, height: 1, rgba: vec![0; 600 * 4], kind: IconKind::Thumbnail };
        assert!(!cache.store(&key, &big));
        assert_eq!(cache.stats().files, 0);
    }

    #[test]
    fn eviction_respects_budget_and_empty_lru() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbDiskCache::new(dir.path().to_path_buf(), 300);
        for index in 0..6u64 {
            assert!(cache.store(&thumb_key(100 + index), &bitmap()), "store {index}");
        }
        let stats = cache.stats();
        assert!(stats.files < 6, "必须已淘汰掉旧文件: {stats:?}");
        assert!(stats.bytes <= 300, "硬预算不能被突破: {stats:?}");
        assert!(stats.bytes <= 270, "应淘汰到 90% 目标以下: {stats:?}");
        assert_eq!(stats.writes, 6);
    }
}
