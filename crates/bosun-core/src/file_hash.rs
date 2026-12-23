//! 文件哈希：一次读取、流式喂给多种算法。
//!
//! 这里只有“对一个文件算一种哈希”这种纯同步函数；并发/进度/取消由 UI 层编排。
//! SHA-1/256/384/512 走 ring（x86_64 上带 SHA-NI 等汇编加速），CRC32 走 crc32fast，
//! XXH3 走 xxhash-rust 的流式实现；SM3 与 CRC-8/16 为自带流式实现，MD5 仅为兼容校验保留。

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
    Sm3,
    Xxh3_64,
    Crc8,
    Crc16,
    Crc32,
}

impl HashAlgorithm {
    pub const ALL: [Self; 10] = [
        Self::Md5,
        Self::Sha1,
        Self::Sha256,
        Self::Sha384,
        Self::Sha512,
        Self::Sm3,
        Self::Xxh3_64,
        Self::Crc8,
        Self::Crc16,
        Self::Crc32,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
            Self::Sm3 => "SM3",
            Self::Xxh3_64 => "XXH3-64",
            Self::Crc8 => "CRC-8",
            Self::Crc16 => "CRC-16",
            Self::Crc32 => "CRC-32",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
            Self::Sm3 => "sm3",
            Self::Xxh3_64 => "xxh3-64",
            Self::Crc8 => "crc8",
            Self::Crc16 => "crc16",
            Self::Crc32 => "crc-32",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Md5 => 0,
            Self::Sha1 => 1,
            Self::Sha256 => 2,
            Self::Sha384 => 3,
            Self::Sha512 => 4,
            Self::Sm3 => 5,
            Self::Xxh3_64 => 6,
            Self::Crc8 => 7,
            Self::Crc16 => 8,
            Self::Crc32 => 9,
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
            Self::Sm3 => Hasher::Sm3(Sm3::new()),
            Self::Xxh3_64 => Hasher::Xxh3(Xxh3::new()),
            Self::Crc8 => Hasher::Crc8(Crc8::new()),
            Self::Crc16 => Hasher::Crc16(Crc16::new()),
            Self::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
        }
    }
}

enum Hasher {
    Md5(Md5),
    Ring(ring::digest::Context),
    Sm3(Sm3),
    Xxh3(Xxh3),
    Crc8(Crc8),
    Crc16(Crc16),
    Crc32(crc32fast::Hasher),
}

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(hasher) => hasher.update(bytes),
            Self::Ring(hasher) => hasher.update(bytes),
            Self::Sm3(hasher) => hasher.update(bytes),
            Self::Xxh3(hasher) => hasher.update(bytes),
            Self::Crc8(hasher) => hasher.update(bytes),
            Self::Crc16(hasher) => hasher.update(bytes),
            Self::Crc32(hasher) => hasher.update(bytes),
        }
    }

    fn finish(self) -> String {
        match self {
            Self::Md5(hasher) => hex(&hasher.finalize()),
            Self::Ring(hasher) => hex(hasher.finish().as_ref()),
            Self::Sm3(hasher) => hex(&hasher.finish()),
            Self::Xxh3(hasher) => format!("{:016x}", hasher.digest()),
            Self::Crc8(hasher) => format!("{:02x}", hasher.finish()),
            Self::Crc16(hasher) => format!("{:04x}", hasher.finish()),
            Self::Crc32(hasher) => format!("{:08x}", hasher.finalize()),
        }
    }
}

struct Sm3 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length: u64,
}

