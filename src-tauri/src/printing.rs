//! Paper direction for Print / PDF.
//!
//! Slides ask for a sideways page with `@page { size: landscape }`. The browser
//! part on Linux ignores that, so the print dialog is set up here instead.

use std::sync::atomic::{AtomicBool, Ordering};

static SIDEWAYS: AtomicBool = AtomicBool::new(false);

/// The next print dialog opens for sideways pages without margins, or normally.
#[tauri::command]
pub fn prepare_print(sideways: bool) {
    SIDEWAYS.store(sideways, Ordering::Relaxed);
}

#[cfg(target_os = "linux")]
pub fn watch_print_dialog(app: &tauri::AppHandle) {
    use gtk::{PageSetup, PaperSize, Unit};
    use tauri::Manager;
    use webkit2gtk::{PrintOperationExt, WebViewExt};

    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let watched = window.with_webview(|webview| {
        webview.inner().connect_print(|_, operation| {
            if SIDEWAYS.swap(false, Ordering::Relaxed) {
                // A sheet that is wide by itself. With normal paper turned to
                // landscape, the dialog's PDF had empty pages (WebKitGTK 2.52).
                let page = PageSetup::new();
                page.set_paper_size(&PaperSize::new_custom(
                    "keel_slide",
                    "Slide (A4 sideways)",
                    297.0,
                    210.0,
                    Unit::Mm,
                ));
                page.set_top_margin(0.0, Unit::Mm);
                page.set_bottom_margin(0.0, Unit::Mm);
                page.set_left_margin(0.0, Unit::Mm);
                page.set_right_margin(0.0, Unit::Mm);
                operation.set_page_setup(&page);
            }
            // Not handled: the normal print dialog opens with these settings.
            false
        });
    });
    if let Err(error) = watched {
        eprintln!("Slides will print upright: {error}");
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch_print_dialog(_app: &tauri::AppHandle) {}
