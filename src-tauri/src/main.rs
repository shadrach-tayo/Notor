// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;
mod state;

use crate::server::{open_alert_window, open_auth_window};
use crate::state::AppState;
use app::autostart;
use app::types::{GoogleAuthToken, Preferences};
use app::utils::{get_date_time, get_human_readable_time, time_to_relative_format};
use google_calendar::types::Event;
use std::thread;
use tauri::menu::{IconMenuItem, Menu, MenuItem, NativeIcon, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, PhysicalPosition, Window};
use tauri_plugin_updater::UpdaterExt;

#[tauri::command]
async fn app_loaded(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<GoogleAuthToken, String> {
    println!("App loaded Event {}", window.label());
    let credentials = state.google_auth_credentials.lock().unwrap().clone();
    Ok(credentials)
}

#[tauri::command]
async fn show_alert(window: Window, title: String) -> Result<(), String> {
    println!("show_alert Event {}", window.label());
    let handle = window.app_handle();
    let _ = open_alert_window(&handle, title).await;
    Ok(())
}

#[tauri::command]
async fn schedule_events(window: Window, events: Vec<Event>) -> Result<(), String> {
    // println!("schedule_events {}: {}", events.len(), events.first().unwrap().summary);
    for event in events.iter() {
        window
            .app_handle()
            .state::<AppState>()
            .pending_events
            .lock()
            .unwrap()
            .insert(event.id.clone(), event.to_owned());
    }
    Ok(())
}

#[tauri::command]
async fn dismiss_alert(window: Window) -> Result<(), String> {
    println!("dismiss_alert Event {}", window.label());
    if window.close().is_ok() {
        Ok(())
    } else {
        Err("Error closing alert window".to_string())
    }
}

use tauri_plugin_shell::ShellExt;

#[tauri::command]
async fn start_google_login(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let Some(session) = state.signin.lock().unwrap().clone() else {
        return Err("Notor is still starting".to_string());
    };
    match session.begin().await {
        Ok(started) => match window.shell().open(started.url.clone(), None) {
            Ok(()) => Ok(serde_json::json!({ "phase": "waiting", "state": started.state })),
            Err(_) => Ok(serde_json::json!({ "phase": "open_failed", "url": started.url })),
        },
        Err(failure) => Err(failure.code.to_string()),
    }
}

#[tauri::command]
async fn cancel_google_login(state: tauri::State<'_, AppState>) -> Result<(), String> {
    if let Some(session) = state.signin.lock().unwrap().clone() {
        session.cancel_active();
    }
    Ok(())
}

#[tauri::command]
async fn open_sign_in_page(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let Some(session) = state.signin.lock().unwrap().clone() else {
        return Err("Notor is still starting".to_string());
    };
    let Some(url) = session.active_url() else {
        return Err("nothing_to_finish".to_string());
    };
    window
        .shell()
        .open(url, None)
        .map_err(|_| "open_failed".to_string())
}

const TRAY_ID: &str = "events_tray";

fn append_menu_item(
    app: &AppHandle,
    menu: &Menu<tauri::Wry>,
    id: impl AsRef<str>,
    label: impl AsRef<str>,
    enabled: bool,
) -> Result<(), String> {
    let item = MenuItem::with_id(app, id.as_ref(), label.as_ref(), enabled, None::<&str>)
        .map_err(|err| err.to_string())?;
    menu.append(&item).map_err(|err| err.to_string())
}

fn append_header(
    app: &AppHandle,
    menu: &Menu<tauri::Wry>,
    id: &str,
    label: String,
    icon: NativeIcon,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let header =
            IconMenuItem::with_id_and_native_icon(app, id, label, false, Some(icon), None::<&str>)
                .map_err(|err| err.to_string())?;
        menu.append(&header).map_err(|err| err.to_string())?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = icon;
        append_menu_item(app, menu, id, label, false)?;
    }
    Ok(())
}

fn append_event(app: &AppHandle, menu: &Menu<tauri::Wry>, event: &Event) -> Result<(), String> {
    let time = get_date_time(event);
    let time_str = get_human_readable_time(time);
    append_menu_item(
        app,
        menu,
        &event.id,
        format!("   {time_str}  {}", event.summary),
        true,
    )
}

