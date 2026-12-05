#![warn(clippy::all)]

pub mod commands;
pub mod config;
pub mod state;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use audio_backend_win::hotplug::HotplugWatcher;
use audio_backend_win::DeviceHotplugEvent;
use audio_dsp::{EQ_SPECTRUM_BINS, MAX_CHANNELS};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent, WebviewWindowBuilder};

use crate::state::{
    AudioEngineState, SharedEngineAtomics, MONITOR_MASTER_METER_IDX, STREAM_MASTER_METER_IDX,
};

const TELEMETRY_INTERVAL_MS: u64 = 16;
const TELEMETRY_IDLE_MS: u64 = 120;
static WINDOW_OPENING: AtomicBool = AtomicBool::new(false);

struct WindowOpeningGuard;

impl Drop for WindowOpeningGuard {
    fn drop(&mut self) {
        WINDOW_OPENING.store(false, Ordering::Release);
    }
}

/// Runs the Lunamix Tauri v2 desktop application.
///
/// # Panics
/// Panics if the Tauri application fails to initialize or run.
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let engine = AudioEngineState::new();
            let atomics = Arc::clone(&engine.atomics);
            app.manage(engine);

            setup_system_tray(app)?;

            let telemetry_handle = app.handle().clone();
            spawn_telemetry_emitter(telemetry_handle, Arc::clone(&atomics));

            let watcher_handle = app.handle().clone();
            spawn_session_watcher(watcher_handle, atomics);

            let hotplug_handle = app.handle().clone();
            spawn_hotplug_relay(hotplug_handle);

            let start_minimized = std::env::args().any(|arg| arg.eq_ignore_ascii_case("--minimized"));
            if !start_minimized {
                create_main_window(app.handle());
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                let engine = window.app_handle().state::<AudioEngineState>();
                let _ = engine.set_eq_inspect_channel(None);
                engine.set_mic_fx_inspect(false);
                let _ = engine.save_current_profile();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_initial_state,
            commands::get_audio_sessions,
            commands::get_input_devices,
            commands::assign_app_to_channel,
            commands::set_channel_auto_game,
            commands::assign_mic_to_channel,
            commands::select_profile,
            commands::save_profile_state,
            commands::set_mic_dsp,
            commands::set_master_limiter,
            commands::set_channel_link,
            commands::add_channel,
            commands::remove_channel,
            commands::rename_channel,
            commands::set_channel_gain,
            commands::set_channel_mute,
            commands::set_channel_solo,
            commands::set_master_gain,
            commands::set_master_mute,
            commands::get_output_devices,
            commands::set_output_device,
            commands::set_channel_eq,
            commands::set_eq_inspect_channel,
            commands::save_custom_eq_preset,
            commands::delete_custom_eq_preset,
            commands::get_auto_start,
            commands::set_auto_start,
            commands::set_mic_voice_fx,
            commands::set_mic_fx_inspect,
            commands::set_channel_ducking,
            commands::get_vst_scan_paths,
            commands::add_vst_scan_path,
            commands::remove_vst_scan_path,
            commands::scan_vst_plugins,
            commands::load_vst_plugin,
            commands::pick_and_load_vst_plugin,
            commands::remove_vst_plugin,
            commands::move_vst_plugin,
            commands::set_vst_bypass,
            commands::set_vst_parameter,
            commands::open_vst_editor,
            commands::close_vst_editor,
        ])
        .build(tauri::generate_context!())
        .expect("error while building lunamix tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                // Keep Rust audio engine alive in System Tray after WebView2 window is destroyed.
                api.prevent_exit();
            } else {
                let _ = app_handle.state::<AudioEngineState>().save_current_profile();
            }
        }
    });
}

