pub(crate) mod outbound;
pub(crate) mod reconnect;
mod session;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::Ipv4Addr,
    str::FromStr,
    sync::{atomic::AtomicBool, Mutex},
    time::{Duration, Instant},
};

use crate::{
    clipboard::{ClipboardText, ClipboardTextError},
    crypto::{
        aes256_gcm_decrypt, aes256_gcm_encrypt, decode_base64url, encode_base64url, fixed_bytes,
        SessionDirection, X25519Secret, AES_GCM_NONCE_BYTES, AES_GCM_TAG_BYTES,
        X25519_PRIVATE_KEY_BYTES,
    },
    pairing::{
        accept_pairing_auth_proof, accept_pairing_client_hello, accept_trusted_device_client_hello,
        load_space_key, resolve_active_sync_space_target_at_path, PairingError,
        PairingServerAuthProofInput, PairingServerHelloDraft, ACTIVE_SYNC_SPACE_ID_KEY,
    },
    protocol::{
        parse_envelope, serialize_pre_auth_envelope, ClipboardItem as ProtocolClipboardItem,
        ContentType as ProtocolContentType, HelloPayload, ItemAckPayload, ItemBatchPayload,
        MessageType, ProtocolEnvelope, RequestRange, RequestRangePayload, RetentionGap,
        SyncHeadsPayload, MAX_BATCH_ITEMS, MAX_BATCH_PLAINTEXT_BYTES,
    },
    settings::{database_path, now_ms},
    storage::{
        open_database,
        repositories::{
            persist_local_clipboard_text, retention_expires_at, ClipboardInsertOutcome,
            ClipboardItemRecord, ClipboardRepository, DeviceRecord, DeviceRepository,
            DisplayNameOrigin, LocalClipboardPersistInput, LocalIdentityRepository,
            PairingInvitationRepository, SettingsRepository, SpaceRepository, SyncHeadRecord,
            SyncHeadRepository, TrustedDeviceRoute,
        },
    },
    sync::{
        content_hmac_digest, AppSettings, ContentType as SyncContentType, Device,
        DeviceConnectionState, DeviceTrustState, HlcTimestamp, SpaceState, SyncHead,
    },
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{mpsc, oneshot},
    time::{interval, timeout, MissedTickBehavior},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        protocol::{frame::coding::CloseCode, CloseFrame},
        Message,
    },
    WebSocketStream,
};
use uuid::Uuid;

pub use session::{
    AuthenticatedTransportSession, HandshakeFrame, HandshakeFrameOutcome,
    HandshakeTransportSession, TransportFrameError,
};

pub const POC_MAX_FRAME_BYTES: usize = 1024 * 1024;
const POC_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const AUTHENTICATED_HEARTBEAT_INTERVAL: Duration =
    Duration::from_secs(crate::protocol::HEARTBEAT_INTERVAL_SECONDS);
