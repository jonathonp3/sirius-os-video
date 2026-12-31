use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_pbutils::prelude::*;
use sirius_video_protocol::{AudioDevice, MediaInfo, PlayerState, TagEntry, TrackInfo};

#[derive(Debug, Clone)]
pub struct Chapter {
    pub title: String,
    pub start_ms: i64,
}

#[derive(Debug, Clone)]
pub struct ActiveDecoder {
    pub name: String,
    pub hardware: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SubtitleStyle {
    pub font_size: i32,
    pub outline: bool,
    pub background: bool,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            font_size: 0,
            outline: true,
            background: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecodeMode {
    #[default]
    Auto,
    PreferHardware,
    SoftwareOnly,
}

impl DecodeMode {
    pub fn from_setting(value: Option<&str>) -> Self {
        match value.unwrap_or("auto").to_ascii_lowercase().as_str() {
            "hardware" => Self::PreferHardware,
            "software" => Self::SoftwareOnly,
            _ => Self::Auto,
        }
    }

    pub fn setting_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PreferHardware => "hardware",
            Self::SoftwareOnly => "software",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::PreferHardware => "Prefer hardware",
            Self::SoftwareOnly => "Software only",
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::PreferHardware => 1,
            Self::SoftwareOnly => 2,
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::PreferHardware,
            2 => Self::SoftwareOnly,
            _ => Self::Auto,
        }
    }
}

fn is_hardware_decoder(factory: &gst::ElementFactory) -> bool {
    let klass = factory.metadata("klass").unwrap_or_default();
    if !klass.starts_with("Codec/Decoder") {
        return false;
    }
    let plugin = factory
        .plugin_name()
        .map(|name| name.to_lowercase())
        .unwrap_or_default();
    [
        "va",
        "vaapi",
        "nvdec",
        "nvcodec",
        "v4l2",
        "v4l2codecs",
        "msdk",
        "qsv",
        "amf",
        "vt",
        "d3d11",
        "d3d12",
        "uvid",
        "mfx",
    ]
    .iter()
    .any(|name| plugin == *name || plugin.contains(name))
}

fn hardware_decoder_ranks() -> &'static Mutex<HashMap<String, gst::Rank>> {
    static RANKS: OnceLock<Mutex<HashMap<String, gst::Rank>>> = OnceLock::new();
    RANKS.get_or_init(|| {
        let registry = gst::Registry::get();
        let mut ranks = HashMap::new();
        for feature in registry.features(gst::ElementFactory::static_type()) {
            let Some(factory) = feature.downcast_ref::<gst::ElementFactory>() else {
                continue;
            };
            if is_hardware_decoder(factory) {
                ranks.insert(feature.name().to_string(), feature.rank());
            }
        }
        Mutex::new(ranks)
    })
}

pub fn apply_decode_mode(mode: DecodeMode) {
    let ranks = hardware_decoder_ranks().lock().unwrap();
    let registry = gst::Registry::get();
    for (name, original) in ranks.iter() {
        let Some(feature) = registry.lookup_feature(name) else {
            continue;
        };
        let rank = match mode {
            DecodeMode::Auto => *original,
            DecodeMode::PreferHardware => gst::Rank::from(300),
            DecodeMode::SoftwareOnly => gst::Rank::NONE,
        };
        feature.set_rank(rank);
    }
}

pub struct LocalPlayer {
    playbin: gst::Element,
    uri: Option<String>,
    eos: Arc<AtomicBool>,
    audio_tracks: Vec<TrackInfo>,
    subtitle_tracks: Vec<TrackInfo>,
    rate: f64,
    chapters: RefCell<Vec<Chapter>>,
    subtitle_style: RefCell<SubtitleStyle>,
    hardware_error: RefCell<Option<String>>,
}

