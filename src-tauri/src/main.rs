#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod arena;
mod commands;
mod document_check;
mod printing;
mod productivity;
mod updater;

use commands::AppState;
use keel_core::lan_host::{generate_pairing_pin, LanHostManager};
use keel_core::runtime::RuntimeManager;
use keel_core::sessions::{default_config_dir, default_data_dir, load_config};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{Emitter, Listener, Manager, RunEvent};
use tokio::sync::Mutex;

/// Bring the window back from the tray, the taskbar, or behind other windows.
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Keel was opened while it is already running (often hidden in the tray): show
/// that window and pass on the folder or setup request, instead of starting a
/// second copy that fights over the phone port and the saved chats.
fn handle_second_launch(app: &tauri::AppHandle, args: &[String], cwd: &str) {
    show_main_window(app);
    let workspace = second_launch_workspace(args, cwd);
    let setup = setup_request_arg(args);
    if workspace.is_none() && setup.is_none() {
        return;
    }
    if let Some(request) = setup {
        if let Ok(mut slot) = app.state::<AppState>().setup_request.lock() {
            *slot = Some(request);
        }
    }
    let _ = app.emit("keel://second-launch", workspace);
}

/// Relative folders belong to the terminal that ran the command, not to the
/// Keel that is already open.
fn second_launch_workspace(args: &[String], cwd: &str) -> Option<String> {
    let raw = extract_workspace_arg(args)?;
    let path = std::path::Path::new(cwd).join(raw);
    keel_core::tools::validate_workspace_root(&path)
        .ok()
        .map(|canon| canon.to_string_lossy().into_owned())
}

/// Tray entry point. Kept out of the builder chain so a headless smoke run can
/// skip it: Xvfb has no status-notifier host and tray creation would fail loudly.
fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    let open = MenuItem::with_id(app, "open", "Open Keel", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Keel", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut builder = TrayIconBuilder::with_id("keel-tray")
        .tooltip("Keel Desktop")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

const NATIVE_SMOKE_SCRIPT: &str = r#"
(async () => {
    const ready = window.__KEEL_READY__;
    const error = window.__KEEL_STARTUP_ERROR__;
    if ((!ready && !error) || window.__KEEL_SMOKE_RUNNING__) return;
    window.__KEEL_SMOKE_RUNNING__ = true;
    const payload = {
        ready: Boolean(ready),
        composer: Boolean(document.getElementById('prompt-input')),
        preset: ready?.preset,
        error
    };
    if (ready) {
        try {
            const [result] = await window.__TAURI__.core.invoke('run_document_check', {
                runId: 'native-smoke-photo',
                documents: [{id: 'photo', name: 'blank.png', text: 'OCR fallback', image_only: true}],
                questions: [{id: 'question', kind: 'yes_no', prompt: 'Is there an amount due?'}]
            });
            payload.unreadablePhoto = result?.document_id === 'photo'
                && result.answers.length === 0
                && result.error.startsWith('No text was extracted');

            // A webview without its sound parts stops completely when it plays
            // something, and this script then never reports back.
            const { encodePcm16Wav, wavToBase64 } = await import('./voice.js');
            const clip = new Audio(`data:audio/wav;base64,${wavToBase64(encodePcm16Wav(new Float32Array(8000)))}`);
            payload.sound = await new Promise((resolve) => {
                clip.oncanplaythrough = () => resolve(true);
                clip.onerror = () => resolve(false);
                setTimeout(() => resolve(false), 8000);
            });
            clip.play().catch(() => {}); // a build machine may have no speaker
            await new Promise((resolve) => setTimeout(resolve, 1500));

            const { renderViewer } = await import('./viewers.js');
            const preview = document.createElement('div');
            document.body.append(preview);
            const interaction = new Promise((resolve) => {
                const complete = (event) => {
                    if (event.source !== preview.querySelector('iframe')?.contentWindow
                        || event.data?.type !== 'keel:smoke-preview') return;
                    clearTimeout(timeout);
                    window.removeEventListener('message', complete);
                    resolve(event.origin === 'null' && event.data.isolated && event.data.clicked);
                };
                const timeout = setTimeout(() => {
                    window.removeEventListener('message', complete);
                    resolve(false);
                }, 5000);
                window.addEventListener('message', complete);
            });
            renderViewer(preview, 'index.html', `<!doctype html>
                <button onclick="this.textContent = 'Added'">Add</button>
                <script>
                    const button = document.querySelector('button');
                    button.click();
                    let isolated = false;
                    try { void parent.document; } catch { isolated = true; }
                    addEventListener('securitypolicyviolation', (event) => {
                        if (event.effectiveDirective !== 'connect-src') return;
                        parent.postMessage({
                            type: 'keel:smoke-preview',
                            clicked: button.textContent === 'Added',
                            isolated
                        }, '*');
                    });
                    fetch('https://preview-smoke.invalid/').catch(() => {});
                </script>`);
            payload.isolatedPreview = await interaction;
        } catch (error) {
            payload.error = String(error);
        }
    }

    await window.__TAURI__.event.emit('keel://native-smoke-result', payload);
})();
"#;

fn extract_workspace_arg(args: &[String]) -> Option<String> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--smoke-test" || arg == "--ui-smoke-test" {
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--root=")
            .or_else(|| arg.strip_prefix("--workspace="))
        {
            if !val.trim().is_empty() {
                return Some(val.to_string());
            }
            continue;
        }
        if arg == "--root" || arg == "--workspace" {
            if let Some(val) = iter.next() {
                if !val.trim().is_empty() {
                    return Some(val.clone());
                }
            }
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg.clone());
    }
    None
}

