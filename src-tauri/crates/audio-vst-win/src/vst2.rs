//! VST 2.4 C ABI host, lock-free real-time runner, and native Win32 HWND editor wrapper.

use std::ffi::{c_void, CStr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use audio_dsp::{BLOCK_FRAMES, SAMPLE_RATE};
use libloading::{Library, Symbol};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetMessageW, KillTimer, PostMessageW, RegisterClassW, SetTimer, ShowWindow, TranslateMessage,
    CW_USEDEFAULT, MSG, SW_SHOW, WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

use crate::{sanitize_vst_sample, VstHostError, VstParamInfo, MAX_EXPOSED_VST_PARAMS};

const KVST_MAGIC: i32 = 0x5673_7450; // "VstP"
const PARAM_QUEUE_CAPACITY: usize = 256;

// Host -> Plugin opcodes
const EFF_OPEN: i32 = 0;
const EFF_CLOSE: i32 = 1;
const EFF_GET_PARAM_LABEL: i32 = 6;
const EFF_GET_PARAM_DISPLAY: i32 = 7;
const EFF_GET_PARAM_NAME: i32 = 8;
const EFF_SET_SAMPLE_RATE: i32 = 10;
const EFF_SET_BLOCK_SIZE: i32 = 11;
const EFF_MAINS_CHANGED: i32 = 12;
const EFF_EDIT_GET_RECT: i32 = 13;
const EFF_EDIT_OPEN: i32 = 14;
const EFF_EDIT_CLOSE: i32 = 15;
const EFF_EDIT_IDLE: i32 = 19;
const EFF_GET_EFFECT_NAME: i32 = 45;
const EFF_START_PROCESS: i32 = 71;
const EFF_STOP_PROCESS: i32 = 72;

// Plugin -> Host opcodes
const AUDIO_MASTER_VERSION: i32 = 1;
const AUDIO_MASTER_CURRENT_ID: i32 = 2;
const AUDIO_MASTER_IDLE: i32 = 3;
const AUDIO_MASTER_GET_SAMPLE_RATE: i32 = 16;
const AUDIO_MASTER_GET_BLOCK_SIZE: i32 = 17;
const AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL: i32 = 23;
const AUDIO_MASTER_CAN_DO: i32 = 37;

const EFF_FLAGS_HAS_EDITOR: i32 = 1 << 0;
const EFF_FLAGS_CAN_REPLACING: i32 = 1 << 4;

type AudioMasterCallback = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

type VstPluginMainFn = unsafe extern "C" fn(audio_master: AudioMasterCallback) -> *mut AEffect;

#[repr(C)]
struct ERect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

#[repr(C)]
#[allow(non_snake_case)]
pub(crate) struct AEffect {
    magic: i32,
    dispatcher: Option<
        unsafe extern "C" fn(
            effect: *mut AEffect,
            opcode: i32,
            index: i32,
            value: isize,
            ptr: *mut c_void,
            opt: f32,
        ) -> isize,
    >,
    process: Option<
        unsafe extern "C" fn(
            effect: *mut AEffect,
            inputs: *mut *mut f32,
            outputs: *mut *mut f32,
            sample_frames: i32,
        ),
    >,
    set_parameter: Option<unsafe extern "C" fn(effect: *mut AEffect, index: i32, parameter: f32)>,
    get_parameter: Option<unsafe extern "C" fn(effect: *mut AEffect, index: i32) -> f32>,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    resvd1: isize,
    resvd2: isize,
    initial_delay: i32,
    real_qualities: i32,
    off_qualities: i32,
    io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: Option<
        unsafe extern "C" fn(
            effect: *mut AEffect,
            inputs: *mut *mut f32,
            outputs: *mut *mut f32,
            sample_frames: i32,
        ),
    >,
    process_double_replacing: Option<
        unsafe extern "C" fn(
            effect: *mut AEffect,
            inputs: *mut *mut f64,
            outputs: *mut *mut f64,
            sample_frames: i32,
        ),
    >,
    future: [u8; 56],
}

unsafe extern "C" fn host_audio_master_callback(
    _effect: *mut AEffect,
    opcode: i32,
    _index: i32,
    _value: isize,
    ptr: *mut c_void,
    _opt: f32,
) -> isize {
    match opcode {
        AUDIO_MASTER_VERSION => 2400,
        AUDIO_MASTER_CURRENT_ID | AUDIO_MASTER_IDLE => 0,
        AUDIO_MASTER_GET_SAMPLE_RATE => SAMPLE_RATE as isize,
        AUDIO_MASTER_GET_BLOCK_SIZE => BLOCK_FRAMES as isize,
        AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL => 2,
        AUDIO_MASTER_CAN_DO => {
            if ptr.is_null() {
                return 0;
            }
            // SAFETY: VST2 `audioMasterCanDo` passes a NUL-terminated ASCII string in `ptr`.
            let cstr = unsafe { CStr::from_ptr(ptr.cast()) };
            match cstr.to_str().unwrap_or("") {
                "supplyIdle" | "sendVstEvents" | "sizeWindow" | "reportConnectionChanges" => 1,
                _ => 0,
            }
        }
        _ => 0,
    }
}

unsafe fn dispatch(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize {
    // SAFETY: Caller guarantees `effect` is a valid live VST2 `AEffect` pointer.
    let Some(func) = (unsafe { (*effect).dispatcher }) else {
        return 0;
    };
    unsafe { func(effect, opcode, index, value, ptr, opt) }
}

unsafe fn query_effect_string(effect: *mut AEffect, opcode: i32, index: i32) -> String {
    let mut buf = [0_u8; 64];
    // SAFETY: `buf` provides a writable 64-byte scratch buffer per VST 2.4 spec.
    unsafe { dispatch(effect, opcode, index, 0, buf.as_mut_ptr().cast(), 0.0) };
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..len]).trim().to_string()
}