impl LocalPlayer {
    pub fn new(video_sink: &gst::Element) -> Result<Self> {
        let playbin = gst::ElementFactory::make("playbin")
            .build()
            .context("creating local playbin")?;
        playbin.set_property("video-sink", Some(video_sink));
        playbin.set_property("volume", 0.8_f64);
        playbin.set_state(gst::State::Ready)?;
        Ok(Self {
            playbin,
            uri: None,
            eos: Arc::new(AtomicBool::new(false)),
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            rate: 1.0,
            chapters: RefCell::new(Vec::new()),
            subtitle_style: RefCell::new(SubtitleStyle::default()),
            hardware_error: RefCell::new(None),
        })
    }

    pub fn open(&mut self, uri: &str, subtitle_uri: Option<&str>) -> Result<()> {
        self.eos.store(false, Ordering::SeqCst);
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.chapters.borrow_mut().clear();
        if let Some(bus) = self.playbin.bus() {
            while bus.pop().is_some() {}
        }
        self.playbin.set_state(gst::State::Ready)?;
        self.playbin.set_property("uri", uri);
        self.playbin.set_property("suburi", subtitle_uri);
        self.uri = Some(uri.to_string());
        self.playbin.set_state(gst::State::Paused)?;
        Ok(())
    }

    pub fn play(&self) -> Result<()> {
        self.playbin.set_state(gst::State::Playing)?;
        if (self.rate - 1.0).abs() > 0.001 {
            let position = self
                .playbin
                .query_position::<gst::ClockTime>()
                .map(|time| time.mseconds() as i64)
                .unwrap_or(0);
            self.seek_with_rate(position.max(0), self.rate)?;
        }
        Ok(())
    }

    pub fn pause(&self) -> Result<()> {
        self.playbin.set_state(gst::State::Paused)?;
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        self.eos.store(false, Ordering::SeqCst);
        self.playbin.set_state(gst::State::Ready)?;
        self.uri = None;
        Ok(())
    }

    pub fn seek(&self, position_ms: i64) -> Result<()> {
        self.seek_with_rate(position_ms.max(0), self.rate)?;
        Ok(())
    }

    fn seek_with_rate(&self, position_ms: i64, rate: f64) -> Result<()> {
        self.playbin
            .seek(
                rate,
                gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                gst::SeekType::Set,
                gst::ClockTime::from_mseconds(position_ms.max(0) as u64),
                gst::SeekType::None,
                gst::ClockTime::NONE,
            )
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        self.clear_eos_after_seek();
        Ok(())
    }

