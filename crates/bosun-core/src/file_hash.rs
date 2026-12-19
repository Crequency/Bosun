//! 文件哈希：一次读取、流式喂给多种算法。
//!
//! 这里只有“对一个文件算一种哈希”这种纯同步函数；并发/进度/取消由 UI 层编排。
//! SHA-1/256/384/512 走 ring（x86_64 上带 SHA-NI 等汇编加速），CRC32 走 crc32fast，
//! XXH3 走 xxhash-rust 的流式实现；MD5 仅为兼容校验保留。

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use md5::{Digest, Md5};
use xxhash_rust::xxh3::Xxh3;

pub const HASH_CHUNK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Xxh3_64,
    Crc32,
}

impl HashAlgorithm {
    pub const ALL: [Self; 7] = [
        Self::Md5,
        Self::Sha1,
        Self::Sha256,
        Self::Sha384,
        Self::Sha512,
        Self::Xxh3_64,
        Self::Crc32,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
            Self::Xxh3_64 => "XXH3-64",
            Self::Crc32 => "CRC32",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
            Self::Xxh3_64 => "xxh3-64",
            Self::Crc32 => "crc32",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Md5 => 0,
            Self::Sha1 => 1,
            Self::Sha256 => 2,
            Self::Sha384 => 3,
            Self::Sha512 => 4,
            Self::Xxh3_64 => 5,
            Self::Crc32 => 6,
        }
    }

    /// SHA-1/2 与 CRC32 在当前 Windows x86_64 构建上会走硬件/汇编加速路径。
    pub const fn accelerated(self) -> bool {
        matches!(
            self,
            Self::Sha1 | Self::Sha256 | Self::Sha384 | Self::Sha512 | Self::Crc32 | Self::Xxh3_64
        )
    }

    fn new_hasher(self) -> Hasher {
        match self {
            Self::Md5 => Hasher::Md5(Md5::new()),
            Self::Sha1 => Hasher::Ring(ring::digest::Context::new(
                &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
            )),
            Self::Sha256 => Hasher::Ring(ring::digest::Context::new(&ring::digest::SHA256)),
            Self::Sha384 => Hasher::Ring(ring::digest::Context::new(&ring::digest::SHA384)),
            Self::Sha512 => Hasher::Ring(ring::digest::Context::new(&ring::digest::SHA512)),
            Self::Xxh3_64 => Hasher::Xxh3(Xxh3::new()),
            Self::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
        }
    }
}

enum Hasher {
    Md5(Md5),
    Ring(ring::digest::Context),
    Xxh3(Xxh3),
    Crc32(crc32fast::Hasher),
}

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(hasher) => hasher.update(bytes),
            Self::Ring(hasher) => hasher.update(bytes),
            Self::Xxh3(hasher) => hasher.update(bytes),
            Self::Crc32(hasher) => hasher.update(bytes),
        }
    }

    fn finish(self) -> String {
        match self {
            Self::Md5(hasher) => hex(&hasher.finalize()),
            Self::Ring(hasher) => hex(hasher.finish().as_ref()),
            Self::Xxh3(hasher) => format!("{:016x}", hasher.digest()),
            Self::Crc32(hasher) => format!("{:08x}", hasher.finalize()),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

/// 计算一个文件的指定哈希；cancel 在每个 1 MiB 块之间检查。
pub fn hash_file_cancellable(
    path: &Path,
    algorithm: HashAlgorithm,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|error| format!("无法打开文件 {}：{error}", path.display()))?;
    let mut hasher = algorithm.new_hasher();
    let mut buffer = vec![0u8; HASH_CHUNK_SIZE];
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err("哈希计算已取消".into());
        }
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish())
}

/// 计算一个文件的指定哈希（不可取消版本）。
pub fn hash_file(path: &Path, algorithm: HashAlgorithm) -> Result<String, String> {
    hash_file_cancellable(path, algorithm, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("bosun-hash-{}-{name}.tmp", std::process::id()));
        let mut file = File::create(&path).unwrap();
        file.write_all(bytes).unwrap();
        let _ = file.sync_all();
        path
    }

    #[test]
    fn abc_known_digests() {
        let path = temp_file("abc", b"abc");
        let expected = [
            (HashAlgorithm::Md5, "900150983cd24fb0d6963f7d28e17f72"),
            (HashAlgorithm::Sha1, "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                HashAlgorithm::Sha256,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                HashAlgorithm::Sha384,
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
            ),
            (
                HashAlgorithm::Sha512,
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
            (HashAlgorithm::Crc32, "352441c2"),
        ];
        for (algorithm, digest) in expected {
            assert_eq!(
                hash_file(&path, algorithm).unwrap(),
                digest,
                "{algorithm:?}"
            );
        }
        let xxh3 = hash_file(&path, HashAlgorithm::Xxh3_64).unwrap();
        assert_eq!(xxh3, format!("{:016x}", xxhash_rust::xxh3::xxh3_64(b"abc")));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn cancellation_stops_between_chunks() {
        let path = temp_file("cancel", &vec![0u8; HASH_CHUNK_SIZE * 2 + 17]);
        let cancel = AtomicBool::new(true);
        let error = hash_file_cancellable(&path, HashAlgorithm::Sha256, Some(&cancel)).unwrap_err();
        assert!(error.contains("取消"));
        std::fs::remove_file(path).unwrap();
    }
}
