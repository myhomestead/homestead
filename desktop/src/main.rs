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
use std::path::PathBuf;

use homestead_hub::serve::{self, Running};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const LISTEN_LAN: &str = "0.0.0.0:8787";
const LISTEN_LOOPBACK: &str = "127.0.0.1:8787";
const ORIGIN: &str = "http://localhost:8787";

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
                Err(_) => Target::Failed(format!("something else is using port 8787")),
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
            let mut tray = TrayIconBuilder::with_id("homestead")
                .tooltip(&status)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => show_window(app, &open_url),
                    "autostart" => {
                        let next = !autostart_enabled();
                        if set_autostart(next).is_ok() {
                            if let Some(item) = &autostart_item {
                                let _ = item.set_checked(next);
                            }
                        }
                    }
                    "quit" => app.exit(0),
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
        .run(|_app, event| {
            // Keep running with no windows open, until Quit.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}
