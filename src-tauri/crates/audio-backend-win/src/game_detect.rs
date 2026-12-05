//! Safe Win32 heuristic detector for active Windows games (zero process memory injection).

use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::path::Path;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible,
};
use windows_core::BOOL;

use crate::capture::{is_process_alive, query_process_image_path};
use crate::AudioSessionInfo;

/// Minimum confidence score required to treat an audio session as an active game.
pub const GAME_SCORE_THRESHOLD: i32 = 45;

/// Visible top-level window signals gathered safely via Win32 window enumeration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowSignal {
    pub has_visible_window: bool,
    pub is_fullscreen_or_borderless: bool,
    pub is_foreground: bool,
}

const DENYLISTED_EXACT: &[&str] = &[
    // Browsers
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "arc.exe",
    "zen.exe",
    "chromium.exe",
    // Chat / Voice
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "vesktop.exe",
    "teams.exe",
    "ms-teams.exe",
    "slack.exe",
    "telegram.exe",
    "whatsapp.exe",
    "zoom.exe",
    "skype.exe",
    "ts3client_win64.exe",
    "ts5client.exe",
    "mumble.exe",
    // Music / Media
    "spotify.exe",
    "vlc.exe",
    "foobar2000.exe",
    "musicbee.exe",
    "itunes.exe",
    "applemusic.exe",
    "tidal.exe",
    "mpv.exe",
    "mpc-hc64.exe",
    "mpc-be64.exe",
    "potplayermini64.exe",
    "aimp.exe",
    "audacity.exe",
    "wmplayer.exe",
    "microsoft.media.player.exe",
    // Streaming / DAW / Creative
    "obs64.exe",
    "obs32.exe",
    "streamlabs obs.exe",
    "xsplit.broadcaster.exe",
    "lunamix.exe",
    "audiodg.exe",
    "fl64.exe",
    "reaper.exe",
    "studio one.exe",
    "resolve.exe",
    "capcut.exe",
    "blender.exe",
    "photoshop.exe",
    "figma.exe",
    // Game Launchers & Overlays
    "steam.exe",
    "steamwebhelper.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "riotclientservices.exe",
    "riotclientux.exe",
    "riotclientuxrender.exe",
    "battle.net.exe",
    "eadesktop.exe",
    "eabackgroundservice.exe",
    "upc.exe",
    "ubisoftconnect.exe",
    "galaxyclient.exe",
    "hoyoplay.exe",
    "hyp.exe",
    "launcher.exe",
    "xboxpcapp.exe",
    "playnite.desktopapp.exe",
    "curseforge.exe",
    "overwolf.exe",
    "overwolfbrowser.exe",
    "nvidia share.exe",
    "nvcontainer.exe",
    "radeonsoftware.exe",
    // IDEs, Terminals, Shell & Office
    "code.exe",
    "cursor.exe",
    "windsurf.exe",
    "devenv.exe",
    "idea64.exe",
    "rider64.exe",
    "windowsterminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "conhost.exe",
    "explorer.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "applicationframehost.exe",
    "systemsettings.exe",
    "svchost.exe",
    "dwm.exe",
    "csrss.exe",
    "runtimebroker.exe",
    "taskmgr.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "notion.exe",
    "obsidian.exe",
];

const DENYLISTED_PREFIXES: &[&str] = &[
    "voicemeeter",
    "ableton live",
    "cubase",
    "premiere",
    "afterfx",
    "antigravity",
];

const KNOWN_GAME_EXES: &[&str] = &[
    "genshinimpact.exe",
    "starrail.exe",
    "zenlesszonezero.exe",
    "petitplanet.exe",
    "valorant-win64-shipping.exe",
    "league of legends.exe",
    "cs2.exe",
    "dota2.exe",
    "overwatch.exe",
    "r5apex.exe",
    "fortniteclient-win64-shipping.exe",
    "gta5.exe",
    "eldenring.exe",
    "osu!.exe",
    "robloxplayerbeta.exe",
    "minecraft.windows.exe",
];

const ENGINE_MARKER_FILES: &[&str] = &[
    "UnityPlayer.dll",
    "GameAssembly.dll",
    "steam_api64.dll",
    "steam_api.dll",
    "EOSSDK-Win64-Shipping.dll",
    "bink2w64.dll",
    "fmod.dll",
    "fmodstudio.dll",
    "AkSoundEngine.dll",
    "nvngx_dlss.dll",
    "amd_fidelityfx_dx12.dll",
];

