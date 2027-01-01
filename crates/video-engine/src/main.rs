use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use sirius_video_protocol::*;

mod store;
use store::Store;
mod agent;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_pbutils::prelude::*;

struct Player {
    playbin: gst::Element,
    uri: Option<String>,
    eos: Arc<AtomicBool>,
    audio_tracks: Vec<TrackInfo>,
    subtitle_tracks: Vec<TrackInfo>,
    video_sink: gst::Element,
}

impl Player {
    fn new(frame_socket: &Path) -> Result<Self> {
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .context("creating playbin")?;
        let _ = std::fs::remove_file(frame_socket);
        let video_sink = gst::ElementFactory::make("shmsink")
            .name("pictor-video")
            .property("socket-path", frame_socket.to_string_lossy().to_string())
            .property("sync", true)
            // Never block player.open on a UI connection. Without this, a
            // window that has not attached yet can deadlock the player mutex
            // and freeze every RPC, leaving GNOME offering Force Quit.
            .property("wait-for-connection", false)
            .build()
            .context("creating video sink; install gstreamer1-plugins-bad-free")?;
        let video_bin = gst::Bin::new();
        video_bin.add(&video_sink)?;
        let sink_pad = video_sink
            .static_pad("sink")
            .context("shmsink has no sink pad")?;
        let ghost = gst::GhostPad::with_target(&sink_pad)?;
        video_bin.add_pad(&ghost)?;
        playbin.set_property("video-sink", Some(&video_bin));
        // Activate the bin so shmsink creates its socket at daemon startup.
        video_bin.set_state(gst::State::Ready)?;
        playbin.set_state(gst::State::Ready)?;
        playbin.set_property("volume", 0.8_f64);
        Ok(Self {
            playbin,
            uri: None,
            eos: Arc::new(AtomicBool::new(false)),
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            video_sink: video_sink.clone(),
        })
    }

    fn open(&mut self, uri: &str) -> Result<()> {
        self.eos.store(false, Ordering::SeqCst);
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        if let Some(bus) = self.playbin.bus() {
            while bus.pop().is_some() {}
        }
        self.playbin.set_state(gst::State::Ready)?;
        self.playbin.set_property("uri", uri);
        self.uri = Some(uri.to_string());
        self.playbin.set_state(gst::State::Paused)?;
        Ok(())
    }

    fn play(&self) -> Result<()> {
        self.playbin.set_state(gst::State::Playing)?;
        Ok(())
    }

    fn pause(&self) -> Result<()> {
        self.playbin.set_state(gst::State::Paused)?;
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.eos.store(false, Ordering::SeqCst);
        self.playbin.set_state(gst::State::Ready)?;
        self.uri = None;
        Ok(())
    }