/// Real-time audio-thread VST2 processor (zero allocations during `process_interleaved`).
pub struct Vst2AudioRunner {
    effect_ptr: usize,
    bypass: Arc<AtomicBool>,
    param_rx: HeapCons<(u32, f32)>,
    in_l: [f32; BLOCK_FRAMES],
    in_r: [f32; BLOCK_FRAMES],
    out_l: [f32; BLOCK_FRAMES],
    out_r: [f32; BLOCK_FRAMES],
}

impl Vst2AudioRunner {
    /// Processes interleaved stereo samples through VST2 `processReplacing` with zero allocations.
    pub fn process_interleaved(&mut self, stereo: &mut [f32]) {
        // Apply pending parameter edits even when bypassed so state tracks UI changes cleanly.
        let effect = self.effect_ptr as *mut AEffect;
        let mut drained = 0_usize;
        while drained < 64 {
            let Some((id, val)) = self.param_rx.try_pop() else {
                break;
            };
            // SAFETY: `effect` remains live until `Vst2AudioRunner` is retired back to STA teardown.
            if let Some(set_fn) = unsafe { (*effect).set_parameter } {
                unsafe { set_fn(effect, id as i32, val.clamp(0.0, 1.0)) };
            }
            drained += 1;
        }

        if self.bypass.load(Ordering::Relaxed) {
            return;
        }

        let frames = (stereo.len() / 2).min(BLOCK_FRAMES);
        if frames == 0 {
            return;
        }

        for f in 0..frames {
            self.in_l[f] = stereo[f * 2];
            self.in_r[f] = stereo[f * 2 + 1];
            self.out_l[f] = 0.0;
            self.out_r[f] = 0.0;
        }

        // SAFETY: `effect` is live, buffers outlive the C call, and numInputs/numOutputs were validated.
        let num_in = unsafe { (*effect).num_inputs }.max(0) as usize;
        let num_out = unsafe { (*effect).num_outputs }.max(0) as usize;
        if num_in < 1 || num_out < 1 {
            return;
        }

        let mut in_ptrs: [*mut f32; 8] = [self.in_l.as_mut_ptr(); 8];
        if num_in >= 2 {
            in_ptrs[1] = self.in_r.as_mut_ptr();
        }
        let mut out_ptrs: [*mut f32; 8] = [self.out_l.as_mut_ptr(); 8];
        if num_out >= 2 {
            out_ptrs[1] = self.out_r.as_mut_ptr();
        }

        // SAFETY: `process_replacing` takes `[in_ch][frames]` and writes `[out_ch][frames]`.
        if let Some(proc_fn) = unsafe { (*effect).process_replacing } {
            unsafe { proc_fn(effect, in_ptrs.as_mut_ptr(), out_ptrs.as_mut_ptr(), frames as i32) };
            for f in 0..frames {
                stereo[f * 2] = sanitize_vst_sample(self.out_l[f]);
                stereo[f * 2 + 1] = if num_out >= 2 {
                    sanitize_vst_sample(self.out_r[f])
                } else {
                    stereo[f * 2]
                };
            }
        }
    }
}

