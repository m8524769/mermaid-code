use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use rust_i18n::t;

// Native-menu / dialog translations live in src-tauri/locales/{en,zh-CN}.yml.
// The active locale is resolved from the frontend-written locale.json at startup.
rust_i18n::i18n!("locales");

mod mcp;
mod agent;
pub mod acp;

struct OpenedFiles(Mutex<Vec<String>>);
#[cfg(target_os = "linux")]
struct LinuxClipboard(Mutex<Option<arboard::Clipboard>>);
pub(crate) struct McpServerState(pub tokio::sync::Mutex<Option<mcp::McpServer>>);
struct MenuHandles {
    file: Submenu<tauri::Wry>,
    view: Submenu<tauri::Wry>,
    window: Submenu<tauri::Wry>,
    help: Submenu<tauri::Wry>,
}
// Holds the "Open Recent ▶" submenu so update_recent_folders can mutate it at runtime.
struct RecentFoldersMenuState(Mutex<Submenu<tauri::Wry>>);
// Monotonically increasing counter to ensure unique menu item IDs on each update_recent call.
// muda caches IDs globally; reusing the same ID after remove() can fail on some platforms.
static RECENT_MENU_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[tauri::command]
fn popup_submenu(app: tauri::AppHandle, menu_id: String, x: f64, y: f64) {
    let Some(state) = app.try_state::<MenuHandles>() else { return };
    let Some(win) = app.get_webview_window("main") else { return };
    let pos = tauri::Position::Logical(tauri::LogicalPosition { x, y });
    let _ = match menu_id.as_str() {
        "file" => win.popup_menu_at(&state.file, pos),
        "view" => win.popup_menu_at(&state.view, pos),
        "window" => win.popup_menu_at(&state.window, pos),
        "help" => win.popup_menu_at(&state.help, pos),
        _ => Ok(()),
    };
}

#[tauri::command]
fn update_recent(app: tauri::AppHandle, folders: Vec<String>, files: Vec<String>) {
    let Some(state) = app.try_state::<RecentFoldersMenuState>() else { return };
    let guard = state.0.lock().unwrap();
    let gen = RECENT_MENU_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Remove all current items from the submenu
    if let Ok(items) = guard.items() {
        for item in items {
            let _ = guard.remove(&item);
        }
    }
    let has_folders = !folders.is_empty();
    let has_files = !files.is_empty();
    if !has_folders && !has_files {
        let _ = MenuItem::with_id(&app, format!("recent-empty-{gen}"), t!("menu_no_recent_items"), false, None::<&str>)
            .map(|item| guard.append(&item));
        return;
    }
    for (i, path) in folders.iter().enumerate() {
        let id = format!("open-recent-folder-{gen}-{i}");
        if let Ok(item) = MenuItem::with_id(&app, id, path, true, None::<&str>) {
            let _ = guard.append(&item);
        }
    }
    if has_folders && has_files {
        if let Ok(sep) = PredefinedMenuItem::separator(&app) {
            let _ = guard.append(&sep);
        }
    }
    for (i, path) in files.iter().enumerate() {
        let id = format!("open-recent-file-{gen}-{i}");
        if let Ok(item) = MenuItem::with_id(&app, id, path, true, None::<&str>) {
            let _ = guard.append(&item);
        }
    }
}

#[tauri::command]
async fn update_mcp_context(app: tauri::AppHandle, context: mcp::ContextData) {
    let state = app.state::<McpServerState>();
    let guard = state.0.lock().await;
    if let Some(server) = guard.as_ref() {
        *server.context.lock().unwrap() = context;
    }
}

#[tauri::command]
fn get_opened_files(app: tauri::AppHandle) -> Vec<String> {
    let state = app.state::<OpenedFiles>();
    let mut files = state.0.lock().unwrap();
    let result = files.clone();
    files.clear();
    result
}

#[tauri::command]
async fn start_mcp_server(app: tauri::AppHandle) -> Result<u16, String> {
    // Hold the lock across the entire start sequence to prevent TOCTOU race
    let state = app.state::<McpServerState>();
    let mut guard = state.0.lock().await;
    if guard.is_some() {
        return Ok(mcp::MCP_SERVER_PORT);
    }
    let server = mcp::McpServer::start(app.clone()).await?;
    *guard = Some(server);
    Ok(mcp::MCP_SERVER_PORT)
}

#[tauri::command]
async fn stop_mcp_server(app: tauri::AppHandle) {
    let state = app.state::<McpServerState>();
    let mut guard = state.0.lock().await;
    if let Some(mut server) = guard.take() {
        server.stop();
    }
}