    fn seek(&self, position_ms: i64) -> Result<()> {
        self.playbin.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::from_mseconds(position_ms.max(0) as u64),
        )?;
        self.clear_eos_after_seek();
        Ok(())
    }

    fn clear_eos_after_seek(&self) {
        // A successful seek leaves EOS. Drop both the cached flag and any
        // queued EOS event so the daemon does not report the old ended state.
        self.eos.store(false, Ordering::SeqCst);
        if let Some(bus) = self.playbin.bus() {
            while bus.pop_filtered(&[gst::MessageType::Eos]).is_some() {}
        }
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Sink"), None);
        monitor.start()?;
        let result = monitor
            .devices()
            .iter()
            .enumerate()
            .map(|(index, device)| AudioDevice {
                index: index as i64,
                name: device.display_name().to_string(),
                is_default: index == 0,
            })
            .collect();
        monitor.stop();
        Ok(result)
    }

    fn set_device(&self, index: i64) -> Result<()> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Sink"), None);
        monitor.start()?;
        let devices = monitor.devices();
        let device = devices
            .iter()
            .nth(index as usize)
            .ok_or_else(|| anyhow::anyhow!("audio device not found"))?;
        let sink = device
            .create_element(None)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        self.playbin.set_property("audio-sink", Some(&sink));
        monitor.stop();
        Ok(())
    }

    fn path(&self) -> Option<String> {
        self.uri
            .as_deref()
            .and_then(|uri| gst::glib::filename_from_uri(uri).ok())
            .map(|(path, _)| path.to_string_lossy().to_string())
    }

    fn state(&self) -> PlayerState {
        let current = self.playbin.current_state();
        let state = match current {
            gst::State::Playing => "playing",
            gst::State::Paused => "paused",
            gst::State::Ready => "ready",
            _ => "stopped",
        };
        let position = self
            .playbin
            .query_position::<gst::ClockTime>()
            .map(|t| t.mseconds() as i64)
            .unwrap_or(0);
        let duration = self
            .playbin
            .query_duration::<gst::ClockTime>()
            .map(|t| t.mseconds() as i64)
            .unwrap_or(0);
        let n_audio = self.playbin.property::<i32>("n-audio") as i64;
        let n_text = self.playbin.property::<i32>("n-text") as i64;
        let current_audio = self.playbin.property::<i32>("current-audio") as i64;
        let current_subtitle = self.playbin.property::<i32>("current-text") as i64;
        if let Some(bus) = self.playbin.bus() {
            while let Some(message) = bus.pop() {
                if matches!(message.view(), gst::MessageView::Eos(_)) {
                    self.eos.store(true, Ordering::SeqCst);
                }
            }
        }
        let video_caps = self
            .video_sink
            .static_pad("sink")
            .and_then(|pad| pad.current_caps())
            .map(|caps| caps.to_string());
        PlayerState {
            state: state.into(),
            uri: self.uri.clone(),
            position_ms: position,
            duration_ms: duration,
            volume: self.playbin.property::<f64>("volume"),
            audio_tracks: if self.audio_tracks.is_empty() {
                (0..n_audio)
                    .map(|index| TrackInfo {
                        index,
                        label: format!("Audio {}", index + 1),
                        language: None,
                        codec: None,
                    })
                    .collect()
            } else {
                self.audio_tracks.clone()
            },
            subtitle_tracks: if self.subtitle_tracks.is_empty() {
                (0..n_text)
                    .map(|index| TrackInfo {
                        index,
                        label: format!("Subtitle {}", index + 1),
                        language: None,
                        codec: None,
                    })
                    .collect()
            } else {
                self.subtitle_tracks.clone()
            },
            current_audio,
            current_subtitle,
            eos: self.eos.load(Ordering::SeqCst),
            video_caps,
        }
    }

    fn set_audio(&self, index: i64) {
        self.playbin.set_property("current-audio", index as i32);
    }
    fn set_subtitle(&self, index: i64) {
        self.playbin.set_property("current-text", index as i32);
    }

    fn info(&mut self, uri: &str) -> Result<MediaInfo> {
        let discoverer = gstreamer_pbutils::Discoverer::new(gst::ClockTime::from_seconds(5))?;
        let info = discoverer.discover_uri(uri)?;
        let videos = info.video_streams();
        let audios = info.audio_streams();
        let video = videos.first();
        let audio = audios.first();
        let video_codec = video.and_then(|stream| codec_name(stream.caps()));
        let audio_codec = audio.and_then(|stream| codec_name(stream.caps()));
        let audio_tracks: Vec<TrackInfo> = info
            .audio_streams()
            .iter()
            .enumerate()
            .map(|(index, stream)| {
                let codec = codec_name(stream.caps());
                let language = stream.language().map(|value| value.to_string());
                TrackInfo {
                    index: index as i64,
                    label: track_label(
                        language.as_deref(),
                        codec.as_deref(),
                        Some(stream.channels()),
                    ),
                    language,
                    codec,
                }
            })
            .collect();
        let subtitle_tracks: Vec<TrackInfo> = info
            .subtitle_streams()
            .iter()
            .enumerate()
            .map(|(index, stream)| {
                let codec = codec_name(stream.caps());
                let language = stream.language().map(|value| value.to_string());
                TrackInfo {
                    index: index as i64,
                    label: track_label(language.as_deref(), codec.as_deref(), None),
                    language,
                    codec,
                }
            })
            .collect();
        let container = info
            .container_streams()
            .into_iter()
            .next()
            .and_then(|stream| stream.caps())
            .and_then(|caps| {
                caps.structure(0)
                    .map(|structure| structure.name().to_string())
            })
            .or_else(|| {
                info.stream_info()
                    .and_then(|stream| stream.caps())
                    .and_then(|caps| {
                        caps.structure(0)
                            .map(|structure| structure.name().to_string())
                    })
            });
        let frame_rate = video.and_then(|stream| stream.caps()).and_then(|caps| {
            let fraction = caps.structure(0)?.get::<gst::Fraction>("framerate").ok()?;
            (*fraction.0.denom() != 0)
                .then(|| *fraction.0.numer() as f64 / *fraction.0.denom() as f64)
        });
        let result = MediaInfo {
            duration_ms: info
                .duration()
                .map(|duration| duration.mseconds() as i64)
                .unwrap_or(0),
            title: info
                .tags()
                .as_ref()
                .and_then(|tags| tags.get::<gst::tags::Title>())
                .map(|value| value.get().to_string()),
            artist: info
                .tags()
                .as_ref()
                .and_then(|tags| tags.get::<gst::tags::Artist>())
                .map(|value| value.get().to_string()),
            album: info
                .tags()
                .as_ref()
                .and_then(|tags| tags.get::<gst::tags::Album>())
                .map(|value| value.get().to_string()),
            container,
            video_codec,
            audio_codec,
            width: video.map(|stream| stream.width() as i32),
            height: video.map(|stream| stream.height() as i32),
            frame_rate,
            bitrate: video.map(|stream| stream.bitrate() as u64),
            video_depth: video.map(|stream| stream.depth()),
            audio_bitrate: audio.map(|stream| stream.bitrate()),
            audio_channels: audio.map(|stream| stream.channels()),
            sample_rate: audio.map(|stream| stream.sample_rate()),
            subtitle_languages: info
                .subtitle_streams()
                .iter()
                .filter_map(|stream| stream.language().map(|language| language.to_string()))
                .collect(),
            audio_tracks,
            subtitle_tracks,
            tags: collect_tags(info.tags()),
        };
        self.audio_tracks = result.audio_tracks.clone();
        self.subtitle_tracks = result.subtitle_tracks.clone();
        Ok(result)
    }
}