/// Control-plane handle owned strictly by the single VST STA manager thread.
pub(crate) struct Vst2ControlHandle {
    _library: Option<Library>,
    effect_ptr: usize,
    name: String,
    has_native_gui: bool,
    bypass: Arc<AtomicBool>,
    param_tx: HeapProd<(u32, f32)>,
    params: Vec<VstParamInfo>,
    gui_open: Arc<AtomicBool>,
    editor_hwnd: isize,
    editor_thread: Option<JoinHandle<()>>,
}

impl Vst2ControlHandle {
    /// Loads a x64 VST 2.4 DLL from `path`, initializes at 48 kHz / 480 frames, and splits into `(runner, handle)`.
    pub(crate) fn load(
        path: &Path,
        bypassed: bool,
        saved_params: &[(u32, f32)],
    ) -> Result<(Vst2AudioRunner, Self), VstHostError> {
        if !path.is_file() {
            return Err(VstHostError::NotFound(path.display().to_string()));
        }

        // SAFETY: Loads a validated x64 VST2 DLL on our dedicated STA thread.
        let library = unsafe { Library::new(path) }
            .map_err(|e| VstHostError::LoadFailed(format!("failed to load VST2 DLL: {e}")))?;

        // SAFETY: Lookup standard VST 2.4 entry point (`VSTPluginMain` or legacy `main`).
        let entry: Symbol<'_, VstPluginMainFn> = unsafe {
            library
                .get(b"VSTPluginMain\0")
                .or_else(|_| library.get(b"main\0"))
        }
        .map_err(|e| VstHostError::LoadFailed(format!("missing VSTPluginMain export: {e}")))?;

        // SAFETY: Invokes plugin factory entry point with our valid `host_audio_master_callback`.
        let effect = unsafe { entry(host_audio_master_callback) };
        if effect.is_null() {
            return Err(VstHostError::LoadFailed(
                "VSTPluginMain returned null AEffect pointer".to_string(),
            ));
        }

        // SAFETY: Null-checked above; verifies VST2 magic tag.
        let magic = unsafe { (*effect).magic };
        if magic != KVST_MAGIC {
            return Err(VstHostError::LoadFailed(format!(
                "invalid VST2 magic header: {magic:#x}"
            )));
        }

        // SAFETY: Checks plugin flags & io counts before opening audio processing.
        let flags = unsafe { (*effect).flags };
        if (flags & EFF_FLAGS_CAN_REPLACING) == 0 {
            return Err(VstHostError::LoadFailed(
                "VST2 plugin does not support processReplacing".to_string(),
            ));
        }

