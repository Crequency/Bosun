//! Windows ships libarchive with bsdtar. Resolve its read API at runtime so
//! older systems can still use the native codecs. No archive_extract_* calls:
//! all output paths and file creation remain under the Rust staging policy.
use super::*;
use libloading::os::windows::{Library, LOAD_LIBRARY_SEARCH_SYSTEM32};
use std::{
    ffi::{c_char, c_void, CStr},
    os::windows::ffi::OsStrExt,
    ptr,
};

type Handle = *mut c_void;
type Status = unsafe extern "C" fn(Handle) -> i32;
type Flag = unsafe extern "C" fn(Handle) -> *const u16;

struct Decoder {
    raw: Handle,
    free: Status,
    data: unsafe extern "C" fn(Handle, *mut c_void, usize) -> isize,
    error: unsafe extern "C" fn(Handle) -> *const c_char,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.raw);
        }
    }
}

impl Decoder {
    fn error(&self) -> io::Error {
        unsafe {
            let text = (self.error)(self.raw);
            if text.is_null() {
                return io::Error::other("系统归档解码失败");
            }
            io::Error::other(CStr::from_ptr(text).to_string_lossy().into_owned())
        }
    }
}

impl Read for Decoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { (self.data)(self.raw, buf.as_mut_ptr().cast(), buf.len()) };
        usize::try_from(n).map_err(|_| self.error())
    }
}

pub(super) fn walk(
    path: &Path,
    format: Format,
    job: &Job,
    mut visit: impl FnMut(Entry, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let filename: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // The library outlives the decoder and its function pointers. Header memory
    // belongs to the decoder until next_header; copy names before reading data.
    unsafe {
        let lib = Library::load_with_flags("archiveint.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)
            .context("系统缺少 archiveint.dll，无法读取该格式")?;
        let new = lib.get::<unsafe extern "C" fn() -> Handle>(b"archive_read_new")?;
        let open = lib.get::<unsafe extern "C" fn(Handle, *const u16, usize) -> i32>(
            b"archive_read_open_filename_w",
        )?;
        let next = lib
            .get::<unsafe extern "C" fn(Handle, *mut Handle) -> i32>(b"archive_read_next_header")?;
        let name = lib.get::<Flag>(b"archive_entry_pathname_w")?;
        let hardlink = lib.get::<Flag>(b"archive_entry_hardlink_w")?;
        let symlink = lib.get::<Flag>(b"archive_entry_symlink_w")?;
        let kind = lib.get::<unsafe extern "C" fn(Handle) -> u16>(b"archive_entry_filetype")?;
        let size = lib.get::<unsafe extern "C" fn(Handle) -> i64>(b"archive_entry_size")?;
        let encrypted = lib.get::<Status>(b"archive_entry_is_encrypted")?;
        let mut reader = Decoder {
            free: *lib.get(b"archive_read_free")?,
            data: *lib.get(b"archive_read_data")?,
            error: *lib.get(b"archive_error_string")?,
            raw: new(),
        };
        ensure!(!reader.raw.is_null(), "无法初始化系统归档组件");
        let handlers: &[&str] = match format.label() {
            "RAR" => &["format_rar", "format_rar5"],
            "CAB" => &["format_cab"],
            "ISO" => &["format_iso9660"],
            "LHA" => &["format_lha"],
            "AR" => &["format_ar"],
            "XAR" => &["format_xar"],
            "CPIO" => &[
                "format_cpio",
                "filter_rpm",
                "filter_gzip",
                "filter_bzip2",
                "filter_xz",
                "filter_zstd",
            ],
            "TAR.Z" => &["format_tar", "filter_compress"],
            "WARC" => &["format_warc"],
            _ => anyhow::bail!("未知归档格式"),
        };
        for handler in handlers {
            let symbol = format!("archive_read_support_{handler}");
            let enable = lib.get::<Status>(symbol.as_bytes())?;
            ensure!(enable(reader.raw) == 0, "当前系统不支持 {handler}");
        }
        if open(reader.raw, filename.as_ptr(), 65536) != 0 {
            return Err(reader.error().into());
        }
        let mut total = 0;
        for index in 0.. {
            job.check()?;
            let mut header = ptr::null_mut();
            match next(reader.raw, &mut header) {
                1 => break,
                0 if !header.is_null() => (),
                _ => return Err(reader.error().into()),
            }
            ensure!(index < MAX_ENTRIES, "系统归档条目过多");
            let raw = name(header);
            ensure!(!raw.is_null(), "无法读取归档文件名");
            let mut len = 0;
            while *raw.add(len) != 0 {
                len += 1;
                ensure!(len <= 32768, "文件名过长");
            }
            let path = String::from_utf16(std::slice::from_raw_parts(raw, len))?.replace('\\', "/");
            let ty = kind(header);
            let directory = ty == 0o040000;
            let path = path.trim_start_matches("./");
            if directory && (path.is_empty() || path == ".") {
                continue;
            }
            ensure!(encrypted(header) == 0, "系统组件不支持此格式的加密条目");
            let size = u64::try_from(size(header))?;
            ensure!(size <= MAX_BYTES - total, "归档展开大小超过 64 GiB");
            total += size;
            let link = (!directory && ty != 0o100000)
                || !hardlink(header).is_null()
                || !symlink(header).is_null();
            visit(
                Entry {
                    name: path.into(),
                    size,
                    directory,
                    link,
                    encrypted: false,
                    compressed: 0,
                    method: "—".into(),
                },
                &mut reader,
            )?;
        }
    }
    Ok(())
}
