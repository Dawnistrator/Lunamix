//! Native Windows `IFileOpenDialog` pickers for custom VST folders and plugin binaries.

use std::thread;

use windows::core::{w, PWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};

struct ComStaGuard(bool);

impl ComStaGuard {
    fn init() -> Self {
        // SAFETY: Initializes single-threaded COM apartment for the modal file dialog thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with `CoInitializeEx` above on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Opens a native Windows folder picker dialog for adding custom VST search directories.
#[must_use]
pub fn pick_vst_folder_dialog() -> Option<String> {
    run_dialog(true)
}

/// Opens a native Windows file picker filtered to `.vst3` and `.dll` VST plugins.
#[must_use]
pub fn pick_vst_file_dialog() -> Option<String> {
    run_dialog(false)
}

fn run_dialog(folders_only: bool) -> Option<String> {
    let handle = thread::Builder::new()
        .name("lunamix-file-dialog".to_string())
        .spawn(move || {
            let _com = ComStaGuard::init();
            // SAFETY: Standard Win32 `IFileOpenDialog` instantiation on an STA thread.
            let dialog: IFileOpenDialog =
                unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) }.ok()?;

            // SAFETY: `dialog` is a valid initialized `IFileOpenDialog`.
            let opts = unsafe { dialog.GetOptions() }.ok()?;
            if folders_only {
                unsafe {
                    let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
                    let _ = dialog.SetTitle(w!("Select VST2 / VST3 Plugin Folder"));
                }
            } else {
                let filters = [COMDLG_FILTERSPEC {
                    pszName: w!("VST Plugins (*.vst3; *.dll)"),
                    pszSpec: w!("*.vst3;*.dll"),
                }];
                unsafe {
                    let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
                    let _ = dialog.SetFileTypes(&filters);
                    let _ = dialog.SetTitle(w!("Load VST2 / VST3 Plugin File"));
                }
            }

            // SAFETY: Modal dialog run cleanly on its dedicated STA thread.
            unsafe { dialog.Show(None) }.ok()?;
            let item = unsafe { dialog.GetResult() }.ok()?;
            let pwstr: PWSTR = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
            let path = unsafe { pwstr.to_string() }.ok();
            // SAFETY: `GetDisplayName` allocates string memory via `CoTaskMemAlloc`.
            unsafe { CoTaskMemFree(Some(pwstr.as_ptr().cast())) };
            path
        })
        .ok()?;

    handle.join().ok().flatten()
}