fn collect_tags(tags: Option<gst::TagList>) -> Vec<TagEntry> {
    let Some(tags) = tags else {
        return Vec::new();
    };
    tags.iter()
        .map(|(key, value)| {
            let text = if let Ok(value) = value.get::<gst::glib::GString>() {
                value.to_string()
            } else if let Ok(value) = value.get::<String>() {
                value
            } else if let Ok(value) = value.get::<u32>() {
                value.to_string()
            } else if let Ok(value) = value.get::<i32>() {
                value.to_string()
            } else if let Ok(value) = value.get::<u64>() {
                value.to_string()
            } else if let Ok(value) = value.get::<f64>() {
                value.to_string()
            } else {
                format!("{value:?}")
            };
            TagEntry {
                key: key.to_string(),
                value: text,
            }
        })
        .collect()
}

fn codec_name(caps: Option<gst::Caps>) -> Option<String> {
    let caps = caps?;
    let structure = caps.structure(0)?;
    let name = structure.name().to_string();
    Some(match name.as_str() {
        "video/x-h264" => "H.264 / AVC".into(),
        "video/x-h265" => "H.265 / HEVC".into(),
        "video/x-vp8" => "VP8".into(),
        "video/x-vp9" => "VP9".into(),
        "video/x-av1" => "AV1".into(),
        "video/x-mpeg2" => "MPEG-2".into(),
        "audio/x-aac" => "AAC".into(),
        "audio/x-alac" => "ALAC".into(),
        "audio/mpeg" if structure.get::<i32>("mpegversion").ok() == Some(4) => "AAC".into(),
        "audio/mpeg" | "audio/x-mp3" => "MP3".into(),
        "audio/x-ac3" => "AC-3".into(),
        "audio/x-eac3" => "E-AC-3".into(),
        "audio/x-dts" => "DTS".into(),
        "audio/x-opus" => "Opus".into(),
        "audio/x-vorbis" => "Vorbis".into(),
        "audio/x-flac" => "FLAC".into(),
        "audio/x-raw" => "PCM".into(),
        "application/x-subrip" => "SubRip".into(),
        "text/x-ssa" => "SSA".into(),
        "text/x-ass" => "ASS".into(),
        "text/vtt" => "WebVTT".into(),
        "text/x-raw" => "Text".into(),
        other => other.to_string(),
    })
}

