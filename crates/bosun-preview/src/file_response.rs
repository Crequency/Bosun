use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::fs::FileExt,
    sync::{Arc, Mutex},
};
// 返回值直接交给 WebView2（windows 0.62）消费，所以 IStream 也走 windows-legacy。
use windows_legacy::{
    core::{implement, Ref, Result, HRESULT},
    Win32::{
        Foundation::{
            E_NOTIMPL, E_POINTER, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, STG_E_READFAULT,
            S_FALSE, S_OK,
        },
        System::Com::{
            IAgileObject, IAgileObject_Impl, ISequentialStream_Impl, IStream, IStream_Impl,
            LOCKTYPE, STATFLAG, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR,
            STREAM_SEEK_END, STREAM_SEEK_SET,
        },
    },
};

/// An HTTP response sees only this slice of the open file. WebView2 reads
/// response streams off the UI thread and may clone them for separate cursors.
#[implement(IStream, IAgileObject)]
struct FileResponse {
    file: Arc<Mutex<File>>,
    start: u64,
    length: u64,
    position: Mutex<u64>,
}

pub(crate) fn file_response(file: File, start: u64, length: u64) -> IStream {
    FileResponse {
        file: Arc::new(Mutex::new(file)),
        start,
        length,
        position: Mutex::new(0),
    }
    .into()
}

impl FileResponse {
    fn read(&self, buffer: &mut [u8]) -> Result<usize> {
        let mut position = self.position.lock().map_err(|_| STG_E_READFAULT)?;
        let count = self
            .length
            .saturating_sub(*position)
            .min(buffer.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        // seek_read also moves the underlying handle on Windows. Serialize
        // access so COM clones can keep independent logical positions.
        let file = self.file.lock().map_err(|_| STG_E_READFAULT)?;
        let mut read = 0;
        while read < count {
            match file.seek_read(
                &mut buffer[read..count],
                self.start + *position + read as u64,
            ) {
                Ok(0) => break,
                Ok(bytes) => read += bytes,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(STG_E_ACCESSDENIED.into());
                }
                Err(_) => return Err(STG_E_READFAULT.into()),
            }
        }
        *position += read as u64;
        Ok(read)
    }
}

impl IAgileObject_Impl for FileResponse_Impl {}

impl ISequentialStream_Impl for FileResponse_Impl {
    fn Read(&self, buffer: *mut c_void, count: u32, read: *mut u32) -> HRESULT {
        if !read.is_null() {
            unsafe { read.write(0) };
        }
        if count == 0 {
            return S_OK;
        }
        if buffer.is_null() {
            return E_POINTER;
        }
        let buffer = unsafe {
            // COM may pass uninitialized storage. Initialize it before exposing
            // it through Rust's Read-compatible byte slice.
            let buffer = buffer.cast::<u8>();
            buffer.write_bytes(0, count as usize);
            std::slice::from_raw_parts_mut(buffer, count as usize)
        };
        match self.read(buffer) {
            Ok(bytes) => {
                if !read.is_null() {
                    unsafe { read.write(bytes as u32) };
                }
                if bytes == count as usize {
                    S_OK
                } else {
                    S_FALSE
                }
            }
            Err(error) => error.code(),
        }
    }

    fn Write(&self, _: *const c_void, _: u32, written: *mut u32) -> HRESULT {
        if !written.is_null() {
            unsafe { written.write(0) };
        }
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FileResponse_Impl {
    fn Seek(&self, offset: i64, origin: STREAM_SEEK, result: *mut u64) -> Result<()> {
        let mut position = self.position.lock().map_err(|_| STG_E_READFAULT)?;
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *position,
            STREAM_SEEK_END => self.length,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *position = base
            .checked_add_signed(offset)
            .ok_or(STG_E_INVALIDFUNCTION)?;
        if !result.is_null() {
            unsafe { result.write(*position) };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(
        &self,
        target: Ref<'_, IStream>,
        count: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> Result<()> {
        let target = target.ok()?;
        let mut total_read = 0;
        let mut total_written = 0;
        let mut buffer = [0; 16 * 1024];
        let result = (|| {
            while total_read < count {
                let limit = (count - total_read).min(buffer.len() as u64) as usize;
                let bytes = self.read(&mut buffer[..limit])?;
                if bytes == 0 {
                    break;
                }
                total_read += bytes as u64;
                let mut copied = 0;
                let result = unsafe {
                    target.Write(buffer.as_ptr().cast(), bytes as u32, Some(&mut copied))
                };
                total_written += u64::from(copied);
                result.ok()?;
                if copied != bytes as u32 {
                    return Err(STG_E_ACCESSDENIED.into());
                }
            }
            Ok(())
        })();
        if !read.is_null() {
            unsafe { read.write(total_read) };
        }
        if !written.is_null() {
            unsafe { written.write(total_written) };
        }
        result
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, result: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if result.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            result.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.length,
                ..STATSTG::default()
            });
        }
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Ok(FileResponse {
            file: self.file.clone(),
            start: self.start,
            length: self.length,
            position: Mutex::new(*self.position.lock().map_err(|_| STG_E_READFAULT)?),
        }
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_stream_stops_at_its_boundary_and_clones_its_cursor() {
        let file = tempfile::tempfile().unwrap();
        use std::io::Write;
        (&file).write_all(b"0123456789").unwrap();
        let stream = file_response(file, 3, 4);
        let mut bytes = [0u8; 8];
        let mut count = 0;
        unsafe {
            stream.Seek(1, STREAM_SEEK_SET, None).unwrap();
            let cloned = stream.Clone().unwrap();
            assert_eq!(
                stream.Read(bytes.as_mut_ptr().cast(), 8, Some(&mut count)),
                S_FALSE
            );
            assert_eq!(&bytes[..count as usize], b"456");
            cloned
                .Read(bytes.as_mut_ptr().cast(), 1, Some(&mut count))
                .ok()
                .unwrap();
            assert_eq!(&bytes[..count as usize], b"4");
            cloned.Seek(-1, STREAM_SEEK_END, None).unwrap();
            cloned
                .Read(bytes.as_mut_ptr().cast(), 1, Some(&mut count))
                .ok()
                .unwrap();
            assert_eq!(&bytes[..count as usize], b"6");
        }
    }
}