impl Sm3 {
    fn new() -> Self {
        Self {
            state: [
                0x7380_166f,
                0x4914_b2b9,
                0x1724_42d7,
                0xda8a_0600,
                0xa96f_30bc,
                0x1631_38aa,
                0xe38d_ee4d,
                0xb0fb_0e4e,
            ],
            buffer: [0; 64],
            buffered: 0,
            length: 0,
        }
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(bytes.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&bytes[..take]);
            self.buffered += take;
            bytes = &bytes[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while bytes.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&bytes[..64]);
            self.compress(&block);
            bytes = &bytes[64..];
        }
        if !bytes.is_empty() {
            self.buffer[..bytes.len()].copy_from_slice(bytes);
            self.buffered = bytes.len();
        }
    }

    fn finish(mut self) -> [u8; 32] {
        let bits = self.length.wrapping_mul(8);
        self.buffer[self.buffered] = 0x80;
        self.buffered += 1;
        if self.buffered > 56 {
            self.buffer[self.buffered..].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffered = 0;
        }
        self.buffer[self.buffered..56].fill(0);
        self.buffer[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);
        let mut output = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            output[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        output
    }

    fn compress(&mut self, block: &[u8]) {
        let mut w = [0u32; 68];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..68 {
            w[index] = sm3_p1(w[index - 16] ^ w[index - 9] ^ w[index - 3].rotate_left(15))
                ^ w[index - 13].rotate_left(7)
                ^ w[index - 6];
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for index in 0..64 {
            let t: u32 = if index < 16 { 0x79cc_4519 } else { 0x7a87_9d8a };
            let ss1 = a
                .rotate_left(12)
                .wrapping_add(e)
                .wrapping_add(t.rotate_left((index % 32) as u32))
                .rotate_left(7);
            let ss2 = ss1 ^ a.rotate_left(12);
            let ff = if index < 16 {
                a ^ b ^ c
            } else {
                (a & b) | (a & c) | (b & c)
            };
            let gg = if index < 16 {
                e ^ f ^ g
            } else {
                (e & f) | (!e & g)
            };
            let tt1 = ff
                .wrapping_add(d)
                .wrapping_add(ss2)
                .wrapping_add(w[index] ^ w[index + 4]);
            let tt2 = gg.wrapping_add(h).wrapping_add(ss1).wrapping_add(w[index]);
            d = c;
            c = b.rotate_left(9);
            b = a;
            a = tt1;
            h = g;
            g = f.rotate_left(19);
            f = e;
            e = sm3_p0(tt2);
        }
        self.state[0] ^= a;
        self.state[1] ^= b;
        self.state[2] ^= c;
        self.state[3] ^= d;
        self.state[4] ^= e;
        self.state[5] ^= f;
        self.state[6] ^= g;
        self.state[7] ^= h;
    }
}

fn sm3_p0(value: u32) -> u32 {
    value ^ value.rotate_left(9) ^ value.rotate_left(17)
}

fn sm3_p1(value: u32) -> u32 {
    value ^ value.rotate_left(15) ^ value.rotate_left(23)
}

struct Crc8 {
    value: u8,
}

impl Crc8 {
    fn new() -> Self {
        Self { value: 0 }
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.value ^= byte;
            for _ in 0..8 {
                self.value = if self.value & 0x80 != 0 {
                    (self.value << 1) ^ 0x07
                } else {
                    self.value << 1
                };
            }
        }
    }

    fn finish(self) -> u8 {
        self.value
    }
}

struct Crc16 {
    value: u16,
}

impl Crc16 {
    fn new() -> Self {
        Self { value: 0 }
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.value ^= u16::from(byte) << 8;
            for _ in 0..8 {
                self.value = if self.value & 0x8000 != 0 {
                    (self.value << 1) ^ 0x1021
                } else {
                    self.value << 1
                };
            }
        }
    }

    fn finish(self) -> u16 {
        self.value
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
            (
                HashAlgorithm::Sm3,
                "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0",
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
    fn crc_family_check_values() {
        let path = temp_file("crc-check", b"123456789");
        assert_eq!(hash_file(&path, HashAlgorithm::Crc8).unwrap(), "f4");
        assert_eq!(hash_file(&path, HashAlgorithm::Crc16).unwrap(), "31c3");
        assert_eq!(hash_file(&path, HashAlgorithm::Crc32).unwrap(), "cbf43926");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn sm3_empty_vector() {
        let path = temp_file("sm3-empty", b"");
        assert_eq!(
            hash_file(&path, HashAlgorithm::Sm3).unwrap(),
            "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b"
        );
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