fn language_name(language: Option<&str>) -> String {
    let Some(language) = language else {
        return "Unknown language".into();
    };
    let code = language
        .split(['-', '_'])
        .next()
        .unwrap_or(language)
        .to_ascii_lowercase();
    match code.as_str() {
        "en" | "eng" => "English",
        "fr" | "fra" | "fre" => "French",
        "de" | "deu" | "ger" => "German",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "nl" | "nld" | "dut" => "Dutch",
        "sv" | "swe" => "Swedish",
        "no" | "nor" => "Norwegian",
        "da" | "dan" => "Danish",
        "fi" | "fin" => "Finnish",
        "pl" | "pol" => "Polish",
        "ru" | "rus" => "Russian",
        "uk" | "ukr" => "Ukrainian",
        "ja" | "jpn" => "Japanese",
        "zh" | "zho" | "chi" => "Chinese",
        "ko" | "kor" => "Korean",
        "ar" | "ara" => "Arabic",
        "hi" | "hin" => "Hindi",
        "tr" | "tur" => "Turkish",
        "und" => "Undetermined",
        _ => language,
    }
    .into()
}

fn track_label(language: Option<&str>, codec: Option<&str>, channels: Option<u32>) -> String {
    let mut parts = vec![language_name(language)];
    if let Some(codec) = codec {
        parts.push(codec.to_string());
    }
    if let Some(channels) = channels.filter(|channels| *channels > 0) {
        parts.push(format!("{channels} ch"));
    }
    parts.join(" · ")
}

struct Server {
    player: Arc<Mutex<Player>>,
    store: Arc<Mutex<Store>>,
    last_resume: Arc<Mutex<Instant>>,
    stop: Arc<AtomicBool>,
}

fn frame_socket_path() -> PathBuf {
    if let Ok(path) = std::env::var("SIRIUS_VIDEO_FRAME_SOCKET") {
        return PathBuf::from(path);
    }
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
        .join("sirius-video-frame.sock")
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("sirius-video {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let socket_arg = args
        .iter()
        .position(|arg| arg == "--socket")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from);
    // Handle the MCP bridge before GStreamer initialization so `--mcp` works
    // without a display or GStreamer plugins and never starts a daemon.
    if args.iter().any(|arg| arg == "--mcp") {
        return agent::run_mcp(socket_arg);
    }
    if args.iter().any(|arg| arg == "--ping") {
        let socket = socket_arg.unwrap_or_else(|| {
            PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
                .join("sirius-video.sock")
        });
        std::process::exit(if UnixStream::connect(&socket).is_ok() {
            0
        } else {
            1
        });
    }
    gst::init()?;
    let socket = socket_arg.unwrap_or_else(|| {
        PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
            .join("sirius-video.sock")
    });
    let data_dir = if let Ok(home) = std::env::var("XDG_DATA_HOME") {
        PathBuf::from(home).join("sirius-os-video")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".local/share/sirius-os-video")
    } else {
        PathBuf::from(".")
    };
    let db = args
        .iter()
        .position(|arg| arg == "--db")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("video.db"));
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket.exists() {
        if UnixStream::connect(&socket).is_ok() {
            anyhow::bail!(
                "sirius-video daemon already running on {}",
                socket.display()
            );
        }
        let _ = std::fs::remove_file(&socket);
    }
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("binding {}", socket.display()))?;
    listener.set_nonblocking(true)?;
    let store = Store::open(&db)?;
    let saved_volume = store
        .setting("volume")?
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.8);
    let player = Player::new(&frame_socket_path())?;
    player
        .playbin
        .set_property("volume", saved_volume.clamp(0.0, 1.0));
    let server = Arc::new(Server {
        player: Arc::new(Mutex::new(player)),
        store: Arc::new(Mutex::new(store)),
        last_resume: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10))),
        stop: Arc::new(AtomicBool::new(false)),
    });
    eprintln!("sirius-video daemon listening on {}", socket.display());
    while !server.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let server = server.clone();
                std::thread::spawn(move || {
                    let _ = handle_client(stream, server);
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => {
                eprintln!("accept error: {error}");
                break;
            }
        }
    }
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

