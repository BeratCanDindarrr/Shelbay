#![windows_subsystem = "windows"]
mod backend;
mod usage;
use backend::Backend;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    sync::Arc,
};
use tauri::Emitter;

#[tauri::command]
async fn dispatch(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<Backend>>,
    key: String,
    args: Value,
) -> Result<Value, String> {
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        backend
            .call(
                &key,
                args,
                Arc::new(move |data| {
                    let _ = app.emit("terminal", data);
                }),
            )
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
fn quit(app: tauri::AppHandle, state: tauri::State<Arc<Backend>>) {
    state.shutdown();
    app.exit(0)
}
fn main() {
    let state = Arc::new(Backend::default());
    if std::env::args().any(|a| a == "--bridge-test") {
        let out = |v: Value| {
            let _ = writeln!(std::io::stdout().lock(), "{v}");
        };
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let id = &request[0];
            match state.call(
                request[1].as_str().unwrap_or(""),
                request[2].clone(),
                Arc::new(move |v| out(json!({"event":v}))),
            ) {
                Ok(data) => out(json!({"id":id,"data":data})),
                Err(e) => out(json!({"id":id,"error":e.to_string()})),
            }
        }
        state.shutdown();
        return;
    }
    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![dispatch, quit])
        .on_window_event(|w, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                use tauri::Manager;
                if let Some(view) = w.get_webview_window("main") {
                    api.prevent_close();
                    let _ = view.eval(
                        "if(window.askExit)askExit();else window.__TAURI__.core.invoke('quit')",
                    );
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("newTerminal");
}
