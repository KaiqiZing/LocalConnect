use clap::{Parser, Subcommand};
use futures_util::{SinkExt, StreamExt};
use localconnect_core::{
    ControlDirection, DisplayNegotiation, GpuPreference, InputEvent, PeerNode, PeerNodeConfig,
    DEFAULT_PORT,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

#[derive(Parser)]
#[command(
    name = "localconnect",
    about = "LocalConnect cross-platform LAN bidirectional remote control daemon & CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect local displays (resolution & hardware max Hz), GPUs (iGPU/dGPU/M-series), and <=20% resource budgets
    Inspect,
    /// Run a LAN Host node (supports bidirectional control handover)
    Host {
        #[arg(short, long, default_value_t = DEFAULT_PORT)]
        port: u16,
        #[arg(long, default_value = "248610")]
        pin: String,
    },
    /// Connect to a remote LAN Host node
    Connect {
        /// Target LAN host:port, e.g. 192.168.1.25:47821
        addr: String,
        #[arg(long, default_value = "248610")]
        pin: String,
    },
    /// Run a localhost WebSocket RPC bridge for browser-based UI / headless Linux control
    Bridge {
        #[arg(long, default_value_t = 47830)]
        ws_port: u16,
        #[arg(long, default_value_t = DEFAULT_PORT)]
        lan_port: u16,
        #[arg(long, default_value = "248610")]
        pin: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum BridgeCommand {
    GetSystemSnapshot,
    GetStatus,
    ListDiscoveredPeers,
    StartHost {
        port: u16,
        pin: Option<String>,
    },
    StopHost,
    Connect {
        addr: String,
        pin: String,
    },
    Disconnect,
    SwitchControl {
        direction: ControlDirection,
    },
    UpdateDisplay {
        negotiation: DisplayNegotiation,
    },
    SetGpuPreference {
        preference: GpuPreference,
    },
    SetPairingPin {
        pin: String,
    },
    SendInput {
        event: InputEvent,
    },
    RequestOsPermissions,
}

#[derive(Debug, Serialize)]
struct BridgeResponse {
    id: Option<String>,
    ok: bool,
    data: serde_json::Value,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BridgeRequestEnvelope {
    id: Option<String>,
    #[serde(flatten)]
    command: BridgeCommand,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "localconnect=info".into()),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Inspect => {
            let node = PeerNode::new(PeerNodeConfig {
                enable_lan_discovery: false,
                ..Default::default()
            });
            let snap = node.system_snapshot().await;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        Commands::Host { port, pin } => {
            let node = PeerNode::new(PeerNodeConfig {
                pairing_pin: pin.clone(),
                ..Default::default()
            });
            let actual_port = node.start_host(port, Some(pin.clone())).await?;
            let snap = node.system_snapshot().await;
            println!(
                "LocalConnect Host listening on {}:{} (PIN: {}) | GPU: {} | VRAM Cap: {}MB / {}MB (<=20%)",
                snap.primary_lan_ip,
                actual_port,
                pin,
                snap.telemetry.active_backend,
                snap.telemetry.vram_cap_mb,
                snap.telemetry.total_vram_mb,
            );
            tokio::signal::ctrl_c().await?;
            node.disconnect().await;
            node.stop_host().await;
        }
        Commands::Connect { addr, pin } => {
            let node = PeerNode::new(PeerNodeConfig {
                pairing_pin: pin.clone(),
                ..Default::default()
            });
            let status = node.connect_to_peer(&addr, pin).await?;
            println!(
                "Connected to {:?} ({}) | same_subnet={} | {}x{} @ {}Hz | direction={:?}",
                status.remote_hostname,
                addr,
                status.same_subnet,
                status.negotiated_width,
                status.negotiated_height,
                status.negotiated_fps,
                status.direction
            );
            tokio::signal::ctrl_c().await?;
            node.disconnect().await;
        }
        Commands::Bridge {
            ws_port,
            lan_port,
            pin,
        } => {
            run_ws_bridge(ws_port, lan_port, pin).await?;
        }
    }

    Ok(())
}

async fn run_ws_bridge(
    ws_port: u16,
    lan_port: u16,
    pin: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let node = PeerNode::new(PeerNodeConfig {
        pairing_pin: pin.clone(),
        ..Default::default()
    });
    let _ = node.start_discovery(lan_port).await;

    let addr = SocketAddr::from(([127, 0, 0, 1], ws_port));
    let listener = TcpListener::bind(addr).await?;
    println!("LocalConnect WebSocket Bridge listening on ws://{}", addr);

    while let Ok((stream, _)) = listener.accept().await {
        let node_ref = Arc::clone(&node);
        tokio::spawn(async move {
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut ws_tx, mut ws_rx) = ws.split();
            let mut events = node_ref.subscribe();

            let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<String>(64);

            // Forward session events to WebSocket client
            let ev_out = out_tx.clone();
            let forward_events = tokio::spawn(async move {
                while let Ok(ev) = events.recv().await {
                    if let Ok(text) = serde_json::to_string(&ev) {
                        if ev_out.try_send(text).is_err() {
                            // Drop stale video frame events if UI lags
                        }
                    }
                }
            });

            // Single WebSocket writer task
            let writer_task = tokio::spawn(async move {
                while let Some(msg) = out_rx.recv().await {
                    if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                        break;
                    }
                }
            });

            while let Some(Ok(msg)) = ws_rx.next().await {
                if let Message::Text(txt) = msg {
                    if let Ok(req) = serde_json::from_str::<BridgeRequestEnvelope>(&txt) {
                        let resp = handle_bridge_cmd(&node_ref, req).await;
                        if let Ok(json) = serde_json::to_string(&resp) {
                            let _ = out_tx.send(json).await;
                        }
                    }
                }
            }

            forward_events.abort();
            writer_task.abort();
        });
    }

    Ok(())
}

