use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

#[cfg(not(target_os = "linux"))]
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};
use tauri::{AppHandle, Emitter, Manager, Monitor, PhysicalPosition};

use crate::i18n::{effective_locale, SupportedLocale};
use crate::panel_position::{self, Rect, Size};

#[cfg(not(target_os = "linux"))]
const TRAY_ID: &str = "eggclip-tray";
const RECENT_BLUR_DURATION: Duration = Duration::from_millis(350);
const TRAY_STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[cfg(not(target_os = "linux"))]
pub struct TrayStatusState {
    open_item: MenuItem<tauri::Wry>,
    status_item: MenuItem<tauri::Wry>,
    toggle_sync_item: MenuItem<tauri::Wry>,
    manage_devices_item: MenuItem<tauri::Wry>,
    about_item: MenuItem<tauri::Wry>,
    quit_item: MenuItem<tauri::Wry>,
}

#[derive(Default)]
struct PanelStateInner {
    last_blur_hide: Option<Instant>,
    last_tray_press: Option<Instant>,
}

#[derive(Default)]
pub struct PanelState {
    inner: Mutex<PanelStateInner>,
}

impl PanelState {
    pub fn handle_blur(&self) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return true;
        };
        inner.last_blur_hide = Some(Instant::now());
        true
    }

    fn mark_tray_press(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.last_tray_press = Some(Instant::now());
        }
    }

    fn consume_matching_blur(&self) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        let now = Instant::now();
        let should_suppress = match (inner.last_blur_hide, inner.last_tray_press) {
            (Some(blur), Some(press)) => {
                now.saturating_duration_since(blur) < RECENT_BLUR_DURATION
                    && press <= blur
                    && blur.saturating_duration_since(press) < RECENT_BLUR_DURATION
            }
            _ => false,
        };
        inner.last_blur_hide = None;
        inner.last_tray_press = None;
        should_suppress
    }

    fn clear_toggle_history(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.last_blur_hide = None;
            inner.last_tray_press = None;
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let (tray_icon, tray_status) = create_tray(app)?;
    app.manage(tray_icon);
    app.manage(tray_status);
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn create_tray(app: &AppHandle) -> tauri::Result<(TrayIcon, TrayStatusState)> {
    let settings = crate::settings::load_app_settings(app.clone()).unwrap_or_default();
    let labels = tray_labels(
        effective_locale(&settings.language_mode),
        settings.sync_enabled,
        0,
    );
    let open_item = MenuItem::with_id(app, "open", labels.open.clone(), true, None::<&str>)?;
    let status_item = MenuItem::with_id(app, "status", labels.status.clone(), false, None::<&str>)?;
    let toggle_sync_item = MenuItem::with_id(
        app,
        "toggle-sync",
        labels.toggle_sync.clone(),
        true,
        None::<&str>,
    )?;
    let manage_devices_item = MenuItem::with_id(
        app,
        "manage-devices",
        labels.manage_devices.clone(),
        true,
        None::<&str>,
    )?;
    let about_item = MenuItem::with_id(app, "about", labels.about.clone(), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "quit", labels.quit.clone(), true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open_item,
            &status_item,
            &toggle_sync_item,
            &manage_devices_item,
            &separator,
            &about_item,
            &quit_item,
        ],
    )?;
    let icon = app
        .default_window_icon()
        .cloned()
        .expect("EggClip application icon is missing");

    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(labels.tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_panel(app, None),
            "about" => {
                show_panel(app, None);
                let _ = app.emit("tray://open-about", ());
            }
            "toggle-sync" => toggle_sync(app),
            "manage-devices" => {
                show_panel(app, None);
                let _ = app.emit("tray://open-devices", ());
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            } => tray.app_handle().state::<PanelState>().mark_tray_press(),
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } => {
                let position = rect.position.to_physical::<f64>(1.0);
                let size = rect.size.to_physical::<f64>(1.0);
                toggle_panel(
                    tray.app_handle(),
                    Some(Rect {
                        x: position.x,
                        y: position.y,
                        width: size.width,
                        height: size.height,
                    }),
                );
            }
            _ => {}
        })
        .build(app)?;
    Ok((
        tray,
        TrayStatusState {
            open_item,
            status_item,
            toggle_sync_item,
            manage_devices_item,
            about_item,
            quit_item,
        },
    ))
}