#[tauri::command]
async fn get_mcp_port(app: tauri::AppHandle) -> Option<u16> {
    let state = app.state::<McpServerState>();
    let guard = state.0.lock().await;
    guard.as_ref().map(|_| mcp::MCP_SERVER_PORT)
}

#[tauri::command]
fn copy_image_to_clipboard(
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] app: tauri::AppHandle,
    png_base64: String,
) -> Result<(), String> {
    use arboard::{Clipboard, ImageData};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use image::GenericImageView;
    use std::borrow::Cow;

    let bytes = STANDARD.decode(&png_base64).map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let (width, height) = img.dimensions();
    let image_data = ImageData {
        width: width as usize,
        height: height as usize,
        bytes: Cow::Owned(rgba.into_raw()),
    };
    // On Linux, dropping the last arboard::Clipboard drops X11/Wayland selection
    // ownership so the copied image disappears immediately unless a clipboard
    // manager takes over. Keep a shared instance alive in Tauri state instead.
    #[cfg(target_os = "linux")]
    {
        let state = app.state::<LinuxClipboard>();
        let mut guard = state.0.lock().map_err(|e| e.to_string())?;
        if guard.is_none() {
            *guard = Some(Clipboard::new().map_err(|e| e.to_string())?);
        }
        let res = guard
            .as_mut()
            .unwrap()
            .set_image(image_data)
            .map_err(|e| e.to_string());
        if res.is_err() {
            *guard = None;
        }
        res
    }
    #[cfg(not(target_os = "linux"))]
    {
        Clipboard::new()
            .map_err(|e| e.to_string())?
            .set_image(image_data)
            .map_err(|e| e.to_string())
    }
}

fn filter_mmd_paths(paths: Vec<std::path::PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|p| {
            p.extension()
                .map(|ext| {
                    let ext = ext.to_string_lossy().to_lowercase();
                    ext == "mmd" || ext == "mermaid"
                })
                .unwrap_or(false)
        })
        .filter_map(|p| p.to_str().map(|s| s.to_string()))
        .collect()
}

/// Extend the fs scope with OS-delivered paths (file-association launches,
/// single-instance forwards, macOS "Open with", startup restores, drag-drop).
/// Native dialog picks are auto-allowed by tauri-plugin-dialog, but these paths
/// are not — without this, frontend read/watch calls fail for anything outside
/// the static capability scope (fs:scope-home-recursive covers only $HOME).
fn allow_paths_in_fs_scope(app: &tauri::AppHandle, paths: &[String]) {
    use tauri_plugin_fs::FsExt;
    let Some(scope) = app.try_fs_scope() else { return };
    for p in paths {
        let path = std::path::Path::new(p);
        if path.is_dir() {
            // Folders need recursive access (sidebar tree, thumbnails) — the same
            // granularity the dialog plugin grants for directory picks.
            let _ = scope.allow_directory(path, true);
            continue;
        }
        let _ = scope.allow_file(path);
        // Parent dir: fileState.openFile watches it for external changes.
        if let Some(parent) = path.parent() {
            let _ = scope.allow_directory(parent, false);
        }
    }
}

#[tauri::command]
fn allow_fs_paths(app: tauri::AppHandle, paths: Vec<String>) {
    allow_paths_in_fs_scope(&app, &paths);
}

fn emit_open_files(app: &tauri::AppHandle, paths: Vec<std::path::PathBuf>) {
    let filtered = filter_mmd_paths(paths);
    if !filtered.is_empty() {
        allow_paths_in_fs_scope(app, &filtered);
        let _ = app.emit("open-files", filtered);
    }
}

