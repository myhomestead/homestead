//! The Homestead desktop app. It runs your Homestead's hub inside itself,
//! keeps a tray icon while it runs, and opens the console in a window,
//! already signed in as an admin of this computer.
//!
//! Closing the window keeps the Homestead running; Quit in the tray stops
//! it. The hub listens on your local network (0.0.0.0:8787) so phones on
//! home Wi-Fi can connect, while automatic local admin sign-in stays
//! strictly loopback-only.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use homestead_hub::serve::{self, Running};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const LISTEN_LAN: &str = "0.0.0.0:8787";
const LISTEN_LOOPBACK: &str = "127.0.0.1:8787";
const ORIGIN: &str = "http://localhost:8787";
const PREFS_FILENAME: &str = "desktop-prefs.json";

/// Persisted desktop preferences stored in `<app_data_dir>/desktop-prefs.json`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct DesktopPrefs {
    keep_awake: bool,
}

impl DesktopPrefs {
    fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_json(&raw)
    }

    fn parse_json(raw: &str) -> Self {
        let trimmed = raw.trim();
        if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
            return Self::default();
        }
        let mut rest = trimmed;
        while let Some(idx) = rest.find("\"keep_awake\"") {
            let after_key = rest[idx + "\"keep_awake\"".len()..].trim_start();
            if let Some(after_colon) = after_key.strip_prefix(':') {
                let val = after_colon.trim_start();
                if val.starts_with("true")
                    && val["true".len()..]
                        .chars()
                        .next()
                        .map_or(true, |c| c.is_ascii_whitespace() || c == ',' || c == '}')
                {
                    return Self { keep_awake: true };
                }
                if val.starts_with("false")
                    && val["false".len()..]
                        .chars()
                        .next()
                        .map_or(true, |c| c.is_ascii_whitespace() || c == ',' || c == '}')
                {
                    return Self { keep_awake: false };
                }
            }
            rest = &rest[idx + "\"keep_awake\"".len()..];
        }
        Self::default()
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = format!("{{\"keep_awake\":{}}}\n", self.keep_awake);
        std::fs::write(path, body)
    }
}

#[cfg(target_os = "windows")]
mod win_awake {
    pub const ES_CONTINUOUS: u32 = 0x8000_0000;
    pub const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn SetThreadExecutionState(es_flags: u32) -> u32;
    }
}