pub fn start_status_task(app: AppHandle) {
    let _ = thread::Builder::new()
        .name("eggclip-tray-status".to_owned())
        .spawn(move || loop {
            refresh_status(&app);
            thread::sleep(TRAY_STATUS_REFRESH_INTERVAL);
        });
}

#[cfg(not(target_os = "linux"))]
pub fn refresh_status(app: &AppHandle) {
    let settings = crate::settings::load_app_settings(app.clone()).unwrap_or_default();
    let online_count = crate::transport::authenticated_device_peers(app).len();
    let labels = tray_labels(
        effective_locale(&settings.language_mode),
        settings.sync_enabled,
        online_count,
    );
    let state = app.state::<TrayStatusState>();
    let _ = state.open_item.set_text(labels.open);
    let _ = state.status_item.set_text(labels.status);
    let _ = state.toggle_sync_item.set_text(labels.toggle_sync);
    let _ = state.manage_devices_item.set_text(labels.manage_devices);
    let _ = state.about_item.set_text(labels.about);
    let _ = state.quit_item.set_text(labels.quit);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(labels.tooltip));
    }
}

#[cfg(target_os = "linux")]
pub fn refresh_status(app: &AppHandle) {
    let settings = crate::settings::load_app_settings(app.clone()).unwrap_or_default();
    let online_count = crate::transport::authenticated_device_peers(app).len();
    let labels = tray_labels(
        effective_locale(&settings.language_mode),
        settings.sync_enabled,
        online_count,
    );
    if let Some(handle) = app.try_state::<ksni::blocking::Handle<LinuxTray>>() {
        let _ = handle.update(|tray| tray.labels = labels);
    }
}

// Linux uses a StatusNotifierItem (ksni) tray because Tauri's libappindicator
// backend never reports left clicks. The shared panel/menu actions below are
// reused; only the tray surface differs.
#[cfg(target_os = "linux")]
pub struct LinuxTray {
    app: AppHandle,
    icon: Vec<ksni::Icon>,
    labels: TrayLabels,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String {
        "com.eggclip.desktop".to_owned()
    }