fn events_menu(app: &AppHandle) -> Result<Menu<tauri::Wry>, String> {
    let events = app
        .state::<AppState>()
        .calendars
        .event_groups
        .lock()
        .unwrap()
        .clone();
    let menu = Menu::new(app).map_err(|err| err.to_string())?;

    if !events.now.is_empty() {
        let end_time = time_to_relative_format(events.now.first().unwrap().clone().end.unwrap());
        append_header(
            app,
            &menu,
            "ongoing",
            format!("Ending {end_time}"),
            NativeIcon::StatusAvailable,
        )?;
        for event in &events.now {
            append_event(app, &menu, event)?;
        }
    }

    if !events.upcoming.is_empty() {
        let start_time =
            time_to_relative_format(events.upcoming.first().unwrap().clone().start.unwrap());
        append_header(
            app,
            &menu,
            "upcoming",
            format!("Upcoming {start_time}"),
            NativeIcon::StatusPartiallyAvailable,
        )?;
        for event in &events.upcoming {
            append_event(app, &menu, event)?;
        }
    }

    if !events.tomorrow.is_empty() {
        append_header(
            app,
            &menu,
            "tomorrow",
            "Tomorrow".to_string(),
            NativeIcon::StatusUnavailable,
        )?;
        for event in &events.tomorrow {
            append_event(app, &menu, event)?;
        }
    }

    for email in app.state::<AppState>().calendars.sign_in_emails() {
        append_menu_item(
            app,
            &menu,
            format!("signin:{email}"),
            format!("⚠ Sign in again: {email}"),
            true,
        )?;
    }

    let separator = PredefinedMenuItem::separator(app).map_err(|err| err.to_string())?;
    let show_app = MenuItem::with_id(app, "show_app", "Notor App", true, None::<&str>)
        .map_err(|err| err.to_string())?;
    let settings = MenuItem::with_id(app, "settings", "Add new account", true, None::<&str>)
        .map_err(|err| err.to_string())?;
    let separator_after_settings =
        PredefinedMenuItem::separator(app).map_err(|err| err.to_string())?;
    let quit = MenuItem::with_id(app, "quit", "Quit Notor app completely", true, None::<&str>)
        .map_err(|err| err.to_string())?;
    menu.append_items(&[
        &separator,
        &show_app,
        &settings,
        &separator_after_settings,
        &quit,
    ])
    .map_err(|err| err.to_string())?;

    Ok(menu)
}

fn handle_tray_menu(app: &AppHandle, id: &str) {
    if id == "quit" {
        std::process::exit(0);
    } else if id == "show_app" {
        println!("show app");
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
        }
    } else if id == "settings" || id.starts_with("signin:") {
        let _ = open_auth_window(app);
    }
}

fn handle_tray_click(tray: &TrayIcon, event: TrayIconEvent) {
    let TrayIconEvent::Click {
        button: MouseButton::Right,
        button_state: MouseButtonState::Up,
        position,
        ..
    } = event
    else {
        return;
    };

    let Some(window) = tray.app_handle().get_webview_window("main") else {
        return;
    };
    match window.is_visible() {
        Ok(true) => {
            let _ = window.hide();
        }
        Ok(false) => {
            if let Ok(window_size) = window.outer_size() {
                let physical_pos = PhysicalPosition {
                    x: position.x as i32,
                    y: position.y as i32 - window_size.height as i32,
                };
                let _ = window.set_position(tauri::Position::Physical(physical_pos));
            }
            let _ = window.show();
            let _ = window.set_focus();
        }
        Err(_) => {}
    }
}

fn install_tray(app: &AppHandle) -> Result<(), String> {
    let menu = events_menu(app)?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| handle_tray_menu(app, event.id.as_ref()))
        .on_tray_icon_event(handle_tray_click);
    #[cfg(target_os = "macos")]
    {
        builder = builder.title("Event in 2mins").icon_as_template(true);
    }
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app).map_err(|err| err.to_string())?;
    Ok(())
}

pub async fn update_try_app(app: &AppHandle) -> Result<(), String> {
    let menu = events_menu(app)?;
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return install_tray(app);
    };
    tray.set_menu(Some(menu)).map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_accounts(window: Window) -> Result<Vec<GoogleAuthToken>, String> {
    Ok(window
        .app_handle()
        .state::<AppState>()
        .calendars
        .get_tokens())
}

#[tauri::command]
async fn remove_account(window: Window, email: String) -> Result<(), String> {
    let handle = window.app_handle();
    let outcome = handle
        .state::<AppState>()
        .calendars
        .remove_account(&email)?;
    handle.state::<AppState>().calendars.save()?;
    if outcome.open_sign_in {
        let _ = open_auth_window(&handle);
    }
    let _ = update_try_app(&handle).await;
    Ok(())
}

#[tauri::command]
async fn disable_account(window: Window, email: String) -> Result<(), String> {
    let handle = window.app_handle();
    handle
        .state::<AppState>()
        .calendars
        .disable_account(&email)?;
    handle.state::<AppState>().calendars.save()?;
    Ok(())
}