fn handle_client(stream: UnixStream, server: Arc<Server>) -> Result<()> {
    let reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut hello = false;
    for line in reader.lines() {
        let line = line?;
        let request: Value = serde_json::from_str(&line)?;
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = if method == "system.hello" {
            hello = true;
            let _: HelloParams = serde_json::from_value(params)?;
            serde_json::to_value(HelloResult {
                engine: "sirius-video".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                protocol: 1,
            })?
        } else if !hello {
            json!({"error": {"code": -32600, "message": "call system.hello before other methods"}})
        } else {
            dispatch(&server, method, &params)?
        };
        let response = if result.get("error").is_some() {
            json!({"jsonrpc": "2.0", "id": id, "error": result["error"]})
        } else {
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        };
        writeln!(writer, "{}", serde_json::to_string(&response)?)?;
        writer.flush()?;
        if method == "system.shutdown" {
            server.stop.store(true, Ordering::SeqCst);
        }
    }
    Ok(())
}

fn save_resume(player: &Player, store: &Store) {
    let state = player.state();
    if let (Some(path), duration) = (player.path(), state.duration_ms)
        && duration > 0
    {
        let position = state.position_ms.clamp(0, duration);
        let _ = store.save_resume(&path, position, duration);
    }
}

fn dispatch(server: &Server, method: &str, params: &Value) -> Result<Value> {
    let mut player = server
        .player
        .lock()
        .map_err(|_| anyhow::anyhow!("player lock poisoned"))?;
    let store = server
        .store
        .lock()
        .map_err(|_| anyhow::anyhow!("library lock poisoned"))?;
    let value = match method {
        "player.open" => {
            let params: OpenParams = serde_json::from_value(params.clone())?;
            player.open(&params.uri)?;
            if let Some(path) = player.path()
                && let Some(position) = store.resume(&path)
            {
                let duration = player.state().duration_ms;
                if position > 1000 && (duration == 0 || position < duration - 5000) {
                    let _ = player.seek(position);
                }
            }
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.play" => {
            player.play()?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.pause" => {
            player.pause()?;
            save_resume(&player, &store);
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.stop" => {
            save_resume(&player, &store);
            player.stop()?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.seek" => {
            let params: SeekParams = serde_json::from_value(params.clone())?;
            player.seek(params.position_ms)?;
            save_resume(&player, &store);
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.volume" => {
            let params: VolumeParams = serde_json::from_value(params.clone())?;
            let volume = params.volume.clamp(0.0, 1.0);
            player.playbin.set_property("volume", volume);
            store.set_setting("volume", &volume.to_string())?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.state" => {
            let state = player.state();
            let mut last = server
                .last_resume
                .lock()
                .map_err(|_| anyhow::anyhow!("resume lock poisoned"))?;
            if state.state == "playing" && last.elapsed() > Duration::from_secs(2) {
                save_resume(&player, &store);
                *last = Instant::now();
            }
            serde_json::to_value(state)?
        }
        "player.select_audio" => {
            let params: SelectTrackParams = serde_json::from_value(params.clone())?;
            player.set_audio(params.index);
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.select_subtitle" => {
            let params: SelectTrackParams = serde_json::from_value(params.clone())?;
            player.set_subtitle(params.index);
            serde_json::to_value(OkResult { ok: true })?
        }
        "media.info" => {
            let params: MediaInfoParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(player.info(&params.uri)?)?
        }
        "player.devices" => serde_json::to_value(PlayerDevicesResult {
            devices: player.devices()?,
        })?,
        "player.set_device" => {
            let params: SetDeviceParams = serde_json::from_value(params.clone())?;
            player.set_device(params.index)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "library.roots" => serde_json::to_value(LibraryRootsResult {
            roots: store.roots()?,
        })?,
        "library.add_root" => {
            let params: AddRootParams = serde_json::from_value(params.clone())?;
            let root = store.add_root(Path::new(&params.path))?;
            serde_json::to_value(LibraryRootsResult { roots: vec![root] })?
        }
        "library.remove_root" => {
            let params: RemoveRootParams = serde_json::from_value(params.clone())?;
            let removed = store.remove_root(&params.path)?;
            serde_json::to_value(json!({"ok": removed}))?
        }
        "library.list" => {
            let params: DirectoryListParams = serde_json::from_value(params.clone())?;
            let path = params
                .path
                .map(PathBuf::from)
                .or_else(|| {
                    store
                        .roots()
                        .ok()?
                        .first()
                        .map(|root| PathBuf::from(&root.path))
                })
                .ok_or_else(|| anyhow::anyhow!("no library root"))?;
            serde_json::to_value(store.list_directory(&path)?)?
        }
        "playlist.list" => serde_json::to_value(PlaylistListResult {
            playlists: store.playlists()?,
        })?,
        "playlist.get" => {
            let params: PlaylistGetParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.playlist(params.id)?)?
        }
        "playlist.create" => {
            let params: PlaylistCreateParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.create_playlist(&params.name)?)?
        }
        "playlist.create_from_items" => {
            let params: PlaylistCreateFromItemsParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.create_playlist_from_items(&params.name, &params.items)?)?
        }
        "playlist.rename" => {
            let params: PlaylistRenameRequest = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.rename_playlist(params.id, &params.name)?)?
        }
        "playlist.delete" => {
            let params: PlaylistDeleteParams = serde_json::from_value(params.clone())?;
            store.delete_playlist(params.id)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "playlist.add" => {
            let params: PlaylistAddParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.add_items(params.id, &params.paths)?)?
        }
        "playlist.remove" => {
            let params: PlaylistRemoveParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.remove_items(params.id, &params.entry_ids)?)?
        }
        "playlist.reorder" => {
            let params: PlaylistReorderParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.reorder_items(params.id, &params.entry_ids)?)?
        }
        "playlist.update_title" => {
            let params: PlaylistUpdateTitleParams = serde_json::from_value(params.clone())?;
            let updated = store.update_title_for_path(&params.path, &params.title)?;
            serde_json::to_value(json!({"ok": true, "updated": updated}))?
        }
        "playlist.export" => {
            let params: PlaylistExportParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.export(
                params.id,
                Path::new(&params.path),
                params.relative.unwrap_or(false),
                params.force.unwrap_or(false),
            )?)?
        }
        "playlist.export_items" => {
            let params: PlaylistExportItemsParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.export_items(
                &params.items,
                Path::new(&params.path),
                params.relative.unwrap_or(false),
                params.force.unwrap_or(false),
            )?)?
        }
        "playlist.import" => {
            let params: PlaylistImportParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(store.import(Path::new(&params.path))?)?
        }
        "settings.get" => {
            let params: SettingsGetParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(SettingsGetResult {
                value: store.setting(&params.key)?,
            })?
        }
        "settings.set" => {
            let params: SettingsSetParams = serde_json::from_value(params.clone())?;
            store.set_setting(&params.key, &params.value)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "resume.get" => {
            let params: ResumeGetParams = serde_json::from_value(params.clone())?;
            serde_json::to_value(ResumeGetResult {
                position_ms: store.resume(&params.path),
            })?
        }
        "resume.set" => {
            let params: ResumeSetParams = serde_json::from_value(params.clone())?;
            store.save_resume(&params.path, params.position_ms, params.duration_ms)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "system.shutdown" => serde_json::to_value(OkResult { ok: true })?,
        _ => {
            return Ok(
                json!({"error": {"code": -32601, "message": format!("method not found: {method}")}}),
            );
        }
    };
    Ok(value)
}