    fn title(&self) -> String {
        "蛋定 Clip".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title: self.labels.tooltip.clone(),
            description: String::new(),
        }
    }

    fn activate(&mut self, x: i32, y: i32) {
        self.app.state::<PanelState>().mark_tray_press();
        toggle_panel(&self.app, activate_anchor(&self.app, x, y));
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        // Keep the service alive while the DE tray host restarts; ksni
        // re-registers when the watcher comes back.
        true
    }

    fn menu(&self) -> Vec<ksni::menu::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};
        vec![
            StandardItem {
                label: self.labels.open.clone(),
                activate: Box::new(|tray: &mut Self| show_panel(&tray.app, None)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.status.clone(),
                enabled: false,
                activate: Box::new(|_| {}),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.toggle_sync.clone(),
                activate: Box::new(|tray: &mut Self| toggle_sync(&tray.app)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.manage_devices.clone(),
                activate: Box::new(|tray: &mut Self| {
                    show_panel(&tray.app, None);
                    let _ = tray.app.emit("tray://open-devices", ());
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.labels.about.clone(),
                activate: Box::new(|tray: &mut Self| {
                    show_panel(&tray.app, None);
                    let _ = tray.app.emit("tray://open-about", ());
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.quit.clone(),
                activate: Box::new(|tray: &mut Self| tray.app.exit(0)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(target_os = "linux")]
fn activate_anchor(app: &AppHandle, x: i32, y: i32) -> Option<Rect> {
    // SNI hosts are not required to send useful Activate coordinates (Deepin
    // sends 0,0). The pointer is on the tray icon at click time, so the cursor
    // position is the most reliable anchor on X11; it can fail on Wayland.
    if let Some(position) = app
        .get_webview_window("main")
        .and_then(|window| window.cursor_position().ok())
    {
        return Some(Rect {
            x: position.x,
            y: position.y,
            width: 0.0,
            height: 0.0,
        });
    }
    if x == 0 && y == 0 {
        return None;
    }
    Some(Rect {
        x: f64::from(x),
        y: f64::from(y),
        width: 0.0,
        height: 0.0,
    })
}

#[cfg(target_os = "linux")]
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    use ksni::blocking::TrayMethods;

    let settings = crate::settings::load_app_settings(app.clone()).unwrap_or_default();
    let labels = tray_labels(
        effective_locale(&settings.language_mode),
        settings.sync_enabled,
        0,
    );
    let icon = app
        .default_window_icon()
        .cloned()
        .expect("EggClip application icon is missing");
    let tray = LinuxTray {
        app: app.clone(),
        icon: vec![to_ksni_icon(&icon)],
        labels,
    };
    // EggClip autostarts at login, possibly before the DE tray host is ready.
    let handle = tray
        .assume_sni_available(true)
        .spawn()
        .map_err(|error| std::io::Error::other(format!("无法启动系统托盘：{error}")))?;
    app.manage(handle);
    Ok(())
}

#[cfg(target_os = "linux")]
fn to_ksni_icon(image: &tauri::image::Image) -> ksni::Icon {
    let rgba = image.rgba();
    let mut data = Vec::with_capacity(rgba.len());
    for pixel in rgba.chunks_exact(4) {
        // SNI pixmap data is ARGB32 in network byte order.
        data.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
    }
    ksni::Icon {
        width: image.width() as i32,
        height: image.height() as i32,
        data,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TrayLabels {
    open: String,
    status: String,
    toggle_sync: String,
    manage_devices: String,
    about: String,
    quit: String,
    tooltip: String,
}

fn tray_labels(locale: SupportedLocale, sync_enabled: bool, online_count: usize) -> TrayLabels {
    match locale {
        SupportedLocale::ZhCn => {
            let sync_label = if sync_enabled {
                "同步已开启"
            } else {
                "同步已暂停"
            };
            TrayLabels {
                open: "打开 EggClip".to_owned(),
                status: format!("{online_count} 台可信设备在线"),
                toggle_sync: if sync_enabled {
                    "暂停同步"
                } else {
                    "恢复同步"
                }
                .to_owned(),
                manage_devices: "管理设备".to_owned(),
                about: "关于 EggClip".to_owned(),
                quit: "退出".to_owned(),
                tooltip: format!("蛋定 Clip · {sync_label} · {online_count} 台设备在线"),
            }
        }
        SupportedLocale::EnUs => {
            let device_word = if online_count == 1 {
                "device"
            } else {
                "devices"
            };
            let sync_label = if sync_enabled {
                "Sync on"
            } else {
                "Sync paused"
            };
            TrayLabels {
                open: "Open EggClip".to_owned(),
                status: format!("{online_count} trusted {device_word} online"),
                toggle_sync: if sync_enabled {
                    "Pause sync"
                } else {
                    "Resume sync"
                }
                .to_owned(),
                manage_devices: "Manage devices".to_owned(),
                about: "About EggClip".to_owned(),
                quit: "Quit".to_owned(),
                tooltip: format!("EggClip · {sync_label} · {online_count} {device_word} online"),
            }
        }
    }
}

fn toggle_sync(app: &AppHandle) {
    let Ok(mut settings) = crate::settings::load_app_settings(app.clone()) else {
        return;
    };
    settings.sync_enabled = !settings.sync_enabled;
    let Ok(saved) = crate::settings::save_app_settings(app.clone(), settings) else {
        return;
    };
    let _ = app.emit("settings://changed", saved);
    refresh_status(app);
}

fn toggle_panel(app: &AppHandle, anchor: Option<Rect>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        app.state::<PanelState>().clear_toggle_history();
        let _ = window.hide();
        return;
    }
    if app.state::<PanelState>().consume_matching_blur() {
        return;
    }
    show_panel(app, anchor);
}

pub fn show_panel(app: &AppHandle, anchor: Option<Rect>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    app.state::<PanelState>().clear_toggle_history();
    match anchor {
        Some(anchor) => place_near_tray(&window, anchor),
        None => place_at_screen_corner(&window),
    }
    let _ = window.show();
    let _ = window.set_focus();
}

fn place_near_tray(window: &tauri::WebviewWindow, anchor: Rect) {
    let Ok(panel_size) = window.outer_size() else {
        return;
    };
    let panel = Size {
        width: f64::from(panel_size.width),
        height: f64::from(panel_size.height),
    };
    let center = anchor.center();
    let monitor = window
        .monitor_from_point(center.x, center.y)
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        set_panel_position(
            window,
            panel_position::near_tray(
                anchor,
                monitor_work_area(&monitor),
                panel,
                monitor.scale_factor(),
            ),
        );
    }
}

fn place_at_screen_corner(window: &tauri::WebviewWindow) {
    let (Ok(panel_size), Ok(Some(monitor))) = (window.outer_size(), window.primary_monitor())
    else {
        return;
    };
    let panel = Size {
        width: f64::from(panel_size.width),
        height: f64::from(panel_size.height),
    };
    set_panel_position(
        window,
        panel_position::at_bottom_right(monitor_work_area(&monitor), panel, monitor.scale_factor()),
    );
}

fn monitor_work_area(monitor: &Monitor) -> Rect {
    let area = monitor.work_area();
    Rect {
        x: f64::from(area.position.x),
        y: f64::from(area.position.y),
        width: f64::from(area.size.width),
        height: f64::from(area.size.height),
    }
}

fn set_panel_position(window: &tauri::WebviewWindow, point: panel_position::Point) {
    let _ = window.set_position(PhysicalPosition::new(
        point.x.round() as i32,
        point.y.round() as i32,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_without_a_prior_tray_press_does_not_suppress_reopen() {
        let state = PanelState::default();
        assert!(state.handle_blur());
        state.mark_tray_press();
        assert!(!state.consume_matching_blur());
    }

    #[test]
    fn tray_labels_cover_chinese_online_count_and_pause_action() {
        let active = tray_labels(SupportedLocale::ZhCn, true, 2);
        assert_eq!(active.status, "2 台可信设备在线");
        assert_eq!(active.toggle_sync, "暂停同步");
        assert!(active.tooltip.contains("同步已开启"));

        let paused = tray_labels(SupportedLocale::ZhCn, false, 0);
        assert_eq!(paused.toggle_sync, "恢复同步");
        assert!(paused.tooltip.contains("同步已暂停"));
    }

    #[test]
    fn tray_labels_cover_english_menu_and_singular_plural_status() {
        let singular = tray_labels(SupportedLocale::EnUs, true, 1);
        assert_eq!(singular.open, "Open EggClip");
        assert_eq!(singular.status, "1 trusted device online");
        assert_eq!(singular.toggle_sync, "Pause sync");
        assert_eq!(singular.manage_devices, "Manage devices");
        assert_eq!(singular.about, "About EggClip");
        assert_eq!(singular.quit, "Quit");

        let plural = tray_labels(SupportedLocale::EnUs, false, 2);
        assert_eq!(plural.status, "2 trusted devices online");
        assert_eq!(plural.toggle_sync, "Resume sync");
        assert!(plural.tooltip.contains("2 devices online"));
    }
}
