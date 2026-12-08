pub mod capture;
pub mod discovery;
pub mod display;
pub mod hw_accel;
pub mod input;
pub mod network;
pub mod protocol;
pub mod resource_guard;
pub mod session;

pub use discovery::{DiscoveredPeer, LanDiscoveryService};
pub use display::{detect_displays, negotiate_display, NegotiatedDisplayTarget};
pub use hw_accel::{
    detect_gpu_adapters, probe_ffmpeg_encoders, select_hw_profile, GpuAdapterInfo, GpuClass,
    GpuVendor, HwBackendKind, SelectedHwProfile,
};
pub use protocol::{
    ControlDirection, ControlMessage, DisplayInfo, DisplayNegotiation, GpuPreference, InputEvent,
    MouseButton, OsKind, ResolutionMode, ResourceTelemetry, VideoCodec, DEFAULT_PORT,
    DISCOVERY_PORT,
};
pub use resource_guard::{
    HardwareBudget, QualityEnvelope, ResourceGuard, ResourceSample, MAX_HARDWARE_RATIO,
};
pub use session::{
    LocalSystemSnapshot, PeerNode, PeerNodeConfig, PermissionStatus, SessionError, SessionEvent,
    SessionStatus, UiFrameEvent,
};
