use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyParams {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub client: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResult {
    pub engine: String,
    pub version: String,
    pub protocol: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenParams {
    pub uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeekParams {
    pub position_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeParams {
    pub volume: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectTrackParams {
    pub index: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerState {
    pub state: String,
    pub uri: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: f64,
    pub audio_tracks: Vec<TrackInfo>,
    pub subtitle_tracks: Vec<TrackInfo>,
    pub current_audio: i64,
    pub current_subtitle: i64,
    pub eos: bool,
    pub video_caps: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackInfo {
    pub index: i64,
    pub label: String,
    pub language: Option<String>,
    pub codec: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfoParams {
    pub uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration_ms: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub frame_rate: Option<f64>,
    pub bitrate: Option<u64>,
    #[serde(default)]
    pub video_depth: Option<u32>,
    #[serde(default)]
    pub audio_bitrate: Option<u32>,
    pub audio_channels: Option<u32>,
    pub sample_rate: Option<u32>,
    pub subtitle_languages: Vec<String>,
    pub audio_tracks: Vec<TrackInfo>,
    pub subtitle_tracks: Vec<TrackInfo>,
    #[serde(default)]
    pub tags: Vec<TagEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OkResult {
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRoot {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRootsResult {
    pub roots: Vec<LibraryRoot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddRootParams {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveRootParams {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryListParams {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub is_media: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryListResult {
    pub path: String,
    pub entries: Vec<DirectoryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistListResult {
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub entry_id: i64,
    pub position: i64,
    pub path: String,
    pub title: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistGetParams {
    pub id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistGetResult {
    pub id: i64,
    pub name: String,
    pub items: Vec<PlaylistItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistCreateParams {
    pub name: String,
}

pub type PlaylistCreateResult = PlaylistGetResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistItemInput {
    pub path: String,
    pub title: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistCreateFromItemsParams {
    pub name: String,
    pub items: Vec<PlaylistItemInput>,
}

pub type PlaylistCreateFromItemsResult = PlaylistGetResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistRenameRequest {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistDeleteParams {
    pub id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistAddParams {
    pub id: i64,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistRemoveParams {
    pub id: i64,
    pub entry_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistReorderParams {
    pub id: i64,
    pub entry_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistUpdateTitleParams {
    pub path: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistExportParams {
    pub id: i64,
    pub path: String,
    pub relative: Option<bool>,
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistExportItemsParams {
    pub items: Vec<PlaylistItemInput>,
    pub path: String,
    pub relative: Option<bool>,
    pub force: Option<bool>,
}

pub type PlaylistExportItemsResult = PlaylistExportResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistImportParams {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistExportResult {
    pub path: String,
    pub count: i64,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDevice {
    pub index: i64,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerDevicesResult {
    pub devices: Vec<AudioDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetDeviceParams {
    pub index: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsGetParams {
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsGetResult {
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsSetParams {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeGetParams {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeGetResult {
    pub position_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeSetParams {
    pub path: String,
    pub position_ms: i64,
    pub duration_ms: i64,
}
