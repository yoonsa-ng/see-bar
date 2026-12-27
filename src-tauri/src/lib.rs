mod alerts;
pub mod claude_plan;
mod clipboard;
mod commands;
pub mod db;
#[cfg(debug_assertions)]
pub mod dev_seed;
pub mod error;
mod gateway;
#[cfg_attr(target_os = "macos", path = "hello_mac.rs")]
#[cfg_attr(target_os = "linux", path = "hello_linux.rs")]
mod hello;
mod logo;
pub mod plans;
mod providers;
mod refresh;
mod session;
mod settings;
mod shell;
pub mod vault;

use commands::AppState;
use shell::dock;
use std::sync::Mutex;
use tauri::{Manager, RunEvent, WindowEvent};

/// The same through the system's own dialog program; the text goes in as
/// arguments, never as part of a script.
#[cfg(not(windows))]
fn say_cannot_start(text: &str) {
    let title = "See Bar";
    let run = |exe: &str, args: &[&str]| std::process::Command::new(exe).args(args).status().is_ok();
    if cfg!(target_os = "macos") {
        let script = "on run a\ndisplay alert (item 1 of a) message (item 2 of a) as critical\nend run";
        run("/usr/bin/osascript", &["-e", script, title, text]);
    } else {
        let _ = run("zenity", &["--error", "--no-markup", "--title", title, "--text", text])
            || run("kdialog", &["--title", title, "--error", text]);
    }
}

/// There is no panel yet to show this in, and closing without a word looks
/// like See Bar doesn't start at all.
fn cannot_start(why: &str) {
    eprintln!("could not open the vault: {why}");
    let at = db::data_dir().map(|d| d.join("vault.db").display().to_string()).unwrap_or_default();
    let text = format!("See Bar couldn't open its vault, so it didn't start. Nothing was changed.\n\n{why}\n\n{at}");
    #[cfg(not(windows))]
    say_cannot_start(&text);
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW};
        MessageBoxW(None, &windows::core::HSTRING::from(text), windows::core::w!("See Bar"), MB_ICONERROR | MB_SETFOREGROUND);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    dock::before_gtk();
    // `--no-dock`: run as a floating window (development), so a crashing dev
    // build never leaves a reserved strip behind.
    let no_dock = std::env::args().any(|a| a == "--no-dock");

    // Give the strip back even if we panic.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        dock::emergency_remove();
        prev_hook(info);
    }));

    let conn = match db::data_dir().and_then(|dir| db::open(&dir.join("vault.db"))) {
        Ok(c) => c,
        Err(e) => return cannot_start(&e.to_string()),
    };

    // An isolated dev panel keeps its own WebView2 profile too, or the
    // installed app's browser process would host its page.
    if let Some(dir) = db::dev_data_dir() {
        // SAFETY: single-threaded here, before any other thread starts.
        unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", dir.join("EBWebView")) };
    }
    // Two workers are plenty here; the default is one per processor core.
    // Slow work (Hello, dialogs, command-line tools) has its own threads.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
    if let Ok(rt) = &runtime {
        tauri::async_runtime::set(rt.handle().clone());
    }
    // Raw mouse and keyboard input is never used here, and hearing about every
    // mouse move costs more than the rest of the app together.
    let mut builder = tauri::Builder::default().device_event_filter(tauri::DeviceEventFilter::Always);
    // Must be first: a second launch just brings the running panel back. An
    // isolated dev panel (debug + SEE_BAR_DATA_DIR) runs beside it instead.
    if db::dev_data_dir().is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| shell::show(app)));
    }
    // Opening at login leaves the user's app in front.
    #[cfg(target_os = "macos")]
    let builder = builder.activate_ignoring_other_apps(false);
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut app = builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .manage(AppState { db: Mutex::new(conn) })
        .setup(move |app| {
            let s = settings::load(&app.state::<AppState>().conn());
            let win = app.get_webview_window(shell::MAIN).expect("main window");
            #[cfg(target_os = "macos")]
            {
                use tauri::Emitter;
                let app = app.handle().clone();
                let _ = dock::ON_POINTER.set(Box::new(move |inside| {
                    let _ = app.emit_to(shell::MAIN, "pointer-inside", inside);
                }));
            }
            dock::init(
                dock::native(&win)?,
                dock::DockConfig {
                    enabled: !no_dock,
                    width: s.width,
                    auto_collapse: s.auto_collapse,
                    topmost: s.always_on_top,
                },
            );
            win.show()?;
            shell::tray::build(app.handle())?;
            session::start(app.handle().clone());
            refresh::start(app.handle().clone());
            claude_plan::listen(app.handle().clone());
            gateway::start(app.handle().clone());
            // Best effort: the panel works without Claude Code.
            if let Err(e) = claude_plan::upgrade() {
                eprintln!("claude plan: {e}");
            }
            {
                let state = app.state::<AppState>();
                shell::tray::set_low(app.handle(), alerts::any_low(&state.conn()));
            }
            if !no_dock {
                dock::spawn_watchdog(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|w, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                // Alt+F4 / close: hide to tray; only tray Quit exits.
                api.prevent_close();
                shell::hide(w.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_providers,
            commands::list_keys,
            commands::add_key,
            commands::rename_key,
            commands::remove_key,
            commands::set_website,
            commands::vault_location,
            commands::get_panel,
            commands::save_settings,
            commands::dock_hover,
            commands::dock_preview_width,
            commands::hide_panel,
            commands::panel_resting,
            commands::lock_status,
            commands::unlock_vault,
            commands::lock_vault,
            commands::copy_key,
            commands::reveal_key,
            commands::refresh_keys,
            commands::refresh_stale,
            commands::refresh_status,
            commands::set_admin_key,
            commands::remove_admin_key,
            commands::set_budget,
            commands::set_threshold,
            commands::add_manual_balance,
            commands::key_history,
            commands::reorder_keys,
            commands::set_key_bound,
            commands::export_vault,
            commands::import_vault,
            commands::claude_plan,
            commands::claude_plan_connect,
            commands::claude_plan_disconnect,
            commands::claude_plan_show,
            commands::open_billing,
            commands::open_key_page,
            commands::local_api,
            commands::local_api_set,
            commands::local_api_order,
            commands::local_api_copy_password,
            commands::local_api_new_password,
            commands::local_api_models,
            commands::local_api_test,
            commands::open_claude_usage,
            commands::plan_row,
            commands::plan_row_show,
            commands::plan_row_check,
        ])
        .build(tauri::generate_context!())
        .expect("error while building See Bar");
    // No Dock icon, not even a flash of one while starting.
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    app.run(|_app, ev| match ev {
        RunEvent::Exit => {
            clipboard::clear_pending(dock::hwnd());
            dock::remove();
        }
        // Opened again from Finder or Spotlight.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => shell::show(_app),
        _ => {}
    });
}