/// `--setup-local-ai` starts guided setup with the offered model as soon as the
/// window is ready; `--setup-local-ai=<id>` names the offered or lighter model.
/// The person already chose to install in the screen that launched Keel.
fn setup_request_arg(args: &[String]) -> Option<String> {
    args.iter().skip(1).find_map(|arg| {
        if arg == "--setup-local-ai" {
            Some(String::new())
        } else {
            arg.strip_prefix("--setup-local-ai=")
                .map(|id| id.trim().to_string())
        }
    })
}

fn resolve_startup_workspace(args: &[String]) -> Option<String> {
    let raw = extract_workspace_arg(args)?;
    let path = std::path::PathBuf::from(&raw);
    match keel_core::tools::validate_workspace_root(&path) {
        Ok(canon) => Some(canon.to_string_lossy().into_owned()),
        Err(error) => {
            eprintln!("Ignoring startup folder `{raw}`: {error}");
            None
        }
    }
}

/// One place, because the macro embeds the whole interface each time.
pub(crate) fn app_context() -> tauri::Context {
    tauri::generate_context!()
}

fn main() {
    // AppImage launchers export their own library paths; undo that before any
    // child process (ffmpeg, git, MCP servers) inherits them.
    keel_core::appimage::sanitize_process_env();
    let cli_args: Vec<String> = std::env::args().collect();
    if cli_args.iter().any(|a| a == "--smoke-test") {
        println!(
            "keel-desktop {} smoke-test ok (core={}, models={})",
            env!("CARGO_PKG_VERSION"),
            keel_core::version(),
            keel_core::models::default_catalog().len()
        );
        return;
    }

    if cli_args.iter().any(|a| a == "--update") {
        let check = cli_args.iter().any(|a| a == "--check");
        std::process::exit(updater::run_from_terminal(&default_data_dir(), check));
    }

    // A first-login screen outside the app shows what one-click setup would
    // download, then hands off with `--setup-local-ai=<model id>`.
    if cli_args.iter().any(|a| a == "--setup-plan") {
        let cfg = load_config(&default_config_dir());
        let data = default_data_dir();
        let plan = keel_core::setup::offered_plan(&data, cfg.llama_server_path.as_deref());
        let installed: Vec<String> = keel_core::models::list_models(&data, &cfg.custom_model_paths)
            .into_iter()
            .filter(|model| model.installed && !model.damaged)
            .map(|model| model.id)
            .collect();
        let offer = keel_core::setup::offer(&plan, &installed);
        println!(
            "{}",
            serde_json::to_string(&offer).expect("setup offer serializes")
        );
        return;
    }

    let ui_smoke = cli_args.iter().any(|a| a == "--ui-smoke-test");
    if !ui_smoke {
        keel_core::sessions::keep_folders_private();
    }
    let setup_request = (!ui_smoke).then(|| setup_request_arg(&cli_args)).flatten();
    let initial_workspace = if ui_smoke {
        None
    } else {
        resolve_startup_workspace(&cli_args)
    };
    let smoke_root = ui_smoke
        .then(|| std::env::temp_dir().join(format!("keel_ui_smoke_{}", uuid::Uuid::new_v4())));
    let config_dir = smoke_root
        .as_ref()
        .map(|p| p.join("config"))
        .unwrap_or_else(default_config_dir);
    let data_dir = smoke_root
        .as_ref()
        .map(|p| p.join("data"))
        .unwrap_or_else(default_data_dir);
    if !ui_smoke {
        updater::record_install(&data_dir);
    }
    let mut cfg = load_config(&config_dir);
    let keel_cli_available = keel_core::harnesses::detect_harnesses()
        .iter()
        .any(|harness| harness.id == "keel-cli" && harness.available);
    if cfg.adopt_keel_cli_if_unpinned(keel_cli_available) {
        let _ = keel_core::sessions::save_config(&config_dir, &cfg);
    }
    if let Some(ref ws) = initial_workspace {
        cfg.recent_workspaces.retain(|w| w != ws);
        cfg.recent_workspaces.insert(0, ws.clone());
        cfg.recent_workspaces.truncate(10);
        let _ = keel_core::sessions::save_config(&config_dir, &cfg);
    }
    if cfg
        .external_base_url
        .as_deref()
        .is_some_and(keel_core::runtime::is_default_managed_loopback)
    {
        cfg.external_base_url = None;
        cfg.external_model_name = None;
        let _ = keel_core::sessions::save_config(&config_dir, &cfg);
    }
    let mut runtime = RuntimeManager::default();
    if let Some(ref url) = cfg.external_base_url {
        runtime.set_external_url(url, cfg.external_model_name.clone());
    }
    let runtime_arc = Arc::new(Mutex::new(runtime));
    let runtime_for_exit = Arc::clone(&runtime_arc);
    let mobile_host_arc: Arc<Mutex<Option<keel_core::mobile_host::MobileHostHandle>>> =
        Arc::new(Mutex::new(None));
    let mobile_host_for_exit = Arc::clone(&mobile_host_arc);
    let mobile_host_for_setup = Arc::clone(&mobile_host_arc);
    if cfg.lan_host_enabled && cfg.lan_require_pin && cfg.lan_pairing_pin.is_none() {
        cfg.lan_pairing_pin = Some(generate_pairing_pin());
        let _ = keel_core::sessions::save_config(&config_dir, &cfg);
    }
    let config_arc = Arc::new(Mutex::new(cfg.clone()));
    let run_in_background = Arc::new(std::sync::atomic::AtomicBool::new(cfg.run_in_background));
    let run_in_background_for_window = Arc::clone(&run_in_background);
    let auto_start_mobile_host = !ui_smoke && cfg.mobile_host_enabled;
    let auto_start_mobile_port = cfg.mobile_host_port;

    let mut lan_host = LanHostManager::default();
    lan_host.follow_runtime_with_data_dir(Arc::clone(&runtime_arc), data_dir.clone());
    let lan_arc = Arc::new(Mutex::new(lan_host));
    let lan_for_setup = Arc::clone(&lan_arc);
    let lan_for_exit = Arc::clone(&lan_arc);
    let lan_autostart = cfg.lan_host_enabled;
    let lan_pin = if cfg.lan_require_pin {
        cfg.lan_pairing_pin.clone()
    } else {
        None
    };

    // Runs after the single-instance check, because it marks replies and picture
    // or video jobs that were cut off as failed. A second copy doing that would
    // damage work the first copy is still doing.
    let load_saved_state = tauri::plugin::Builder::<tauri::Wry>::new("keel-saved-state")
        .setup(move |app, _| {
            if let Err(error) = keel_core::sessions::recover_interrupted(&data_dir) {
                eprintln!("Could not recover interrupted conversations: {error}");
            }
            let keelbot = keel_core::mobile_host::MobileHostRuntime::new(
                data_dir.clone(),
                Arc::clone(&config_arc),
                Arc::clone(&runtime_arc),
                keel_core::mobile_host::detect_host_name(),
                None,
                Some(crate::commands::model_starter(app.clone())),
            );
            app.manage(AppState {
                keelbot,
                images: keel_core::images::ImageService::new(&data_dir)
                    .expect("failed to load image job history"),
                videos: keel_core::video::VideoService::new(&data_dir)
                    .expect("failed to load video job history"),
                turn_lock: Arc::new(Mutex::new(())),
                config_dir,
                data_dir,
                initial_workspace,
                setup_request: std::sync::Mutex::new(setup_request),
                config: config_arc,
                run_in_background,
                runtime: runtime_arc,
                mobile_host: mobile_host_arc,
                lan_host: lan_arc,
                approvals: Arc::new(Mutex::new(HashMap::new())),
                always_allowed: Arc::new(Mutex::new(HashMap::new())),
                active_abort: Arc::new(Mutex::new(None)),
                download_lock: Mutex::new(()),
                download_queue: Arc::new(commands::DownloadQueueController::default()),
                setup_pause: Mutex::new(None),
                link_download_cancel: Mutex::new(None),
                tool_download_cancel: Mutex::new(None),
                active_cli_stop: Mutex::new(None),
                document_check: Default::default(),
                placement_cache: Mutex::new(None),
                mcp_cache: Mutex::new(None),
            });
            Ok(())
        })
        .build();

    let mut builder = tauri::Builder::default();
    if !ui_smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            handle_second_launch(app, &args, &cwd);
        }));
    }
    let app = builder
        .plugin(load_saved_state)
        .register_uri_scheme_protocol("keel-preview", |_, request| {
            use tauri::http::{header, Method, Response, StatusCode};
            if request.method() != Method::GET || request.uri().path() != "/preview-frame.html" {
                return Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(&b""[..])
                    .unwrap();
            }
            Response::builder()
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(
                    header::CONTENT_SECURITY_POLICY,
                    "sandbox allow-scripts allow-modals; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; base-uri 'none'; form-action 'none'",
                )
                .body(&include_bytes!("../../ui/preview-frame.html")[..])
                .unwrap()
        })
        .on_permission_request(|_webview, kind| {
            // The composer records speech locally; nothing leaves the machine.
            // Camera, geolocation and notifications stay on the default path.
            match kind {
                tauri::webview::PermissionKind::Microphone => {
                    tauri::webview::PermissionResponse::Allow
                }
                _ => tauri::webview::PermissionResponse::Default,
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let run_in_background = Arc::clone(&run_in_background_for_window);
            printing::watch_print_dialog(app.handle());
            if !ui_smoke {
                // A model download that a quit interrupted picks up where it
                // stopped instead of starting over from zero bytes.
                let resume_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let finished =
                        crate::commands::resume_interrupted_downloads(resume_handle).await;
                    if !finished.is_empty() {
                        eprintln!("Resumed {} interrupted model download(s)", finished.len());
                    }
                });
            }
            let keelbot = Arc::clone(&app.state::<AppState>().keelbot);
            if !ui_smoke {
                // Jobs run while Keel is open, with or without a paired phone.
                let jobs = Arc::clone(&keelbot);
                tauri::async_runtime::spawn(async move {
                    let _scheduler = keel_core::mobile_host::start_scheduler(jobs);
                    std::future::pending::<()>().await;
                });
            }
            if auto_start_mobile_host {
                let port = if auto_start_mobile_port == 0 {
                    keel_core::mobile_host::DEFAULT_MOBILE_HOST_PORT
                } else {
                    auto_start_mobile_port
                };
                tauri::async_runtime::spawn(async move {
                    let bind: std::net::SocketAddr = ([0, 0, 0, 0], port).into();
                    match keel_core::mobile_host::serve_mobile_host(bind, keelbot, None).await
                    {
                        Ok(handle) => {
                            *mobile_host_for_setup.lock().await = Some(handle);
                        }
                        Err(err) => {
                            eprintln!("Could not auto-start Keel Mobile host: {err}");
                        }
                    }
                });
            }
            if !ui_smoke {
                if let Err(error) = build_tray(app) {
                    eprintln!("Could not create the tray icon: {error}");
                }
                if let Some(window) = app.get_webview_window("main") {
                    let background_flag = run_in_background;
                    let win = window.clone();
                    window.on_window_event(move |event| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                            let background =
                                background_flag.load(std::sync::atomic::Ordering::Relaxed);
                            if background {
                                api.prevent_close();
                                let _ = win.hide();
                            }
                        }
                    });
                }
            }
            if !ui_smoke {
                // A saved external llama.cpp server: learn its real context
                // window now, so the footer isn't 8K until the first message.
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<crate::commands::AppState>();
                    // A server that is not running must not look connected.
                    let gone = crate::commands::external_provider_health(&state)
                        .await
                        .is_ok_and(|health| !health.reachable);
                    if gone
                        || crate::commands::remember_external_context_size(&state)
                            .await
                            .is_some()
                    {
                        let _ = handle.emit("keel://runtime-context", ());
                    }
                });
            }
            let lan_bg = Arc::clone(&lan_for_setup);
            let pin_init = lan_pin.clone();
            tauri::async_runtime::spawn(async move {
                let mut lan = lan_bg.lock().await;
                if lan_autostart && !ui_smoke {
                    if let Err(err) = lan.start(pin_init).await {
                        eprintln!("Could not start LAN Console host: {err}");
                    }
                }
            });
            if ui_smoke {
                let exit_handle = app.handle().clone();
                app.listen("keel://native-smoke-result", move |event| {
                    let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap_or_default();
                    let passed = payload["ready"] == true && payload["composer"] == true && payload["preset"] == "chat" && payload["unreadablePhoto"] == true && payload["isolatedPreview"] == true && payload["sound"] == true;
                    if passed { println!("PASS: native Tauri startup, no-text photo handling, sound, and interactive preview with an isolated parent and blocked network."); }
                    else { eprintln!("Native frontend startup failed: {payload}"); }
                    exit_handle.exit(if passed {0} else {1});
                });
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    for _ in 0..30 {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        if let Some(window) = handle.get_webview_window("main") {
                            let _ = window.eval(NATIVE_SMOKE_SCRIPT);
                        }
                    }
                    eprintln!("Native frontend startup timed out");
                    handle.exit(1);
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            printing::prepare_print,
            arena::pick_arena_results_file,
            arena::open_arena_compare,
            productivity::pick_documents,
            productivity::is_directory,
            productivity::import_document_from_bytes,
            productivity::import_documents_from_paths,
            productivity::open_models_folder,
            productivity::save_project,
            productivity::get_project,
            productivity::list_library,
            productivity::reveal_library_file,
            productivity::delete_project,
            productivity::search_threads,
            productivity::read_conversation_context,
            productivity::update_thread,
            productivity::fork_thread,
            productivity::list_trashed_threads,
            productivity::empty_trash,
            productivity::restore_thread,
            productivity::save_personal_context,
            productivity::export_thread,
            productivity::export_html_file,
            productivity::open_external_link,
            productivity::get_setup_plan,
            productivity::setup_local_ai,
            productivity::take_setup_request,
            productivity::pause_local_setup,
            updater::check_app_update,
            updater::install_app_update,
            commands::connect_image_server,
            commands::disconnect_image_server,
            commands::configure_sd_cli_images,
            commands::clear_sd_cli_images,
            commands::detect_local_media_tools,
            commands::list_image_jobs,
            commands::start_image_job,
            commands::cancel_image_job,
            commands::read_workspace_png,
            commands::read_workspace_image,
            commands::list_video_jobs,
            commands::start_video_job,
            commands::cancel_video_job,
            commands::read_workspace_video,
            commands::detect_video_tools,
            commands::generate_video_script,
            commands::build_photo_slides,
            commands::list_photo_slides,
            commands::read_photo_slides_html,
            commands::save_slide_pictures,
            commands::generate_photo_slides_text,
            commands::run_document_check,
            commands::stop_document_check,
            commands::export_document_check_csv,
            commands::pick_workspace_folder,
            commands::prepare_sample_workspace,
            commands::prepare_creation_workspace,
            commands::set_workspace_folder,
            commands::folder_for_new_chat,
            commands::list_workspace_files_cmd,
            commands::read_workspace_file_raw,
            commands::read_workspace_workbook,
            commands::preview_workbook_draft,
            commands::read_workspace_document,
            commands::preview_word_draft,
            commands::create_session,
            commands::import_keel_session,
            commands::reveal_keel_session_log,
            commands::export_keel_session_log,
            commands::load_session_cmd,
            commands::delete_session_cmd,
            commands::start_model,
            commands::auto_start_model,
            commands::check_current_model,
            commands::stop_runtime,
            commands::prepare_pack_vram,
            commands::list_capability_packs,
            commands::download_capability_pack,
            commands::remove_capability_pack,
            commands::get_runtime_status,
            commands::get_lan_host_status,
            commands::set_lan_host_enabled,
            commands::regenerate_lan_pairing_pin,
            commands::set_external_endpoint,
            commands::check_external_provider,
            commands::clear_external_endpoint,
            commands::download_catalog_model,
            commands::get_download_queue,
            commands::enqueue_model_download,
            commands::cancel_model_download,
            commands::cancel_huggingface_download,
            commands::pause_download_queue,
            commands::resume_download_queue,
            commands::prioritize_model_download,
            commands::delete_model,
            commands::download_huggingface_gguf,
            commands::discover_models_cmd,
            commands::scan_user_models_folder,
            commands::import_local_gguf,
            commands::pick_model_file,
            commands::pick_audio_file,
            commands::send_message,
            commands::stop_generation,
            commands::respond_approval,
            commands::apply_staged_edit_cmd,
            commands::clear_chat_allowances,
            commands::undo_staged_edit_cmd,
            commands::discard_staged_edit_cmd,
            commands::apply_all_staged_edits,
            commands::create_code_worktree,
            commands::review_code_worktree,
            commands::run_code_test,
            commands::apply_code_worktree,
            commands::undo_code_worktree,
            commands::remove_code_worktree,
            commands::inspect_publish_status,
            commands::publish_code_changes,
            commands::save_customize_settings,
            commands::save_mcp_server,
            commands::toggle_mcp_server,
            commands::remove_mcp_server,
            commands::set_workspace_mcp_trust,
            commands::refresh_mcp_servers,
            commands::list_audio_packs,
            commands::list_audio_artifacts,
            commands::clear_audio_artifacts,
            commands::register_audio_pack_runner,
            commands::register_whisper_cpp_runner,
            commands::register_piper_runner,
            commands::register_audio_cpp_runner,
            commands::download_audio_pack,
            commands::remove_audio_pack,
            commands::prepare_audio_pack_vram,
            commands::run_audio_stt,
            commands::run_audio_tts,
            commands::voice_status,
            commands::install_voice,
            commands::cancel_tool_download,
            commands::pictures_status,
            commands::install_pictures,
            commands::remove_pictures,
            commands::install_videos,
            commands::remove_videos,
            commands::remove_voice,
            commands::transcribe_voice,
            commands::speak_reply,
            commands::get_mobile_host_status,
            commands::set_mobile_host_enabled,
            commands::install_keel_cli,
            commands::set_run_in_background,
            commands::notify_turn_finished,
            commands::list_phones,
            commands::new_phone_code,
            commands::rename_phone,
            commands::set_phone_commands,
            commands::remove_phone,
            commands::allow_mobile_host_firewall,
            commands::list_accounts,
            commands::connect_github,
            commands::connect_gmail,
            commands::disconnect_account,
            commands::get_search_service,
            commands::save_search_key,
            commands::remove_search_key,
            commands::running_work,
            commands::list_host_schedules,
            commands::save_host_schedule,
            commands::set_host_schedule_enabled,
            commands::stop_host_schedule,
            commands::respond_host_approval,
            commands::delete_host_schedule,
            commands::trigger_host_schedule,
        ])
        .build(app_context())
        .expect("failed to build Keel Desktop");

    app.run(move |_handle, event| {
        if let RunEvent::Exit = event {
            if let Ok(mut mh) = mobile_host_for_exit.try_lock() {
                if let Some(h) = mh.take() {
                    h.stop();
                }
            }
            if let Ok(mut rt) = runtime_for_exit.try_lock() {
                rt.stop_sync();
            } else {
                // A message may still be starting the runner and holding the lock.
                // Kill the noted pid now so quitting frees the GPU either way.
                keel_core::runtime::kill_noted_runner();
                let rt_arc = runtime_for_exit.clone();
                tauri::async_runtime::block_on(async move {
                    if let Ok(mut rt) =
                        tokio::time::timeout(std::time::Duration::from_secs(2), rt_arc.lock()).await
                    {
                        rt.stop().await;
                    }
                });
            }
            if let Ok(mut lan) = lan_for_exit.try_lock() {
                lan.stop_sync();
            }
        }
    });
    if let Some(root) = smoke_root {
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        extract_workspace_arg, resolve_startup_workspace, second_launch_workspace,
        setup_request_arg,
    };

    #[test]
    fn setup_request_arg_is_separate_from_the_workspace() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(setup_request_arg(&args(&["keel-desktop"])), None);
        assert_eq!(
            setup_request_arg(&args(&["keel-desktop", "--setup-local-ai"])),
            Some(String::new())
        );
        let named = args(&["keel-desktop", "--setup-local-ai=bonsai-4b"]);
        assert_eq!(setup_request_arg(&named), Some("bonsai-4b".into()));
        assert_eq!(extract_workspace_arg(&named), None);
    }

    #[test]
    fn extract_workspace_arg_handles_flags_and_positional() {
        assert_eq!(
            extract_workspace_arg(&["keel-desktop".into(), "/tmp/demo".into()]),
            Some("/tmp/demo".into())
        );
        assert_eq!(
            extract_workspace_arg(&["keel-desktop".into(), "--root".into(), "/tmp/demo".into()]),
            Some("/tmp/demo".into())
        );
        assert_eq!(
            extract_workspace_arg(&["keel-desktop".into(), "--workspace=/tmp/demo".into()]),
            Some("/tmp/demo".into())
        );
        assert_eq!(
            extract_workspace_arg(&["keel-desktop".into(), "--smoke-test".into()]),
            None
        );
    }

    #[test]
    fn resolve_startup_workspace_rejects_root_and_accepts_temp_dir() {
        assert_eq!(
            resolve_startup_workspace(&["keel-desktop".into(), "/".into()]),
            None
        );
        let dir = std::env::temp_dir();
        let resolved =
            resolve_startup_workspace(&["keel-desktop".into(), dir.to_string_lossy().into_owned()]);
        assert!(resolved.is_some());
    }

    #[test]
    fn second_launch_folder_is_relative_to_the_terminal_that_ran_it() {
        let root = std::env::temp_dir().join(format!("keel_second_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("project")).unwrap();
        let cwd = root.to_string_lossy();
        let args = |folder: &str| vec!["keel-desktop".to_string(), folder.to_string()];

        let opened = second_launch_workspace(&args("project"), &cwd).unwrap();
        assert!(std::path::Path::new(&opened).ends_with("project"));
        assert_eq!(second_launch_workspace(&args("missing"), &cwd), None);
        assert_eq!(
            second_launch_workspace(&["keel-desktop".into()], &cwd),
            None
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