    fn clear_eos_after_seek(&self) {
        // A successful seek leaves EOS. Drop both the cached flag and any
        // queued EOS event so the UI does not treat the seek as still ended
        // or advance to the next queue item.
        self.eos.store(false, Ordering::SeqCst);
        if let Some(bus) = self.playbin.bus() {
            while bus.pop_filtered(&[gst::MessageType::Eos]).is_some() {}
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn set_rate(&mut self, rate: f64) -> Result<()> {
        self.rate = rate.clamp(0.25, 4.0);
        if self.uri.is_some() {
            let position = self
                .playbin
                .query_position::<gst::ClockTime>()
                .map(|time| time.mseconds() as i64)
                .unwrap_or(0);
            self.seek_with_rate(position.max(0), self.rate)?;
        }
        Ok(())
    }

    pub fn set_subtitle_delay(&mut self, delay_ms: i64) {
        let delay_ms = delay_ms.clamp(-60_000, 60_000);
        self.playbin
            .set_property("text-offset", delay_ms * 1_000_000);
    }

    pub fn subtitle_style(&self) -> SubtitleStyle {
        *self.subtitle_style.borrow()
    }

    pub fn set_subtitle_style(&mut self, style: SubtitleStyle) {
        *self.subtitle_style.borrow_mut() = style;
        self.apply_subtitle_style();
    }

    pub fn take_hardware_error(&self) -> Option<String> {
        self.hardware_error.borrow_mut().take()
    }

    fn subtitle_renderer(&self) -> Option<gst::Element> {
        let bin = self.playbin.downcast_ref::<gst::Bin>()?;
        bin.iterate_recurse()
            .into_iter()
            .filter_map(Result::ok)
            .find(|element| {
                element
                    .factory()
                    .map(|factory| factory.name() == "textoverlay")
                    .unwrap_or(false)
            })
    }

    fn apply_subtitle_style(&self) {
        let style = *self.subtitle_style.borrow();
        let font = (style.font_size > 0).then(|| format!("Sans Bold {}", style.font_size));
        self.playbin
            .set_property("subtitle-font-desc", font.as_deref());
        if let Some(renderer) = self.subtitle_renderer() {
            renderer.set_property("draw-outline", style.outline);
            renderer.set_property("shaded-background", style.background);
            if style.background {
                renderer.set_property("shading-value", 160u32);
            }
            if let Some(font) = font.as_deref() {
                renderer.set_property("font-desc", font);
            }
        }
    }

    pub fn set_subtitle_file(&mut self, uri: &str) -> Result<()> {
        self.restart(Some(uri.to_string()))
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.chapters.borrow().clone()
    }

    pub fn active_decoders(&self) -> Vec<ActiveDecoder> {
        let Some(bin) = self.playbin.downcast_ref::<gst::Bin>() else {
            return Vec::new();
        };
        let mut decoders: Vec<ActiveDecoder> = bin
            .iterate_recurse()
            .into_iter()
            .filter_map(|element| {
                let element = element.ok()?;
                let factory = element.factory()?;
                let klass = factory.metadata("klass")?;
                if !klass.starts_with("Codec/Decoder") {
                    return None;
                }
                Some(ActiveDecoder {
                    name: factory.name().to_string(),
                    hardware: klass.contains("Hardware"),
                })
            })
            .collect();
        decoders.sort_by(|a, b| a.name.cmp(&b.name));
        decoders.dedup_by(|a, b| a.name == b.name);
        decoders
    }

    pub fn reload_for_decode_mode(&mut self) -> Result<()> {
        let suburi = self.playbin.property::<Option<String>>("current-suburi");
        self.restart(suburi)
    }

    fn restart(&mut self, suburi: Option<String>) -> Result<()> {
        let Some(uri) = self.uri.clone() else {
            return Ok(());
        };
        let play_state = self.playbin.current_state();
        let position = self
            .playbin
            .query_position::<gst::ClockTime>()
            .map(|time| time.mseconds() as i64)
            .unwrap_or(0);
        let current_audio = self.playbin.property::<i32>("current-audio");
        let current_text = self.playbin.property::<i32>("current-text");
        if let Some(bus) = self.playbin.bus() {
            while bus.pop().is_some() {}
        }
        self.eos.store(false, Ordering::SeqCst);
        self.playbin.set_state(gst::State::Ready)?;
        self.playbin.set_state(gst::State::Null)?;
        self.playbin.set_state(gst::State::Ready)?;
        self.playbin.set_property("uri", &uri);
        self.playbin.set_property("suburi", suburi.as_deref());
        self.playbin.set_state(gst::State::Paused)?;
        let _ = self.playbin.state(gst::ClockTime::from_seconds(2));
        if current_audio >= 0 {
            self.playbin.set_property("current-audio", current_audio);
        }
        if current_text >= 0 {
            self.playbin.set_property("current-text", current_text);
        }
        if position > 0 {
            self.seek_with_rate(position, self.rate)?;
        }
        if play_state == gst::State::Playing {
            self.playbin.set_state(gst::State::Playing)?;
        }
        Ok(())
    }

    pub fn set_volume(&self, volume: f64) {
        self.playbin.set_property("volume", volume.clamp(0.0, 1.0));
    }

    pub fn volume(&self) -> f64 {
        self.playbin.property::<f64>("volume")
    }

    pub fn devices(&self) -> Result<Vec<AudioDevice>> {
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

    pub fn set_device(&self, index: i64) -> Result<()> {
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

    pub fn state(&self) -> PlayerState {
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
                match message.view() {
                    gst::MessageView::Eos(_) => self.eos.store(true, Ordering::SeqCst),
                    gst::MessageView::Toc(toc) => {
                        let (toc, _) = toc.toc();
                        let entries = toc.entries();
                        let mut chapters = collect_chapters(&entries, gst::TocEntryType::Chapter);
                        if chapters.is_empty() {
                            chapters = collect_chapters(&entries, gst::TocEntryType::Title);
                        }
                        chapters.sort_by_key(|chapter| chapter.start_ms);
                        chapters.dedup_by_key(|chapter| chapter.start_ms);
                        *self.chapters.borrow_mut() = chapters;
                    }
                    gst::MessageView::Error(error) => {
                        let hardware = message
                            .src()
                            .and_then(|source| source.downcast_ref::<gst::Element>())
                            .and_then(|element| element.factory())
                            .map(|factory| {
                                factory
                                    .metadata("klass")
                                    .map(|klass| klass.contains("Hardware"))
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false);
                        if hardware {
                            *self.hardware_error.borrow_mut() = Some(error.error().to_string());
                        }
                        eprintln!("PICTOR_GST_ERROR: {} ({:?})", error.error(), error.debug());
                    }
                    _ => {}
                }
            }
        }
        if n_text > 0 {
            self.apply_subtitle_style();
        }
        PlayerState {
            state: state.into(),
            uri: self.uri.clone(),
            position_ms: position,
            duration_ms: duration,
            volume: self.volume(),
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
            video_caps: None,
        }
    }

    pub fn set_audio(&self, index: i64) {
        self.playbin.set_property("current-audio", index as i32);
    }

    pub fn set_subtitle(&self, index: i64) {
        self.playbin.set_property("current-text", index as i32);
    }

    pub fn info(&mut self, uri: &str) -> Result<MediaInfo> {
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
            duration_ms: info.duration().map(|v| v.mseconds() as i64).unwrap_or(0),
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

fn collect_chapters(entries: &[gst::TocEntry], wanted: gst::TocEntryType) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    for entry in entries {
        if entry.entry_type() == wanted
            && let Some((start, _stop)) = entry.start_stop_times()
        {
            let title = entry
                .tags()
                .and_then(|tags| tags.get::<gst::tags::Title>())
                .map(|value| value.get().to_string())
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| entry.uid().to_string());
            chapters.push(Chapter {
                title,
                start_ms: (start / 1_000_000).max(0),
            });
        }
        chapters.extend(collect_chapters(&entry.sub_entries(), wanted));
    }
    chapters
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
        "text/x-ass" => "ASS".into(),
        "text/x-ssa" => "SSA".into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn write_test_wav(path: &Path) {
        let sample_rate = 8_000u32;
        let samples = 1_600u32;
        let data_len = samples * 2;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn seek_after_eos_clears_eos_state() {
        gst::init().unwrap();
        let path = std::env::temp_dir().join(format!(
            "pictor-eos-test-{}-{}.wav",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write_test_wav(&path);

        let video_sink = gst::ElementFactory::make("fakesink").build().unwrap();
        video_sink.set_property("sync", false);
        let mut player = LocalPlayer::new(&video_sink).unwrap();
        let audio_sink = gst::ElementFactory::make("fakesink").build().unwrap();
        audio_sink.set_property("sync", false);
        player.playbin.set_property("audio-sink", Some(&audio_sink));

        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        player.open(&uri, None).unwrap();
        player.play().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !player.state().eos && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.state().eos, "test audio did not reach EOS");

        player.seek(0).unwrap();
        assert!(!player.state().eos, "seek after EOS left stale EOS state");
        player.stop().unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
