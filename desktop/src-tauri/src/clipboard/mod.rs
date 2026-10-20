use std::{
    collections::{hash_map::DefaultHasher, VecDeque},
    fmt,
    hash::{Hash, Hasher},
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

#[cfg(any(target_os = "windows", test))]
mod monitor_state;

#[cfg(target_os = "windows")]
use arboard::SetExtWindows;

pub const MAX_TEXT_BYTES: usize = 256 * 1024;
const DEFAULT_SUPPRESSION_TTL: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct ClipboardRuntime {
    suppression: Mutex<SuppressionTracker>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClipboardTextError {
    Empty,
    TooLarge {
        actual_bytes: usize,
        max_bytes: usize,
    },
}

impl fmt::Display for ClipboardTextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClipboardTextError::Empty => formatter.write_str("剪贴板为空或不是可同步文本"),
            ClipboardTextError::TooLarge {
                actual_bytes,
                max_bytes,
            } => write!(
                formatter,
                "文本过大：{} 字节，当前上限为 {} 字节",
                actual_bytes, max_bytes
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClipboardEventSource {
    Local,
    RemoteWriteEcho,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardText {
    text: String,
    byte_len: usize,
    digest: u64,
}

impl ClipboardText {
    pub fn parse(text: impl Into<String>) -> Result<Self, ClipboardTextError> {
        let text = text.into();
        let byte_len = text.len();
        if byte_len == 0 {
            return Err(ClipboardTextError::Empty);
        }
        if byte_len > MAX_TEXT_BYTES {
            return Err(ClipboardTextError::TooLarge {
                actual_bytes: byte_len,
                max_bytes: MAX_TEXT_BYTES,
            });
        }
        let digest = digest_text(&text);
        Ok(Self {
            text,
            byte_len,
            digest,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn byte_len(&self) -> usize {
        self.byte_len
    }

    pub fn digest(&self) -> u64 {
        self.digest
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardMonitorEvent {
    item: ClipboardText,
}

#[derive(Debug, Clone)]
struct SuppressionToken {
    digest: u64,
    sequence: Option<u64>,
    expires_at: Instant,
}

#[derive(Debug)]
pub struct SuppressionTracker {
    ttl: Duration,
    tokens: VecDeque<SuppressionToken>,
    // A bounded in-memory content baseline survives RDP sequence churn and delayed echoes.
    // Never persist it or use it to suppress an explicit user send.
    last_content: Option<ClipboardText>,
}

impl Default for SuppressionTracker {
    fn default() -> Self {
        Self::new(DEFAULT_SUPPRESSION_TTL)
    }
}

impl SuppressionTracker {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            tokens: VecDeque::new(),
            last_content: None,
        }
    }

    pub fn remember_remote_write(&mut self, item: &ClipboardText, sequence: Option<u64>) {
        self.prune_expired(Instant::now());
        self.last_content = Some(item.clone());
        if self.tokens.len() >= 32 {
            self.tokens.pop_front();
        }
        self.tokens.push_back(SuppressionToken {
            digest: item.digest(),
            sequence,
            expires_at: Instant::now() + self.ttl,
        });
    }

    pub fn classify_update(
        &mut self,
        item: &ClipboardText,
        sequence: Option<u64>,
    ) -> ClipboardEventSource {
        let now = Instant::now();
        self.prune_expired(now);
        let unchanged = self.last_content.as_ref() == Some(item);
        self.last_content = Some(item.clone());
        let matched_index = self.tokens.iter().position(|token| {
            token.digest == item.digest()
                && match (token.sequence, sequence) {
                    (Some(expected), Some(actual)) => expected == actual,
                    // Some clipboard APIs do not expose a useful sequence for every path.
                    // In that case, the short TTL plus digest is the fallback.
                    (None, _) | (_, None) => true,
                }
        });

        if let Some(index) = matched_index {
            self.tokens.remove(index);
            ClipboardEventSource::RemoteWriteEcho
        } else if unchanged {
            ClipboardEventSource::Unchanged
        } else {
            ClipboardEventSource::Local
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        while self
            .tokens
            .front()
            .is_some_and(|token| token.expires_at <= now)
        {
            self.tokens.pop_front();
        }
    }
}

fn digest_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardReadResult {
    item: Option<ClipboardText>,
    error: Option<ClipboardTextError>,
}

impl ClipboardReadResult {
    pub(crate) fn into_item(self) -> Option<ClipboardText> {
        self.item
    }
    fn from_parse_result(result: Result<ClipboardText, ClipboardTextError>) -> Self {
        match result {
            Ok(item) => Self {
                item: Some(item),
                error: None,
            },
            Err(error) => Self {
                item: None,
                error: Some(error),
            },
        }
    }
}

pub fn read_clipboard_text() -> Result<ClipboardReadResult, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("无法访问系统剪贴板：{error}"))?;
    let text = clipboard
        .get_text()
        .map_err(|error| format!("无法读取系统剪贴板文本：{error}"))?;
    if contains_private_s3_invitation(&text) {
        return Err("请在 S3 加入入口导入邀请，不要作为剪贴板内容同步".into());
    }
    Ok(ClipboardReadResult::from_parse_result(
        ClipboardText::parse(text),
    ))
}

pub fn write_clipboard_text(text: String) -> Result<(), String> {
    let item = ClipboardText::parse(text).map_err(|error| error.to_string())?;
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("无法访问系统剪贴板：{error}"))?;
    set_eggclip_clipboard_text(&mut clipboard, &item)
}

pub fn write_suppressed_clipboard_text(app: &AppHandle, text: String) -> Result<(), String> {
    let item = ClipboardText::parse(text).map_err(|error| error.to_string())?;
    write_suppressed_clipboard_item(app, &item)
}

// Invitation export must opt out of both Windows history and cloud clipboard.
#[cfg(target_os = "windows")]
pub fn write_private_invitation(app: &AppHandle, text: String) -> Result<(), String> {
    let item = ClipboardText::parse(text).map_err(|_| "clipboard")?;
    let runtime = app.state::<ClipboardRuntime>();
    let mut suppression = runtime.suppression.lock().map_err(|_| "clipboard")?;
    let mut clipboard = arboard::Clipboard::new().map_err(|_| "clipboard")?;
    clipboard
        .set()
        .exclude_from_history()
        .exclude_from_cloud()
        .text(item.as_str().to_owned())
        .map_err(|_| "clipboard")?;
    suppression.remember_remote_write(&item, clipboard_sequence());
    Ok(())
}
#[cfg(not(target_os = "windows"))]
pub fn write_private_invitation(_app: &AppHandle, _text: String) -> Result<(), String> {
    Err("unsupported".into())
}

pub fn write_remote_clipboard_text(app: &AppHandle, item: &ClipboardText) -> Result<(), String> {
    write_suppressed_clipboard_item(app, item)
}

pub(crate) fn observed_sequence() -> Option<u64> {
    clipboard_sequence()
}

/// Compare and write under the OS clipboard lock, not a check-then-arboard-write race.
#[cfg(target_os = "windows")]
pub(crate) fn write_remote_if_unchanged(
    app: &AppHandle,
    item: &ClipboardText,
    expected: Option<u64>,
) -> Result<Option<u64>, &'static str> {
    let Some(expected) = expected else {
        return Ok(None);
    };
    let runtime = app.state::<ClipboardRuntime>();
    let mut suppression = runtime.suppression.lock().map_err(|_| "clipboard")?;
    let window = app.get_webview_window("main").ok_or("clipboard")?;
    let hwnd = window.hwnd().map_err(|_| "clipboard")?;
    let guard = clipboard_win::Clipboard::new_for(hwnd.0 as _).map_err(|_| "clipboard")?;
    if clipboard_sequence() != Some(expected) {
        return Ok(None);
    }
    // RDP may already have delivered this value. Avoid another write/notification round-trip.
    let current: Result<String, _> = clipboard_win::get(clipboard_win::formats::Unicode);
    if clipboard_sequence() != Some(expected) {
        return Ok(None);
    }
    if current.as_deref().ok() == Some(item.as_str()) {
        suppression.remember_remote_write(item, Some(expected));
        return Ok(Some(expected));
    }
    let cloud =
        clipboard_win::raw::register_format("CanUploadToCloudClipboard").ok_or("clipboard")?;
    clipboard_win::raw::empty().map_err(|_| "clipboard")?;
    // Set privacy metadata before exposing text, with no intermediate clipboard unlock.
    clipboard_win::raw::set_without_clear(cloud.get(), &0u32.to_le_bytes())
        .map_err(|_| "clipboard")?;
    clipboard_win::raw::set_string_with(item.as_str(), clipboard_win::options::NoClear)
        .map_err(|_| "clipboard")?;
    let written = clipboard_sequence();
    suppression.remember_remote_write(item, written);
    drop(guard);
    Ok(written)
}
// Unsupported platforms fail closed until an atomic sequence/write adapter is verified.
#[cfg(not(target_os = "windows"))]
pub(crate) fn write_remote_if_unchanged(
    _app: &AppHandle,
    _item: &ClipboardText,
    _expected: Option<u64>,
) -> Result<Option<u64>, &'static str> {
    Ok(None)
}

fn write_suppressed_clipboard_item(app: &AppHandle, item: &ClipboardText) -> Result<(), String> {
    let runtime = app.state::<ClipboardRuntime>();
    let mut suppression = runtime
        .suppression
        .lock()
        .map_err(|_| "剪贴板回环抑制状态锁已损坏".to_owned())?;
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("无法访问系统剪贴板：{error}"))?;
    if clipboard.get_text().ok().as_deref() == Some(item.as_str()) {
        suppression.remember_remote_write(item, clipboard_sequence());
        return Ok(());
    }
    set_eggclip_clipboard_text(&mut clipboard, item)?;
    suppression.remember_remote_write(item, clipboard_sequence());
    Ok(())
}

#[cfg(target_os = "windows")]
fn set_eggclip_clipboard_text(
    clipboard: &mut arboard::Clipboard,
    item: &ClipboardText,
) -> Result<(), String> {
    // Keep the item in local Windows clipboard history, but
    // explicitly prevent Windows Cloud Clipboard from uploading this app write.
    clipboard
        .set()
        .exclude_from_cloud()
        .text(item.as_str().to_owned())
        .map_err(|error| format!("无法写入系统剪贴板：{error}"))
}

#[cfg(not(target_os = "windows"))]
fn set_eggclip_clipboard_text(
    clipboard: &mut arboard::Clipboard,
    item: &ClipboardText,
) -> Result<(), String> {
    clipboard
        .set_text(item.as_str().to_owned())
        .map_err(|error| format!("无法写入系统剪贴板：{error}"))
}

#[cfg(target_os = "windows")]
pub fn start_clipboard_monitor(app: AppHandle) {
    let monitor_app = app.clone();
    let spawn_result = std::thread::Builder::new()
        .name("eggclip-clipboard-monitor".to_owned())
        .spawn(move || {
            let mut monitor = match clipboard_win::monitor::Monitor::new() {
                Ok(monitor) => monitor,
                Err(error) => {
                    let _ = monitor_app.emit(
                        "clipboard://monitor-error",
                        format!("无法启动 Windows 剪贴板监听：{error}"),
                    );
                    return;
                }
            };
            let mut changes = monitor_state::CaptureSequence::new(clipboard_sequence());
            loop {
                // Pump the listener without blocking retry of a busy/temporarily unreadable copy.
                // Only the sequence number is polled; unchanged clipboard text is never reread.
                match monitor.try_recv() {
                    Ok(_) => {
                        std::thread::sleep(Duration::from_millis(50));
                        let sequence = clipboard_sequence();
                        if !changes.should_read(sequence) {
                            continue;
                        }
                        let monitored = match read_clipboard_text_for_monitor() {
                            Ok(monitored) => monitored,
                            Err(_) => {
                                if changes.exhausted() {
                                    let _ = monitor_app.emit(
                                        "clipboard://monitor-error",
                                        "剪贴板暂时无法读取，请重新复制文本",
                                    );
                                }
                                continue;
                            }
                        };
                        // A newer copy or delayed render may change the sequence during the read.
                        // Retry its complete text plus permission markers rather than mixing copies.
                        if clipboard_sequence() != sequence {
                            continue;
                        }
                        changes.consumed();

                        let source = match classify_monitored_update(&monitor_app, &monitored.item)
                        {
                            Ok(source) => source,
                            Err(error) => {
                                let _ = monitor_app.emit("clipboard://monitor-error", error);
                                continue;
                            }
                        };
                        if source != ClipboardEventSource::Local {
                            continue;
                        }
                        if !monitored.sync_allowed {
                            continue;
                        }

                        crate::transport::schedule_authenticated_local_clipboard(
                            &monitor_app,
                            monitored.item.clone(),
                        );

                        let _ = monitor_app.emit(
                            "clipboard://local-text",
                            ClipboardMonitorEvent {
                                item: monitored.item,
                            },
                        );
                    }
                    Err(error) => {
                        let _ = monitor_app.emit(
                            "clipboard://monitor-error",
                            format!("Windows 剪贴板监听已停止：{error}"),
                        );
                        break;
                    }
                }
            }
        });

    if let Err(error) = spawn_result {
        let _ = app.emit(
            "clipboard://monitor-error",
            format!("无法创建剪贴板监听线程：{error}"),
        );
    }
}

fn classify_monitored_update(
    app: &AppHandle,
    item: &ClipboardText,
) -> Result<ClipboardEventSource, String> {
    let runtime = app.state::<ClipboardRuntime>();
    let mut suppression = runtime
        .suppression
        .lock()
        .map_err(|_| "剪贴板回环抑制状态锁已损坏".to_owned())?;
    Ok(suppression.classify_update(item, clipboard_sequence()))
}

#[cfg(target_os = "windows")]
fn clipboard_sequence() -> Option<u64> {
    clipboard_win::seq_num().map(|sequence| u64::from(sequence.get()))
}

#[cfg(not(target_os = "windows"))]
fn clipboard_sequence() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
const LINUX_POLL_INTERVAL: Duration = Duration::from_millis(500);

// Linux exposes no clipboard-change event, so the monitor polls on a short
// interval and deduplicates by content digest. The suppression tracker still
// swallows the first echo of a remote write before the digest guard applies.
#[cfg(target_os = "linux")]
pub fn start_clipboard_monitor(app: AppHandle) {
    let monitor_app = app.clone();
    let spawn_result = std::thread::Builder::new()
        .name("eggclip-clipboard-monitor".to_owned())
        .spawn(move || {
            // A single long-lived clipboard handle: arboard spawns a worker
            // thread per instance on X11, so creating one per poll would leak.
            let mut clipboard = match arboard::Clipboard::new() {
                Ok(clipboard) => clipboard,
                Err(error) => {
                    let _ = monitor_app.emit(
                        "clipboard://monitor-error",
                        format!("无法启动 Linux 剪贴板监听：{error}"),
                    );
                    return;
                }
            };
            // Establish the startup baseline without publishing pre-existing clipboard content.
            let mut last_digest = clipboard
                .get_text()
                .ok()
                .and_then(|text| ClipboardText::parse(text).ok())
                .map(|item| item.digest());
            loop {
                std::thread::sleep(LINUX_POLL_INTERVAL);
                // Empty or non-text clipboard content arrives as an error here.
                let text = match clipboard.get_text() {
                    Ok(text) => text,
                    Err(_) => continue,
                };
                if contains_private_s3_invitation(&text) {
                    continue;
                }
                let item = match ClipboardText::parse(text) {
                    Ok(item) => item,
                    Err(_) => continue,
                };
                if last_digest == Some(item.digest()) {
                    continue;
                }
                last_digest = Some(item.digest());

                let source = match classify_monitored_update(&monitor_app, &item) {
                    Ok(source) => source,
                    Err(error) => {
                        let _ = monitor_app.emit("clipboard://monitor-error", error);
                        continue;
                    }
                };
                if source != ClipboardEventSource::Local {
                    continue;
                }

                crate::transport::schedule_authenticated_local_clipboard(
                    &monitor_app,
                    item.clone(),
                );

                let _ = monitor_app.emit("clipboard://local-text", ClipboardMonitorEvent { item });
            }
        });

    if let Err(error) = spawn_result {
        let _ = app.emit(
            "clipboard://monitor-error",
            format!("无法创建剪贴板监听线程：{error}"),
        );
    }
}

#[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
pub fn start_clipboard_monitor(app: AppHandle) {
    let _ = app.emit(
        "clipboard://monitor-error",
        "当前版本只支持 Windows 和 Linux 剪贴板事件监听",
    );
}

#[cfg(target_os = "windows")]
struct MonitoredClipboardText {
    item: ClipboardText,
    sync_allowed: bool,
}

#[cfg(target_os = "windows")]
fn read_clipboard_text_for_monitor() -> Result<MonitoredClipboardText, String> {
    let _clipboard = clipboard_win::Clipboard::new_attempts(10)
        .map_err(|error| format!("无法访问系统剪贴板：{error}"))?;
    let exclude_from_monitoring =
        has_registered_clipboard_format("ExcludeClipboardContentFromMonitorProcessing");
    let can_upload_to_cloud = read_registered_clipboard_permission("CanUploadToCloudClipboard");
    let text: String = clipboard_win::get(clipboard_win::formats::Unicode)
        .map_err(|error| format!("无法读取系统剪贴板文本：{error}"))?;
    let item = ClipboardText::parse(text).map_err(|error| error.to_string())?;

    Ok(MonitoredClipboardText {
        sync_allowed: !contains_private_s3_invitation(item.as_str())
            && clipboard_markers_allow_sync(exclude_from_monitoring, can_upload_to_cloud),
        item,
    })
}

fn contains_private_s3_invitation(text: &str) -> bool {
    text.contains("eggclip-s3://join/")
}

#[cfg(target_os = "windows")]
fn has_registered_clipboard_format(name: &str) -> bool {
    clipboard_win::register_format(name)
        .is_some_and(|format| clipboard_win::is_format_avail(format.get()))
}

#[cfg(target_os = "windows")]
fn read_registered_clipboard_permission(name: &str) -> Option<bool> {
    let format = clipboard_win::register_format(name)?;
    if !clipboard_win::is_format_avail(format.get()) {
        return None;
    }
    let value = clipboard_win::get::<Vec<u8>, _>(clipboard_win::formats::RawData(format.get()))
        .ok()
        .and_then(|bytes| decode_clipboard_dword(&bytes));
    // A present but malformed permission marker is treated conservatively.
    Some(value == Some(1))
}

#[cfg(any(target_os = "windows", test))]
fn decode_clipboard_dword(bytes: &[u8]) -> Option<u32> {
    let value: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(value))
}

#[cfg(any(target_os = "windows", test))]
fn clipboard_markers_allow_sync(
    exclude_from_monitoring: bool,
    can_upload_to_cloud: Option<bool>,
) -> bool {
    !exclude_from_monitoring && can_upload_to_cloud != Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn private_s3_invitation_is_not_normal_clipboard_content() {
        assert!(contains_private_s3_invitation(
            "eggclip-s3://join/synthetic"
        ));
        assert!(contains_private_s3_invitation(
            "Invitation: eggclip-s3://join/synthetic"
        ));
        assert!(!contains_private_s3_invitation("normal clipboard text"));
    }

    #[test]
    fn rejects_empty_text() {
        assert_eq!(
            ClipboardText::parse("").unwrap_err(),
            ClipboardTextError::Empty
        );
    }

    #[test]
    fn counts_utf8_bytes_not_characters() {
        let item = ClipboardText::parse("蛋定🥚").expect("valid clipboard text");

        assert_eq!(item.as_str(), "蛋定🥚");
        assert_eq!(item.byte_len(), "蛋定🥚".len());
        assert_eq!(item.byte_len(), 10);
    }

    #[test]
    fn accepts_exactly_256_kib() {
        let text = "a".repeat(MAX_TEXT_BYTES);
        let item = ClipboardText::parse(text).expect("boundary text should be accepted");

        assert_eq!(item.byte_len(), MAX_TEXT_BYTES);
    }

    #[test]
    fn rejects_text_over_256_kib() {
        let text = "a".repeat(MAX_TEXT_BYTES + 1);
        assert_eq!(
            ClipboardText::parse(text).unwrap_err(),
            ClipboardTextError::TooLarge {
                actual_bytes: MAX_TEXT_BYTES + 1,
                max_bytes: MAX_TEXT_BYTES,
            },
        );
    }

    #[test]
    fn suppresses_repeated_remote_echoes_even_after_the_token_is_consumed() {
        let item = ClipboardText::parse("from desktop peer").expect("valid clipboard text");
        let mut tracker = SuppressionTracker::default();

        tracker.remember_remote_write(&item, Some(42));

        assert_eq!(
            tracker.classify_update(&item, Some(42)),
            ClipboardEventSource::RemoteWriteEcho,
        );
        assert_eq!(
            tracker.classify_update(&item, Some(42)),
            ClipboardEventSource::Unchanged,
        );
    }

    #[test]
    fn delayed_same_content_is_suppressed_after_the_sequence_token_expires() {
        let item = ClipboardText::parse("repeat later").expect("valid clipboard text");
        let mut tracker = SuppressionTracker::new(Duration::from_millis(1));

        tracker.remember_remote_write(&item, None);
        thread::sleep(Duration::from_millis(5));

        assert_eq!(
            tracker.classify_update(&item, None),
            ClipboardEventSource::Unchanged
        );
    }

    #[test]
    fn suppresses_rdp_same_text_with_a_different_clipboard_sequence() {
        let item = ClipboardText::parse("same text, new copy").expect("valid clipboard text");
        let mut tracker = SuppressionTracker::default();

        tracker.remember_remote_write(&item, Some(7));

        assert_eq!(
            tracker.classify_update(&item, Some(8)),
            ClipboardEventSource::Unchanged
        );
        assert_eq!(
            tracker.classify_update(&item, Some(7)),
            ClipboardEventSource::RemoteWriteEcho
        );
    }

    #[test]
    fn automatic_capture_deduplicates_consecutive_text_but_preserves_a_b_a() {
        let a = ClipboardText::parse("synthetic A").unwrap();
        let b = ClipboardText::parse("synthetic B").unwrap();
        let mut tracker = SuppressionTracker::default();
        assert_eq!(
            tracker.classify_update(&a, Some(1)),
            ClipboardEventSource::Local
        );
        for seq in 2..20 {
            assert_eq!(
                tracker.classify_update(&a, Some(seq)),
                ClipboardEventSource::Unchanged
            );
        }
        tracker.remember_remote_write(&a, Some(20));
        assert_eq!(
            tracker.classify_update(&a, Some(21)),
            ClipboardEventSource::Unchanged
        );
        assert_eq!(
            tracker.classify_update(&b, Some(22)),
            ClipboardEventSource::Local
        );
        assert_eq!(
            tracker.classify_update(&a, Some(23)),
            ClipboardEventSource::Local
        );
    }

    #[test]
    fn honors_windows_clipboard_sync_exclusion_markers() {
        assert!(clipboard_markers_allow_sync(false, None));
        assert!(clipboard_markers_allow_sync(false, Some(true)));
        assert!(!clipboard_markers_allow_sync(true, None));
        assert!(!clipboard_markers_allow_sync(false, Some(false)));
        assert!(!clipboard_markers_allow_sync(true, Some(true)));
    }

    #[test]
    fn decodes_serialized_windows_clipboard_dword() {
        assert_eq!(decode_clipboard_dword(&0u32.to_ne_bytes()), Some(0));
        assert_eq!(decode_clipboard_dword(&1u32.to_ne_bytes()), Some(1));
        assert_eq!(decode_clipboard_dword(&[0, 1, 2]), None);
    }
}
