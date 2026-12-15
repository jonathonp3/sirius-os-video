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
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub frame_rate: Option<f64>,
    pub bitrate: Option<u64>,
    pub audio_channels: Option<u32>,
    pub sample_rate: Option<u32>,
    pub subtitle_languages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OkResult {
    pub ok: bool,
}
