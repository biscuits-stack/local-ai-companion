use std::path::PathBuf;

/// Opens a native OS folder-selection dialog with the given window title.
/// Returns `Some(PathBuf)` when the user selects a folder, or `None` if cancelled.
pub fn pick_folder(title: &str) -> Option<PathBuf> {
    pick_folder_impl(title)
}

#[cfg(windows)]
fn pick_folder_impl(title: &str) -> Option<PathBuf> {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::null_mut;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct IShellItem {
        lp_vtbl: *const IShellItemVtbl,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IShellItemVtbl {
        query_interface: unsafe extern "system" fn(*mut IShellItem, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut IShellItem) -> u32,
        release: unsafe extern "system" fn(*mut IShellItem) -> u32,
        bind_to_handler: unsafe extern "system" fn(
            *mut IShellItem,
            *mut c_void,
            *const Guid,
            *const Guid,
            *mut *mut c_void,
        ) -> i32,
        get_parent: unsafe extern "system" fn(*mut IShellItem, *mut *mut IShellItem) -> i32,
        get_display_name: unsafe extern "system" fn(*mut IShellItem, u32, *mut *mut u16) -> i32,
    }

    #[repr(C)]
    struct IFileOpenDialog {
        lp_vtbl: *const IFileDialogVtbl,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IFileDialogVtbl {
        query_interface:
            unsafe extern "system" fn(*mut IFileOpenDialog, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut IFileOpenDialog) -> u32,
        release: unsafe extern "system" fn(*mut IFileOpenDialog) -> u32,
        show: unsafe extern "system" fn(*mut IFileOpenDialog, *mut c_void) -> i32,
        set_file_types: unsafe extern "system" fn(*mut IFileOpenDialog, u32, *const c_void) -> i32,
        set_file_type_index: unsafe extern "system" fn(*mut IFileOpenDialog, u32) -> i32,
        get_file_type_index: unsafe extern "system" fn(*mut IFileOpenDialog, *mut u32) -> i32,
        advise: unsafe extern "system" fn(*mut IFileOpenDialog, *mut c_void, *mut u32) -> i32,
        unadvise: unsafe extern "system" fn(*mut IFileOpenDialog, u32) -> i32,
        set_options: unsafe extern "system" fn(*mut IFileOpenDialog, u32) -> i32,
        get_options: unsafe extern "system" fn(*mut IFileOpenDialog, *mut u32) -> i32,
        set_default_folder: unsafe extern "system" fn(*mut IFileOpenDialog, *mut IShellItem) -> i32,
        set_folder: unsafe extern "system" fn(*mut IFileOpenDialog, *mut IShellItem) -> i32,
        get_folder: unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut IShellItem) -> i32,
        get_current_selection:
            unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut IShellItem) -> i32,
        set_file_name: unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> i32,
        get_file_name: unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut u16) -> i32,
        set_title: unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> i32,
        set_ok_button_label: unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> i32,
        set_file_name_label: unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> i32,
        get_result: unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut IShellItem) -> i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
        fn CoUninitialize();
    }

    const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };
    const IID_IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };

    const COINIT_APARTMENTTHREADED_DISABLE_OLE1DDE: u32 = 0x2 | 0x4;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const FOS_PICKFOLDERS: u32 = 0x20;
    const FOS_FORCEFILESYSTEM: u32 = 0x40;
    const FOS_PATHMUSTEXIST: u32 = 0x800;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    let title_wide: Vec<u16> = std::ffi::OsStr::new(title)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let co_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED_DISABLE_OLE1DDE);
        let should_uninit = co_hr == 0 || co_hr == 1;

        let mut dialog_ptr: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut dialog_ptr,
        );
        if hr < 0 || dialog_ptr.is_null() {
            if should_uninit {
                CoUninitialize();
            }
            return None;
        }

        let dialog = dialog_ptr as *mut IFileOpenDialog;
        let vtbl = &*(*dialog).lp_vtbl;

        let mut options: u32 = 0;
        if (vtbl.get_options)(dialog, &mut options) >= 0 {
            let _ = (vtbl.set_options)(
                dialog,
                options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
            );
        }
        let _ = (vtbl.set_title)(dialog, title_wide.as_ptr());

        let show_hr = (vtbl.show)(dialog, null_mut());
        let mut selected: Option<PathBuf> = None;

        if show_hr >= 0 {
            let mut item: *mut IShellItem = null_mut();
            if (vtbl.get_result)(dialog, &mut item) >= 0 && !item.is_null() {
                let item_vtbl = &*(*item).lp_vtbl;
                let mut wide_path: *mut u16 = null_mut();
                if (item_vtbl.get_display_name)(item, SIGDN_FILESYSPATH, &mut wide_path) >= 0
                    && !wide_path.is_null()
                {
                    let mut len = 0usize;
                    while *wide_path.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(wide_path, len);
                    selected = Some(PathBuf::from(OsString::from_wide(slice)));
                    CoTaskMemFree(wide_path as *mut c_void);
                }
                (item_vtbl.release)(item);
            }
        }

        (vtbl.release)(dialog);
        if should_uninit {
            CoUninitialize();
        }
        selected
    }
}

#[cfg(not(windows))]
fn pick_folder_impl(title: &str) -> Option<PathBuf> {
    use std::process::Command;

    #[cfg(target_os = "macos")]
    {
        let escaped = title.replace('"', "\\\"");
        let script = format!("POSIX path of (choose folder with prompt \"{escaped}\")");
        let out = Command::new("osascript").args(["-e", &script]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path_str.is_empty() {
            None
        } else {
            Some(PathBuf::from(path_str))
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let out = Command::new("zenity")
            .args(["--file-selection", "--directory", "--title", title])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path_str.is_empty() {
            None
        } else {
            Some(PathBuf::from(path_str))
        }
    }
}