fn setup_system_tray(app: &tauri::App) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "OPEN LUNAMIX", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "QUIT LUNAMIX", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("lunamix-tray")
        .tooltip("LUNAMIX — Audio Router")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                restore_main_window(tray.app_handle());
            }
        })
        .on_menu_event(|app_handle, event| match event.id().as_ref() {
            "open" => restore_main_window(app_handle),
            "quit" => {
                let _ = app_handle.state::<AudioEngineState>().save_current_profile();
                app_handle.exit(0);
            }
            _ => {}
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    Ok(())
}

fn create_main_window(app_handle: &tauri::AppHandle) {
    if let Some(existing) = app_handle.get_webview_window("main") {
        let _ = existing.unminimize();
        let _ = existing.show();
        let _ = existing.set_focus();
        return;
    }
    if let Some(mut cfg) = app_handle.config().app.windows.first().cloned() {
        cfg.visible = true;
        if let Ok(builder) = WebviewWindowBuilder::from_config(app_handle, &cfg) {
            if let Ok(window) = builder.build() {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    }
}

fn restore_main_window(app_handle: &tauri::AppHandle) {
    if let Some(window) = app_handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    if WINDOW_OPENING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let handle = app_handle.clone();
    if thread::Builder::new()
        .name("lunamix-open-window".to_string())
        .spawn(move || {
            let _guard = WindowOpeningGuard;
            create_main_window(&handle);
        })
        .is_err()
    {
        WINDOW_OPENING.store(false, Ordering::Release);
    }
}

fn spawn_telemetry_emitter(app_handle: tauri::AppHandle, atomics: Arc<SharedEngineAtomics>) {
    let _ = thread::Builder::new()
        .name("lunamix-telemetry".to_string())
        .spawn(move || {
            let mut batch: Vec<[f32; 4]> = Vec::with_capacity(MAX_CHANNELS + 2);
            let mut spectrum_batch: Vec<f32> = Vec::with_capacity(EQ_SPECTRUM_BINS);
            let interval = Duration::from_millis(TELEMETRY_INTERVAL_MS);
            let idle_interval = Duration::from_millis(TELEMETRY_IDLE_MS);

            while atomics.running.load(Ordering::Acquire) {
                if app_handle.webview_windows().is_empty() {
                    thread::sleep(idle_interval);
                    continue;
                }
                batch.clear();

                for idx in 0..MAX_CHANNELS {
                    let slot = &atomics.meters[idx];
                    batch.push([
                        idx as f32,
                        slot.peak_l.load(Ordering::Relaxed),
                        slot.peak_r.load(Ordering::Relaxed),
                        if slot.is_clipping.load(Ordering::Relaxed) {
                            1.0
                        } else {
                            0.0
                        },
                    ]);
                }

                for idx in [MONITOR_MASTER_METER_IDX, STREAM_MASTER_METER_IDX] {
                    let slot = &atomics.meters[idx];
                    batch.push([
                        idx as f32,
                        slot.peak_l.load(Ordering::Relaxed),
                        slot.peak_r.load(Ordering::Relaxed),
                        if slot.is_clipping.load(Ordering::Relaxed) {
                            1.0
                        } else {
                            0.0
                        },
                    ]);
                }

                let _ = app_handle.emit("meter-update", &batch);
                if atomics.eq_inspect_slot.load(Ordering::Relaxed) >= 0 {
                    spectrum_batch.clear();
                    for bin in &atomics.eq_spectrum {
                        spectrum_batch.push(bin.load(Ordering::Relaxed));
                    }
                    let _ = app_handle.emit("eq-spectrum", &spectrum_batch);
                }
                if atomics.mic_fx_inspect.load(Ordering::Relaxed) {
                    let payload = [
                        atomics.mic_comp_gr_db.load(Ordering::Relaxed),
                        atomics.mic_rnnoise_vad.load(Ordering::Relaxed),
                    ];
                    let _ = app_handle.emit("mic-fx-telemetry", payload);
                }
                thread::sleep(interval);
            }
        });
}

fn spawn_hotplug_relay(app_handle: tauri::AppHandle) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<DeviceHotplugEvent>(16);
    if let Ok(watcher) = HotplugWatcher::start(tx) {
        let _ = thread::Builder::new()
            .name("lunamix-hotplug-relay".to_string())
            .spawn(move || {
                let _keep_alive = watcher;
                let debounce = Duration::from_millis(250);
                while rx.recv().is_ok() {
                    while rx.recv_timeout(debounce).is_ok() {}
                    let engine_changed = app_handle.state::<AudioEngineState>().handle_hotplug_event();
                    let _ = app_handle.emit("devices-changed", ());
                    if engine_changed {
                        let _ = app_handle.emit("state-changed", ());
                    }
                }
            });
    }
}

fn spawn_session_watcher(app_handle: tauri::AppHandle, atomics: Arc<SharedEngineAtomics>) {
    let _ = thread::Builder::new()
        .name("lunamix-session-watcher".to_string())
        .spawn(move || {
            while atomics.running.load(Ordering::Acquire) {
                for _ in 0..10 {
                    if !atomics.running.load(Ordering::Acquire) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                if app_handle.state::<AudioEngineState>().reconcile_app_sessions() {
                    let _ = app_handle.emit("state-changed", ());
                }
            }
        });
}