#[tauri::command]
async fn enable_account(window: Window, email: String) -> Result<(), String> {
    let handle = window.app_handle();
    handle
        .state::<AppState>()
        .calendars
        .enable_account(&email)?;
    handle.state::<AppState>().calendars.save()?;
    Ok(())
}

#[tauri::command]
async fn sign_in_again(window: Window, _email: String) -> Result<(), String> {
    open_auth_window(&window.app_handle())
}

#[tauri::command]
async fn hide_calendar(window: Window, email: String, calendar_id: String) -> Result<(), String> {
    println!("Hide calendar");
    let handle = window.app_handle();
    let _ = handle
        .state::<AppState>()
        .preferences
        .lock()
        .await
        .hide_calendar(email.clone(), calendar_id)
        .await;

    let preferences = handle
        .state::<AppState>()
        .preferences
        .lock()
        .await
        .get_state();

    handle
        .state::<AppState>()
        .calendars
        .set_preferences(&email, &preferences);
    Ok(())
}

#[tauri::command]
async fn show_calendar(window: Window, email: String, calendar_id: String) -> Result<(), String> {
    println!("Show calendar");
    let handle = window.app_handle();
    let _ = handle
        .state::<AppState>()
        .preferences
        .lock()
        .await
        .show_calendar(email.clone(), calendar_id)
        .await;

    let preferences = handle
        .state::<AppState>()
        .preferences
        .lock()
        .await
        .get_state();

    handle
        .state::<AppState>()
        .calendars
        .set_preferences(&email, &preferences);
    Ok(())
}

#[tauri::command]
async fn get_preferences(window: Window) -> Result<Preferences, String> {
    println!("Get Preferences");
    let preferences = window
        .app_handle()
        .state::<AppState>()
        .preferences
        .lock()
        .await
        .get_state();

    Ok(preferences)
}

#[tokio::main]
async fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            app_loaded,
            start_google_login,
            cancel_google_login,
            open_sign_in_page,
            show_alert,
            dismiss_alert,
            schedule_events,
            list_accounts,
            remove_account,
            disable_account,
            enable_account,
            hide_calendar,
            show_calendar,
            get_preferences,
            sign_in_again,
        ])
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if window.label() == "main" {
                    window.hide().unwrap();
                    api.prevent_close();
                }
            }
            tauri::WindowEvent::Focused(false) => {
                if window.label() == "main" {
                    window.hide().unwrap();
                }

                if window.label() == "alert" && !cfg!(debug_assertions) {
                    window.show().unwrap();
                    window.set_focus().unwrap();
                }
            }
            tauri::WindowEvent::Resized(size) => {
                if window.label() == "alert" {
                    println!("Resized {:?}", size);
                    let app = window.app_handle();
                    let state = app.state::<AppState>();
                    if let Ok(initial_size) = state.alert_size.lock() {
                        println!("Initial size {:?}", &initial_size);
                        window.set_size(initial_size.to_owned()).unwrap();
                        let position = state.alert_position.lock().unwrap();
                        println!("Initial position {:?}", &position);
                        window.set_position(position.to_owned()).unwrap();
                    };
                }
            }
            _ => {}
        })
        .setup(|app| {
            install_tray(app.handle()).expect("failed to create the tray icon");

            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let window = app.get_webview_window("main").unwrap();
            window.hide().expect("Failed to hide main window");

            #[cfg(target_os = "macos")]
            window.set_always_on_top(false).unwrap();

            let handle = app.handle().clone();
            let shared_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                // let shared_handle = handle.clone();
                match shared_handle.updater() {
                    Ok(updater) => match updater.check().await {
                        Ok(Some(update)) => {
                            let _ = update.download_and_install(|_, _| {}, || {}).await;
                        }
                        Ok(None) => println!("Notor update: None"),
                        Err(e) => println!("Notor update failed: {e}"),
                    },
                    Err(e) => {
                        println!("Notor Updater not configured: {e}");
                    }
                }
            });
            // let boxed_handle = Box::new(handle);

            thread::spawn(move || {
                server::start(handle).unwrap();
            });

            let is_debug_mode = if cfg!(debug_assertions) { true } else { false };

            // Enable app auto launch
            let autostart = autostart::update(!is_debug_mode);
            if autostart.is_ok() {
                println!(
                    "Auto start {}",
                    if !is_debug_mode {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
            }

            Ok(())
        });

    app.run(tauri::generate_context!())
        .expect("error while running tauri application");
}
