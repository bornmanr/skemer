use std::error::Error;

use futures_util::StreamExt;
use skemer_core::UpdatePlan;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    App, AppHandle, Manager, WebviewUrl, WebviewWindowBuilder,
};

use crate::state::AppState;

const TRAY_ICON_DARK: &[u8] = include_bytes!("../icons/tray-dark.png");
const TRAY_ICON_LIGHT: &[u8] = include_bytes!("../icons/tray-light.png");

#[zbus::proxy(
    interface = "org.freedesktop.portal.Settings",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait PortalSettings {
    async fn read(&self, namespace: &str, key: &str) -> zbus::Result<zbus::zvariant::OwnedValue>;

    #[zbus(signal)]
    async fn setting_changed(
        &self,
        namespace: String,
        key: String,
        value: zbus::zvariant::OwnedValue,
    ) -> zbus::Result<()>;
}

/// Set up the tray in the parent process. The window is a separate
/// `skemer --window` child so closing it releases every WebKitGTK process.
pub fn setup(app: &App) -> Result<(), Box<dyn Error>> {
    let open = MenuItem::with_id(app, "open", "Open Skemer", true, None::<&str>)?;
    let check = MenuItem::with_id(app, "check", "Check for updates", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &check, &quit])?;

    let icon = tray_icon(false)?;

    TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("Skemer")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_window(app),
            "check" => {
                if app.state::<AppState>().window_open() {
                    open_window(app);
                } else {
                    crate::checker::check_now(app);
                }
            }
            "quit" => {
                quit_child(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_window(tray.app_handle());
            }
        })
        .build(app)?;

    spawn_theme_watcher(app.handle().clone());

    Ok(())
}

fn tray_icon(light_theme: bool) -> Result<Image<'static>, Box<dyn Error>> {
    let bytes = if light_theme {
        TRAY_ICON_LIGHT
    } else {
        TRAY_ICON_DARK
    };
    Ok(Image::from_bytes(bytes)?)
}

fn is_light_scheme(value: &zbus::zvariant::OwnedValue) -> bool {
    value
        .downcast_ref::<u32>()
        .map(|scheme| scheme == 2)
        .unwrap_or(false)
}

fn apply_tray_icon(app: &AppHandle, light_theme: bool) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    match tray_icon(light_theme) {
        Ok(icon) => {
            if let Err(error) = tray.set_icon(Some(icon)) {
                tracing::warn!("could not update the tray icon: {error}");
            }
        }
        Err(error) => tracing::warn!("could not load the tray icon: {error}"),
    }
}

/// Follow the desktop color scheme so the tray glyph stays visible on light
/// panels. Falls back to the white glyph when the portal is unavailable.
fn spawn_theme_watcher(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Ok(connection) = zbus::Connection::session().await else {
            return;
        };
        let Ok(proxy) = PortalSettingsProxy::new(&connection).await else {
            return;
        };
        let mut changes = match proxy.receive_setting_changed().await {
            Ok(changes) => changes,
            Err(_) => return,
        };
        if let Ok(value) = proxy
            .read("org.freedesktop.appearance", "color-scheme")
            .await
        {
            apply_tray_icon(&app, is_light_scheme(&value));
        }
        while let Some(message) = changes.next().await {
            let Ok(args) = message.args() else {
                continue;
            };
            if args.namespace == "org.freedesktop.appearance" && args.key == "color-scheme" {
                apply_tray_icon(&app, is_light_scheme(&args.value));
            }
        }
    });
}

/// Spawn the window child, or raise it if it is already running.
pub fn open_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Some(pid) = state.window_child_pid() {
        unsafe {
            libc::kill(pid as i32, libc::SIGUSR2);
        }
        return;
    }

    let Ok(executable) = std::env::current_exe() else {
        tracing::warn!("could not find the Skemer executable");
        return;
    };
    let child = std::process::Command::new(executable)
        .arg("--window")
        .env("SKEMER_PARENT_PID", std::process::id().to_string())
        .spawn();
    match child {
        Ok(child) => state.set_window_child(Some(child)),
        Err(error) => tracing::warn!("could not open the window: {error}"),
    }
}

fn quit_child(app: &AppHandle) {
    if let Some(mut child) = app.state::<AppState>().take_window_child() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Create the main window in the `skemer --window` child process.
pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }

    let handle = app.clone();
    if let Ok(window) = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Skemer")
        .inner_size(960.0, 640.0)
        .min_inner_size(760.0, 520.0)
        .build()
    {
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                // The window process exits after this event. If close-to-tray
                // is off, close the tray parent too.
                if !handle.state::<AppState>().close_to_tray() {
                    crate::state::signal_parent(libc::SIGTERM);
                }
            }
        });
    }
}

/// Focus the window when the tray asks the existing child to come forward.
pub fn spawn_focus_handler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2())
        else {
            return;
        };
        while signal.recv().await.is_some() {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    });
}

pub fn update_tooltip(app: &AppHandle, plan: &UpdatePlan) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    let tooltip = if plan.items.is_empty() {
        "Skemer — up to date".to_string()
    } else {
        format!(
            "Skemer — {} update{}",
            plan.items.len(),
            if plan.items.len() == 1 { "" } else { "s" }
        )
    };
    let _ = tray.set_tooltip(Some(tooltip));
}
