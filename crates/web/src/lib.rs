//! FirstLook in a web browser. `firstlook serve` sends this (compiled to
//! WebAssembly, with index.html) and the page connects back to the same
//! server over a WebSocket; see the app's `web_server` module.

#![cfg(target_arch = "wasm32")]

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// Show a message in place of the app (for errors before it starts).
fn show_error(text: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("firstlook_status"))
    {
        el.set_text_content(Some(text));
        let _ = el.set_attribute("class", "error");
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    let _ = eframe::WebLogger::init(log::LevelFilter::Info);
    let Some(window) = web_sys::window() else {
        return;
    };
    let loc = window.location();
    let host = loc.host().unwrap_or_default();
    let path = loc.pathname().unwrap_or_else(|_| "/".into());
    // The page is at /TOKEN/ (or /TOKEN/index.html); the WebSocket next to it.
    let base = &path[..=path.rfind('/').unwrap_or(0)];
    let scheme = if loc.protocol().ok().as_deref() == Some("https:") {
        "wss"
    } else {
        "ws"
    };
    let ws_url = format!("{scheme}://{host}{base}ws");
    let Some(canvas) = window
        .document()
        .and_then(|d| d.get_element_by_id("firstlook_canvas"))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    else {
        show_error("The page has no canvas.");
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(move |cc| {
                    Ok(Box::new(firstlook_app::FirstLookApp::for_server(
                        cc, ws_url, host,
                    )))
                }),
            )
            .await;
        match started {
            Ok(()) => {
                if let Some(el) = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.get_element_by_id("firstlook_status"))
                {
                    el.remove();
                }
            }
            Err(e) => show_error(&format!(
                "FirstLook could not start: {e:?}. It needs WebGPU or WebGL 2 (a recent Chrome, Edge, Firefox or Safari)."
            )),
        }
    });
}