/// Resolve the UI locale: prefer the frontend-written `locale.json` in the app
/// config dir, then the OS locale, then English. Normalized to a locale we ship
/// translations for (`en` / `zh-CN`).
fn resolve_locale(app: &tauri::AppHandle) -> String {
    let from_file = app
        .path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("locale.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["locale"].as_str().map(str::to_string));
    let raw = from_file.or_else(tauri_plugin_os::locale).unwrap_or_default();
    if raw.to_lowercase().starts_with("zh") {
        "zh-CN".to_string()
    } else {
        "en".to_string()
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .manage(OpenedFiles(Mutex::new(vec![])))
        .manage(McpServerState(tokio::sync::Mutex::new(None)))
        .manage(agent::AgentManagerState(tokio::sync::Mutex::new(agent::AgentManager::default())));
    #[cfg(target_os = "linux")]
    let builder = builder.manage(LinuxClipboard(Mutex::new(None)));
    builder
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // Focus the main window when a second instance is launched
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
            // Forward file paths from the new instance's args (Windows/Linux already running)
            let paths: Vec<std::path::PathBuf> = args
                .into_iter()
                .skip(1)
                .map(std::path::PathBuf::from)
                .filter(|p| p.exists())
                .collect();
            emit_open_files(app, paths);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(
            // Intercept external navigation and open in system browser
            tauri::plugin::Builder::<tauri::Wry>::new("navigation-guard")
                .on_navigation(|webview, url| {
                    let s = url.as_str();
                    // Allow all Tauri internal URLs and blob URLs
                    if s.starts_with("tauri://")
                        || s.starts_with("http://tauri.localhost")
                        || s.starts_with("https://tauri.localhost")
                        || s.starts_with("blob:")
                        || s.starts_with("data:")
                    {
                        return true;
                    }
                    #[cfg(debug_assertions)]
                    if s.starts_with("http://localhost:3000") {
                        return true;
                    }
                    // External URL — prompt user
                    let url_owned = s.to_string();
                    let app = webview.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
                        let confirmed = app
                            .dialog()
                            .message(t!("dialog_trust_link", url = url_owned).to_string())
                            .title(t!("dialog_external_link_title").to_string())
                            .buttons(MessageDialogButtons::OkCancelCustom(
                                t!("dialog_open_in_browser").to_string(),
                                t!("dialog_cancel").to_string(),
                            ))
                            .blocking_show();
                        if confirmed {
                            let _ = open::that(&url_owned);
                        }
                    });
                    false
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            copy_image_to_clipboard,
            get_opened_files,
            allow_fs_paths,
            start_mcp_server,
            stop_mcp_server,
            get_mcp_port,
            update_mcp_context,
            popup_submenu,
            update_recent,
            agent::start_agent_session,
            agent::list_agent_runs,
            agent::send_agent_message,
            agent::kill_agent_run,
            agent::respond_agent_permission,
            agent::set_agent_permission_mode,
            agent::list_folder_sessions,
            agent::load_session_history,
            agent::delete_session,
            agent::check_agent_cli,
            agent::ensure_agent_ready,
        ])
        .setup(|app| {
            // Resolve the UI locale (written by the frontend to locale.json),
            // falling back to the OS locale, then English. Must run before the
            // native menu is built so its labels are localized.
            rust_i18n::set_locale(&resolve_locale(app.handle()));

            // macOS App menu (always first on macOS)
            #[cfg(target_os = "macos")]
            let app_menu = Submenu::with_items(
                app,
                "Mermaid Code",
                true,
                &[
                    &PredefinedMenuItem::about(app, None, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::services(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::hide(app, None)?,
                    &PredefinedMenuItem::hide_others(app, None)?,
                    &PredefinedMenuItem::show_all(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::quit(app, None)?,
                ],
            )?;

            let open_recent_menu = Submenu::with_items(
                app,
                t!("menu_open_recent"),
                true,
                &[
                    &MenuItem::with_id(app, "recent-empty", t!("menu_no_recent_folders"), false, None::<&str>)?,
                ],
            )?;

            let file_menu = Submenu::with_items(
                app,
                t!("menu_file"),
                true,
                &[
                    &MenuItem::with_id(app, "open-file", t!("menu_open_file"), true, Some("CmdOrCtrl+O"))?,
                    &MenuItem::with_id(app, "open-folder", t!("menu_open_folder"), true, Some("CmdOrCtrl+Shift+O"))?,
                    &open_recent_menu,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, "save", t!("menu_save"), true, None::<&str>)?,
                    &MenuItem::with_id(app, "save-as", t!("menu_save_as"), true, None::<&str>)?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, "close-tab", t!("menu_close_tab"), true, None::<&str>)?,
                    &PredefinedMenuItem::close_window(app, None)?,
                ],
            )?;

            let edit_menu = Submenu::with_items(
                app,
                t!("menu_edit"),
                true,
                &[
                    &PredefinedMenuItem::undo(app, None)?,
                    &PredefinedMenuItem::redo(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                ],
            )?;

            let view_menu = Submenu::with_items(
                app,
                t!("menu_view"),
                true,
                &[
                    &MenuItem::with_id(app, "toggle-explorer", t!("menu_toggle_explorer"), true, Some("CmdOrCtrl+B"))?,
                    &MenuItem::with_id(app, "toggle-editor", t!("menu_toggle_editor"), true, None::<&str>)?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, "toggle-presentation", t!("menu_toggle_presentation"), true, Some("CmdOrCtrl+Shift+F"))?,
                ],
            )?;

            let window_menu = Submenu::with_items(
                app,
                t!("menu_window"),
                true,
                &[
                    &PredefinedMenuItem::minimize(app, None)?,
                    &PredefinedMenuItem::maximize(app, None)?,
                    #[cfg(target_os = "macos")]
                    &PredefinedMenuItem::fullscreen(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::bring_all_to_front(app, None)?,
                ],
            )?;

            let help_menu = Submenu::with_items(
                app,
                t!("menu_help"),
                true,
                &[
                    &MenuItem::with_id(app, "help-github", t!("menu_github"), true, None::<&str>)?,
                    &MenuItem::with_id(app, "help-issue", t!("menu_report_issue"), true, None::<&str>)?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, "help-changelog", t!("menu_whats_new"), true, None::<&str>)?,
                ],
            )?;

            #[cfg(target_os = "macos")]
            let menu = Menu::with_items(app, &[&app_menu, &file_menu, &edit_menu, &view_menu, &window_menu, &help_menu])?;
            #[cfg(target_os = "windows")]
            let menu = Menu::with_items(app, &[&file_menu, &edit_menu, &view_menu, &window_menu, &help_menu])?;
            // On Linux GTK3, muda does not support the predefined Window items
            // (minimize/maximize/bring_all_to_front), which would leave an empty Window menu.
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let menu = Menu::with_items(app, &[&file_menu, &edit_menu, &view_menu, &help_menu])?;

            app.set_menu(menu)?;
            app.on_menu_event(|app, event| {
                let _ = app.emit("menu", event.id().as_ref());
            });

            // Store submenu handles for popup_submenu command
            app.manage(MenuHandles {
                file: file_menu,
                view: view_menu,
                window: window_menu,
                help: help_menu,
            });
            app.manage(RecentFoldersMenuState(Mutex::new(open_recent_menu)));

            #[cfg(debug_assertions)]
            {
                app.get_webview_window("main").unwrap().open_devtools();
            }

            // Capture login shell environment once at startup so packaged apps inherit
            // PATH, custom API keys/base URLs, and proxy settings from `.zshrc`/`.zprofile`.
            #[cfg(not(target_os = "windows"))]
            {
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let env = agent::capture_shell_env().await.unwrap_or_default();
                    let state = app_handle.state::<agent::AgentManagerState>();
                    state.0.lock().await.set_shell_env(env);
                });
            }
            // Windows & Linux: handle files passed as CLI args on first launch ("Open with")
            #[cfg(not(target_os = "macos"))]
            {
                let paths: Vec<std::path::PathBuf> = std::env::args()
                    .skip(1)
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.exists())
                    .map(|p| {
                        #[cfg(target_os = "linux")]
                        if !p.is_absolute() {
                            return std::fs::canonicalize(&p)
                                .or_else(|_| std::env::current_dir().map(|d| d.join(&p)))
                                .unwrap_or(p);
                        }
                        p
                    })
                    .collect();
                let filtered = filter_mmd_paths(paths);
                if !filtered.is_empty() {
                    allow_paths_in_fs_scope(app.handle(), &filtered);
                    app.state::<OpenedFiles>().0.lock().unwrap().extend(filtered);
                }
            }
            // Windows: remove native title bar
            #[cfg(windows)]
            {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_decorations(false);
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Stop MCP server and persistent ACP agents when app exits (covers Dock quit, Command+Q, etc.)
            if matches!(event, tauri::RunEvent::Exit) {
                let server = app.state::<McpServerState>().0.blocking_lock().take();
                if let Some(mut s) = server {
                    s.stop();
                }
                let runtimes: Vec<_> = app
                    .state::<agent::AgentManagerState>()
                    .0
                    .blocking_lock()
                    .acp_runtimes
                    .drain()
                    .map(|(_, rt)| rt)
                    .collect();
                for rt in runtimes {
                    rt.shutdown_sync();
                }
                #[cfg(target_os = "linux")]
                if let Ok(mut guard) = app.state::<LinuxClipboard>().0.lock() {
                    let _ = guard.take();
                }
            }
            // macOS: handle files opened via Finder / "Open with"
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = event {
                let paths: Vec<std::path::PathBuf> = urls
                    .iter()
                    .filter_map(|u| u.to_file_path().ok())
                    .collect();
                let filtered = filter_mmd_paths(paths);
                if !filtered.is_empty() {
                    // Store in state — frontend pulls via get_opened_files() on mount.
                    // Also emit for the case where the app is already running and fully loaded.
                    allow_paths_in_fs_scope(app, &filtered);
                    app.state::<OpenedFiles>().0.lock().unwrap().extend(filtered.clone());
                    let _ = app.emit("open-files", filtered);
                }
            }
        });
}