async fn handle_bridge_cmd(node: &Arc<PeerNode>, req: BridgeRequestEnvelope) -> BridgeResponse {
    let id = req.id;
    let res: Result<serde_json::Value, String> = match req.command {
        BridgeCommand::GetSystemSnapshot => Ok(serde_json::to_value(node.system_snapshot().await).unwrap()),
        BridgeCommand::GetStatus => Ok(serde_json::to_value(node.status().await).unwrap()),
        BridgeCommand::ListDiscoveredPeers => Ok(serde_json::to_value(node.discovered_peers().await).unwrap()),
        BridgeCommand::StartHost { port, pin } => node
            .start_host(port, pin)
            .await
            .map(|p| serde_json::json!({ "port": p }))
            .map_err(|e| e.to_string()),
        BridgeCommand::StopHost => {
            node.stop_host().await;
            Ok(serde_json::json!({ "stopped": true }))
        }
        BridgeCommand::Connect { addr, pin } => node
            .connect_to_peer(&addr, pin)
            .await
            .map(|s| serde_json::to_value(s).unwrap())
            .map_err(|e| e.to_string()),
        BridgeCommand::Disconnect => {
            node.disconnect().await;
            Ok(serde_json::json!({ "disconnected": true }))
        }
        BridgeCommand::SwitchControl { direction } => node
            .request_control_direction(direction)
            .await
            .map(|s| serde_json::to_value(s).unwrap())
            .map_err(|e| e.to_string()),
        BridgeCommand::UpdateDisplay { negotiation } => node
            .request_display_update(negotiation)
            .await
            .map(|_| serde_json::json!({ "updated": true }))
            .map_err(|e| e.to_string()),
        BridgeCommand::SetGpuPreference { preference } => {
            let snap = node.set_gpu_preference(preference).await;
            Ok(serde_json::to_value(snap).unwrap())
        }
        BridgeCommand::SetPairingPin { pin } => {
            node.set_pairing_pin(pin).await;
            Ok(serde_json::json!({ "updated": true }))
        }
        BridgeCommand::SendInput { event } => node
            .send_input(event)
            .await
            .map(|_| serde_json::json!({ "sent": true }))
            .map_err(|e| e.to_string()),
        BridgeCommand::RequestOsPermissions => {
            let perms = node.request_os_permissions();
            Ok(serde_json::to_value(perms).unwrap())
        }
    };

    match res {
        Ok(data) => BridgeResponse {
            id,
            ok: true,
            data,
            error: None,
        },
        Err(err) => BridgeResponse {
            id,
            ok: false,
            data: serde_json::Value::Null,
            error: Some(err),
        },
    }
}
