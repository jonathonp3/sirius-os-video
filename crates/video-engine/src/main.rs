use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use sirius_video_protocol::*;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_pbutils::prelude::*;

struct Player {
    playbin: gst::Element,
    uri: Option<String>,
}

impl Player {
    fn new() -> Result<Self> {
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .context("creating playbin")?;
        let video_sink = gst::ElementFactory::make("intervideosink")
            .name("pictor-video")
            .build()
            .context("creating video sink; install gstreamer1-plugins-bad-free")?;
        playbin.set_property("video-sink", Some(&video_sink));
        playbin.set_property("volume", 0.8_f64);
        Ok(Self { playbin, uri: None })
    }

    fn open(&mut self, uri: &str) -> Result<()> {
        self.playbin.set_state(gst::State::Null)?;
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
        self.playbin.set_state(gst::State::Null)?;
        self.uri = None;
        Ok(())
    }

    fn seek(&self, position_ms: i64) -> Result<()> {
        self.playbin.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::from_mseconds(position_ms.max(0) as u64),
        )?;
        Ok(())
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
        PlayerState {
            state: state.into(),
            uri: self.uri.clone(),
            position_ms: position,
            duration_ms: duration,
            volume: self.playbin.property::<f64>("volume"),
            audio_tracks: (0..n_audio)
                .map(|index| TrackInfo {
                    index,
                    label: format!("Audio {}", index + 1),
                    language: None,
                    codec: None,
                })
                .collect(),
            subtitle_tracks: (0..n_text)
                .map(|index| TrackInfo {
                    index,
                    label: format!("Subtitle {}", index + 1),
                    language: None,
                    codec: None,
                })
                .collect(),
            current_audio,
            current_subtitle,
        }
    }

    fn set_audio(&self, index: i64) {
        self.playbin.set_property("current-audio", index as i32);
    }
    fn set_subtitle(&self, index: i64) {
        self.playbin.set_property("current-text", index as i32);
    }

    fn info(&self, uri: &str) -> Result<MediaInfo> {
        let discoverer = gstreamer_pbutils::Discoverer::new(gst::ClockTime::from_seconds(5))?;
        let info = discoverer.discover_uri(uri)?;
        let videos = info.video_streams();
        let audios = info.audio_streams();
        let video = videos.first();
        let audio = audios.first();
        let video_codec = video.and_then(|stream| stream.caps()).and_then(|caps| {
            caps.structure(0)
                .map(|structure| structure.name().to_string())
        });
        let audio_codec = audio.and_then(|stream| stream.caps()).and_then(|caps| {
            caps.structure(0)
                .map(|structure| structure.name().to_string())
        });
        Ok(MediaInfo {
            duration_ms: info
                .duration()
                .map(|duration| duration.mseconds() as i64)
                .unwrap_or(0),
            video_codec,
            audio_codec,
            width: video.map(|stream| stream.width() as i32),
            height: video.map(|stream| stream.height() as i32),
            frame_rate: None,
            bitrate: video.map(|stream| stream.bitrate() as u64),
            audio_channels: audio.map(|stream| stream.channels()),
            sample_rate: audio.map(|stream| stream.sample_rate()),
            subtitle_languages: info
                .subtitle_streams()
                .iter()
                .filter_map(|stream| stream.language().map(|language| language.to_string()))
                .collect(),
        })
    }
}

struct Server {
    player: Arc<Mutex<Player>>,
    stop: Arc<AtomicBool>,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("sirius-video {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    gst::init()?;
    let mut socket =
        PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
            .join("sirius-video.sock");
    if let Some(index) = args.iter().position(|arg| arg == "--socket") {
        if let Some(path) = args.get(index + 1) {
            socket = PathBuf::from(path);
        }
    }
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
    let server = Arc::new(Server {
        player: Arc::new(Mutex::new(Player::new()?)),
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

fn dispatch(server: &Server, method: &str, params: &Value) -> Result<Value> {
    let mut player = server
        .player
        .lock()
        .map_err(|_| anyhow::anyhow!("player lock poisoned"))?;
    let value = match method {
        "player.open" => {
            let params: OpenParams = serde_json::from_value(params.clone())?;
            player.open(&params.uri)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.play" => {
            player.play()?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.pause" => {
            player.pause()?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.stop" => {
            player.stop()?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.seek" => {
            let params: SeekParams = serde_json::from_value(params.clone())?;
            player.seek(params.position_ms)?;
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.volume" => {
            let params: VolumeParams = serde_json::from_value(params.clone())?;
            player
                .playbin
                .set_property("volume", params.volume.clamp(0.0, 1.0));
            serde_json::to_value(OkResult { ok: true })?
        }
        "player.state" => serde_json::to_value(player.state())?,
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
        "system.shutdown" => serde_json::to_value(OkResult { ok: true })?,
        _ => {
            return Ok(
                json!({"error": {"code": -32601, "message": format!("method not found: {method}")}}),
            );
        }
    };
    Ok(value)
}
