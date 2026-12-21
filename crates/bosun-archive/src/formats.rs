use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compression {
    Store,
    Deflate,
    Lzma2,
    Lzma,
    Bzip2,
    Zstd,
    Ppmd,
    Lz4,
    Brotli,
}

impl Compression {
    pub fn label(self) -> &'static str {
        match self {
            Self::Store => "仅存储",
            Self::Deflate => "Deflate",
            Self::Lzma2 => "LZMA2",
            Self::Lzma => "LZMA",
            Self::Bzip2 => "BZip2",
            Self::Zstd => "Zstandard",
            Self::Ppmd => "PPMd",
            Self::Lz4 => "LZ4",
            Self::Brotli => "Brotli",
        }
    }

    pub fn has_level(self) -> bool {
        !matches!(self, Self::Store | Self::Lz4)
    }
}

use Compression::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Zip,
    SevenZip,
    Tar(Compression),
    Stream(Compression),
    System(&'static str),
}

// Longer compound suffixes must win before their single-stream counterparts.
const FORMATS: &[(Format, &str, &[&str])] = &[
    (Format::Zip, "ZIP", &["zip"]),
    (Format::SevenZip, "7z", &["7z"]),
    (Format::Tar(Store), "TAR", &["tar", "ova"]),
    (
        Format::Tar(Deflate),
        "TAR.GZ",
        &["tar.gz", "tgz", "tar.gzip"],
    ),
    (Format::Tar(Bzip2), "TAR.BZ2", &["tar.bz2", "tbz2", "tbz"]),
    (Format::Tar(Lzma2), "TAR.XZ", &["tar.xz", "txz"]),
    (
        Format::Tar(Zstd),
        "TAR.ZST",
        &["tar.zst", "tzst", "tar.zstd"],
    ),
    (Format::Tar(Lz4), "TAR.LZ4", &["tar.lz4"]),
    (Format::Tar(Lzma), "TAR.LZMA", &["tar.lzma", "tlz"]),
    (Format::Tar(Brotli), "TAR.BR", &["tar.br"]),
    (Format::Stream(Deflate), "GZip", &["gz", "gzip"]),
    (Format::Stream(Bzip2), "BZip2", &["bz2", "bzip2"]),
    (Format::Stream(Lzma2), "XZ", &["xz"]),
    (Format::Stream(Zstd), "Zstandard", &["zst", "zstd"]),
    (Format::Stream(Lz4), "LZ4", &["lz4"]),
    (Format::Stream(Lzma), "LZMA", &["lzma"]),
    (Format::Stream(Brotli), "Brotli", &["br"]),
];

impl Format {
    pub fn writable() -> impl Iterator<Item = Self> {
        FORMATS.iter().map(|&(format, _, _)| format)
    }

    pub fn label(self) -> &'static str {
        if let Self::System(label) = self {
            return label;
        }
        FORMATS
            .iter()
            .find(|row| row.0 == self)
            .map_or("未知", |row| row.1)
    }

    pub fn extension(self) -> &'static str {
        FORMATS
            .iter()
            .find(|row| row.0 == self)
            .map_or("", |row| row.2[0])
    }

    pub fn methods(self) -> &'static [Compression] {
        match self {
            Self::Zip => &[Deflate, Bzip2, Zstd, Lzma2, Ppmd, Store],
            Self::SevenZip => &[Lzma2, Lzma, Deflate, Bzip2, Ppmd, Zstd, Lz4, Brotli, Store],
            Self::Tar(_) => &[Store, Deflate, Bzip2, Lzma2, Zstd, Lz4, Lzma, Brotli],
            Self::Stream(_) => &[Deflate, Bzip2, Lzma2, Zstd, Lz4, Lzma, Brotli],
            Self::System(_) => &[],
        }
    }

    pub fn default_method(self) -> Compression {
        match self {
            Self::Tar(method) | Self::Stream(method) => method,
            Self::SevenZip => Lzma2,
            Self::Zip => Deflate,
            Self::System(_) => Store,
        }
    }

    pub fn supports_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip)
    }

    pub fn can_encrypt(self, method: Compression) -> bool {
        // sevenz-rust2 0.28 fails to decode encrypted Brotli streams on readback.
        self.supports_password() && self.methods().contains(&method) && method != Brotli
    }

    pub fn method_label(self, method: Compression) -> &'static str {
        if self == Self::Zip && method == Lzma2 {
            "XZ (LZMA2)"
        } else {
            method.label()
        }
    }

    pub fn output_format(path: &Path) -> Option<Self> {
        let (format, _) = Self::suffix(path)?;
        if path.extension()?.eq_ignore_ascii_case("ova") {
            return None;
        }
        Some(format)
    }

    fn suffix(path: &Path) -> Option<(Self, usize)> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        FORMATS.iter().find_map(|&(format, _, suffixes)| {
            suffixes.iter().find_map(|suffix| {
                name.strip_suffix(suffix)?
                    .ends_with('.')
                    .then_some((format, suffix.len() + 1))
            })
        })
    }

    pub fn stem(path: &Path) -> PathBuf {
        if let Some((_, len)) = Self::suffix(path) {
            if let Some(name) = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| s.len() > len)
            {
                return path.with_file_name(&name[..name.len() - len]);
            }
        }
        path.with_extension("")
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        if let Some((format, _)) = Self::suffix(path) {
            return Some(format);
        }
        Some(
            match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "zipx" | "jar" | "war" | "ear" | "apk" | "apks" | "aab" | "xpi" | "epub"
                | "ipa" | "nupkg" | "vsix" | "whl" | "appx" | "msix" | "cbz" => Self::Zip,
                "cb7" => Self::SevenZip,
                "rar" | "cbr" => Self::System("RAR"),
                "cab" => Self::System("CAB"),
                "iso" => Self::System("ISO"),
                "ar" | "a" | "deb" | "udeb" => Self::System("AR"),
                "cpio" | "rpm" => Self::System("CPIO"),
                "xar" | "pkg" => Self::System("XAR"),
                "lha" | "lzh" => Self::System("LHA"),
                "taz" => Self::System("TAR.Z"),
                "z" if path
                    .file_stem()?
                    .to_str()?
                    .to_ascii_lowercase()
                    .ends_with(".tar") =>
                {
                    Self::System("TAR.Z")
                }
                "warc" => Self::System("WARC"),
                _ => return None,
            },
        )
    }
}