const POC_RECENT_ENDPOINT_KEY: &str = "pocRecentEndpoint";
const LIVE_EVENT_CACHE_CAPACITY: usize = 4_096;
const LIVE_EVENT_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct PocTransportRuntime {
    server: Mutex<Option<PocServerHandle>>,
    peers: Mutex<HashMap<String, mpsc::UnboundedSender<Message>>>,
    pairing_handshakes: Mutex<HashMap<String, PairingServerHandshakeRuntimeState>>,
    authenticated_sessions: Mutex<HashMap<String, AuthenticatedPeerSession>>,
    formal_outbound_peers: Mutex<HashMap<String, mpsc::UnboundedSender<Message>>>,
    formal_connecting: Mutex<HashSet<String>>,
    reconnect_task_started: AtomicBool,
    live_event_dedup: Mutex<LiveEventDedupCache>,
    diagnostics: Mutex<PocTransportDiagnostics>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct LiveEventKey {
    space_id: Uuid,
    origin_device_id: Uuid,
    origin_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ValidatedLiveEvent {
    key: LiveEventKey,
    allow_missing_origin_history: bool,
}

#[derive(Debug, Clone)]
struct LiveEventCacheEntry {
    content_digest: String,
    seen_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveEventDedupDecision {
    New,
    Duplicate,
    Conflict,
}

#[derive(Debug)]
struct LiveEventDedupCache {
    capacity: usize,
    ttl: Duration,
    entries: HashMap<LiveEventKey, LiveEventCacheEntry>,
    order: VecDeque<(LiveEventKey, Instant)>,
}

impl Default for LiveEventDedupCache {
    fn default() -> Self {
        Self::new(LIVE_EVENT_CACHE_CAPACITY, LIVE_EVENT_CACHE_TTL)
    }
}

impl LiveEventDedupCache {
    fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            ttl,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn observe(
        &mut self,
        key: LiveEventKey,
        content_digest: &str,
        now: Instant,
    ) -> LiveEventDedupDecision {
        self.prune(now);
        if let Some(existing) = self.entries.get(&key) {
            return if existing.content_digest == content_digest {
                LiveEventDedupDecision::Duplicate
            } else {
                LiveEventDedupDecision::Conflict
            };
        }
        while self.entries.len() >= self.capacity {
            self.evict_oldest();
        }
        self.entries.insert(
            key,
            LiveEventCacheEntry {
                content_digest: content_digest.to_string(),
                seen_at: now,
            },
        );
        self.order.push_back((key, now));
        LiveEventDedupDecision::New
    }

    fn forget(&mut self, key: LiveEventKey, content_digest: &str) {
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.content_digest == content_digest)
        {
            self.entries.remove(&key);
            self.order.retain(|(entry_key, _)| *entry_key != key);
        }
    }

    fn prune(&mut self, now: Instant) {
        while self
            .order
            .front()
            .is_some_and(|(_, seen_at)| now.saturating_duration_since(*seen_at) >= self.ttl)
        {
            self.evict_oldest();
        }
    }

    fn evict_oldest(&mut self) {
        let Some((key, seen_at)) = self.order.pop_front() else {
            return;
        };
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.seen_at == seen_at)
        {
            self.entries.remove(&key);
        }
    }
}

pub(crate) fn authenticated_device_peers(app: &AppHandle) -> HashMap<(Uuid, Uuid), String> {
    app.state::<PocTransportRuntime>()
        .authenticated_sessions
        .lock()
        .map(|sessions| {
            sessions
                .iter()
                .map(|(peer, session)| ((session.space_id, session.device_id), peer.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn has_authenticated_space(app: &AppHandle, space_id: Uuid) -> bool {
    app.state::<PocTransportRuntime>()
        .authenticated_sessions
        .lock()
        .map(|sessions| {
            sessions
                .values()
                .any(|session| session.space_id == space_id)
        })
        .unwrap_or(false)
}

struct AuthenticatedPeerSession {
    session: AuthenticatedTransportSession,
    space_id: Uuid,
    device_id: Uuid,
    connection_kind: AuthenticatedConnectionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthenticatedConnectionKind {
    Inbound,
    FormalOutbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AuthenticatedPeerContext {
    space_id: Uuid,
    device_id: Uuid,
    connection_kind: AuthenticatedConnectionKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticatedConnectionStateEvent {
    peer: String,
    device_id: String,
    space_id: String,
    state: &'static str,
    reason: &'static str,
}

#[allow(dead_code)]
struct PairingServerHandshakeRuntimeState {
    invitation_id: String,
    space_id: String,
    peer_device_id: String,
    peer_identity_public_key: String,
    peer_ephemeral_public_key: String,
    server_device_id: String,
    server_identity_public_key: String,
    server_identity_private_key_ref: String,
    server_ephemeral_public_key: String,
    pairing_context: String,
    peer_space_key_version: Option<u32>,
    server_ephemeral_secret: X25519Secret,
}

struct PocServerHandle {
    shutdown: Option<oneshot::Sender<()>>,
    status: PocTransportStatus,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PocTransportStatus {
    state: PocTransportState,
    bind_address: String,
    port: u16,
    discovery_published: bool,
    network_addresses: Vec<crate::discovery::PocNetworkAddress>,
    discovered_services: Vec<crate::discovery::MdnsServiceCandidate>,
    connected_peers: usize,
    diagnostics: PocTransportDiagnostics,
    last_error: Option<PocTransportErrorCode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum PocTransportErrorCode {
    AcceptFailed,
    HandshakeFailed,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PocTransportDiagnostics {
    received_frames: u64,
    accepted_items: u64,
    rejected_frames: u64,
    last_rejection: Option<PocRejectionReason>,
}

impl PocTransportDiagnostics {
    fn record_frame(&mut self, result: Result<(), PocRejectionReason>) {
        self.received_frames = self.received_frames.saturating_add(1);
        match result {
            Ok(()) => {
                self.accepted_items = self.accepted_items.saturating_add(1);
            }
            Err(reason) => {
                self.rejected_frames = self.rejected_frames.saturating_add(1);
                self.last_rejection = Some(reason);
            }
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PocRejectionReason {
    FrameTooLarge,
    InvalidMessage,
    EmptyText,
    TextTooLarge,
    BinaryUnsupported,
    AuthenticatedFrameRejected,
    PairingClientHelloRejected,
    PairingInvitationMissing,
    PairingInvitationExpired,
    PairingInvitationConsumed,
    PairingAuthProofRejected,
    PairingAuthSignatureRejected,
    PairingServerStateMissing,
    PairingInternalError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PocTransportState {
    Running,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PocPeerEvent {
    peer: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PocTextFrameEvent {
    peer: String,
    byte_len: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PocRecentEndpoint {
    host: String,
    port: u16,
    connected_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PocClientMessage {
    ClipboardText { text: String },
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PocServerMessage {
    ClipboardText { text: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PocClipboardTextEvent {
    peer: String,
    item: ClipboardText,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PocAuthenticatedFrameEvent {
    peer: String,
    message_type: MessageType,
    payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticatedClipboardTextEvent {
    peer: String,
    item_id: String,
    origin_device_id: String,
    origin_seq: u64,
    item: ClipboardText,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticatedLocalBroadcastEvent {
    status: AuthenticatedLocalBroadcastStatus,
    sent_peers: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum AuthenticatedLocalBroadcastStatus {
    Sent,
    SkippedNoAuthenticatedPeer,
    SkippedAmbiguousSpace,
    SkippedByPolicy,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthenticatedRemoteHistoryOutcome {
    Inserted,
    Duplicate,
    Conflict,
    SkippedByPolicy,
    SkippedMissingTrustGraph,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedDeviceRemovalSummary {
    device_id: String,
    space_id: String,
    key_version: u32,
    delivered_peers: usize,
}

pub fn remove_trusted_device(
    app: AppHandle,
    space_id: String,
    device_id: String,
) -> Result<TrustedDeviceRemovalSummary, String> {
    let space_id = Uuid::parse_str(&space_id).map_err(|_| "同步空间 ID 无效".to_owned())?;
    let device_id = Uuid::parse_str(&device_id).map_err(|_| "可信设备 ID 无效".to_owned())?;
    let path = database_path(&app)?;
    let mut connection =
        open_database(path).map_err(|error| format!("无法打开本地数据库：{error}"))?;
    let mut store = crate::secret_store::platform_secret_store();
    let mut rotation = crate::pairing::revoke_device_and_rotate_space_key(
        &mut connection,
        &mut store,
        space_id,
        device_id,
        now_ms()?,
    )
    .map_err(|error| match error {
        PairingError::OwnerRoleRequired => "成员端不能移除其他设备或轮换空间密钥".to_owned(),
        PairingError::CannotRevokeLocalDevice => "不能移除本机设备".to_owned(),
        _ => format!("无法移除可信设备：{error}"),
    })?;

    disconnect_authenticated_device(&app, space_id, device_id, "deviceRevoked");
    let delivered_peers = broadcast_space_key_rotation(
        &app,
        rotation.space_id,
        rotation.key_version,
        &rotation.space_key,
    );
    rotation.space_key.fill(0);
    let _ = crate::secret_store::SecretBytesStore::delete_secret(
        &mut store,
        &rotation.previous_key_ref,
    );
    Ok(TrustedDeviceRemovalSummary {
        device_id: rotation.device_id.to_string(),
        space_id: rotation.space_id.to_string(),
        key_version: rotation.key_version,
        delivered_peers,
    })
}

pub async fn start_poc_transport(
    app: AppHandle,
    runtime: State<'_, PocTransportRuntime>,
    port: Option<u16>,
) -> Result<PocTransportStatus, String> {
    if !crate::sync::mode::is_lan() {
        return get_poc_transport_status(app, runtime);
    }
    if let Some(status) = current_running_status(&app, &runtime) {
        reconnect::start_trusted_reconnect_task(app);
        return Ok(status);
    }

    let requested_port = port.unwrap_or(0);
    let listener = TcpListener::bind(("0.0.0.0", requested_port))
        .await
        .map_err(|error| format!("无法启动 WebSocket POC 服务：{error}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| format!("无法读取 WebSocket POC 监听地址：{error}"))?;

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    reset_poc_diagnostics(&runtime)?;
    let local_device_id = {
        let path = database_path(&app)?;
        let mut connection =
            open_database(path).map_err(|error| format!("无法打开本地数据库：{error}"))?;
        LocalIdentityRepository::new(&mut connection)
            .get_or_create_device_id(now_ms()?)
            .map_err(|error| format!("无法初始化 mDNS 本机设备 ID：{error}"))?
    };
    let discovery_published = match crate::discovery::publish_service(
        &app,
        local_addr.port(),
        &local_device_id.to_string(),
    ) {
        Ok(()) => true,
        Err(error) => {
            let _ = app.emit("discovery://poc-error", error);
            false
        }
    };
    let status = PocTransportStatus {
        state: PocTransportState::Running,
        bind_address: local_addr.ip().to_string(),
        port: local_addr.port(),
        discovery_published,
        network_addresses: crate::discovery::local_ipv4_candidates().unwrap_or_default(),
        discovered_services: crate::discovery::discovered_services(&app),
        connected_peers: 0,
        diagnostics: PocTransportDiagnostics::default(),
        last_error: None,
    };

    {
        let mut server = runtime
            .server
            .lock()
            .map_err(|_| "WebSocket POC 状态锁已损坏".to_owned())?;
        if let Some(existing) = server.as_ref() {
            return Ok(existing.status.clone());
        }
        *server = Some(PocServerHandle {
            shutdown: Some(shutdown_tx),
            status: status.clone(),
        });
    }

    let server_app = app.clone();
    tauri::async_runtime::spawn(async move {
        run_poc_server(server_app, listener, shutdown_rx).await;
    });

    reconnect::start_trusted_reconnect_task(app.clone());

    let _ = app.emit("transport://poc-status", status.clone());
    Ok(status)
}

pub fn stop_poc_transport(
    app: AppHandle,
    runtime: State<'_, PocTransportRuntime>,
) -> Result<PocTransportStatus, String> {
    let mut server = runtime
        .server
        .lock()
        .map_err(|_| "WebSocket POC 状态锁已损坏".to_owned())?;

    if let Some(mut handle) = server.take() {
        if let Some(shutdown) = handle.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
    crate::discovery::unpublish_service(&app);
    let _ = disconnect_all_poc_peers_with_runtime(&app, &runtime, "transportStopped");

    let status = PocTransportStatus {
        state: PocTransportState::Stopped,
        bind_address: "0.0.0.0".to_owned(),
        port: 0,
        discovery_published: false,
        network_addresses: crate::discovery::local_ipv4_candidates().unwrap_or_default(),
        discovered_services: Vec::new(),
        connected_peers: 0,
        diagnostics: diagnostics_snapshot(&runtime),
        last_error: None,
    };
    let _ = app.emit("transport://poc-status", status.clone());
    Ok(status)
}

pub fn get_poc_transport_status(
    app: AppHandle,
    runtime: State<'_, PocTransportRuntime>,
) -> Result<PocTransportStatus, String> {
    Ok(
        current_running_status(&app, &runtime).unwrap_or(PocTransportStatus {
            state: PocTransportState::Stopped,
            bind_address: "0.0.0.0".to_owned(),
            port: 0,
            discovery_published: false,
            network_addresses: crate::discovery::local_ipv4_candidates().unwrap_or_default(),
            discovered_services: Vec::new(),
            connected_peers: 0,
            diagnostics: diagnostics_snapshot(&runtime),
            last_error: None,
        }),
    )
}

pub(crate) fn pairing_invitation_endpoints(
    app: &AppHandle,
) -> Vec<crate::pairing::PairingConnectionEndpoint> {
    let runtime = app.state::<PocTransportRuntime>();
    let Some(status) = current_running_status(app, &runtime) else {
        return Vec::new();
    };
    if status.port == 0 {
        return Vec::new();
    }
    let mut addresses = status.network_addresses;
    addresses.sort_by_key(|address| address.is_tunnel);
    addresses
        .into_iter()
        .take(5)
        .map(|address| crate::pairing::PairingConnectionEndpoint {
            host: address.address,
            port: status.port,
        })
        .collect()
}

pub fn send_poc_clipboard_text(
    runtime: State<'_, PocTransportRuntime>,
    text: String,
) -> Result<usize, String> {
    let item = ClipboardText::parse(text).map_err(|error| error.to_string())?;
    broadcast_poc_clipboard_item_with_runtime(&runtime, &item)
}

pub async fn connect_poc_peer(
    app: AppHandle,
    runtime: State<'_, PocTransportRuntime>,
    host: String,
    port: u16,
) -> Result<PocRecentEndpoint, String> {
    if !crate::sync::mode::is_lan() {
        return Err("请先切换到局域网模式".into());
    }
    let endpoint = validate_poc_endpoint(&host, port)?;
    let peer = format!("desktop-outbound:{endpoint}");
    if runtime
        .peers
        .lock()
        .map_err(|_| "WebSocket POC peer 状态锁已损坏".to_owned())?
        .contains_key(&peer)
    {
        return Err("该桌面 POC 已连接".to_owned());
    }

    let url = format!("ws://{endpoint}");
    let (websocket, _) = timeout(POC_CONNECT_TIMEOUT, connect_async(&url))
        .await
        .map_err(|_| "连接桌面 POC 超时".to_owned())?
        .map_err(|error| format!("无法连接桌面 POC：{error}"))?;

    let connected_endpoint = endpoint.clone();
    let recent_endpoint = build_recent_endpoint(&connected_endpoint, now_ms()?)?;
    let _ = save_poc_recent_endpoint_metadata(&app, &recent_endpoint);
    tauri::async_runtime::spawn(async move {
        handle_poc_websocket(app, peer, websocket).await;
    });
    Ok(recent_endpoint)
}

pub fn disconnect_all_poc_peers(
    app: AppHandle,
    runtime: State<'_, PocTransportRuntime>,
) -> Result<usize, String> {
    disconnect_all_poc_peers_with_runtime(&app, &runtime, "userDisconnected")
}

pub fn load_poc_recent_endpoint(app: AppHandle) -> Result<Option<PocRecentEndpoint>, String> {
    let path = database_path(&app)?;
    let connection = open_database(path).map_err(|error| format!("无法打开本地数据库：{error}"))?;
    let value = SettingsRepository::new(&connection)
        .get(POC_RECENT_ENDPOINT_KEY)
        .map_err(|error| format!("无法读取最近 POC 地址：{error}"))?;
    let Some(value) = value else {
        return Ok(None);
    };
    let endpoint = match serde_json::from_str::<PocRecentEndpoint>(&value) {
        Ok(endpoint) => endpoint,
        Err(_) => return Ok(None),
    };
    if validate_poc_endpoint(&endpoint.host, endpoint.port).is_err() {
        return Ok(None);
    }
    Ok(Some(endpoint))
}

fn disconnect_all_poc_peers_with_runtime(
    app: &AppHandle,
    runtime: &PocTransportRuntime,
    reason: &'static str,
) -> Result<usize, String> {
    let authenticated_peers = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| "认证会话状态锁已损坏".to_owned())?
        .iter()
        .filter_map(|(peer, session)| {
            (session.connection_kind == AuthenticatedConnectionKind::Inbound).then(|| peer.clone())
        })
        .collect::<Vec<_>>();
    let mut peers = runtime
        .peers
        .lock()
        .map_err(|_| "WebSocket POC peer 状态锁已损坏".to_owned())?;
    let count = peers.len();
    for sender in peers.values() {
        let _ = sender.send(Message::Close(None));
    }
    for peer in authenticated_peers {
        close_authenticated_session_with_reason(app, &peer, reason, false);
    }
    peers.clear();
    if let Ok(mut handshakes) = runtime.pairing_handshakes.lock() {
        handshakes.clear();
    }
    Ok(count)
}

fn validate_poc_endpoint(host: &str, port: u16) -> Result<String, String> {
    let address = Ipv4Addr::from_str(host.trim())
        .map_err(|_| "请输入有效的 IPv4 地址，例如 192.168.1.10".to_owned())?;
    if address.is_unspecified() || address.is_multicast() || address.is_broadcast() {
        return Err("该 IPv4 地址不能作为桌面 POC 目标".to_owned());
    }
    if port == 0 {
        return Err("请输入 1 到 65535 之间的端口".to_owned());
    }
    Ok(format!("{address}:{port}"))
}

fn build_recent_endpoint(
    endpoint: &str,
    connected_at_ms: u64,
) -> Result<PocRecentEndpoint, String> {
    let (host, port_text) = endpoint
        .rsplit_once(':')
        .ok_or_else(|| "POC 地址格式无效".to_owned())?;
    let port = port_text
        .parse::<u16>()
        .map_err(|_| "POC 地址端口无效".to_owned())?;
    validate_poc_endpoint(host, port)?;
    Ok(PocRecentEndpoint {
        host: host.to_owned(),
        port,
        connected_at_ms,
    })
}

fn save_poc_recent_endpoint_metadata(
    app: &AppHandle,
    endpoint: &PocRecentEndpoint,
) -> Result<(), String> {
    let path = database_path(app)?;
    let connection = open_database(path).map_err(|error| format!("无法打开本地数据库：{error}"))?;
    let value = serde_json::to_string(endpoint)
        .map_err(|error| format!("无法序列化最近 POC 地址：{error}"))?;
    SettingsRepository::new(&connection)
        .set(POC_RECENT_ENDPOINT_KEY, &value, endpoint.connected_at_ms)
        .map_err(|error| format!("无法保存最近 POC 地址：{error}"))
}

fn broadcast_poc_clipboard_item_with_runtime(
    runtime: &PocTransportRuntime,
    item: &ClipboardText,
) -> Result<usize, String> {
    let message = serialize_poc_server_message(&PocServerMessage::ClipboardText {
        text: item.as_str().to_owned(),
    })?;
    let mut peers = runtime
        .peers
        .lock()
        .map_err(|_| "WebSocket POC peer 状态锁已损坏".to_owned())?;

    let mut sent_count = 0;
    let mut stale_peers = Vec::new();
    for (peer, sender) in peers.iter() {
        if sender.send(Message::Text(message.clone().into())).is_ok() {
            sent_count += 1;
        } else {
            stale_peers.push(peer.clone());
        }
    }
    for peer in stale_peers {
        peers.remove(&peer);
    }
    Ok(sent_count)
}

/// Schedules post-commit ITEM_LIVE processing outside the Windows clipboard
/// listener. A local copy must never wait for database or network work.
pub fn schedule_authenticated_local_clipboard(app: &AppHandle, item: ClipboardText) {
    crate::relay::capture::schedule(app, item);
}

pub(crate) fn dispatch_authenticated_local_clipboard(app: &AppHandle, item: &ClipboardText) {
    if !crate::sync::mode::is_lan() {
        return;
    }
    let (status, sent_peers) = persist_and_broadcast_authenticated_local_clipboard(app, item)
        .unwrap_or((AuthenticatedLocalBroadcastStatus::Failed, 0));
    let _ = app.emit(
        "transport://authenticated-local-broadcast",
        AuthenticatedLocalBroadcastEvent { status, sent_peers },
    );
}

fn persist_and_broadcast_authenticated_local_clipboard(
    app: &AppHandle,
    item: &ClipboardText,
) -> Result<(AuthenticatedLocalBroadcastStatus, usize), ()> {
    let path = database_path(app).map_err(|_| ())?;
    let (configured_space_id, ambiguous_space) =
        resolve_active_sync_space_target_at_path(&path, now_ms().map_err(|_| ())?)
            .map_err(|_| ())?;
    let space_id = app
        .state::<PocTransportRuntime>()
        .authenticated_sessions
        .lock()
        .map(|sessions| {
            resolve_authenticated_outbound_space(
                configured_space_id,
                sessions.values().map(|session| session.space_id),
            )
        })
        .map_err(|_| ())?;
    let Some(space_id) = space_id else {
        let status = if ambiguous_space {
            AuthenticatedLocalBroadcastStatus::SkippedAmbiguousSpace
        } else {
            AuthenticatedLocalBroadcastStatus::SkippedNoAuthenticatedPeer
        };
        persist_local_history_fallback(app, item)?;
        return Ok((status, 0));
    };

    let mut connection = open_database(path).map_err(|_| ())?;
    let settings = SettingsRepository::new(&connection)
        .load_app_settings()
        .map_err(|_| ())?
        .unwrap_or_default();
    if !settings.sync_enabled {
        persist_local_history_fallback(app, item)?;
        return Ok((AuthenticatedLocalBroadcastStatus::SkippedByPolicy, 0));
    }

    let space = SpaceRepository::new(&connection)
        .get(space_id)
        .map_err(|_| ())?
        .ok_or(())?;
    if space.space.state != SpaceState::Active || space.encrypted_space_key_ref.is_none() {
        return Err(());
    }
    let secret_store = crate::secret_store::platform_secret_store();
    let mut space_key = load_space_key(&connection, &secret_store, space_id).map_err(|_| ())?;
    let persisted_payload = (|| -> Result<serde_json::Value, ()> {
        let encrypted_content = encrypt_local_clipboard_content(&space_key, space_id, item)?;
        let captured_at = now_ms().map_err(|_| ())?;
        let result = persist_local_clipboard_text(
            &mut connection,
            LocalClipboardPersistInput {
                space_id,
                text: item.as_str().to_owned(),
                encrypted_content,
                hmac_key: &space_key,
                settings: settings.clone(),
                now_ms: captured_at,
            },
        )
        .map_err(|_| ())?;
        ClipboardRepository::new(&connection)
            .apply_global_retention(&settings, captured_at)
            .map_err(|_| ())?;
        authenticated_local_item_payload(&result.record.item).ok_or(())
    })();
    space_key.fill(0);
    let payload = persisted_payload?;
    let sent_peers = broadcast_authenticated_item_live(app, space_id, &payload);
    let status = if sent_peers > 0 {
        AuthenticatedLocalBroadcastStatus::Sent
    } else {
        AuthenticatedLocalBroadcastStatus::SkippedNoAuthenticatedPeer
    };
    Ok((status, sent_peers))
}

fn resolve_authenticated_outbound_space(
    configured_space_id: Option<Uuid>,
    authenticated_space_ids: impl Iterator<Item = Uuid>,
) -> Option<Uuid> {
    let online_spaces = authenticated_space_ids.collect::<HashSet<_>>();
    if configured_space_id.is_some_and(|space_id| online_spaces.contains(&space_id)) {
        return configured_space_id;
    }
    if online_spaces.len() == 1 {
        return online_spaces.into_iter().next();
    }
    configured_space_id
}

pub fn send_authenticated_clipboard_text(app: AppHandle, text: String) -> Result<usize, String> {
    if !crate::sync::mode::is_lan() {
        return Err("请先切换到局域网模式".into());
    }
    let item = ClipboardText::parse(text).map_err(|error| error.to_string())?;
    let (status, sent_peers) = persist_and_broadcast_authenticated_local_clipboard(&app, &item)
        .map_err(|_| "无法通过正式认证会话发送文本".to_string())?;
    if status != AuthenticatedLocalBroadcastStatus::Sent || sent_peers == 0 {
        return Err(match status {
            AuthenticatedLocalBroadcastStatus::SkippedNoAuthenticatedPeer => {
                "当前没有已认证的 Harmony 设备".to_string()
            }
            AuthenticatedLocalBroadcastStatus::SkippedAmbiguousSpace => {
                "存在多个认证同步空间，无法确定发送目标".to_string()
            }
            AuthenticatedLocalBroadcastStatus::SkippedByPolicy => "同步策略已暂停发送".to_string(),
            _ => "正式认证会话发送失败".to_string(),
        });
    }
    Ok(sent_peers)
}

pub(crate) fn persist_local_history_fallback(
    app: &AppHandle,
    item: &ClipboardText,
) -> Result<(), ()> {
    let path = database_path(app).map_err(|_| ())?;
    let captured_at = now_ms().map_err(|_| ())?;
    crate::history::capture_clipboard_history_text_at_path(
        &path,
        item.as_str().to_owned(),
        captured_at,
    )
    .map_err(|_| ())?;
    Ok(())
}

fn encrypt_local_clipboard_content(
    space_key: &[u8; 32],
    space_id: Uuid,
    item: &ClipboardText,
) -> Result<Vec<u8>, ()> {
    let mut nonce = [0u8; AES_GCM_NONCE_BYTES];
    getrandom::getrandom(&mut nonce).map_err(|_| ())?;
    let aad = format!("EggClip v1 local clipboard storage\nspaceId={space_id}\n");
    let (body, tag) =
        aes256_gcm_encrypt(*space_key, nonce, aad.as_bytes(), item.as_str().as_bytes())
            .map_err(|_| ())?;
    serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "nonce": encode_base64url(&nonce),
        "aad": encode_base64url(aad.as_bytes()),
        "body": encode_base64url(&body),
        "tag": encode_base64url(&tag),
    }))
    .map_err(|_| ())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalEncryptedClipboardContent {
    version: u8,
    nonce: String,
    aad: String,
    body: String,
    tag: String,
}

pub(crate) fn decrypt_local_clipboard_content(
    space_key: &[u8; 32],
    space_id: Uuid,
    encrypted_content: &[u8],
) -> Result<ClipboardText, ()> {
    let stored: LocalEncryptedClipboardContent =
        serde_json::from_slice(encrypted_content).map_err(|_| ())?;
    if stored.version != 1 {
        return Err(());
    }
    let expected_aad = format!("EggClip v1 local clipboard storage\nspaceId={space_id}\n");
    let aad = decode_base64url(&stored.aad).map_err(|_| ())?;
    if aad != expected_aad.as_bytes() {
        return Err(());
    }
    let nonce = fixed_bytes::<AES_GCM_NONCE_BYTES>(
        &decode_base64url(&stored.nonce).map_err(|_| ())?,
        "nonce",
    )
    .map_err(|_| ())?;
    let tag =
        fixed_bytes::<AES_GCM_TAG_BYTES>(&decode_base64url(&stored.tag).map_err(|_| ())?, "tag")
            .map_err(|_| ())?;
    let body = decode_base64url(&stored.body).map_err(|_| ())?;
    let plaintext = aes256_gcm_decrypt(*space_key, nonce, &aad, &body, tag).map_err(|_| ())?;
    let text = String::from_utf8(plaintext).map_err(|_| ())?;
    ClipboardText::parse(text).map_err(|_| ())
}

fn authenticated_local_item_payload(
    item: &crate::sync::ClipboardItem,
) -> Option<serde_json::Value> {
    let content = item.plaintext.as_ref()?;
    Some(serde_json::json!({
        "itemId": item.item_id,
        "spaceId": item.space_id,
        "originDeviceId": item.origin_device_id,
        "originSeq": item.origin_seq,
        "hlc": item.hlc.to_wire(),
        "contentType": item.content_type.wire_value(),
        "contentLength": item.content_length,
        "contentDigest": item.content_digest,
        "createdAt": item.created_at,
        "content": content,
    }))
}

fn send_authenticated_sync_heads(app: &AppHandle, peer: &str) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let space_id = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| ())?
        .get(peer)
        .map(|entry| entry.space_id)
        .ok_or(())?;
    let payload = build_sync_heads_payload(app, space_id)?;
    send_authenticated_business_payload(app, peer, MessageType::SyncHeads, &payload)
}

fn send_authenticated_business_payload(
    app: &AppHandle,
    peer: &str,
    message_type: MessageType,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let frame = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| ())?
        .get_mut(peer)
        .ok_or(())?
        .session
        .encode_business_message(message_type, Uuid::now_v7().to_string(), payload)
        .map_err(|_| ())?;
    authenticated_sender(&runtime, peer)
        .ok_or(())?
        .send(frame)
        .map_err(|_| ())
}

fn build_sync_heads_payload(app: &AppHandle, space_id: Uuid) -> Result<serde_json::Value, ()> {
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let heads = ClipboardRepository::new(&connection)
        .summarize_available_sequences(space_id, now_ms().map_err(|_| ())?)
        .map_err(|_| ())?;
    let mut latest = std::collections::BTreeMap::new();
    let mut minimum_available = std::collections::BTreeMap::new();
    for head in heads {
        latest.insert(head.origin_device_id.to_string(), head.latest_origin_seq);
        minimum_available.insert(head.origin_device_id.to_string(), head.minimum_available);
    }
    let payload = SyncHeadsPayload {
        heads: latest,
        minimum_available,
    };
    payload.validate().map_err(|_| ())?;
    serde_json::to_value(payload).map_err(|_| ())
}

fn broadcast_authenticated_item_live(
    app: &AppHandle,
    space_id: Uuid,
    payload: &serde_json::Value,
) -> usize {
    broadcast_authenticated_item_live_excluding(app, space_id, payload, None)
}

fn broadcast_authenticated_item_live_excluding(
    app: &AppHandle,
    space_id: Uuid,
    payload: &serde_json::Value,
    excluded_peer: Option<&str>,
) -> usize {
    let runtime = app.state::<PocTransportRuntime>();
    let (frames, stale_sessions) = match runtime.authenticated_sessions.lock() {
        Ok(mut sessions) => {
            encode_authenticated_item_live_frames(&mut sessions, space_id, payload, excluded_peer)
        }
        Err(_) => return 0,
    };
    for peer in stale_sessions {
        close_authenticated_session_with_reason(app, &peer, "outboundEncodingFailed", true);
    }

    let mut sent_peers = 0;
    let mut stale_peers = Vec::new();
    for (peer, frame) in frames {
        match authenticated_sender(&runtime, &peer) {
            Some(sender) if sender.send(frame).is_ok() => sent_peers += 1,
            _ => stale_peers.push(peer),
        }
    }
    for peer in stale_peers {
        close_authenticated_session_with_reason(app, &peer, "outboundChannelClosed", false);
    }
    sent_peers
}

fn encode_authenticated_item_live_frames(
    sessions: &mut HashMap<String, AuthenticatedPeerSession>,
    space_id: Uuid,
    payload: &serde_json::Value,
    excluded_peer: Option<&str>,
) -> (Vec<(String, Message)>, Vec<String>) {
    let mut frames = Vec::new();
    let mut stale_sessions = Vec::new();
    for (peer, entry) in sessions.iter_mut() {
        if entry.space_id != space_id || excluded_peer == Some(peer.as_str()) {
            continue;
        }
        match entry.session.encode_business_message(
            MessageType::ItemLive,
            Uuid::now_v7().to_string(),
            payload,
        ) {
            Ok(frame) => frames.push((peer.clone(), frame)),
            Err(_) => stale_sessions.push(peer.clone()),
        }
    }
    (frames, stale_sessions)
}

fn current_running_status(
    app: &AppHandle,
    runtime: &State<'_, PocTransportRuntime>,
) -> Option<PocTransportStatus> {
    let mut status = runtime
        .server
        .lock()
        .ok()
        .and_then(|server| server.as_ref().map(|handle| handle.status.clone()))?;
    status.connected_peers = runtime.peers.lock().map(|peers| peers.len()).unwrap_or(0);
    status.diagnostics = diagnostics_snapshot(runtime);
    status.discovered_services = crate::discovery::discovered_services(app);
    Some(status)
}

fn reset_poc_diagnostics(runtime: &PocTransportRuntime) -> Result<(), String> {
    let mut diagnostics = runtime
        .diagnostics
        .lock()
        .map_err(|_| "WebSocket POC 诊断状态锁已损坏".to_owned())?;
    diagnostics.reset();
    Ok(())
}

fn diagnostics_snapshot(runtime: &PocTransportRuntime) -> PocTransportDiagnostics {
    runtime
        .diagnostics
        .lock()
        .map(|diagnostics| diagnostics.clone())
        .unwrap_or_default()
}

fn record_poc_frame_result(app: &AppHandle, result: Result<(), PocRejectionReason>) {
    let runtime = app.state::<PocTransportRuntime>();
    let snapshot = runtime.diagnostics.lock().ok().map(|mut diagnostics| {
        diagnostics.record_frame(result);
        diagnostics.clone()
    });
    if let Some(snapshot) = snapshot {
        let _ = app.emit("transport://poc-diagnostics", snapshot);
    }
}

async fn run_poc_server(
    app: AppHandle,
    listener: TcpListener,
    mut shutdown_rx: oneshot::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = &mut shutdown_rx => break,
            accept_result = listener.accept() => {
                let (stream, peer_addr) = match accept_result {
                    Ok(result) => result,
                    Err(_) => {
                        let _ = app.emit("transport://poc-status", PocTransportStatus {
                            state: PocTransportState::Failed,
                            bind_address: "0.0.0.0".to_owned(),
                            port: 0,
                            discovery_published: false,
                            network_addresses: Vec::new(),
                            discovered_services: crate::discovery::discovered_services(&app),
                            connected_peers: 0,
                            diagnostics: PocTransportDiagnostics::default(),
                            last_error: Some(PocTransportErrorCode::AcceptFailed),
                        });
                        break;
                    }
                };

                let peer = peer_addr.to_string();
                let peer_app = app.clone();
                tauri::async_runtime::spawn(async move {
                    handle_poc_peer(peer_app, peer, stream).await;
                });
            }
        }
    }
    crate::discovery::unpublish_service(&app);
}

async fn handle_poc_peer(app: AppHandle, peer: String, stream: tokio::net::TcpStream) {
    let websocket = match tokio_tungstenite::accept_async(stream).await {
        Ok(websocket) => websocket,
        Err(_) => {
            let _ = app.emit(
                "transport://poc-status",
                PocTransportStatus {
                    state: PocTransportState::Failed,
                    bind_address: "0.0.0.0".to_owned(),
                    port: 0,
                    discovery_published: false,
                    network_addresses: Vec::new(),
                    discovered_services: crate::discovery::discovered_services(&app),
                    connected_peers: 0,
                    diagnostics: PocTransportDiagnostics::default(),
                    last_error: Some(PocTransportErrorCode::HandshakeFailed),
                },
            );
            return;
        }
    };

    handle_poc_websocket(app, peer, websocket).await;
}

async fn handle_poc_websocket<S>(app: AppHandle, peer: String, websocket: WebSocketStream<S>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mode_epoch = crate::sync::mode::epoch();
    if !crate::sync::mode::is_lan() {
        return;
    }
    let _ = app.emit(
        "transport://poc-peer-connected",
        PocPeerEvent { peer: peer.clone() },
    );
    let (mut write, mut read) = websocket.split();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<Message>();
    if let Ok(mut peers) = app.state::<PocTransportRuntime>().peers.lock() {
        peers.insert(peer.clone(), outgoing_tx.clone());
    }

    let write_peer = peer.clone();
    let write_app = app.clone();
    let write_task = tauri::async_runtime::spawn(async move {
        while let Some(message) = outgoing_rx.recv().await {
            if mode_epoch != crate::sync::mode::epoch() {
                break;
            }
            if write.send(message).await.is_err() {
                break;
            }
        }
        let _ = write_app.emit(
            "transport://poc-peer-disconnected",
            PocPeerEvent { peer: write_peer },
        );
    });
    let heartbeat_tx = outgoing_tx.clone();
    let heartbeat_task = tauri::async_runtime::spawn(async move {
        let mut ticker = interval(AUTHENTICATED_HEARTBEAT_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if heartbeat_tx.send(Message::Ping(Vec::new().into())).is_err() {
                break;
            }
        }
    });

    while let Some(message_result) = read.next().await {
        if !crate::sync::mode::is_lan() || mode_epoch != crate::sync::mode::epoch() {
            break;
        }
        let message = match message_result {
            Ok(message) => message,
            Err(_) => break,
        };

        match message {
            Message::Text(text) => {
                let byte_len = text.len();
                if byte_len > POC_MAX_FRAME_BYTES {
                    record_poc_frame_result(&app, Err(PocRejectionReason::FrameTooLarge));
                    break;
                }
                let _ = app.emit(
                    "transport://poc-text-frame",
                    PocTextFrameEvent {
                        peer: peer.clone(),
                        byte_len,
                    },
                );
                match try_accept_authenticated_frame(&app, &peer, &text) {
                    AuthenticatedFrameRoute::Handled => {
                        record_poc_frame_result(&app, Ok(()));
                        continue;
                    }
                    AuthenticatedFrameRoute::Rejected => {
                        record_poc_frame_result(
                            &app,
                            Err(PocRejectionReason::AuthenticatedFrameRejected),
                        );
                        break;
                    }
                    AuthenticatedFrameRoute::NotAuthenticated => {}
                }
                match try_accept_pairing_client_hello(&app, &peer, &text) {
                    PairingClientHelloRoute::Handled(server_hello_frame) => {
                        record_poc_frame_result(&app, Ok(()));
                        let _ = outgoing_tx.send(Message::Text(server_hello_frame.into()));
                        continue;
                    }
                    PairingClientHelloRoute::Rejected(reason) => {
                        record_poc_frame_result(&app, Err(reason));
                        if let Some(frame) = pairing_auth_error_frame(reason, 1) {
                            let _ = outgoing_tx.send(Message::Text(frame.into()));
                        }
                        break;
                    }
                    PairingClientHelloRoute::NotPairing => {}
                }
                match try_accept_pairing_auth_proof(&app, &peer, &text) {
                    PairingAuthProofRoute::Handled(frames) => {
                        record_poc_frame_result(&app, Ok(()));
                        for frame in frames {
                            let _ = outgoing_tx.send(Message::Text(frame.into()));
                        }
                        if send_authenticated_sync_heads(&app, &peer).is_err() {
                            record_poc_frame_result(
                                &app,
                                Err(PocRejectionReason::PairingInternalError),
                            );
                            break;
                        }
                        continue;
                    }
                    PairingAuthProofRoute::Rejected(reason) => {
                        record_poc_frame_result(&app, Err(reason));
                        if let Some(frame) = pairing_auth_error_frame(reason, 3) {
                            let _ = outgoing_tx.send(Message::Text(frame.into()));
                        }
                        break;
                    }
                    PairingAuthProofRoute::NotPairing => {}
                }
                match parse_poc_clipboard_text_message(&text) {
                    Ok(item) => {
                        record_poc_frame_result(&app, Ok(()));
                        let _ = app.emit(
                            "transport://poc-clipboard-text",
                            PocClipboardTextEvent {
                                peer: peer.clone(),
                                item,
                            },
                        );
                    }
                    Err(reason) => record_poc_frame_result(&app, Err(reason)),
                }
            }
            Message::Binary(bytes) => {
                let reason = if bytes.len() > POC_MAX_FRAME_BYTES {
                    PocRejectionReason::FrameTooLarge
                } else {
                    PocRejectionReason::BinaryUnsupported
                };
                record_poc_frame_result(&app, Err(reason));
                break;
            }
            Message::Ping(payload) => {
                let _ = outgoing_tx.send(Message::Pong(payload));
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    if let Ok(mut peers) = app.state::<PocTransportRuntime>().peers.lock() {
        peers.remove(&peer);
    }
    if let Ok(mut handshakes) = app.state::<PocTransportRuntime>().pairing_handshakes.lock() {
        handshakes.remove(&peer);
    }
    close_authenticated_session_with_reason(&app, &peer, "peerDisconnected", false);
    heartbeat_task.abort();
    write_task.abort();
    let _ = app.emit("transport://poc-peer-disconnected", PocPeerEvent { peer });
}

enum PairingClientHelloRoute {
    Handled(String),
    Rejected(PocRejectionReason),
    NotPairing,
}

enum PairingAuthProofRoute {
    Handled(Vec<String>),
    Rejected(PocRejectionReason),
    NotPairing,
}

enum AuthenticatedFrameRoute {
    Handled,
    Rejected,
    NotAuthenticated,
}

fn pairing_auth_error_frame(reason: PocRejectionReason, session_counter: u64) -> Option<String> {
    let code = match reason {
        PocRejectionReason::PairingInvitationMissing => "invitationMissing",
        PocRejectionReason::PairingInvitationExpired => "invitationExpired",
        PocRejectionReason::PairingInvitationConsumed => "invitationConsumed",
        PocRejectionReason::PairingClientHelloRejected => "identityOrSpaceMismatch",
        PocRejectionReason::PairingAuthProofRejected
        | PocRejectionReason::PairingAuthSignatureRejected => "authProofFailed",
        PocRejectionReason::PairingServerStateMissing => "handshakeStateMissing",
        PocRejectionReason::PairingInternalError => "internalError",
        _ => return None,
    };
    serialize_pre_auth_envelope(&crate::protocol::PreAuthEnvelope {
        message_type: MessageType::AuthError,
        message_id: Uuid::now_v7().to_string(),
        session_counter,
        payload: serde_json::json!({ "code": code }),
    })
    .ok()
}

fn try_accept_pairing_client_hello(
    app: &AppHandle,
    peer: &str,
    text: &str,
) -> PairingClientHelloRoute {
    if !is_pairing_client_hello_frame(text) {
        return PairingClientHelloRoute::NotPairing;
    }

    let path = match database_path(app) {
        Ok(path) => path,
        Err(_) => {
            return PairingClientHelloRoute::Rejected(PocRejectionReason::PairingInternalError)
        }
    };
    let mut connection = match open_database(path) {
        Ok(connection) => connection,
        Err(_) => {
            return PairingClientHelloRoute::Rejected(PocRejectionReason::PairingInternalError)
        }
    };
    let mut store = crate::secret_store::platform_secret_store();

    let server_ephemeral_secret = match random_x25519_secret() {
        Ok(secret) => secret,
        Err(_) => {
            return PairingClientHelloRoute::Rejected(PocRejectionReason::PairingInternalError)
        }
    };
    let server_ephemeral_public_key = encode_base64url(&server_ephemeral_secret.public_key());
    let message_id = Uuid::now_v7().to_string();
    let timestamp_ms = match now_ms() {
        Ok(timestamp) => timestamp,
        Err(_) => {
            return PairingClientHelloRoute::Rejected(PocRejectionReason::PairingInternalError)
        }
    };

    let accepted = if is_trusted_device_client_hello_frame(text) {
        accept_trusted_device_client_hello(
            &mut connection,
            &mut store,
            text,
            &server_ephemeral_public_key,
            &message_id,
            timestamp_ms,
        )
    } else {
        accept_pairing_client_hello(
            &mut connection,
            &mut store,
            text,
            &server_ephemeral_public_key,
            &message_id,
            timestamp_ms,
        )
    };
    let draft = match accepted {
        Ok(draft) => draft,
        Err(error) => {
            return PairingClientHelloRoute::Rejected(pairing_client_hello_rejection(&error))
        }
    };

    if remember_pairing_handshake(app, peer, &draft, server_ephemeral_secret).is_err() {
        return PairingClientHelloRoute::Rejected(PocRejectionReason::PairingInternalError);
    }
    PairingClientHelloRoute::Handled(draft.server_hello_frame)
}

fn try_accept_pairing_auth_proof(app: &AppHandle, peer: &str, text: &str) -> PairingAuthProofRoute {
    if !is_pairing_auth_proof_frame(text) {
        return PairingAuthProofRoute::NotPairing;
    }
    let Some(handshake) = take_pairing_handshake(app, peer) else {
        return PairingAuthProofRoute::Rejected(PocRejectionReason::PairingServerStateMissing);
    };
    let is_trusted_reconnect = is_trusted_device_pairing_context(&handshake.pairing_context);
    let peer_space_key_version = handshake.peer_space_key_version;
    let server_auth_proof_message_id = Uuid::now_v7().to_string();
    let auth_ok_message_id = Uuid::now_v7().to_string();
    let identity_store = crate::secret_store::platform_secret_store();
    let server_identity_private_seed = match crate::identity::IdentitySecretStore::load_seed(
        &identity_store,
        &handshake.server_identity_private_key_ref,
    ) {
        Ok(Some(seed)) => seed,
        _ => return PairingAuthProofRoute::Rejected(PocRejectionReason::PairingInternalError),
    };
    let input = PairingServerAuthProofInput {
        invitation_id: handshake.invitation_id,
        space_id: handshake.space_id,
        peer_device_id: handshake.peer_device_id,
        peer_identity_public_key: handshake.peer_identity_public_key,
        peer_ephemeral_public_key: handshake.peer_ephemeral_public_key,
        server_device_id: handshake.server_device_id,
        server_identity_public_key: handshake.server_identity_public_key,
        server_identity_private_seed,
        server_ephemeral_public_key: handshake.server_ephemeral_public_key,
        pairing_context: handshake.pairing_context,
        server_ephemeral_secret: handshake.server_ephemeral_secret,
    };
    match accept_pairing_auth_proof(
        input,
        text,
        &server_auth_proof_message_id,
        &auth_ok_message_id,
    ) {
        Ok(accepted) => {
            let server_auth_proof_frame = accepted.server_auth_proof_frame.clone();
            let auth_ok_frame = accepted.auth_ok_frame.clone();
            let accepted_at = match now_ms() {
                Ok(timestamp) => timestamp,
                Err(_) => {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingInternalError,
                    )
                }
            };
            if is_trusted_reconnect {
                let Some(peer_space_key_version) = peer_space_key_version else {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingClientHelloRejected,
                    );
                };
                let current_space_key_version = match current_space_key_version(app, &accepted) {
                    Ok(version) => version,
                    Err(_) => {
                        return PairingAuthProofRoute::Rejected(
                            PocRejectionReason::PairingInternalError,
                        )
                    }
                };
                let should_deliver_space_key = match trusted_reconnect_needs_space_key(
                    peer_space_key_version,
                    current_space_key_version,
                ) {
                    Ok(value) => value,
                    Err(()) => {
                        return PairingAuthProofRoute::Rejected(
                            PocRejectionReason::PairingClientHelloRejected,
                        )
                    }
                };
                if mark_trusted_device_connected(app, &accepted, accepted_at).is_err() {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingInternalError,
                    );
                }
                let space_key_frame = if should_deliver_space_key {
                    Some(
                        match build_space_key_delivery_frame(app, &accepted, 5, "rotation-v1") {
                            Ok(frame) => frame,
                            Err(_) => {
                                return PairingAuthProofRoute::Rejected(
                                    PocRejectionReason::PairingInternalError,
                                )
                            }
                        },
                    )
                } else {
                    // Replaying the same key version as a rotation is correctly
                    // rejected by Harmony. SYNC_HEADS is the readiness signal for
                    // a normal reconnect; only a genuinely newer key is delivered.
                    None
                };
                if remember_authenticated_session(app, peer, accepted).is_err() {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingInternalError,
                    );
                }
                if let Some(space_key_frame) = space_key_frame {
                    PairingAuthProofRoute::Handled(vec![
                        server_auth_proof_frame,
                        auth_ok_frame,
                        space_key_frame,
                    ])
                } else {
                    PairingAuthProofRoute::Handled(vec![server_auth_proof_frame, auth_ok_frame])
                }
            } else {
                if persist_trusted_pairing_device(app, &accepted, accepted_at).is_err() {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingInternalError,
                    );
                }
                let space_key_frame =
                    match build_space_key_delivery_frame(app, &accepted, 5, "pairing-v1") {
                        Ok(frame) => frame,
                        Err(_) => {
                            return PairingAuthProofRoute::Rejected(
                                PocRejectionReason::PairingInternalError,
                            )
                        }
                    };
                if remember_authenticated_session(app, peer, accepted).is_err() {
                    return PairingAuthProofRoute::Rejected(
                        PocRejectionReason::PairingInternalError,
                    );
                }
                PairingAuthProofRoute::Handled(vec![
                    server_auth_proof_frame,
                    auth_ok_frame,
                    space_key_frame,
                ])
            }
        }
        Err(error) => PairingAuthProofRoute::Rejected(pairing_auth_proof_rejection(&error)),
    }
}

fn persist_trusted_pairing_device(
    app: &AppHandle,
    accepted: &crate::pairing::PairingServerAuthProofAccepted,
    accepted_at: u64,
) -> Result<(), ()> {
    let path = database_path(app).map_err(|_| ())?;
    let mut connection = open_database(path).map_err(|_| ())?;
    persist_trusted_pairing_device_in_connection(&mut connection, accepted, accepted_at)
}

fn mark_trusted_device_connected(
    app: &AppHandle,
    accepted: &crate::pairing::PairingServerAuthProofAccepted,
    connected_at: u64,
) -> Result<(), ()> {
    let space_id = Uuid::parse_str(&accepted.space_id).map_err(|_| ())?;
    let peer_device_id = Uuid::parse_str(&accepted.peer_device_id).map_err(|_| ())?;
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let repository = DeviceRepository::new(&connection);
    let mut record = repository
        .get_in_space(space_id, peer_device_id)
        .map_err(|_| ())?
        .ok_or(())?;
    if record.device.trust_state != DeviceTrustState::Trusted
        || record.revoked_at.is_some()
        || record.device.identity_public_key_ref != accepted.peer_identity_public_key
    {
        return Err(());
    }
    record.device.connection_state = DeviceConnectionState::Online;
    record.device.last_seen_at = Some(connected_at);
    repository.upsert(&record).map_err(|_| ())
}

fn mark_trusted_device_offline(app: &AppHandle, space_id: Uuid, device_id: Uuid) -> Result<(), ()> {
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let repository = DeviceRepository::new(&connection);
    let mut record = repository
        .get_in_space(space_id, device_id)
        .map_err(|_| ())?
        .ok_or(())?;
    if record.device.trust_state != DeviceTrustState::Trusted || record.revoked_at.is_some() {
        return Err(());
    }
    record.device.connection_state = DeviceConnectionState::Offline;
    repository.upsert(&record).map_err(|_| ())
}

fn build_space_key_delivery_frame(
    app: &AppHandle,
    accepted: &crate::pairing::PairingServerAuthProofAccepted,
    session_counter: u64,
    delivery: &'static str,
) -> Result<String, ()> {
    let space_id = Uuid::parse_str(&accepted.space_id).map_err(|_| ())?;
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let store = crate::secret_store::platform_secret_store();
    let mut space_key = load_space_key(&connection, &store, space_id).map_err(|_| ())?;
    let space = SpaceRepository::new(&connection)
        .get(space_id)
        .map_err(|_| ())?
        .ok_or(())?;
    let payload = serde_json::json!({
        "spaceId": accepted.space_id,
        "keyVersion": space.space.key_version,
        "spaceKey": encode_base64url(&space_key),
        "delivery": delivery
    });
    space_key.fill(0);

    let mut session = AuthenticatedTransportSession::new(
        SessionDirection::ClientToServer,
        accepted.session_keys.client_to_server,
        SessionDirection::ServerToClient,
        accepted.session_keys.server_to_client,
        session_counter,
    );
    session
        .encode_business_frame(
            MessageType::SpaceKeyRotated,
            Uuid::now_v7().to_string(),
            &payload,
        )
        .map_err(|_| ())
}

fn current_space_key_version(
    app: &AppHandle,
    accepted: &crate::pairing::PairingServerAuthProofAccepted,
) -> Result<u32, ()> {
    let space_id = Uuid::parse_str(&accepted.space_id).map_err(|_| ())?;
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    SpaceRepository::new(&connection)
        .get(space_id)
        .map_err(|_| ())?
        .map(|record| record.space.key_version)
        .ok_or(())
}

fn trusted_reconnect_needs_space_key(
    peer_space_key_version: u32,
    current_space_key_version: u32,
) -> Result<bool, ()> {
    if peer_space_key_version == 0 || peer_space_key_version > current_space_key_version {
        return Err(());
    }
    Ok(peer_space_key_version < current_space_key_version)
}

fn persist_trusted_pairing_device_in_connection(
    connection: &mut rusqlite::Connection,
    accepted: &crate::pairing::PairingServerAuthProofAccepted,
    accepted_at: u64,
) -> Result<(), ()> {
    let invitation_id = Uuid::parse_str(&accepted.invitation_id).map_err(|_| ())?;
    let space_id = Uuid::parse_str(&accepted.space_id).map_err(|_| ())?;
    let peer_device_id = Uuid::parse_str(&accepted.peer_device_id).map_err(|_| ())?;
    let transaction = connection.transaction().map_err(|_| ())?;
    if !PairingInvitationRepository::new(&transaction)
        .mark_consumed(invitation_id, peer_device_id, accepted_at)
        .map_err(|_| ())?
    {
        return Err(());
    }
    DeviceRepository::new(&transaction)
        .upsert(&DeviceRecord {
            device: Device {
                device_id: peer_device_id,
                space_id,
                display_name: crate::pairing::trusted_device_default_display_name(
                    &accepted.peer_identity_public_key,
                ),
                identity_public_key_ref: accepted.peer_identity_public_key.clone(),
                trust_state: DeviceTrustState::Trusted,
                connection_state: DeviceConnectionState::Online,
                last_seen_at: Some(accepted_at),
            },
            name_origin: DisplayNameOrigin::Generated,
            route: TrustedDeviceRoute::default(),
            paired_at: Some(accepted_at),
            revoked_at: None,
        })
        .map_err(|_| ())?;
    SettingsRepository::new(&transaction)
        .set(ACTIVE_SYNC_SPACE_ID_KEY, &space_id.to_string(), accepted_at)
        .map_err(|_| ())?;
    transaction.commit().map_err(|_| ())
}

fn pairing_client_hello_rejection(error: &PairingError) -> PocRejectionReason {
    match error {
        PairingError::InvitationMissing => PocRejectionReason::PairingInvitationMissing,
        PairingError::InvitationExpired => PocRejectionReason::PairingInvitationExpired,
        PairingError::InvitationConsumed => PocRejectionReason::PairingInvitationConsumed,
        PairingError::InvalidClientHello | PairingError::InvalidInvitationSecret => {
            PocRejectionReason::PairingClientHelloRejected
        }
        _ => PocRejectionReason::PairingInternalError,
    }
}

fn pairing_auth_proof_rejection(error: &PairingError) -> PocRejectionReason {
    match error {
        PairingError::AuthProofSignatureFailed => PocRejectionReason::PairingAuthSignatureRejected,
        PairingError::InvalidAuthProof => PocRejectionReason::PairingAuthProofRejected,
        _ => PocRejectionReason::PairingInternalError,
    }
}

fn try_accept_authenticated_frame(
    app: &AppHandle,
    peer: &str,
    text: &str,
) -> AuthenticatedFrameRoute {
    let Some(message_type) = authenticated_message_type(text) else {
        return AuthenticatedFrameRoute::NotAuthenticated;
    };
    let accepted_payload = {
        let runtime = app.state::<PocTransportRuntime>();
        let mut sessions = match runtime.authenticated_sessions.lock() {
            Ok(sessions) => sessions,
            Err(_) => return AuthenticatedFrameRoute::Rejected,
        };
        let Some(session) = sessions.get_mut(peer) else {
            return AuthenticatedFrameRoute::Rejected;
        };
        session.session.accept_text_frame(text)
    };
    let payload = match accepted_payload {
        Ok(payload) => payload,
        Err(_) => {
            close_authenticated_session_with_reason(app, peer, "protocolRejected", true);
            return AuthenticatedFrameRoute::Rejected;
        }
    };

    if dispatch_authenticated_payload(app, peer, message_type, &payload).is_err() {
        close_authenticated_session_with_reason(app, peer, "payloadRejected", true);
        return AuthenticatedFrameRoute::Rejected;
    }
    let _ = app.emit(
        "transport://authenticated-payload",
        PocAuthenticatedFrameEvent {
            peer: peer.to_owned(),
            message_type,
            payload,
        },
    );
    AuthenticatedFrameRoute::Handled
}

fn dispatch_authenticated_payload(
    app: &AppHandle,
    peer: &str,
    message_type: MessageType,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    match message_type {
        MessageType::SyncHeads => {
            let sync_complete = handle_remote_sync_heads(app, peer, payload)?;
            if sync_complete {
                mark_authenticated_session_ready(app, peer)?;
            }
            return Ok(());
        }
        MessageType::RequestRange => return respond_to_request_range(app, peer, payload),
        MessageType::ItemBatch => {
            handle_inbound_item_batch(app, peer, payload)?;
            mark_authenticated_session_ready(app, peer)?;
            return Ok(());
        }
        MessageType::ItemAck => {
            let ack: ItemAckPayload = serde_json::from_value(payload.clone()).map_err(|_| ())?;
            ack.validate().map_err(|_| ())?;
            let _ = app.emit("transport://item-ack", ack);
            return Ok(());
        }
        MessageType::ItemLive => return handle_inbound_item_live(app, peer, payload),
        MessageType::Ping => {
            return send_authenticated_business_payload(app, peer, MessageType::Pong, payload)
        }
        MessageType::Pong => return Ok(()),
        MessageType::SpaceKeyRotated => {
            return handle_inbound_space_key_rotation(app, peer, payload)
        }
        MessageType::DeviceRevoked => return Err(()),
        _ => return Err(()),
    }
}

fn handle_inbound_item_live(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    let (protocol_item, clipboard_item) =
        authenticated_clipboard_text_from_payload(MessageType::ItemLive, payload)?;
    let validated = validate_authenticated_live_item(app, peer, &protocol_item)?;
    let event_key = validated.key;
    let settings = load_authenticated_inbound_settings(app)?;
    let policy = crate::sync::inbound_clipboard_policy_with_settings(
        crate::sync::InboundClipboardEventKind::ItemLive,
        &settings,
    );
    if inbound_live_is_paused(&policy) {
        return Ok(());
    }
    let decision = app
        .state::<PocTransportRuntime>()
        .live_event_dedup
        .lock()
        .map_err(|_| ())?
        .observe(event_key, &protocol_item.content_digest, Instant::now());
    match decision {
        LiveEventDedupDecision::Conflict => return Err(()),
        LiveEventDedupDecision::Duplicate => {
            return send_authenticated_item_ack(app, peer, protocol_item.item_id)
        }
        LiveEventDedupDecision::New => {}
    }

    let processed = process_first_inbound_item_live(
        app,
        peer,
        payload,
        &protocol_item,
        &clipboard_item,
        &settings,
        &policy,
        event_key.space_id,
        validated.allow_missing_origin_history,
    );
    if processed.is_err() {
        if let Ok(mut cache) = app.state::<PocTransportRuntime>().live_event_dedup.lock() {
            cache.forget(event_key, &protocol_item.content_digest);
        }
        return Err(());
    }
    send_authenticated_item_ack(app, peer, protocol_item.item_id)
}

fn process_first_inbound_item_live(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
    protocol_item: &ProtocolClipboardItem,
    clipboard_item: &ClipboardText,
    settings: &AppSettings,
    policy: &crate::sync::InboundClipboardPolicy,
    space_id: Uuid,
    allow_missing_origin_history: bool,
) -> Result<(), ()> {
    crate::sync::apply_authenticated_inbound_item_with_settings(
        app,
        clipboard_item,
        crate::sync::InboundClipboardEventKind::ItemLive,
        settings,
    )
    .map_err(|_| ())?;
    let history_outcome = if policy.update_history {
        persist_authenticated_remote_history_if_possible(
            app,
            protocol_item,
            now_ms().map_err(|_| ())?,
            settings,
        )?
    } else {
        AuthenticatedRemoteHistoryOutcome::SkippedByPolicy
    };
    if !inbound_live_should_ack(policy, Some(history_outcome), allow_missing_origin_history) {
        return Err(());
    }
    broadcast_authenticated_item_live_excluding(app, space_id, payload, Some(peer));
    let _ = app.emit(
        "transport://authenticated-clipboard-text",
        AuthenticatedClipboardTextEvent {
            peer: peer.to_owned(),
            item_id: protocol_item.item_id.clone(),
            origin_device_id: protocol_item.origin_device_id.clone(),
            origin_seq: protocol_item.origin_seq,
            item: clipboard_item.clone(),
        },
    );
    Ok(())
}

fn send_authenticated_item_ack(app: &AppHandle, peer: &str, item_id: String) -> Result<(), ()> {
    let ack = ItemAckPayload {
        item_ids: vec![item_id],
    };
    ack.validate().map_err(|_| ())?;
    let value = serde_json::to_value(ack).map_err(|_| ())?;
    send_authenticated_business_payload(app, peer, MessageType::ItemAck, &value)
}

fn validate_authenticated_live_item(
    app: &AppHandle,
    peer: &str,
    item: &ProtocolClipboardItem,
) -> Result<ValidatedLiveEvent, ()> {
    let context = authenticated_peer_context_detailed(app, peer)?;
    let item_space_id = Uuid::parse_str(&item.space_id).map_err(|_| ())?;
    let origin_device_id = Uuid::parse_str(&item.origin_device_id).map_err(|_| ())?;
    if item.origin_seq == 0 {
        return Err(());
    }
    let path = database_path(app).map_err(|_| ())?;
    let mut connection = open_database(path).map_err(|_| ())?;
    let local_device_id = LocalIdentityRepository::new(&mut connection)
        .get_or_create_device_id(now_ms().map_err(|_| ())?)
        .map_err(|_| ())?;
    let devices = DeviceRepository::new(&connection);
    let source = devices
        .get_in_space(context.space_id, context.device_id)
        .map_err(|_| ())?
        .ok_or(())?;
    if source.device.trust_state != DeviceTrustState::Trusted || source.revoked_at.is_some() {
        return Err(());
    }
    let origin = devices
        .get_in_space(context.space_id, origin_device_id)
        .map_err(|_| ())?;
    let origin_is_trusted = origin.as_ref().map(|origin| {
        origin.device.trust_state == DeviceTrustState::Trusted && origin.revoked_at.is_none()
    });
    let allow_missing_origin_history = validate_live_event_route(
        context,
        item_space_id,
        origin_device_id,
        local_device_id,
        origin_is_trusted,
    )?;
    let secret_store = crate::secret_store::platform_secret_store();
    let mut space_key =
        load_space_key(&connection, &secret_store, context.space_id).map_err(|_| ())?;
    let expected_digest = content_hmac_digest(&space_key, &item.content).map_err(|_| ());
    space_key.fill(0);
    if expected_digest? != item.content_digest {
        return Err(());
    }
    Ok(ValidatedLiveEvent {
        key: LiveEventKey {
            space_id: context.space_id,
            origin_device_id,
            origin_seq: item.origin_seq,
        },
        allow_missing_origin_history,
    })
}

fn validate_live_event_route(
    context: AuthenticatedPeerContext,
    item_space_id: Uuid,
    origin_device_id: Uuid,
    local_device_id: Uuid,
    origin_is_trusted: Option<bool>,
) -> Result<bool, ()> {
    if item_space_id != context.space_id || origin_device_id == local_device_id {
        return Err(());
    }
    match (context.connection_kind, origin_is_trusted) {
        (AuthenticatedConnectionKind::Inbound, Some(true))
            if origin_device_id == context.device_id =>
        {
            Ok(false)
        }
        (AuthenticatedConnectionKind::FormalOutbound, Some(true)) => Ok(false),
        (AuthenticatedConnectionKind::FormalOutbound, None) => Ok(true),
        _ => Err(()),
    }
}

fn inbound_live_is_paused(policy: &crate::sync::InboundClipboardPolicy) -> bool {
    matches!(
        policy.blocked_reason,
        Some(
            crate::sync::SyncPauseReason::SyncDisabled
                | crate::sync::SyncPauseReason::AutoReceiveDisabled
        )
    )
}

fn inbound_live_should_ack(
    policy: &crate::sync::InboundClipboardPolicy,
    history_outcome: Option<AuthenticatedRemoteHistoryOutcome>,
    allow_missing_origin_history: bool,
) -> bool {
    if inbound_live_is_paused(policy) {
        return false;
    }
    matches!(
        history_outcome,
        Some(
            AuthenticatedRemoteHistoryOutcome::Inserted
                | AuthenticatedRemoteHistoryOutcome::Duplicate
                | AuthenticatedRemoteHistoryOutcome::SkippedByPolicy
        )
    ) || (allow_missing_origin_history
        && history_outcome == Some(AuthenticatedRemoteHistoryOutcome::SkippedMissingTrustGraph))
}

fn handle_inbound_space_key_rotation(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let space_id = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| ())?
        .get(peer)
        .and_then(|entry| {
            (entry.connection_kind == AuthenticatedConnectionKind::FormalOutbound)
                .then_some(entry.space_id)
        })
        .ok_or(())?;
    let path = database_path(app).map_err(|_| ())?;
    let mut connection = open_database(path).map_err(|_| ())?;
    let mut store = crate::secret_store::platform_secret_store();
    let key_version = crate::pairing::client_join::accept_trusted_space_key_rotation(
        payload.clone(),
        &mut connection,
        &mut store,
        space_id,
        now_ms().map_err(|_| ())?,
    )
    .map_err(|_| ())?;
    let _ = app.emit(
        "transport://space-key-rotated",
        serde_json::json!({
            "spaceId": space_id,
            "keyVersion": key_version,
        }),
    );
    Ok(())
}

fn authenticated_peer_context(app: &AppHandle, peer: &str) -> Result<(Uuid, Uuid), ()> {
    authenticated_peer_context_detailed(app, peer)
        .map(|context| (context.space_id, context.device_id))
}

fn authenticated_peer_context_detailed(
    app: &AppHandle,
    peer: &str,
) -> Result<AuthenticatedPeerContext, ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let context = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| ())?
        .get(peer)
        .map(|entry| AuthenticatedPeerContext {
            space_id: entry.space_id,
            device_id: entry.device_id,
            connection_kind: entry.connection_kind,
        })
        .ok_or(());
    context
}

fn mark_authenticated_session_ready(app: &AppHandle, peer: &str) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let (device_id, space_id) = {
        let mut sessions = runtime.authenticated_sessions.lock().map_err(|_| ())?;
        let entry = sessions.get_mut(peer).ok_or(())?;
        entry.session.mark_ready().map_err(|_| ())?;
        (entry.device_id, entry.space_id)
    };
    let _ = app.emit(
        "transport://authenticated-connection",
        AuthenticatedConnectionStateEvent {
            peer: peer.to_owned(),
            device_id: device_id.to_string(),
            space_id: space_id.to_string(),
            state: "ready",
            reason: "syncComplete",
        },
    );
    Ok(())
}

fn handle_remote_sync_heads(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
) -> Result<bool, ()> {
    let remote: SyncHeadsPayload = serde_json::from_value(payload.clone()).map_err(|_| ())?;
    remote.validate().map_err(|_| ())?;
    let (space_id, peer_device_id) = authenticated_peer_context(app, peer)?;
    let settings = load_authenticated_inbound_settings(app)?;
    if !authenticated_backfill_enabled(&settings) {
        return Ok(true);
    }
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let updated_at = now_ms().map_err(|_| ())?;
    for (origin, latest) in &remote.heads {
        let origin_device_id = Uuid::parse_str(origin).map_err(|_| ())?;
        let minimum_available = *remote.minimum_available.get(origin).ok_or(())?;
        SyncHeadRepository::new(&connection)
            .upsert(&SyncHeadRecord {
                head: SyncHead {
                    space_id,
                    origin_device_id,
                    latest_origin_seq: *latest,
                    minimum_available,
                    updated_at,
                },
                peer_device_id,
            })
            .map_err(|_| ())?;
    }
    let local = ClipboardRepository::new(&connection)
        .summarize_available_sequences(space_id, updated_at)
        .map_err(|_| ())?;
    let local_latest: HashMap<String, u64> = local
        .into_iter()
        .map(|head| (head.origin_device_id.to_string(), head.latest_origin_seq))
        .collect();
    let ranges = missing_ranges_from_heads(&remote.heads, &local_latest);
    if ranges.is_empty() {
        return Ok(true);
    }
    let request = RequestRangePayload { ranges };
    request.validate().map_err(|_| ())?;
    let value = serde_json::to_value(request).map_err(|_| ())?;
    send_authenticated_business_payload(app, peer, MessageType::RequestRange, &value)?;
    Ok(false)
}

fn missing_ranges_from_heads(
    remote_heads: &std::collections::BTreeMap<String, u64>,
    local_latest: &HashMap<String, u64>,
) -> Vec<RequestRange> {
    remote_heads
        .iter()
        .filter_map(|(origin, latest)| {
            let local_seq = local_latest.get(origin).copied().unwrap_or(0);
            (*latest > local_seq).then(|| RequestRange {
                origin_device_id: origin.clone(),
                from_seq: local_seq.saturating_add(1),
                to_seq: *latest,
            })
        })
        .take(MAX_BATCH_ITEMS)
        .collect()
}

fn handle_inbound_item_batch(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    let batch: ItemBatchPayload = serde_json::from_value(payload.clone()).map_err(|_| ())?;
    batch.validate().map_err(|_| ())?;
    let (space_id, _) = authenticated_peer_context(app, peer)?;
    let settings = load_authenticated_inbound_settings(app)?;
    if !authenticated_backfill_enabled(&settings) {
        return Ok(());
    }
    let received_at = now_ms().map_err(|_| ())?;
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let secret_store = crate::secret_store::platform_secret_store();
    let mut space_key = load_space_key(&connection, &secret_store, space_id).map_err(|_| ())?;
    let mut acked = Vec::new();
    let result = (|| -> Result<(), ()> {
        for item in &batch.items {
            validate_authenticated_batch_item(&connection, space_id, item, &space_key)?;
            match persist_authenticated_remote_history_if_possible(
                app,
                item,
                received_at,
                &settings,
            )? {
                AuthenticatedRemoteHistoryOutcome::Inserted
                | AuthenticatedRemoteHistoryOutcome::Duplicate => {
                    acked.push(item.item_id.clone());
                }
                AuthenticatedRemoteHistoryOutcome::Conflict => return Err(()),
                AuthenticatedRemoteHistoryOutcome::SkippedByPolicy
                | AuthenticatedRemoteHistoryOutcome::SkippedMissingTrustGraph => return Err(()),
            }
        }
        Ok(())
    })();
    space_key.fill(0);
    result?;
    let _ = app.emit("transport://retention-gaps", batch.gaps.clone());
    if acked.is_empty() {
        return Ok(());
    }
    let ack = ItemAckPayload { item_ids: acked };
    ack.validate().map_err(|_| ())?;
    let value = serde_json::to_value(ack).map_err(|_| ())?;
    send_authenticated_business_payload(app, peer, MessageType::ItemAck, &value)
}

fn authenticated_backfill_enabled(settings: &AppSettings) -> bool {
    let policy = crate::sync::inbound_clipboard_policy_with_settings(
        crate::sync::InboundClipboardEventKind::ItemBatch,
        settings,
    );
    policy.update_history && settings.history_enabled && settings.history_limit > 0
}

fn validate_authenticated_batch_item(
    connection: &rusqlite::Connection,
    space_id: Uuid,
    item: &ProtocolClipboardItem,
    space_key: &[u8; crate::pairing::SPACE_KEY_BYTES],
) -> Result<(), ()> {
    if Uuid::parse_str(&item.space_id).map_err(|_| ())? != space_id {
        return Err(());
    }
    let origin_device_id = Uuid::parse_str(&item.origin_device_id).map_err(|_| ())?;
    let origin = DeviceRepository::new(connection)
        .get_in_space(space_id, origin_device_id)
        .map_err(|_| ())?
        .ok_or(())?;
    if origin.device.trust_state != DeviceTrustState::Trusted || origin.revoked_at.is_some() {
        return Err(());
    }
    if content_hmac_digest(space_key, &item.content).map_err(|_| ())? != item.content_digest {
        return Err(());
    }
    Ok(())
}

fn respond_to_request_range(
    app: &AppHandle,
    peer: &str,
    payload: &serde_json::Value,
) -> Result<(), ()> {
    let request: RequestRangePayload = serde_json::from_value(payload.clone()).map_err(|_| ())?;
    request.validate().map_err(|_| ())?;
    let runtime = app.state::<PocTransportRuntime>();
    let space_id = runtime
        .authenticated_sessions
        .lock()
        .map_err(|_| ())?
        .get(peer)
        .map(|entry| entry.space_id)
        .ok_or(())?;
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let secret_store = crate::secret_store::platform_secret_store();
    let mut space_key = load_space_key(&connection, &secret_store, space_id).map_err(|_| ())?;
    let result = (|| -> Result<ItemBatchPayload, ()> {
        let repository = ClipboardRepository::new(&connection);
        let available = repository
            .summarize_available_sequences(space_id, now_ms().map_err(|_| ())?)
            .map_err(|_| ())?;
        let available_by_origin: HashMap<Uuid, (u64, u64)> = available
            .into_iter()
            .map(|head| {
                (
                    head.origin_device_id,
                    (head.minimum_available, head.latest_origin_seq),
                )
            })
            .collect();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        let mut total_plaintext_bytes = 0usize;
        for range in request.ranges {
            if items.len() >= MAX_BATCH_ITEMS {
                break;
            }
            let origin_device_id = Uuid::parse_str(&range.origin_device_id).map_err(|_| ())?;
            let Some((minimum_available, latest_available)) =
                available_by_origin.get(&origin_device_id).copied()
            else {
                gaps.push(RetentionGap {
                    origin_device_id: range.origin_device_id,
                    requested_from_seq: range.from_seq,
                    minimum_available: range.to_seq.saturating_add(1),
                });
                continue;
            };
            if range.from_seq < minimum_available {
                gaps.push(RetentionGap {
                    origin_device_id: range.origin_device_id.clone(),
                    requested_from_seq: range.from_seq,
                    minimum_available,
                });
            }
            let from_seq = range.from_seq.max(minimum_available);
            let to_seq = range.to_seq.min(latest_available);
            if from_seq > to_seq {
                continue;
            }
            let remaining = (MAX_BATCH_ITEMS - items.len()) as u16;
            let records = repository
                .list_by_origin_range(space_id, origin_device_id, from_seq, to_seq, remaining)
                .map_err(|_| ())?;
            for record in records {
                let text = match decrypt_local_clipboard_content(
                    &space_key,
                    space_id,
                    &record.encrypted_content,
                ) {
                    Ok(text) => text,
                    Err(_) => {
                        gaps.push(RetentionGap {
                            origin_device_id: origin_device_id.to_string(),
                            requested_from_seq: record.item.origin_seq,
                            minimum_available: record.item.origin_seq.saturating_add(1),
                        });
                        continue;
                    }
                };
                let next_total = total_plaintext_bytes.saturating_add(text.as_str().len());
                if next_total > MAX_BATCH_PLAINTEXT_BYTES {
                    break;
                }
                total_plaintext_bytes = next_total;
                items.push(ProtocolClipboardItem {
                    item_id: record.item.item_id.to_string(),
                    space_id: record.item.space_id.to_string(),
                    origin_device_id: record.item.origin_device_id.to_string(),
                    origin_seq: record.item.origin_seq,
                    hlc: record.item.hlc.to_wire(),
                    content_type: ProtocolContentType::TextPlain,
                    content_length: record.item.content_length,
                    content_digest: record.item.content_digest,
                    created_at: record.item.created_at,
                    content: text.as_str().to_owned(),
                });
            }
        }
        let batch = ItemBatchPayload { items, gaps };
        batch.validate().map_err(|_| ())?;
        Ok(batch)
    })();
    space_key.fill(0);
    let batch = result?;
    let value = serde_json::to_value(batch).map_err(|_| ())?;
    send_authenticated_business_payload(app, peer, MessageType::ItemBatch, &value)
}

fn load_authenticated_inbound_settings(app: &AppHandle) -> Result<AppSettings, ()> {
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    SettingsRepository::new(&connection)
        .load_app_settings()
        .map_err(|_| ())
        .map(|settings| settings.unwrap_or_default())
}

fn persist_authenticated_remote_history_if_possible(
    app: &AppHandle,
    item: &ProtocolClipboardItem,
    received_at: u64,
    settings: &AppSettings,
) -> Result<AuthenticatedRemoteHistoryOutcome, ()> {
    if !settings.history_enabled || settings.history_limit == 0 {
        return Ok(AuthenticatedRemoteHistoryOutcome::SkippedByPolicy);
    }
    let path = database_path(app).map_err(|_| ())?;
    let connection = open_database(path).map_err(|_| ())?;
    let space_id = uuid::Uuid::parse_str(&item.space_id).map_err(|_| ())?;
    let origin_device_id = uuid::Uuid::parse_str(&item.origin_device_id).map_err(|_| ())?;
    if SpaceRepository::new(&connection)
        .get(space_id)
        .map_err(|_| ())?
        .is_none()
        || DeviceRepository::new(&connection)
            .get_in_space(space_id, origin_device_id)
            .map_err(|_| ())?
            .is_none()
    {
        return Ok(AuthenticatedRemoteHistoryOutcome::SkippedMissingTrustGraph);
    }

    let secret_store = crate::secret_store::platform_secret_store();
    let mut space_key = load_space_key(&connection, &secret_store, space_id).map_err(|_| ())?;
    let plaintext = ClipboardText::parse(item.content.clone()).map_err(|_| ())?;
    let encrypted_content = encrypt_local_clipboard_content(&space_key, space_id, &plaintext);
    space_key.fill(0);
    let record =
        authenticated_remote_clipboard_record(item, received_at, settings, encrypted_content?)?;
    let outcome = ClipboardRepository::new(&connection)
        .insert_deduplicated(&record)
        .map_err(|_| ())?;
    ClipboardRepository::new(&connection)
        .apply_global_retention(settings, received_at)
        .map_err(|_| ())?;
    Ok(match outcome {
        ClipboardInsertOutcome::Inserted => AuthenticatedRemoteHistoryOutcome::Inserted,
        ClipboardInsertOutcome::Duplicate => AuthenticatedRemoteHistoryOutcome::Duplicate,
        ClipboardInsertOutcome::Conflict => AuthenticatedRemoteHistoryOutcome::Conflict,
    })
}

fn authenticated_remote_clipboard_record(
    item: &ProtocolClipboardItem,
    received_at: u64,
    settings: &AppSettings,
    encrypted_content: Vec<u8>,
) -> Result<ClipboardItemRecord, ()> {
    item.validate().map_err(|_| ())?;
    let content_type = match item.content_type {
        crate::protocol::ContentType::TextPlain => SyncContentType::TextPlain,
    };
    Ok(ClipboardItemRecord {
        item: crate::sync::ClipboardItem {
            item_id: uuid::Uuid::parse_str(&item.item_id).map_err(|_| ())?,
            space_id: uuid::Uuid::parse_str(&item.space_id).map_err(|_| ())?,
            origin_device_id: uuid::Uuid::parse_str(&item.origin_device_id).map_err(|_| ())?,
            origin_seq: item.origin_seq,
            hlc: HlcTimestamp::from_wire(&item.hlc).ok_or(())?,
            content_type,
            content_length: item.content_length,
            content_digest: item.content_digest.clone(),
            created_at: item.created_at,
            encrypted_content_ref: None,
            plaintext: None,
        },
        encrypted_content,
        received_at,
        expires_at: retention_expires_at(received_at, settings.retention_days).map_err(|_| ())?,
        deleted_at: None,
    })
}

fn authenticated_clipboard_text_from_payload(
    message_type: MessageType,
    payload: &serde_json::Value,
) -> Result<(ProtocolClipboardItem, ClipboardText), ()> {
    if message_type != MessageType::ItemLive {
        return Err(());
    }
    let item: ProtocolClipboardItem = serde_json::from_value(payload.clone()).map_err(|_| ())?;
    item.validate().map_err(|_| ())?;
    let clipboard_text = ClipboardText::parse(item.content.clone()).map_err(|_| ())?;
    Ok((item, clipboard_text))
}

fn is_pairing_client_hello_frame(text: &str) -> bool {
    matches!(
        parse_envelope(text),
        Ok(ProtocolEnvelope::PreAuth(envelope)) if envelope.message_type == MessageType::ClientHello
    )
}

fn is_trusted_device_client_hello_frame(text: &str) -> bool {
    let Ok(ProtocolEnvelope::PreAuth(envelope)) = parse_envelope(text) else {
        return false;
    };
    if envelope.message_type != MessageType::ClientHello {
        return false;
    }
    let Ok(hello) = serde_json::from_value::<HelloPayload>(envelope.payload) else {
        return false;
    };
    is_trusted_device_pairing_context(hello.pairing_context.as_deref().unwrap_or_default())
}

fn is_trusted_device_pairing_context(pairing_context: &str) -> bool {
    pairing_context.starts_with("trusted-device:")
}

fn is_pairing_auth_proof_frame(text: &str) -> bool {
    matches!(
        parse_envelope(text),
        Ok(ProtocolEnvelope::PreAuth(envelope)) if envelope.message_type == MessageType::AuthProof
    )
}

fn authenticated_message_type(text: &str) -> Option<MessageType> {
    match parse_envelope(text) {
        Ok(ProtocolEnvelope::Encrypted(envelope)) => Some(envelope.message_type),
        _ => None,
    }
}

fn random_x25519_secret() -> Result<X25519Secret, ()> {
    let mut private_key = [0u8; X25519_PRIVATE_KEY_BYTES];
    getrandom::getrandom(&mut private_key).map_err(|_| ())?;
    Ok(X25519Secret::from_private_key(private_key))
}

fn remember_pairing_handshake(
    app: &AppHandle,
    peer: &str,
    draft: &PairingServerHelloDraft,
    server_ephemeral_secret: X25519Secret,
) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let mut handshakes = runtime.pairing_handshakes.lock().map_err(|_| ())?;
    handshakes.insert(
        peer.to_owned(),
        PairingServerHandshakeRuntimeState {
            invitation_id: draft.invitation_id.clone(),
            space_id: draft.space_id.clone(),
            peer_device_id: draft.peer_device_id.clone(),
            peer_identity_public_key: draft.peer_identity_public_key.clone(),
            peer_ephemeral_public_key: draft.peer_ephemeral_public_key.clone(),
            server_device_id: draft.server_device_id.clone(),
            server_identity_public_key: draft.server_identity_public_key.clone(),
            server_identity_private_key_ref: draft.server_identity_private_key_ref.clone(),
            server_ephemeral_public_key: draft.server_ephemeral_public_key.clone(),
            pairing_context: draft.pairing_context.clone(),
            peer_space_key_version: draft.peer_space_key_version,
            server_ephemeral_secret,
        },
    );
    Ok(())
}

fn remember_authenticated_session(
    app: &AppHandle,
    peer: &str,
    accepted: crate::pairing::PairingServerAuthProofAccepted,
) -> Result<(), ()> {
    let device_id = Uuid::parse_str(&accepted.peer_device_id).map_err(|_| ())?;
    let space_id = Uuid::parse_str(&accepted.space_id).map_err(|_| ())?;
    register_authenticated_session(
        app,
        peer,
        AuthenticatedTransportSession::new(
            SessionDirection::ClientToServer,
            accepted.session_keys.client_to_server,
            SessionDirection::ServerToClient,
            accepted.session_keys.server_to_client,
            6,
        ),
        space_id,
        device_id,
        AuthenticatedConnectionKind::Inbound,
    )?;
    let _ = app.emit(
        "transport://authenticated-connection",
        AuthenticatedConnectionStateEvent {
            peer: peer.to_owned(),
            device_id: device_id.to_string(),
            space_id: space_id.to_string(),
            state: "online",
            reason: "authenticated",
        },
    );
    Ok(())
}

fn register_authenticated_session(
    app: &AppHandle,
    peer: &str,
    session: AuthenticatedTransportSession,
    space_id: Uuid,
    device_id: Uuid,
    connection_kind: AuthenticatedConnectionKind,
) -> Result<(), ()> {
    let runtime = app.state::<PocTransportRuntime>();
    let mut sessions = runtime.authenticated_sessions.lock().map_err(|_| ())?;
    let displaced = authenticated_peers_to_displace(
        sessions.iter().map(|(existing_peer, entry)| {
            (existing_peer.as_str(), entry.space_id, entry.device_id)
        }),
        space_id,
        device_id,
        peer,
    );
    for displaced_peer in &displaced {
        if let Some(mut displaced_session) = sessions.remove(displaced_peer) {
            displaced_session.session.close();
        }
    }
    if let Some(mut replaced) = sessions.insert(
        peer.to_owned(),
        AuthenticatedPeerSession {
            session,
            space_id,
            device_id,
            connection_kind,
        },
    ) {
        replaced.session.close();
    }
    drop(sessions);
    for displaced_peer in displaced {
        if let Some(sender) = authenticated_sender(&runtime, &displaced_peer) {
            let _ = sender.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "replacedSession".into(),
            })));
        }
    }
    Ok(())
}

fn authenticated_sender(
    runtime: &PocTransportRuntime,
    peer: &str,
) -> Option<mpsc::UnboundedSender<Message>> {
    runtime
        .formal_outbound_peers
        .lock()
        .ok()
        .and_then(|peers| peers.get(peer).cloned())
        .or_else(|| {
            runtime
                .peers
                .lock()
                .ok()
                .and_then(|peers| peers.get(peer).cloned())
        })
}

fn authenticated_peers_to_displace<'a>(
    connections: impl Iterator<Item = (&'a str, Uuid, Uuid)>,
    space_id: Uuid,
    device_id: Uuid,
    current_peer: &str,
) -> Vec<String> {
    let mut peers = connections
        .filter_map(|(peer, candidate_space_id, candidate_device_id)| {
            (candidate_space_id == space_id
                && candidate_device_id == device_id
                && peer != current_peer)
                .then(|| peer.to_owned())
        })
        .collect::<Vec<_>>();
    peers.sort();
    peers
}

fn disconnect_authenticated_device(
    app: &AppHandle,
    space_id: Uuid,
    device_id: Uuid,
    reason: &'static str,
) {
    let runtime = app.state::<PocTransportRuntime>();
    let peers = runtime
        .authenticated_sessions
        .lock()
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|(peer, session)| {
                    (session.space_id == space_id && session.device_id == device_id)
                        .then(|| peer.clone())
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for peer in peers {
        close_authenticated_session_with_reason(app, &peer, reason, true);
    }
}

pub(crate) fn disconnect_authenticated_space(
    app: &AppHandle,
    space_id: Uuid,
    reason: &'static str,
) {
    let peers = app
        .state::<PocTransportRuntime>()
        .authenticated_sessions
        .lock()
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|(peer, session)| (session.space_id == space_id).then(|| peer.clone()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for peer in peers {
        close_authenticated_session_with_reason(app, &peer, reason, true);
    }
}

fn broadcast_space_key_rotation(
    app: &AppHandle,
    space_id: Uuid,
    key_version: u32,
    space_key: &[u8; crate::pairing::SPACE_KEY_BYTES],
) -> usize {
    let runtime = app.state::<PocTransportRuntime>();
    let payload = serde_json::json!({
        "spaceId": space_id.to_string(),
        "keyVersion": key_version,
        "spaceKey": encode_base64url(space_key),
        "delivery": "rotation-v1"
    });
    let frames = runtime
        .authenticated_sessions
        .lock()
        .map(|mut sessions| {
            sessions
                .iter_mut()
                .filter(|(_, entry)| entry.space_id == space_id)
                .filter_map(|(peer, entry)| {
                    entry
                        .session
                        .encode_business_frame(
                            MessageType::SpaceKeyRotated,
                            Uuid::now_v7().to_string(),
                            &payload,
                        )
                        .ok()
                        .map(|frame| (peer.clone(), frame))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    frames
        .into_iter()
        .filter(|(peer, frame)| {
            authenticated_sender(&runtime, peer)
                .is_some_and(|sender| sender.send(Message::Text(frame.clone().into())).is_ok())
        })
        .count()
}

fn close_authenticated_session_with_reason(
    app: &AppHandle,
    peer: &str,
    reason: &'static str,
    notify_peer: bool,
) {
    let runtime = app.state::<PocTransportRuntime>();
    let removed = runtime
        .authenticated_sessions
        .lock()
        .ok()
        .and_then(|mut sessions| {
            let mut removed = sessions.remove(peer)?;
            removed.session.close();
            let device_still_online = sessions.values().any(|candidate| {
                candidate.device_id == removed.device_id && candidate.space_id == removed.space_id
            });
            Some((removed.device_id, removed.space_id, device_still_online))
        });
    let Some((device_id, space_id, device_still_online)) = removed else {
        return;
    };
    if notify_peer {
        if let Some(sender) = authenticated_sender(&runtime, peer) {
            let _ = sender.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: reason.into(),
            })));
        }
    }
    if !device_still_online {
        let _ = mark_trusted_device_offline(app, space_id, device_id);
    }
    let _ = app.emit(
        "transport://authenticated-connection",
        AuthenticatedConnectionStateEvent {
            peer: peer.to_owned(),
            device_id: device_id.to_string(),
            space_id: space_id.to_string(),
            state: "offline",
            reason,
        },
    );
}

fn take_pairing_handshake(
    app: &AppHandle,
    peer: &str,
) -> Option<PairingServerHandshakeRuntimeState> {
    let runtime = app.state::<PocTransportRuntime>();
    let mut handshakes = runtime.pairing_handshakes.lock().ok()?;
    handshakes.remove(peer)
}

fn serialize_poc_server_message(message: &PocServerMessage) -> Result<String, String> {
    serde_json::to_string(message)
        .map_err(|error| format!("无法序列化 WebSocket POC 消息：{error}"))
}

fn parse_poc_clipboard_text_message(message: &str) -> Result<ClipboardText, PocRejectionReason> {
    if message.len() > POC_MAX_FRAME_BYTES {
        return Err(PocRejectionReason::FrameTooLarge);
    }
    let PocClientMessage::ClipboardText { text } =
        serde_json::from_str::<PocClientMessage>(message)
            .map_err(|_| PocRejectionReason::InvalidMessage)?;
    ClipboardText::parse(text).map_err(|error| match error {
        ClipboardTextError::Empty => PocRejectionReason::EmptyText,
        ClipboardTextError::TooLarge { .. } => PocRejectionReason::TextTooLarge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poc_frame_limit_is_one_mib() {
        assert_eq!(POC_MAX_FRAME_BYTES, 1024 * 1024);
    }

    #[test]
    fn parses_poc_clipboard_text_message() {
        let item =
            parse_poc_clipboard_text_message(r#"{"kind":"clipboardText","text":"from harmony"}"#)
                .expect("valid poc message");

        assert_eq!(item.as_str(), "from harmony");
    }

    #[test]
    fn rejects_invalid_or_out_of_bounds_poc_text() {
        assert_eq!(
            parse_poc_clipboard_text_message("not json").unwrap_err(),
            PocRejectionReason::InvalidMessage
        );
        assert_eq!(
            parse_poc_clipboard_text_message(r#"{"kind":"clipboardText","text":""}"#).unwrap_err(),
            PocRejectionReason::EmptyText
        );

        let exact = serialize_poc_server_message(&PocServerMessage::ClipboardText {
            text: "a".repeat(crate::clipboard::MAX_TEXT_BYTES),
        })
        .expect("valid boundary frame");
        assert!(parse_poc_clipboard_text_message(&exact).is_ok());

        let oversized = serialize_poc_server_message(&PocServerMessage::ClipboardText {
            text: "a".repeat(crate::clipboard::MAX_TEXT_BYTES + 1),
        })
        .expect("serializable oversized frame");
        assert_eq!(
            parse_poc_clipboard_text_message(&oversized).unwrap_err(),
            PocRejectionReason::TextTooLarge
        );
        assert_eq!(
            parse_poc_clipboard_text_message(&"a".repeat(POC_MAX_FRAME_BYTES + 1)).unwrap_err(),
            PocRejectionReason::FrameTooLarge
        );
    }

    #[test]
    fn round_trips_one_hundred_poc_text_messages() {
        for index in 0..100 {
            let expected = format!("POC text {index} · 蛋定🥚");
            let serialized = serialize_poc_server_message(&PocServerMessage::ClipboardText {
                text: expected.clone(),
            })
            .expect("valid poc frame");
            let item = parse_poc_clipboard_text_message(&serialized).expect("round-trip text");

            assert_eq!(item.as_str(), expected);
        }
    }

    #[test]
    fn serializes_poc_clipboard_text_message() {
        let message = serialize_poc_server_message(&PocServerMessage::ClipboardText {
            text: "from desktop".to_owned(),
        })
        .expect("valid poc server message");

        assert_eq!(message, r#"{"kind":"clipboardText","text":"from desktop"}"#);
    }

    #[test]
    fn extracts_authenticated_item_live_clipboard_text() {
        let payload = serde_json::json!({
            "itemId": "018ff6f3-0d8c-7d1e-a38a-f308c64de79f",
            "spaceId": "018ff6ef-c394-7d08-8b99-4b7d10f2767a",
            "originDeviceId": "018ff6f0-4adf-7d31-a987-3ef2b25d0212",
            "originSeq": 7,
            "hlc": "0000018bcfe56864-0001",
            "contentType": "text/plain",
            "contentLength": 26,
            "contentDigest": "eA5jJ_YZ7drWuf4TrzLd5LaQ6mKfMsoQkxzHNXl2f5I",
            "createdAt": 1_700_000_000_000u64,
            "content": "authenticated 桌面同步"
        });

        let (protocol_item, clipboard_item) =
            authenticated_clipboard_text_from_payload(MessageType::ItemLive, &payload)
                .expect("item live should parse");

        assert_eq!(protocol_item.origin_seq, 7);
        assert_eq!(clipboard_item.as_str(), "authenticated 桌面同步");
        assert_eq!(clipboard_item.byte_len(), 26);
    }

    #[test]
    fn builds_authenticated_remote_history_record_without_plaintext() {
        let protocol_item = ProtocolClipboardItem {
            item_id: "018ff6f3-0d8c-7d1e-a38a-f308c64de79f".to_string(),
            space_id: "018ff6ef-c394-7d08-8b99-4b7d10f2767a".to_string(),
            origin_device_id: "018ff6f0-4adf-7d31-a987-3ef2b25d0212".to_string(),
            origin_seq: 7,
            hlc: "0000018bcfe56864-0001".to_string(),
            content_type: crate::protocol::ContentType::TextPlain,
            content_length: 26,
            content_digest: "eA5jJ_YZ7drWuf4TrzLd5LaQ6mKfMsoQkxzHNXl2f5I".to_string(),
            created_at: 1_700_000_000_000,
            content: "authenticated 桌面同步".to_string(),
        };
        let settings = AppSettings {
            retention_days: 7,
            ..AppSettings::default()
        };

        let encrypted_content = b"encrypted-local-content".to_vec();
        let record = authenticated_remote_clipboard_record(
            &protocol_item,
            1_700_000_010_000,
            &settings,
            encrypted_content.clone(),
        )
        .expect("remote history record should build");

        assert_eq!(record.item.item_id.to_string(), protocol_item.item_id);
        assert_eq!(record.item.origin_seq, 7);
        assert_eq!(record.item.plaintext, None);
        assert_eq!(record.encrypted_content, encrypted_content);
        assert_ne!(record.encrypted_content, protocol_item.content.as_bytes());
        assert_eq!(record.received_at, 1_700_000_010_000);
        assert_eq!(record.expires_at, 1_700_604_810_000);
    }

    #[test]
    fn rejects_authenticated_clipboard_payload_for_wrong_type_or_size() {
        let payload = serde_json::json!({
            "itemId": "018ff6f3-0d8c-7d1e-a38a-f308c64de79f",
            "spaceId": "018ff6ef-c394-7d08-8b99-4b7d10f2767a",
            "originDeviceId": "018ff6f0-4adf-7d31-a987-3ef2b25d0212",
            "originSeq": 7,
            "hlc": "0000018bcfe56864-0001",
            "contentType": "text/plain",
            "contentLength": 0,
            "contentDigest": "eA5jJ_YZ7drWuf4TrzLd5LaQ6mKfMsoQkxzHNXl2f5I",
            "createdAt": 1_700_000_000_000u64,
            "content": ""
        });

        assert!(
            authenticated_clipboard_text_from_payload(MessageType::SyncHeads, &payload).is_err()
        );
        assert!(
            authenticated_clipboard_text_from_payload(MessageType::ItemBatch, &payload).is_err()
        );
        assert!(
            authenticated_clipboard_text_from_payload(MessageType::ItemLive, &payload).is_err()
        );

        let exact_text = "a".repeat(crate::clipboard::MAX_TEXT_BYTES);
        let exact_payload = serde_json::json!({
            "itemId": Uuid::now_v7(),
            "spaceId": Uuid::now_v7(),
            "originDeviceId": Uuid::now_v7(),
            "originSeq": 8,
            "hlc": "0000018bcfe56864-0001",
            "contentType": "text/plain",
            "contentLength": exact_text.len(),
            "contentDigest": "eA5jJ_YZ7drWuf4TrzLd5LaQ6mKfMsoQkxzHNXl2f5I",
            "createdAt": 1_700_000_000_000u64,
            "content": exact_text,
        });
        assert!(
            authenticated_clipboard_text_from_payload(MessageType::ItemLive, &exact_payload)
                .is_ok()
        );
        let mut oversized_payload = exact_payload;
        oversized_payload["content"] =
            serde_json::Value::String("a".repeat(crate::clipboard::MAX_TEXT_BYTES + 1));
        oversized_payload["contentLength"] =
            serde_json::json!(crate::clipboard::MAX_TEXT_BYTES + 1);
        assert!(authenticated_clipboard_text_from_payload(
            MessageType::ItemLive,
            &oversized_payload
        )
        .is_err());
    }

    #[test]
    fn pre_auth_and_poc_frames_are_not_authenticated_messages() {
        let client_hello = r#"{"version":1,"type":"CLIENT_HELLO","messageId":"018ff6f0-2b1f-7cc5-b5d0-7e82c5f70f01","sessionCounter":0,"payload":{}}"#;
        let auth_proof = r#"{"version":1,"type":"AUTH_PROOF","messageId":"018ff6f1-35f0-7c09-a4cf-3d683ebfae33","sessionCounter":2,"payload":{}}"#;
        let poc_clipboard = r#"{"kind":"clipboardText","text":"from harmony"}"#;

        assert_eq!(authenticated_message_type(client_hello), None);
        assert_eq!(authenticated_message_type(auth_proof), None);
        assert_eq!(authenticated_message_type(poc_clipboard), None);
    }

    #[test]
    fn connection_manager_displaces_only_older_sessions_for_the_same_device() {
        let space_id = Uuid::now_v7();
        let other_space_id = Uuid::now_v7();
        let device_id = Uuid::now_v7();
        let other_device_id = Uuid::now_v7();
        let connections = [
            ("192.168.1.8:5001", space_id, device_id),
            ("192.168.1.8:5002", space_id, device_id),
            ("192.168.1.9:5001", space_id, other_device_id),
            ("192.168.1.10:5001", other_space_id, device_id),
        ];

        assert_eq!(
            authenticated_peers_to_displace(
                connections.into_iter(),
                space_id,
                device_id,
                "192.168.1.8:5002"
            ),
            vec!["192.168.1.8:5001".to_owned()]
        );
    }

    #[test]
    fn outbound_space_prefers_the_configured_space_when_it_is_online() {
        let configured_space_id = Uuid::now_v7();
        let other_space_id = Uuid::now_v7();

        assert_eq!(
            resolve_authenticated_outbound_space(
                Some(configured_space_id),
                [other_space_id, configured_space_id].into_iter(),
            ),
            Some(configured_space_id)
        );
    }

    #[test]
    fn outbound_space_uses_the_only_online_space_when_the_saved_target_is_stale() {
        let stale_space_id = Uuid::now_v7();
        let online_space_id = Uuid::now_v7();

        assert_eq!(
            resolve_authenticated_outbound_space(
                Some(stale_space_id),
                [online_space_id].into_iter(),
            ),
            Some(online_space_id)
        );
    }

    #[test]
    fn outbound_space_does_not_guess_between_multiple_online_spaces() {
        let first_online_space_id = Uuid::now_v7();
        let second_online_space_id = Uuid::now_v7();

        assert_eq!(
            resolve_authenticated_outbound_space(
                None,
                [first_online_space_id, second_online_space_id].into_iter(),
            ),
            None
        );
    }

    #[test]
    fn item_live_broadcast_excludes_source_and_encrypts_each_target_session() {
        let space_id = Uuid::now_v7();
        let inbound_peer = "windows-a-inbound".to_string();
        let outbound_peer = "windows-b-outbound".to_string();
        let tablet_peer = "harmony-tablet-inbound".to_string();
        let mut inbound_session = AuthenticatedTransportSession::new(
            SessionDirection::ClientToServer,
            [0x11; 32],
            SessionDirection::ServerToClient,
            [0x22; 32],
            6,
        );
        inbound_session.mark_ready().expect("inbound ready");
        let mut outbound_session = AuthenticatedTransportSession::new(
            SessionDirection::ServerToClient,
            [0x44; 32],
            SessionDirection::ClientToServer,
            [0x33; 32],
            3,
        );
        outbound_session.mark_ready().expect("outbound ready");
        let mut tablet_session = AuthenticatedTransportSession::new(
            SessionDirection::ClientToServer,
            [0x77; 32],
            SessionDirection::ServerToClient,
            [0x88; 32],
            4,
        );
        tablet_session.mark_ready().expect("tablet ready");
        let mut sessions = HashMap::from([
            (
                inbound_peer.clone(),
                AuthenticatedPeerSession {
                    session: inbound_session,
                    space_id,
                    device_id: Uuid::now_v7(),
                    connection_kind: AuthenticatedConnectionKind::Inbound,
                },
            ),
            (
                tablet_peer.clone(),
                AuthenticatedPeerSession {
                    session: tablet_session,
                    space_id,
                    device_id: Uuid::now_v7(),
                    connection_kind: AuthenticatedConnectionKind::Inbound,
                },
            ),
            (
                outbound_peer.clone(),
                AuthenticatedPeerSession {
                    session: outbound_session,
                    space_id,
                    device_id: Uuid::now_v7(),
                    connection_kind: AuthenticatedConnectionKind::FormalOutbound,
                },
            ),
            (
                "other-space".to_string(),
                AuthenticatedPeerSession {
                    session: AuthenticatedTransportSession::new(
                        SessionDirection::ClientToServer,
                        [0x55; 32],
                        SessionDirection::ServerToClient,
                        [0x66; 32],
                        1,
                    ),
                    space_id: Uuid::now_v7(),
                    device_id: Uuid::now_v7(),
                    connection_kind: AuthenticatedConnectionKind::Inbound,
                },
            ),
        ]);
        let payload = serde_json::json!({ "content": "Windows 双向自动同步" });
        let (frames, stale) =
            encode_authenticated_item_live_frames(&mut sessions, space_id, &payload, None);
        assert!(stale.is_empty());
        assert_eq!(frames.len(), 3);

        let mut decoders = HashMap::from([
            (
                inbound_peer.clone(),
                AuthenticatedTransportSession::new(
                    SessionDirection::ServerToClient,
                    [0x22; 32],
                    SessionDirection::ClientToServer,
                    [0x11; 32],
                    0,
                ),
            ),
            (
                outbound_peer,
                AuthenticatedTransportSession::new(
                    SessionDirection::ClientToServer,
                    [0x33; 32],
                    SessionDirection::ServerToClient,
                    [0x44; 32],
                    0,
                ),
            ),
            (
                tablet_peer,
                AuthenticatedTransportSession::new(
                    SessionDirection::ServerToClient,
                    [0x88; 32],
                    SessionDirection::ClientToServer,
                    [0x77; 32],
                    0,
                ),
            ),
        ]);
        let ciphertexts = frames
            .iter()
            .map(|(_, frame)| match frame {
                Message::Text(text) => text.to_string(),
                _ => panic!("item live must use a text frame"),
            })
            .collect::<HashSet<_>>();
        assert_eq!(ciphertexts.len(), 3);
        for (peer, frame) in frames {
            let Message::Text(text) = frame else {
                panic!("item live must use a text frame");
            };
            let (message_type, decoded) = decoders
                .get_mut(&peer)
                .expect("matching peer decoder")
                .accept_typed_text_frame(&text)
                .expect("peer decrypts item live");
            assert_eq!(message_type, MessageType::ItemLive);
            assert_eq!(decoded, payload);
        }

        let (forwarded, stale) = encode_authenticated_item_live_frames(
            &mut sessions,
            space_id,
            &payload,
            Some(&inbound_peer),
        );
        assert!(stale.is_empty());
        assert_eq!(forwarded.len(), 2);
        assert!(forwarded.iter().all(|(peer, _)| peer != &inbound_peer));
    }

    #[test]
    fn live_event_cache_is_bounded_and_rejects_digest_conflicts() {
        let now = Instant::now();
        let space_id = Uuid::now_v7();
        let origin_device_id = Uuid::now_v7();
        let first = LiveEventKey {
            space_id,
            origin_device_id,
            origin_seq: 1,
        };
        let second = LiveEventKey {
            origin_seq: 2,
            ..first
        };
        let third = LiveEventKey {
            origin_seq: 3,
            ..first
        };
        let mut cache = LiveEventDedupCache::new(2, Duration::from_secs(60));

        assert_eq!(
            cache.observe(first, "digest-a", now),
            LiveEventDedupDecision::New
        );
        assert_eq!(
            cache.observe(first, "digest-a", now),
            LiveEventDedupDecision::Duplicate
        );
        assert_eq!(
            cache.observe(first, "digest-b", now),
            LiveEventDedupDecision::Conflict
        );
        assert_eq!(
            cache.observe(second, "digest-b", now),
            LiveEventDedupDecision::New
        );
        assert_eq!(
            cache.observe(third, "digest-c", now),
            LiveEventDedupDecision::New
        );
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(
            cache.observe(first, "digest-a", now),
            LiveEventDedupDecision::New
        );

        cache.forget(first, "digest-a");
        assert!(!cache.entries.contains_key(&first));
        assert!(cache.order.iter().all(|(key, _)| key != &first));
    }

    #[test]
    fn live_event_cache_expires_without_storing_clipboard_content() {
        let now = Instant::now();
        let key = LiveEventKey {
            space_id: Uuid::now_v7(),
            origin_device_id: Uuid::now_v7(),
            origin_seq: 9,
        };
        let mut cache = LiveEventDedupCache::new(4, Duration::from_millis(10));

        assert_eq!(
            cache.observe(key, "digest-only", now),
            LiveEventDedupDecision::New
        );
        assert_eq!(
            cache.observe(key, "digest-only", now + Duration::from_millis(11)),
            LiveEventDedupDecision::New
        );
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(
            cache
                .entries
                .get(&key)
                .map(|entry| entry.content_digest.as_str()),
            Some("digest-only")
        );
    }

    #[test]
    fn live_route_allows_only_direct_origin_or_trusted_coordinator_relay() {
        let space_id = Uuid::now_v7();
        let source_device_id = Uuid::now_v7();
        let local_device_id = Uuid::now_v7();
        let relayed_origin = Uuid::now_v7();
        let inbound = AuthenticatedPeerContext {
            space_id,
            device_id: source_device_id,
            connection_kind: AuthenticatedConnectionKind::Inbound,
        };
        let coordinator = AuthenticatedPeerContext {
            connection_kind: AuthenticatedConnectionKind::FormalOutbound,
            ..inbound
        };

        assert_eq!(
            validate_live_event_route(
                inbound,
                space_id,
                source_device_id,
                local_device_id,
                Some(true),
            ),
            Ok(false)
        );
        assert!(validate_live_event_route(
            inbound,
            space_id,
            relayed_origin,
            local_device_id,
            Some(true),
        )
        .is_err());
        assert_eq!(
            validate_live_event_route(coordinator, space_id, relayed_origin, local_device_id, None,),
            Ok(true)
        );
        assert!(validate_live_event_route(
            coordinator,
            Uuid::now_v7(),
            relayed_origin,
            local_device_id,
            None,
        )
        .is_err());
        assert!(validate_live_event_route(
            coordinator,
            space_id,
            local_device_id,
            local_device_id,
            Some(true),
        )
        .is_err());
        assert!(validate_live_event_route(
            coordinator,
            space_id,
            relayed_origin,
            local_device_id,
            Some(false),
        )
        .is_err());
    }

    #[test]
    fn live_ack_respects_pause_but_confirms_history_disabled_acceptance() {
        let normal = crate::sync::inbound_clipboard_policy_with_settings(
            crate::sync::InboundClipboardEventKind::ItemLive,
            &AppSettings::default(),
        );
        assert!(inbound_live_should_ack(
            &normal,
            Some(AuthenticatedRemoteHistoryOutcome::SkippedByPolicy),
            false,
        ));
        assert!(inbound_live_should_ack(
            &normal,
            Some(AuthenticatedRemoteHistoryOutcome::Inserted),
            false,
        ));
        assert!(!inbound_live_should_ack(
            &normal,
            Some(AuthenticatedRemoteHistoryOutcome::SkippedMissingTrustGraph),
            false,
        ));
        assert!(inbound_live_should_ack(
            &normal,
            Some(AuthenticatedRemoteHistoryOutcome::SkippedMissingTrustGraph),
            true,
        ));

        let sync_disabled = crate::sync::inbound_clipboard_policy_with_settings(
            crate::sync::InboundClipboardEventKind::ItemLive,
            &AppSettings {
                sync_enabled: false,
                ..AppSettings::default()
            },
        );
        assert!(inbound_live_is_paused(&sync_disabled));
        assert!(!inbound_live_should_ack(
            &sync_disabled,
            Some(AuthenticatedRemoteHistoryOutcome::SkippedByPolicy),
            false,
        ));

        let receive_disabled = crate::sync::inbound_clipboard_policy_with_settings(
            crate::sync::InboundClipboardEventKind::ItemLive,
            &AppSettings {
                auto_receive_enabled: false,
                ..AppSettings::default()
            },
        );
        assert!(inbound_live_is_paused(&receive_disabled));
        assert!(!inbound_live_should_ack(
            &receive_disabled,
            Some(AuthenticatedRemoteHistoryOutcome::Inserted),
            false,
        ));
    }

    #[test]
    fn offline_backfill_respects_sync_receive_and_history_settings() {
        assert!(authenticated_backfill_enabled(&AppSettings::default()));
        for settings in [
            AppSettings {
                sync_enabled: false,
                ..AppSettings::default()
            },
            AppSettings {
                auto_receive_enabled: false,
                ..AppSettings::default()
            },
            AppSettings {
                history_enabled: false,
                ..AppSettings::default()
            },
            AppSettings {
                history_limit: 0,
                ..AppSettings::default()
            },
        ] {
            assert!(!authenticated_backfill_enabled(&settings));
        }
    }

    #[test]
    fn missing_ranges_are_computed_for_both_sides_without_touching_clipboard() {
        let origin_a = Uuid::now_v7().to_string();
        let origin_b = Uuid::now_v7().to_string();
        let remote =
            std::collections::BTreeMap::from([(origin_a.clone(), 8), (origin_b.clone(), 3)]);
        let local = HashMap::from([(origin_a.clone(), 5), (origin_b, 3)]);

        let ranges = missing_ranges_from_heads(&remote, &local);

        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].origin_device_id, origin_a);
        assert_eq!(ranges[0].from_seq, 6);
        assert_eq!(ranges[0].to_seq, 8);
    }

    #[test]
    fn offline_batch_requires_trusted_origin_and_current_space_hmac() {
        let connection = crate::storage::open_in_memory_database().expect("database");
        let space_id = Uuid::now_v7();
        let origin_device_id = Uuid::now_v7();
        SpaceRepository::new(&connection)
            .upsert(&crate::storage::repositories::SpaceRecord {
                space: crate::sync::Space {
                    space_id,
                    display_name: "离线同步".to_owned(),
                    key_version: 1,
                    state: SpaceState::Active,
                    created_at: 1,
                },
                name_origin: DisplayNameOrigin::Custom,
                local_role: crate::sync::LocalSpaceRole::Member,
                encrypted_space_key_ref: Some("credential://test".to_owned()),
                updated_at: 1,
            })
            .expect("space");
        DeviceRepository::new(&connection)
            .upsert(&DeviceRecord {
                device: Device {
                    device_id: origin_device_id,
                    space_id,
                    display_name: "协调端".to_owned(),
                    identity_public_key_ref: "trusted-key".to_owned(),
                    trust_state: DeviceTrustState::Trusted,
                    connection_state: DeviceConnectionState::Online,
                    last_seen_at: Some(1),
                },
                name_origin: DisplayNameOrigin::Custom,
                route: TrustedDeviceRoute::default(),
                paired_at: Some(1),
                revoked_at: None,
            })
            .expect("member");
        let space_key = [0x41; crate::pairing::SPACE_KEY_BYTES];
        let content = "断线期间产生的文本";
        let mut item = ProtocolClipboardItem {
            item_id: Uuid::now_v7().to_string(),
            space_id: space_id.to_string(),
            origin_device_id: origin_device_id.to_string(),
            origin_seq: 3,
            hlc: "0000018bcfe56864-0001".to_owned(),
            content_type: ProtocolContentType::TextPlain,
            content_length: content.len(),
            content_digest: content_hmac_digest(&space_key, content).expect("digest"),
            created_at: 1,
            content: content.to_owned(),
        };
        assert!(
            validate_authenticated_batch_item(&connection, space_id, &item, &space_key).is_ok()
        );

        item.content_digest = content_hmac_digest(&space_key, "篡改").expect("digest");
        assert!(
            validate_authenticated_batch_item(&connection, space_id, &item, &space_key).is_err()
        );
        item.content_digest = content_hmac_digest(&space_key, content).expect("digest");
        item.space_id = Uuid::now_v7().to_string();
        assert!(
            validate_authenticated_batch_item(&connection, space_id, &item, &space_key).is_err()
        );
    }

    #[test]
    fn connection_manager_heartbeat_matches_protocol_lifecycle() {
        assert_eq!(
            AUTHENTICATED_HEARTBEAT_INTERVAL,
            Duration::from_secs(crate::protocol::HEARTBEAT_INTERVAL_SECONDS)
        );
        assert!(
            AUTHENTICATED_HEARTBEAT_INTERVAL
                < Duration::from_secs(crate::protocol::IDLE_DISCONNECT_SECONDS)
        );
    }

    #[test]
    fn pairing_auth_success_consumes_invitation_and_trusts_device() {
        let mut connection =
            crate::storage::open_in_memory_database().expect("database should initialize");
        let space_id = Uuid::now_v7();
        let invitation_id = Uuid::now_v7();
        let issuer_device_id = Uuid::now_v7();
        let peer_device_id = Uuid::now_v7();
        SpaceRepository::new(&connection)
            .upsert(&crate::storage::repositories::SpaceRecord {
                space: crate::sync::Space {
                    space_id,
                    display_name: "默认空间".to_owned(),
                    key_version: 1,
                    state: crate::sync::SpaceState::Active,
                    created_at: 1_700_000_000_000,
                },
                name_origin: DisplayNameOrigin::Generated,
                local_role: crate::sync::LocalSpaceRole::Owner,
                encrypted_space_key_ref: Some("credential://space-key".to_owned()),
                updated_at: 1_700_000_000_000,
            })
            .expect("space should insert");
        PairingInvitationRepository::new(&connection)
            .insert(&crate::storage::repositories::PairingInvitationRecord {
                invitation_id,
                space_id,
                issuer_device_id,
                secret_verifier: "verifier".to_owned(),
                state: crate::storage::repositories::PairingInvitationState::Active,
                created_at: 1_700_000_000_000,
                expires_at: 1_700_000_300_000,
                consumed_at: None,
                consumed_by_device_id: None,
            })
            .expect("invitation should insert");

        persist_trusted_pairing_device_in_connection(
            &mut connection,
            &crate::pairing::PairingServerAuthProofAccepted {
                invitation_id: invitation_id.to_string(),
                space_id: space_id.to_string(),
                peer_device_id: peer_device_id.to_string(),
                peer_identity_public_key: "peer-public-key".to_owned(),
                transcript_hash: "transcript-hash".to_owned(),
                transcript_salt: [1; 32],
                shared_secret: [2; crate::crypto::X25519_SHARED_SECRET_BYTES],
                session_keys: crate::crypto::SessionKeys {
                    client_to_server: [3; 32],
                    server_to_client: [4; 32],
                },
                server_auth_proof_frame: "{}".to_owned(),
                auth_ok_frame: "{}".to_owned(),
            },
            1_700_000_001_000,
        )
        .expect("trusted device should persist");

        let invitation = PairingInvitationRepository::new(&connection)
            .get(invitation_id)
            .expect("invitation query should succeed")
            .expect("invitation should exist");
        assert_eq!(
            invitation.state,
            crate::storage::repositories::PairingInvitationState::Consumed
        );
        assert_eq!(invitation.consumed_by_device_id, Some(peer_device_id));

        let device = DeviceRepository::new(&connection)
            .get_in_space(space_id, peer_device_id)
            .expect("device query should succeed")
            .expect("device should exist");
        assert_eq!(device.device.space_id, space_id);
        assert_eq!(device.device.trust_state, DeviceTrustState::Trusted);
        assert_eq!(
            device.device.connection_state,
            DeviceConnectionState::Online
        );
        assert_eq!(device.device.identity_public_key_ref, "peer-public-key");
        assert_eq!(device.paired_at, Some(1_700_000_001_000));
        assert_eq!(
            SettingsRepository::new(&connection)
                .get(ACTIVE_SYNC_SPACE_ID_KEY)
                .expect("active space setting should load"),
            Some(space_id.to_string())
        );
    }

    #[test]
    fn validates_manual_ipv4_endpoint() {
        assert_eq!(
            validate_poc_endpoint(" 192.168.1.20 ", 4567).expect("valid endpoint"),
            "192.168.1.20:4567"
        );
        assert!(validate_poc_endpoint("example.com", 4567).is_err());
        assert!(validate_poc_endpoint("01.2.3.4", 4567).is_err());
        assert!(validate_poc_endpoint("0.0.0.0", 4567).is_err());
        assert!(validate_poc_endpoint("224.0.0.1", 4567).is_err());
        assert!(validate_poc_endpoint("255.255.255.255", 4567).is_err());
        assert!(validate_poc_endpoint("127.0.0.1", 0).is_err());
    }

    #[test]
    fn builds_recent_endpoint_without_trust_material() {
        let endpoint = build_recent_endpoint("192.168.1.20:4567", 1_700_000_000_000)
            .expect("recent endpoint should build");

        assert_eq!(
            endpoint,
            PocRecentEndpoint {
                host: "192.168.1.20".to_owned(),
                port: 4567,
                connected_at_ms: 1_700_000_000_000,
            }
        );
        assert!(build_recent_endpoint("example.com:4567", 1_700_000_000_000).is_err());
        assert!(build_recent_endpoint("192.168.1.20:not-a-port", 1_700_000_000_000).is_err());
    }

    #[test]
    fn records_poc_diagnostics_without_content() {
        let mut diagnostics = PocTransportDiagnostics::default();

        diagnostics.record_frame(Ok(()));
        assert_eq!(diagnostics.received_frames, 1);
        assert_eq!(diagnostics.accepted_items, 1);
        assert_eq!(diagnostics.rejected_frames, 0);
        assert_eq!(diagnostics.last_rejection, None);

        diagnostics.record_frame(Err(PocRejectionReason::InvalidMessage));
        assert_eq!(diagnostics.received_frames, 2);
        assert_eq!(diagnostics.accepted_items, 1);
        assert_eq!(diagnostics.rejected_frames, 1);
        assert_eq!(
            diagnostics.last_rejection,
            Some(PocRejectionReason::InvalidMessage)
        );
    }

    #[test]
    fn builds_specific_pre_auth_error_for_invitation_regression_cases() {
        let shared = include_str!(
            "../../../../protocol/test-vectors/errors/auth-error-invitation-consumed.valid.json"
        );
        let ProtocolEnvelope::PreAuth(shared_envelope) =
            parse_envelope(shared).expect("shared pairing error should parse")
        else {
            panic!("shared pairing error must be pre-authentication");
        };
        let frame = pairing_auth_error_frame(PocRejectionReason::PairingInvitationConsumed, 1)
            .expect("pairing error should serialize");
        let ProtocolEnvelope::PreAuth(envelope) =
            parse_envelope(&frame).expect("pairing error should parse")
        else {
            panic!("pairing error must remain plaintext before authentication");
        };
        assert_eq!(envelope.message_type, MessageType::AuthError);
        assert_eq!(envelope.payload["code"], "invitationConsumed");
        assert_eq!(envelope.payload["code"], shared_envelope.payload["code"]);
    }

    #[test]
    fn resets_poc_diagnostics_for_a_new_session() {
        let mut diagnostics = PocTransportDiagnostics::default();

        diagnostics.record_frame(Ok(()));
        diagnostics.record_frame(Err(PocRejectionReason::TextTooLarge));
        diagnostics.reset();

        assert_eq!(diagnostics.received_frames, 0);
        assert_eq!(diagnostics.accepted_items, 0);
        assert_eq!(diagnostics.rejected_frames, 0);
        assert_eq!(diagnostics.last_rejection, None);
    }

    #[test]
    fn builds_item_live_payload_and_encrypts_local_content_separately() {
        let item = crate::sync::ClipboardItem {
            item_id: Uuid::now_v7(),
            space_id: Uuid::now_v7(),
            origin_device_id: Uuid::now_v7(),
            origin_seq: 1,
            hlc: HlcTimestamp::new(1_700_000_000_000, 0),
            content_type: SyncContentType::TextPlain,
            content_length: "outbound text".len(),
            content_digest: "test-digest".to_owned(),
            created_at: 1_700_000_000_000,
            encrypted_content_ref: None,
            plaintext: Some("outbound text".to_owned()),
        };

        let payload = authenticated_local_item_payload(&item).expect("plaintext should be present");
        assert_eq!(payload["contentType"], "text/plain");
        assert_eq!(payload["content"], "outbound text");

        let encrypted = encrypt_local_clipboard_content(
            &[7u8; 32],
            item.space_id,
            &ClipboardText::parse("outbound text").expect("valid text"),
        )
        .expect("local content should encrypt");
        let envelope: serde_json::Value =
            serde_json::from_slice(&encrypted).expect("encrypted envelope should be JSON");
        assert_ne!(encrypted, b"outbound text");
        assert_eq!(envelope["version"], 1);
        assert!(envelope.get("body").is_some());
        assert!(envelope.get("tag").is_some());
    }

    #[test]
    fn trusted_reconnect_delivers_only_a_missing_newer_space_key() {
        assert_eq!(trusted_reconnect_needs_space_key(3, 3), Ok(false));
        assert_eq!(trusted_reconnect_needs_space_key(2, 3), Ok(true));
        assert_eq!(trusted_reconnect_needs_space_key(4, 3), Err(()));
        assert_eq!(trusted_reconnect_needs_space_key(0, 3), Err(()));
    }
}
