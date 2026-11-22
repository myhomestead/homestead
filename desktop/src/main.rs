//! The Homestead desktop app. It runs your Homestead's hub inside itself,
//! keeps a tray icon while it runs, and opens the console in a window,
//! already signed in as an admin of this computer.
//!
//! Closing the window keeps the Homestead running; Quit in the tray stops
//! it. The hub listens on this computer only (127.0.0.1:8787).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use homestead_hub::serve::{self, Running};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const LISTEN: &str = "127.0.0.1:8787";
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
        match tokio::net::TcpListener::bind(LISTEN).await {
            Ok(listener) => match serve::start(&db, listener, ORIGIN).await {
                Ok(running) => Target::Ours(running),
                Err(e) => Target::Failed(e),
            },
            Err(_) => match std::fs::read_to_string(format!("{db}.local-key")) {
                Ok(key) => Target::Existing(format!("{ORIGIN}/#local={}", key.trim())),
                Err(_) => Target::Failed(format!("something else is using {LISTEN}")),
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
                Target::Ours(_) | Target::Existing(_) => "Your Homestead is running".to_string(),
                Target::Failed(why) => format!("Not running: {why}"),
            };

            let open = MenuItem::with_id(app, "open", "Open Homestead", true, None::<&str>)?;
            let state = MenuItem::with_id(app, "status", &status, false, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Homestead", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&state, &open, &quit])?;
            let open_url = url.clone();
            let click_url = url.clone();
            let mut tray = TrayIconBuilder::with_id("homestead")
                .tooltip(&status)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => show_window(app, &open_url),
                    "quit" => app.exit(0),
                    _ => {}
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