const GAME_LIBRARY_SUBSTRINGS: &[&str] = &[
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\riot games\\",
    "\\ubisoft game launcher\\games\\",
    "\\ea games\\",
    "\\origin games\\",
    "\\gog galaxy\\games\\",
    "\\gog games\\",
    "\\xboxgames\\",
    "\\hoyoplay\\games\\",
    "\\hoyoverse\\",
    "\\mihoyo\\",
    "\\wuthering waves\\",
    "\\roblox\\versions\\",
    "\\binaries\\win64\\",
    "\\games\\",
];

/// Returns the PID owning the current Windows foreground window, if available.
#[must_use]
pub fn foreground_window_pid() -> Option<u32> {
    // SAFETY: `GetForegroundWindow` is always safe to call and returns a null/valid HWND.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0_u32;
    // SAFETY: `hwnd` is non-null and `pid` is a valid stack mutable `u32`.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}

/// Returns `true` if `process_name` matches a known browser, voice app, launcher, DAW, or shell utility.
#[must_use]
pub fn is_denylisted_process_name(process_name: &str) -> bool {
    let lower = process_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if DENYLISTED_EXACT.iter().any(|&d| d == lower) {
        return true;
    }
    DENYLISTED_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

fn is_windows_system_path(path_lower: &str) -> bool {
    path_lower.contains("\\windows\\system32\\") || path_lower.contains("\\windows\\syswow64\\")
}

/// Returns `true` if `pid` belongs to Lunamix itself, a Windows system binary, or a denylisted non-game process.
#[must_use]
pub fn is_known_non_game_pid(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    let Some(path) = query_process_image_path(pid) else {
        return false;
    };
    let lower = path.to_ascii_lowercase();
    if is_windows_system_path(&lower) {
        return true;
    }
    Path::new(&path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_denylisted_process_name)
}

/// Inspects sibling and parent directories on disk for Unity/Unreal/Steam/FMOD/Wwise/DLSS markers.
///
/// Uses pure filesystem metadata checks with zero process handle/memory inspection (anti-cheat safe).
#[must_use]
pub fn probe_game_engine_markers(exe_path: &str) -> bool {
    let exe = Path::new(exe_path);
    let Some(dir) = exe.parent() else {
        return false;
    };

    if let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) {
        if dir.join(format!("{stem}_Data")).is_dir() {
            return true;
        }
    }

    let mut dirs_to_check = Vec::with_capacity(3);
    dirs_to_check.push(dir);
    if let Some(parent) = dir.parent() {
        dirs_to_check.push(parent);
        if let Some(grandparent) = parent.parent() {
            dirs_to_check.push(grandparent);
        }
    }

    for candidate_dir in dirs_to_check {
        for marker in ENGINE_MARKER_FILES {
            if candidate_dir.join(marker).is_file() {
                return true;
            }
        }
    }

    false
}

/// Computes a deterministic confidence score (`>= GAME_SCORE_THRESHOLD`) for a candidate game process.
#[must_use]
pub fn score_game_candidate(
    process_name: &str,
    exe_path: Option<&str>,
    is_active_audio: bool,
    window: WindowSignal,
    has_engine_markers: bool,
) -> i32 {
    if is_denylisted_process_name(process_name) {
        return 0;
    }

    let path_lower = exe_path.map(str::to_ascii_lowercase);
    if path_lower
        .as_deref()
        .is_some_and(is_windows_system_path)
    {
        return 0;
    }

    let name_lower = process_name.trim().to_ascii_lowercase();
    let mut score = 0_i32;

    let is_known_game_name = KNOWN_GAME_EXES.iter().any(|&g| g == name_lower)
        || name_lower.ends_with("-win64-shipping.exe")
        || name_lower.ends_with("-win32-shipping.exe")
        || name_lower.ends_with("-win64-test.exe");
    if is_known_game_name {
        score += 65;
    }

    if has_engine_markers {
        score += 60;
    }

    if path_lower.as_deref().is_some_and(|p| {
        GAME_LIBRARY_SUBSTRINGS
            .iter()
            .any(|sub| p.contains(sub))
    }) {
        score += 50;
    }

    if window.is_fullscreen_or_borderless {
        score += 40;
    }
    if window.is_foreground {
        score += 20;
    }
    if window.has_visible_window {
        score += 10;
    }
    if is_active_audio {
        score += 15;
    }

    score
}

struct EnumWindowsState {
    fg_hwnd: HWND,
    signals: HashMap<u32, WindowSignal>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to stack-owned `EnumWindowsState` for the duration of `EnumWindows`.
    let state = unsafe { &mut *(lparam.0 as *mut EnumWindowsState) };

    // SAFETY: `hwnd` is provided by Win32 `EnumWindows`.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return BOOL(1);
    }

    let mut pid = 0_u32;
    // SAFETY: `hwnd` is a valid window handle and `pid` is a valid mutable stack local.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return BOOL(1);
    }

    let mut win_rect = RECT::default();
    // SAFETY: `hwnd` and `win_rect` are valid.
    if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
        return BOOL(1);
    }
    let win_w = win_rect.right - win_rect.left;
    let win_h = win_rect.bottom - win_rect.top;
    if win_w <= 0 || win_h <= 0 {
        return BOOL(1);
    }

    let mut is_fullscreen_or_borderless = false;
    // SAFETY: `MonitorFromWindow` with `MONITOR_DEFAULTTONEAREST` is always safe for a valid HWND.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if !hmon.is_invalid() {
        let mut mon_info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `hmon` is valid and `cbSize` is initialized.
        if unsafe { GetMonitorInfoW(hmon, &mut mon_info) }.as_bool() {
            let mon_w = mon_info.rcMonitor.right - mon_info.rcMonitor.left;
            let mon_h = mon_info.rcMonitor.bottom - mon_info.rcMonitor.top;
            if mon_w > 0 && mon_h > 0 && win_w >= (mon_w * 95) / 100 && win_h >= (mon_h * 95) / 100
            {
                is_fullscreen_or_borderless = true;
            }
        }
    }

    let is_foreground = !state.fg_hwnd.0.is_null() && hwnd == state.fg_hwnd;
    let entry = state.signals.entry(pid).or_default();
    entry.has_visible_window = true;
    entry.is_fullscreen_or_borderless |= is_fullscreen_or_borderless;
    entry.is_foreground |= is_foreground;

    BOOL(1)
}