        // SAFETY: Standard VST2 initialization sequence on owner thread.
        unsafe {
            dispatch(effect, EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
            dispatch(effect, EFF_SET_SAMPLE_RATE, 0, 0, std::ptr::null_mut(), SAMPLE_RATE as f32);
            dispatch(
                effect,
                EFF_SET_BLOCK_SIZE,
                0,
                BLOCK_FRAMES as isize,
                std::ptr::null_mut(),
                0.0,
            );
            dispatch(effect, EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
            dispatch(effect, EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        }

        for &(id, val) in saved_params {
            // SAFETY: `effect` is open; restores persisted normalized parameter values before RT starts.
            if let Some(set_fn) = unsafe { (*effect).set_parameter } {
                unsafe { set_fn(effect, id as i32, val.clamp(0.0, 1.0)) };
            }
        }

        // SAFETY: Query plugin metadata & initial parameter snapshot.
        let raw_name = unsafe { query_effect_string(effect, EFF_GET_EFFECT_NAME, 0) };
        let name = if raw_name.is_empty() {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("VST2 Plugin")
                .to_string()
        } else {
            raw_name
        };

        // SAFETY: `num_params` is reported by the live `AEffect`.
        let num_params = (unsafe { (*effect).num_params }).clamp(0, MAX_EXPOSED_VST_PARAMS as i32) as usize;
        let mut params = Vec::with_capacity(num_params);
        for idx in 0..num_params {
            // SAFETY: `idx < num_params`.
            let val = unsafe {
                (*effect)
                    .get_parameter
                    .map_or(0.0, |get_fn| get_fn(effect, idx as i32))
            }
            .clamp(0.0, 1.0);
            let pname = unsafe { query_effect_string(effect, EFF_GET_PARAM_NAME, idx as i32) };
            let units = unsafe { query_effect_string(effect, EFF_GET_PARAM_LABEL, idx as i32) };
            let display = unsafe { query_effect_string(effect, EFF_GET_PARAM_DISPLAY, idx as i32) };
            params.push(VstParamInfo {
                id: idx as u32,
                name: if pname.is_empty() {
                    format!("PARAM {}", idx + 1)
                } else {
                    pname
                },
                units: units.clone(),
                value: val,
                default_value: val,
                display_value: if display.is_empty() {
                    format!("{val:.2}")
                } else if units.is_empty() {
                    display
                } else {
                    format!("{display} {units}")
                },
                step_count: 0,
            });
        }

        let bypass_arc = Arc::new(AtomicBool::new(bypassed));
        let (param_tx, param_rx) = HeapRb::<(u32, f32)>::new(PARAM_QUEUE_CAPACITY).split();
        let effect_ptr = effect as usize;

        let runner = Vst2AudioRunner {
            effect_ptr,
            bypass: Arc::clone(&bypass_arc),
            param_rx,
            in_l: [0.0; BLOCK_FRAMES],
            in_r: [0.0; BLOCK_FRAMES],
            out_l: [0.0; BLOCK_FRAMES],
            out_r: [0.0; BLOCK_FRAMES],
        };

        let handle = Self {
            _library: Some(library),
            effect_ptr,
            name,
            has_native_gui: (flags & EFF_FLAGS_HAS_EDITOR) != 0,
            bypass: bypass_arc,
            param_tx,
            params,
            gui_open: Arc::new(AtomicBool::new(false)),
            editor_hwnd: 0,
            editor_thread: None,
        };

        Ok((runner, handle))
    }

    pub(crate) fn set_bypass(&self, bypassed: bool) {
        self.bypass.store(bypassed, Ordering::Relaxed);
    }

    pub(crate) fn set_parameter(&mut self, id: u32, value: f32) -> Result<String, VstHostError> {
        let clamped = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let _ = self.param_tx.try_push((id, clamped));

        let effect = self.effect_ptr as *mut AEffect;
        // SAFETY: Queries updated parameter formatting from live effect after queuing change.
        let display = unsafe { query_effect_string(effect, EFF_GET_PARAM_DISPLAY, id as i32) };
        if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
            p.value = clamped;
            p.display_value = if display.is_empty() {
                format!("{clamped:.2}")
            } else if p.units.is_empty() {
                display.clone()
            } else {
                format!("{display} {}", p.units)
            };
            return Ok(p.display_value.clone());
        }
        Ok(format!("{clamped:.2}"))
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn params(&self) -> &[VstParamInfo] {
        &self.params
    }

    pub(crate) fn has_native_gui(&self) -> bool {
        self.has_native_gui
    }

    pub(crate) fn is_gui_open(&self) -> bool {
        self.gui_open.load(Ordering::Relaxed)
    }

    pub(crate) fn open_editor(&mut self) -> Result<(), VstHostError> {
        if !self.has_native_gui {
            return Err(VstHostError::OperationFailed(
                "plugin does not expose a native VST2 editor window".to_string(),
            ));
        }
        if self.is_gui_open() {
            return Ok(());
        }
        self.close_editor();

        let effect_ptr = self.effect_ptr;
        let gui_open = Arc::clone(&self.gui_open);
        let title = self.name.clone();
        let (hwnd_tx, hwnd_rx) = std::sync::mpsc::sync_channel::<Result<isize, String>>(1);

        let handle = thread::Builder::new()
            .name("lunamix-vst2-gui".to_string())
            .spawn(move || {
                run_vst2_editor_window(effect_ptr, &title, gui_open, hwnd_tx);
            })
            .map_err(|e| VstHostError::OperationFailed(format!("failed to spawn VST2 GUI thread: {e}")))?;

        match hwnd_rx.recv() {
            Ok(Ok(hwnd)) => {
                self.editor_hwnd = hwnd;
                self.editor_thread = Some(handle);
                Ok(())
            }
            Ok(Err(msg)) => {
                let _ = handle.join();
                Err(VstHostError::OperationFailed(msg))
            }
            Err(_) => {
                let _ = handle.join();
                Err(VstHostError::OperationFailed(
                    "VST2 editor thread exited before window creation".to_string(),
                ))
            }
        }
    }

    pub(crate) fn close_editor(&mut self) {
        if self.editor_hwnd != 0 {
            let hwnd = HWND(self.editor_hwnd as *mut c_void);
            // SAFETY: Posts `WM_CLOSE` to the Win32 window created by our editor thread.
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.editor_thread.take() {
            let _ = handle.join();
        }
        self.editor_hwnd = 0;
        self.gui_open.store(false, Ordering::Relaxed);
    }

    pub(crate) fn teardown(&mut self, runner: Vst2AudioRunner) {
        self.close_editor();
        drop(runner);
        let effect = self.effect_ptr as *mut AEffect;
        if !effect.is_null() {
            // SAFETY: Audio thread no longer holds `Vst2AudioRunner`; safely shuts down plugin on owner thread.
            unsafe {
                dispatch(effect, EFF_STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
                dispatch(effect, EFF_MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
                dispatch(effect, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            }
            self.effect_ptr = 0;
        }
        self._library.take();
    }
}

unsafe extern "system" fn vst2_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            let effect_ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ) as *mut AEffect;
            if !effect_ptr.is_null() {
                dispatch(effect_ptr, EFF_EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = KillTimer(Some(hwnd), 1);
            let effect_ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ) as *mut AEffect;
            if !effect_ptr.is_null() {
                dispatch(effect_ptr, EFF_EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
                windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    0,
                );
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run_vst2_editor_window(
    effect_ptr: usize,
    title: &str,
    gui_open: Arc<AtomicBool>,
    hwnd_tx: std::sync::mpsc::SyncSender<Result<isize, String>>,
) {
    let effect = effect_ptr as *mut AEffect;
    if effect.is_null() {
        let _ = hwnd_tx.send(Err("null AEffect pointer".to_string()));
        return;
    }

    let class_name = w!("LunamixVst2EditorWnd");
    // SAFETY: Standard Win32 window class registration for this module.
    let hinstance = unsafe { GetModuleHandleW(None) }.ok();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(vst2_wnd_proc),
        hInstance: hinstance.unwrap_or_default().into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let mut erects: *mut ERect = std::ptr::null_mut();
    // SAFETY: Queries preferred editor dimensions if provided by the VST2 plugin.
    unsafe {
        dispatch(
            effect,
            EFF_EDIT_GET_RECT,
            0,
            0,
            (&mut erects as *mut *mut ERect).cast(),
            0.0,
        );
    }
    let (client_w, client_h) = if !erects.is_null() {
        // SAFETY: `erects` points to plugin-owned `ERect`.
        let r = unsafe { &*erects };
        let w = (r.right - r.left).max(320) as i32;
        let h = (r.bottom - r.top).max(240) as i32;
        (w, h)
    } else {
        (640, 400)
    };

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    // SAFETY: Calculates outer frame size matching client dimensions.
    unsafe {
        let _ = AdjustWindowRectEx(&mut rect, style, false, Default::default());
    }

    let title_utf16: Vec<u16> = format!("{title} — VST2\0").encode_utf16().collect();
    // SAFETY: Creates top-level host window owned by this GUI message-loop thread.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            windows::core::PCWSTR(title_utf16.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            hinstance.map(Into::into),
            None,
        )
    }) else {
        let _ = hwnd_tx.send(Err("CreateWindowExW failed for VST2 editor".to_string()));
        return;
    };

    // SAFETY: Stores `effect` pointer cleanly in `GWLP_USERDATA` for `WM_TIMER` & `WM_CLOSE` teardown.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            effect_ptr as isize,
        );
        dispatch(effect, EFF_EDIT_OPEN, 0, 0, hwnd.0, 0.0);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetTimer(Some(hwnd), 1, 33, None);
    }

    gui_open.store(true, Ordering::Relaxed);
    let _ = hwnd_tx.send(Ok(hwnd.0 as isize));

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message pump until `WM_DESTROY` calls `PostQuitMessage(0)`.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    gui_open.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_dsp::BLOCK_SAMPLES;
    use std::sync::atomic::AtomicU32;

    struct MockGainState {
        gain_bits: AtomicU32,
    }

    unsafe extern "C" fn mock_dispatch(
        _effect: *mut AEffect,
        _opcode: i32,
        _index: i32,
        _value: isize,
        _ptr: *mut c_void,
        _opt: f32,
    ) -> isize {
        0
    }

    unsafe extern "C" fn mock_set_param(effect: *mut AEffect, index: i32, value: f32) {
        if index == 0 {
            let state = &*((*effect).user as *const MockGainState);
            state.gain_bits.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    unsafe extern "C" fn mock_get_param(effect: *mut AEffect, index: i32) -> f32 {
        if index == 0 {
            let state = &*((*effect).user as *const MockGainState);
            f32::from_bits(state.gain_bits.load(Ordering::Relaxed))
        } else {
            0.0
        }
    }

    unsafe extern "C" fn mock_process_replacing(
        effect: *mut AEffect,
        inputs: *mut *mut f32,
        outputs: *mut *mut f32,
        sample_frames: i32,
    ) {
        let state = &*((*effect).user as *const MockGainState);
        let gain = f32::from_bits(state.gain_bits.load(Ordering::Relaxed));
        let in_l = std::slice::from_raw_parts(*inputs, sample_frames as usize);
        let in_r = std::slice::from_raw_parts(*inputs.add(1), sample_frames as usize);
        let out_l = std::slice::from_raw_parts_mut(*outputs, sample_frames as usize);
        let out_r = std::slice::from_raw_parts_mut(*outputs.add(1), sample_frames as usize);
        for i in 0..sample_frames as usize {
            out_l[i] = in_l[i] * gain;
            out_r[i] = in_r[i] * gain;
        }
    }

    #[test]
    fn mock_vst2_runner_processes_audio_updates_params_and_bypasses() {
        let state = Box::new(MockGainState {
            gain_bits: AtomicU32::new(0.5_f32.to_bits()),
        });
        let state_ptr = Box::into_raw(state);
        let mut effect = Box::new(AEffect {
            magic: KVST_MAGIC,
            dispatcher: Some(mock_dispatch),
            process: None,
            set_parameter: Some(mock_set_param),
            get_parameter: Some(mock_get_param),
            num_programs: 1,
            num_params: 1,
            num_inputs: 2,
            num_outputs: 2,
            flags: EFF_FLAGS_CAN_REPLACING,
            resvd1: 0,
            resvd2: 0,
            initial_delay: 0,
            real_qualities: 0,
            off_qualities: 0,
            io_ratio: 1.0,
            object: std::ptr::null_mut(),
            user: state_ptr.cast(),
            unique_id: 1,
            version: 2400,
            process_replacing: Some(mock_process_replacing),
            process_double_replacing: None,
            future: [0; 56],
        });
        let effect_ptr = (&mut *effect as *mut AEffect) as usize;
        let bypass = Arc::new(AtomicBool::new(false));
        let (mut tx, rx) = HeapRb::<(u32, f32)>::new(16).split();

        let mut runner = Vst2AudioRunner {
            effect_ptr,
            bypass: Arc::clone(&bypass),
            param_rx: rx,
            in_l: [0.0; BLOCK_FRAMES],
            in_r: [0.0; BLOCK_FRAMES],
            out_l: [0.0; BLOCK_FRAMES],
            out_r: [0.0; BLOCK_FRAMES],
        };

        let mut buf = [0.8_f32; BLOCK_SAMPLES];
        runner.process_interleaved(&mut buf);
        assert!((buf[0] - 0.4).abs() < 1e-5);

        // Lock-free param push changes gain to 0.25 without mutex.
        let _ = tx.try_push((0, 0.25));
        let mut buf2 = [0.8_f32; BLOCK_SAMPLES];
        runner.process_interleaved(&mut buf2);
        assert!((buf2[0] - 0.2).abs() < 1e-5);

        // Bypass passes dry signal untouched.
        bypass.store(true, Ordering::Relaxed);
        let mut buf3 = [0.8_f32; BLOCK_SAMPLES];
        runner.process_interleaved(&mut buf3);
        assert!((buf3[0] - 0.8).abs() < 1e-5);

        drop(runner);
        drop(effect);
        // SAFETY: Reclaim `MockGainState` allocated for test.
        unsafe { drop(Box::from_raw(state_ptr)) };
    }
}
