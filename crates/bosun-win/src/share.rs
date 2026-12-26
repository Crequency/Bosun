//! Windows 桌面分享面板。只有点分享后才向 WinRT 请求文件，网络路径也不阻塞菜单。
use std::cell::RefCell;
use windows::{
    ApplicationModel::DataTransfer::{DataRequest, DataRequestedEventArgs, DataTransferManager},
    Foundation::TypedEventHandler,
    Storage::{IStorageItem, StorageFile, StorageFolder},
    Win32::{
        Foundation::HWND,
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        UI::Shell::IDataTransferManagerInterop,
    },
    core::{HSTRING, Interface, Result, factory},
};
use windows_collections::IIterable;

thread_local! {
    static SUBSCRIPTION: RefCell<Option<(DataTransferManager, i64)>> = const { RefCell::new(None) };
}

fn populate(request: &DataRequest, paths: &[String]) -> Result<()> {
    let data = request.Data()?;
    data.Properties()?
        .SetTitle(&HSTRING::from(format!("分享 {} 项", paths.len())))?;
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let name = HSTRING::from(path.as_str());
        let item: IStorageItem = if std::path::Path::new(path).is_dir() {
            StorageFolder::GetFolderFromPathAsync(&name)?
                .join()?
                .cast()?
        } else {
            StorageFile::GetFileFromPathAsync(&name)?.join()?.cast()?
        };
        items.push(Some(item));
    }
    data.SetStorageItemsReadOnly(&IIterable::<IStorageItem>::from_marshaled(items)?)
}

pub fn show(raw: isize, paths: Vec<String>) -> Result<()> {
    let hwnd = HWND(raw as *mut _);
    let interop: IDataTransferManagerInterop = factory::<DataTransferManager, _>()?;
    let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd)? };
    if let Some((previous, token)) = SUBSCRIPTION.take() {
        previous.RemoveDataRequested(token)?;
    }
    let token = manager.DataRequested(&TypedEventHandler::<
        DataTransferManager,
        DataRequestedEventArgs,
    >::new(move |_, args| {
        let request = args.ok()?.Request()?;
        let deferral = request.GetDeferral()?;
        let paths = paths.clone();
        std::thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                if let Err(err) = populate(&request, &paths) {
                    let _ = request
                        .FailWithDisplayText(&HSTRING::from(format!("无法分享所选项目：{err}")));
                }
                let _ = deferral.Complete();
                drop((request, deferral));
                unsafe { RoUninitialize() };
            } else {
                let _ = request.FailWithDisplayText(&HSTRING::from("无法初始化分享服务"));
                let _ = deferral.Complete();
            }
        });
        Ok(())
    }))?;
    if let Err(err) = unsafe { interop.ShowShareUIForWindow(hwnd) } {
        let _ = manager.RemoveDataRequested(token);
        return Err(err);
    }
    SUBSCRIPTION.set(Some((manager, token)));
    Ok(())
}