fn enumerate_window_signals() -> HashMap<u32, WindowSignal> {
    // SAFETY: `GetForegroundWindow` is always safe to call.
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let mut state = EnumWindowsState {
        fg_hwnd,
        signals: HashMap::new(),
    };
    let lparam = LPARAM((&mut state as *mut EnumWindowsState) as isize);
    // SAFETY: `enum_windows_proc` only accesses `state` synchronously during `EnumWindows`.
    let _ = unsafe { EnumWindows(Some(enum_windows_proc), lparam) };
    state.signals
}

/// Picks the highest-confidence active game session not already excluded by PID or saved app name.
#[must_use]
pub fn detect_best_game_session<'a>(
    sessions: &'a [AudioSessionInfo],
    excluded_pids: &HashSet<u32>,
    excluded_process_names: &HashSet<String>,
) -> Option<&'a AudioSessionInfo> {
    let window_signals = enumerate_window_signals();

    let mut best: Option<(&'a AudioSessionInfo, WindowSignal, i32)> = None;

    for session in sessions {
        if excluded_pids.contains(&session.pid)
            || excluded_process_names.contains(&session.process_name.to_ascii_lowercase())
            || !is_process_alive(session.pid)
        {
            continue;
        }

        let window = window_signals
            .get(&session.pid)
            .copied()
            .unwrap_or_default();
        let has_engine_markers = session
            .exe_path
            .as_deref()
            .is_some_and(probe_game_engine_markers);
        let score = score_game_candidate(
            &session.process_name,
            session.exe_path.as_deref(),
            session.is_active,
            window,
            has_engine_markers,
        );

        if score < GAME_SCORE_THRESHOLD {
            continue;
        }

        let is_better = match best {
            None => true,
            Some((cur_sess, cur_win, cur_score)) => {
                (window.is_foreground, session.is_active, score)
                    > (cur_win.is_foreground, cur_sess.is_active, cur_score)
            }
        };

        if is_better {
            best = Some((session, window, score));
        }
    }

    best.map(|(session, _, _)| session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("lunamix-gamedetect-{label}-{nanos}"))
    }

    #[test]
    fn denylisted_apps_always_score_zero() {
        let fullscreen_fg = WindowSignal {
            has_visible_window: true,
            is_fullscreen_or_borderless: true,
            is_foreground: true,
        };

        for proc_name in [
            "chrome.exe",
            "discord.exe",
            "spotify.exe",
            "obs64.exe",
            "steam.exe",
            "hoyoplay.exe",
            "lunamix.exe",
        ] {
            let score = score_game_candidate(
                proc_name,
                Some(r"C:\Program Files\Dummy\app.exe"),
                true,
                fullscreen_fg,
                true,
            );
            assert_eq!(score, 0, "expected {proc_name} to score 0");
        }
    }

    #[test]
    fn unity_and_unreal_games_exceed_threshold() {
        let unity_score = score_game_candidate(
            "PetitPlanet.exe",
            Some(r"D:\Games\PetitPlanet\PetitPlanet.exe"),
            false,
            WindowSignal::default(),
            true,
        );
        assert!(
            unity_score >= GAME_SCORE_THRESHOLD,
            "Unity game score {unity_score} < {GAME_SCORE_THRESHOLD}"
        );

        let unreal_score = score_game_candidate(
            "Client-Win64-Shipping.exe",
            Some(r"D:\Program Files\UnrealGame\Binaries\Win64\Client-Win64-Shipping.exe"),
            true,
            WindowSignal::default(),
            false,
        );
        assert!(
            unreal_score >= GAME_SCORE_THRESHOLD,
            "Unreal shipping score {unreal_score} < {GAME_SCORE_THRESHOLD}"
        );
    }

    #[test]
    fn steam_library_path_game_exceeds_threshold() {
        let score = score_game_candidate(
            "MyIndieGame.exe",
            Some(r"E:\SteamLibrary\steamapps\common\MyIndieGame\MyIndieGame.exe"),
            false,
            WindowSignal::default(),
            false,
        );
        assert!(score >= GAME_SCORE_THRESHOLD);
    }

    #[test]
    fn fullscreen_active_non_denylisted_beats_windowed_utility() {
        let fullscreen = WindowSignal {
            has_visible_window: true,
            is_fullscreen_or_borderless: true,
            is_foreground: true,
        };
        let game_score = score_game_candidate(
            "CustomGame.exe",
            Some(r"D:\CustomApp\CustomGame.exe"),
            true,
            fullscreen,
            false,
        );
        assert!(game_score >= GAME_SCORE_THRESHOLD);

        let utility = WindowSignal {
            has_visible_window: true,
            is_fullscreen_or_borderless: false,
            is_foreground: false,
        };
        let utility_score = score_game_candidate(
            "RandomHelper.exe",
            Some(r"C:\Program Files\Helper\RandomHelper.exe"),
            false,
            utility,
            false,
        );
        assert!(utility_score < GAME_SCORE_THRESHOLD);
    }

    #[test]
    fn probe_game_engine_markers_detects_unity_files_and_ignores_empty_dir() {
        let dir_unity = unique_temp_dir("unity");
        fs::create_dir_all(&dir_unity).expect("create temp dir");
        fs::write(dir_unity.join("UnityPlayer.dll"), b"").expect("write marker");
        let exe_unity = dir_unity.join("MyGame.exe");
        assert!(probe_game_engine_markers(&exe_unity.to_string_lossy()));
        let _ = fs::remove_dir_all(&dir_unity);

        let dir_data = unique_temp_dir("data");
        fs::create_dir_all(dir_data.join("MyGame_Data")).expect("create _Data dir");
        let exe_data = dir_data.join("MyGame.exe");
        assert!(probe_game_engine_markers(&exe_data.to_string_lossy()));
        let _ = fs::remove_dir_all(&dir_data);

        let dir_empty = unique_temp_dir("empty");
        fs::create_dir_all(&dir_empty).expect("create empty dir");
        let exe_empty = dir_empty.join("PlainTool.exe");
        assert!(!probe_game_engine_markers(&exe_empty.to_string_lossy()));
        let _ = fs::remove_dir_all(&dir_empty);
    }
}