#[cfg(target_os = "macos")]
fn spawn_inhibitor() -> Option<std::process::Child> {
    // `-s` prevents system idle sleep only while on AC power; `-w <pid>` exits
    // automatically if the parent Homestead process terminates.
    std::process::Command::new("/usr/bin/caffeinate")
        .args(["-s", "-w", &std::process::id().to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

#[cfg(target_os = "linux")]
fn spawn_inhibitor() -> Option<std::process::Child> {
    std::process::Command::new("systemd-inhibit")
        .args([
            "--what=idle",
            "--who=Homestead",
            "--why=Running your family's Homestead",
            "--mode=block",
            "sleep",
            "infinity",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

/// Manages OS idle-sleep inhibition while enabled and cleans up on disable,
/// Quit, or drop so no child inhibitor process is ever leaked.
struct StayAwake {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child: Mutex<Option<std::process::Child>>,
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    active: Mutex<bool>,
}

impl StayAwake {
    fn new() -> Self {
        Self {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            child: Mutex::new(None),
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            active: Mutex::new(false),
        }
    }

    fn set_enabled(&self, enable: bool) {
        if enable {
            self.start();
        } else {
            self.stop();
        }
    }

    fn start(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(child) = guard.as_mut() {
                if child.try_wait().ok().flatten().is_none() {
                    return;
                }
            }
            *guard = spawn_inhibitor();
        }
        #[cfg(target_os = "windows")]
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if !*active {
                unsafe {
                    win_awake::SetThreadExecutionState(
                        win_awake::ES_CONTINUOUS | win_awake::ES_SYSTEM_REQUIRED,
                    );
                }
                *active = true;
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            *self.active.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
    }

    fn stop(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        #[cfg(target_os = "windows")]
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if *active {
                unsafe {
                    win_awake::SetThreadExecutionState(win_awake::ES_CONTINUOUS);
                }
                *active = false;
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            *self.active.lock().unwrap_or_else(|e| e.into_inner()) = false;
        }
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the window opens.
enum Target {
    Ours(Running),
    /// Another copy is already serving this Homestead; use its key.
    Existing(String),
    Failed(String),
}

impl Target {
    fn url(&self) -> String {
        match self {
            Target::Ours(r) => r.console_url(),
            Target::Existing(url) => url.clone(),
            Target::Failed(_) => "tauri://localhost/".into(),
        }
    }

    fn apps(&self) -> Vec<(String, String, String)> {
        match self {
            Target::Ours(r) => r.apps.clone(),
            _ => Vec::new(),
        }
    }
}

fn start_hub(app: &AppHandle) -> Target {
    let dir = match app.path().app_data_dir() {
        Ok(d) => d,
        Err(e) => return Target::Failed(format!("no folder for your data: {e}")),
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Target::Failed(format!("could not make {}: {e}", dir.display()));
    }
    let db = dir.join("homestead.db").to_string_lossy().into_owned();
    tauri::async_runtime::block_on(async {
        let listener = match tokio::net::TcpListener::bind(LISTEN_LAN).await {
            Ok(l) => Ok(l),
            Err(_) => tokio::net::TcpListener::bind(LISTEN_LOOPBACK).await,
        };
        match listener {
            Ok(listener) => match serve::start(&db, listener, ORIGIN).await {
                Ok(running) => Target::Ours(running),
                Err(e) => Target::Failed(e),
            },
            Err(_) => match std::fs::read_to_string(format!("{db}.local-key")) {
                Ok(key) => Target::Existing(format!("{ORIGIN}/#local={}", key.trim())),
                Err(_) => Target::Failed("something else is using port 8787".to_string()),
            },
        }
    })
}

fn show_window(app: &AppHandle, url: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let Ok(parsed) = url.parse() else { return };
    let built = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
        .title("Homestead")
        .inner_size(1200.0, 820.0)
        .min_inner_size(720.0, 520.0)
        .build();
    if let Err(e) = built {
        eprintln!("could not open the window: {e}");
    }
}

fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

fn autostart_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        return Some(
            PathBuf::from(home)
                .join("Library")
                .join("LaunchAgents")
                .join("app.homestead.desktop.plist"),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let home = std::env::var_os("HOME")?;
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("autostart")
                .join("homestead.desktop"),
        );
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

fn autostart_enabled() -> bool {
    autostart_path().is_some_and(|p| p.exists())
}

fn set_autostart(enable: bool) -> std::io::Result<()> {
    let Some(path) = autostart_path() else {
        return Ok(());
    };
    if !enable {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let exe_str = exe.to_string_lossy();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(target_os = "macos")]
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>app.homestead.desktop</string>
  <key>ProgramArguments</key><array><string>{exe_str}</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>
"#
    );
    #[cfg(target_os = "linux")]
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Homestead\nExec={exe_str}\nX-GNOME-Autostart-enabled=true\n"
    );
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let content = String::new();
    std::fs::write(path, content)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let target = start_hub(&handle);
            if let Target::Failed(why) = &target {
                eprintln!("Homestead couldn't start: {why}");
            }
            let url = target.url();
            let status = match &target {
                Target::Ours(r) => match &r.lan_origin {
                    Some(lan) => format!("Running (Home Wi-Fi: {lan})"),
                    None => "Your Homestead is running".to_string(),
                },
                Target::Existing(_) => "Your Homestead is running".to_string(),
                Target::Failed(why) => format!("Not running: {why}"),
            };

            let prefs_path = app
                .path()
                .app_data_dir()
                .ok()
                .map(|dir| dir.join(PREFS_FILENAME));
            let initial_prefs = prefs_path
                .as_deref()
                .map(DesktopPrefs::load)
                .unwrap_or_default();
            let stay_awake = Arc::new(StayAwake::new());
            if initial_prefs.keep_awake {
                stay_awake.start();
            }
            let prefs_state = Arc::new(Mutex::new(initial_prefs));

            let menu = Menu::new(app)?;
            let state = MenuItem::with_id(app, "status", &status, false, None::<&str>)?;
            let open = MenuItem::with_id(app, "open", "Open Homestead", true, None::<&str>)?;
            menu.append(&state)?;
            menu.append(&open)?;

            let mut app_urls: HashMap<String, String> = HashMap::new();
            let installed = target.apps();
            if !installed.is_empty() {
                menu.append(&PredefinedMenuItem::separator(app)?)?;
                for (id, display_name, app_url) in installed {
                    let item_id = format!("app:{id}");
                    let item = MenuItem::with_id(app, &item_id, &display_name, true, None::<&str>)?;
                    menu.append(&item)?;
                    app_urls.insert(item_id, app_url);
                }
            }

            menu.append(&PredefinedMenuItem::separator(app)?)?;
            let keep_awake_item = CheckMenuItem::with_id(
                app,
                "keep_awake",
                "Keep awake while plugged in",
                true,
                initial_prefs.keep_awake,
                None::<&str>,
            )?;
            menu.append(&keep_awake_item)?;
            let autostart_item = if autostart_path().is_some() {
                let item = CheckMenuItem::with_id(
                    app,
                    "autostart",
                    "Start when I log in",
                    true,
                    autostart_enabled(),
                    None::<&str>,
                )?;
                menu.append(&item)?;
                Some(item)
            } else {
                None
            };
            let quit = MenuItem::with_id(app, "quit", "Quit Homestead", true, None::<&str>)?;
            menu.append(&quit)?;

            let open_url = url.clone();
            let click_url = url.clone();
            let stay_awake_menu = Arc::clone(&stay_awake);
            let mut tray = TrayIconBuilder::with_id("homestead")
                .tooltip(&status)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => show_window(app, &open_url),
                    "keep_awake" => {
                        let next = {
                            let mut prefs = prefs_state.lock().unwrap_or_else(|e| e.into_inner());
                            prefs.keep_awake = !prefs.keep_awake;
                            if let Some(path) = &prefs_path {
                                if let Err(e) = prefs.save(path) {
                                    eprintln!("could not save desktop preferences: {e}");
                                }
                            }
                            prefs.keep_awake
                        };
                        stay_awake_menu.set_enabled(next);
                        let _ = keep_awake_item.set_checked(next);
                    }
                    "autostart" => {
                        let next = !autostart_enabled();
                        if set_autostart(next).is_ok() {
                            if let Some(item) = &autostart_item {
                                let _ = item.set_checked(next);
                            }
                        }
                    }
                    "quit" => {
                        stay_awake_menu.stop();
                        app.exit(0);
                    }
                    other => {
                        if let Some(target_url) = app_urls.get(other) {
                            open_in_browser(target_url);
                        }
                    }
                })
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_window(tray.app_handle(), &click_url);
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            show_window(&handle, &url);
            app.manage(stay_awake);
            app.manage(target);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps your Homestead running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Homestead")
        .run(|app, event| {
            match event {
                // Keep running with no windows open, until Quit.
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    if code.is_none() {
                        api.prevent_exit();
                    }
                }
                tauri::RunEvent::Exit => {
                    if let Some(stay_awake) = app.try_state::<Arc<StayAwake>>() {
                        stay_awake.stop();
                    }
                }
                _ => {}
            }
        });
}
