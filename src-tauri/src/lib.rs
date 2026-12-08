use localconnect_core::{
    ControlDirection, DiscoveredPeer, DisplayNegotiation, GpuPreference, InputEvent,
    LocalSystemSnapshot, PeerNode, PeerNodeConfig, PermissionStatus, SessionEvent, SessionStatus,
    DEFAULT_PORT,
};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    node: Arc<PeerNode>,
}

#[tauri::command]
async fn get_system_snapshot(state: State<'_, AppState>) -> Result<LocalSystemSnapshot, String> {
    Ok(state.node.system_snapshot().await)
}

#[tauri::command]
async fn get_session_status(state: State<'_, AppState>) -> Result<SessionStatus, String> {
    Ok(state.node.status().await)
}

#[tauri::command]
async fn list_discovered_peers(state: State<'_, AppState>) -> Result<Vec<DiscoveredPeer>, String> {
    Ok(state.node.discovered_peers().await)
}

#[tauri::command]
async fn start_host(
    state: State<'_, AppState>,
    port: Option<u16>,
    pin: Option<String>,
) -> Result<u16, String> {
    state
        .node
        .start_host(port.unwrap_or(DEFAULT_PORT), pin)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn stop_host(state: State<'_, AppState>) -> Result<(), String> {
    state.node.stop_host().await;
    Ok(())
}

#[tauri::command]
async fn connect_to_peer(
    state: State<'_, AppState>,
    addr: String,
    pin: String,
) -> Result<SessionStatus, String> {
    state
        .node
        .connect_to_peer(&addr, pin)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn disconnect_peer(state: State<'_, AppState>) -> Result<(), String> {
    state.node.disconnect().await;
    Ok(())
}

#[tauri::command]
async fn switch_control_direction(
    state: State<'_, AppState>,
    direction: ControlDirection,
) -> Result<SessionStatus, String> {
    state
        .node
        .request_control_direction(direction)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_display_negotiation(
    state: State<'_, AppState>,
    negotiation: DisplayNegotiation,
) -> Result<(), String> {
    state
        .node
        .request_display_update(negotiation)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_gpu_preference(
    state: State<'_, AppState>,
    preference: GpuPreference,
) -> Result<LocalSystemSnapshot, String> {
    Ok(state.node.set_gpu_preference(preference).await)
}

#[tauri::command]
async fn set_pairing_pin(state: State<'_, AppState>, pin: String) -> Result<(), String> {
    state.node.set_pairing_pin(pin).await;
    Ok(())
}

#[tauri::command]
async fn send_remote_input(state: State<'_, AppState>, event: InputEvent) -> Result<(), String> {
    state
        .node
        .send_input(event)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn request_os_permissions(state: State<'_, AppState>) -> Result<PermissionStatus, String> {
    Ok(state.node.request_os_permissions())
}

#[tauri::command]
async fn open_os_privacy_settings(state: State<'_, AppState>) -> Result<(), String> {
    state.node.open_os_privacy_settings();
    Ok(())
}

#[tauri::command]
async fn set_window_fullscreen(window: tauri::WebviewWindow, fullscreen: bool) -> Result<bool, String> {
    window
        .set_fullscreen(fullscreen)
        .map_err(|e| e.to_string())?;
    window.is_fullscreen().map_err(|e| e.to_string())
}

fn spawn_event_forwarder(app: AppHandle, node: Arc<PeerNode>) {
    let mut rx = node.subscribe();
    tauri::async_runtime::spawn(async move {
        let _ = node.start_discovery(DEFAULT_PORT).await;
        while let Ok(event) = rx.recv().await {
            let channel = match &event {
                SessionEvent::FrameReceived(_) => "localconnect://frame",
                SessionEvent::TelemetryUpdated { .. } => "localconnect://telemetry",
                SessionEvent::StatusChanged(_) => "localconnect://status",
                SessionEvent::ControlSwitched { .. } => "localconnect://control",
                SessionEvent::DisplayUpdated { .. } => "localconnect://display",
                SessionEvent::Error { .. } => "localconnect://error",
            };
            let _ = app.emit(channel, &event);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "localconnect=info".into()),
        )
        .try_init();

    let node = PeerNode::new(PeerNodeConfig::default());

    tauri::Builder::default()
        .manage(AppState {
            node: Arc::clone(&node),
        })
        .setup(move |app| {
            spawn_event_forwarder(app.handle().clone(), Arc::clone(&node));
            let _ = app.get_webview_window("main");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_system_snapshot,
            get_session_status,
            list_discovered_peers,
            start_host,
            stop_host,
            connect_to_peer,
            disconnect_peer,
            switch_control_direction,
            update_display_negotiation,
            set_gpu_preference,
            set_pairing_pin,
            send_remote_input,
            request_os_permissions,
            open_os_privacy_settings,
            set_window_fullscreen,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LocalConnect Tauri application");
}
