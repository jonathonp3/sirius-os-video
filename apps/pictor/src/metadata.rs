//! Music tag editing and album-art lookup for Pictor.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use sirius_media::{CoverEdit, TagEdit, TagValues as SharedTagValues, image_extension};

const MAX_ART_BYTES: usize = 10 * 1024 * 1024;
const ART_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "bmp"];
const FOLDER_COVER_NAMES: [&str; 4] = ["cover", "folder", "front", "album"];

#[derive(Debug, Clone, Default)]
pub struct TagFields {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_no: String,
    pub disc_no: String,
    pub year: String,
    pub genre: String,
}

pub fn read_tag_fields(path: &Path) -> Result<TagFields, String> {
    let values = sirius_media::read_tag_values(path).map_err(|error| error.message)?;
    Ok(TagFields {
        title: values.title,
        artist: values.artist,
        album: values.album,
        album_artist: values.album_artist,
        track_no: values.track_no,
        disc_no: values.disc_no,
        year: values.year,
        genre: values.genre,
    })
}

fn validate_field(value: &str, name: &str, max: usize) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err(format!("{name} contains control characters"));
    }
    if value.chars().count() > max {
        return Err(format!("{name} is longer than {max} characters"));
    }
    Ok(())
}

fn validate_number(value: &str, name: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Ok(());
    }
    value
        .trim()
        .parse::<u32>()
        .map(|_| ())
        .map_err(|_| format!("{name} must be a whole number"))
}

pub fn write_tag_fields(path: &Path, fields: &TagFields) -> Result<(), String> {
    for (name, value, max) in [
        ("Title", &fields.title, 1024),
        ("Artist", &fields.artist, 1024),
        ("Album", &fields.album, 1024),
        ("Album artist", &fields.album_artist, 1024),
        ("Genre", &fields.genre, 256),
    ] {
        validate_field(value, name, max)?;
    }
    validate_number(&fields.track_no, "Track number")?;
    validate_number(&fields.disc_no, "Disc number")?;
    validate_number(&fields.year, "Year")?;
    let values = SharedTagValues {
        title: fields.title.clone(),
        artist: fields.artist.clone(),
        album: fields.album.clone(),
        album_artist: fields.album_artist.clone(),
        track_no: fields.track_no.clone(),
        disc_no: fields.disc_no.clone(),
        year: fields.year.clone(),
        genre: fields.genre.clone(),
    };
    let edit = TagEdit::from_values(&values);
    sirius_media::write_tags(path, &edit, &CoverEdit::Keep).map_err(|error| error.message)
}

fn is_image_extension(extension: &str) -> bool {
    ART_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
}

fn folder_cover(path: &Path) -> Option<PathBuf> {
    let directory = path.parent()?;
    let mut covers: Vec<(usize, PathBuf)> = Vec::new();
    for entry in fs::read_dir(directory).ok()?.flatten() {
        let candidate = entry.path();
        if !candidate.is_file() {
            continue;
        }
        let stem = candidate
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let extension = candidate
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if !is_image_extension(extension) {
            continue;
        }
        if let Some(rank) = FOLDER_COVER_NAMES.iter().position(|name| *name == stem) {
            covers.push((rank, candidate));
        }
    }
    covers.sort_by_key(|(rank, _)| *rank);
    covers.into_iter().next().map(|(_, path)| path)
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn art_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("sirius-os-video/art");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/sirius-os-video/art");
    }
    std::env::temp_dir().join("sirius-os-video-art")
}

fn cache_art(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() || bytes.len() > MAX_ART_BYTES {
        return None;
    }
    let extension = image_extension(bytes)?;
    let directory = art_cache_dir();
    fs::create_dir_all(&directory).ok()?;
    let target = directory.join(format!("{:016x}.{extension}", stable_hash(bytes)));
    if !target.is_file() {
        fs::write(&target, bytes).ok()?;
    }
    Some(target)
}

pub fn local_art(path: &Path) -> Option<PathBuf> {
    if let Ok(tagged) = lofty::read_from_path(path) {
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
        if let Some(tag) = tag
            && let Some(picture) = tag
                .pictures()
                .iter()
                .find(|picture| matches!(picture.pic_type(), PictureType::CoverFront))
                .or_else(|| tag.pictures().first())
            && let Some(cached) = cache_art(picture.data())
        {
            return Some(cached);
        }
    }
    folder_cover(path)
}

fn cached_online_art(hash: &str) -> Option<PathBuf> {
    let directory = art_cache_dir();
    for extension in ART_EXTENSIONS {
        let candidate = directory.join(format!("{hash}.{extension}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn artwork_url(agent: &ureq::Agent, term: &str, entity: &str) -> Option<String> {
    let response = agent
        .get("https://itunes.apple.com/search")
        .query("term", term)
        .query("media", "music")
        .query("entity", entity)
        .query("limit", "1")
        .call()
        .ok()?;
    let value: serde_json::Value = response.into_json().ok()?;
    value
        .get("results")?
        .as_array()?
        .first()?
        .get("artworkUrl100")?
        .as_str()
        .map(str::to_string)
}

/// Find missing cover art online and cache only the image. This never edits
/// the media file or downloads other metadata.
pub fn online_art(artist: &str, album: &str, title: &str) -> Result<PathBuf, String> {
    let artist = artist.trim();
    let album = album.trim();
    let title = title.trim();
    let key = format!(
        "{}\u{1f}{}\u{1f}{}",
        artist.to_ascii_lowercase(),
        album.to_ascii_lowercase(),
        title.to_ascii_lowercase()
    );
    let hash = format!("{:016x}", stable_hash(key.as_bytes()));
    if let Some(cached) = cached_online_art(&hash) {
        return Ok(cached);
    }
    let mut queries: Vec<(&str, String)> = Vec::new();
    if !artist.is_empty() && !title.is_empty() {
        queries.push(("song", format!("{artist} {title}")));
    }
    if !artist.is_empty() && !album.is_empty() {
        queries.push(("album", format!("{artist} {album}")));
    }
    if queries.is_empty() && !album.is_empty() {
        queries.push(("album", album.to_string()));
    }
    if queries.is_empty() && !title.is_empty() {
        queries.push(("song", title.to_string()));
    }
    if queries.is_empty() {
        return Err("no artist, album, or title is available for an artwork lookup".into());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("Pictor/", env!("CARGO_PKG_VERSION"), " (album art lookup)"))
        .build();
    for (entity, term) in queries {
        let Some(url) = artwork_url(&agent, &term, entity) else {
            continue;
        };
        let url = url.replace("100x100bb", "600x600bb");
        let response = match agent.get(&url).call() {
            Ok(response) => response,
            Err(_) => continue,
        };
        let mut bytes = Vec::new();
        let mut reader = response.into_reader().take((MAX_ART_BYTES + 1) as u64);
        if reader.read_to_end(&mut bytes).is_err()
            || bytes.is_empty()
            || bytes.len() > MAX_ART_BYTES
        {
            continue;
        }
        let Some(extension) = image_extension(&bytes) else {
            continue;
        };
        let directory = art_cache_dir();
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let target = directory.join(format!("{hash}.{extension}"));
        fs::write(&target, &bytes).map_err(|error| error.to_string())?;
        return Ok(target);
    }
    Err("no album art found online".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use lofty::config::WriteOptions;
    use lofty::file::AudioFile;
    use lofty::tag::Tag;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn temp_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "pictor-metadata-{}-{nonce}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn writes_tags_across_common_audio_formats() {
        for name in ["tone.mp3", "tone.m4a", "tone.flac", "tone.ogg", "tone.opus"] {
            let target = temp_path(name);
            fs::copy(fixture(name), &target).unwrap();
            let fields = TagFields {
                title: "Pictor Test Title".into(),
                artist: "Sirius Test Artist".into(),
                album: "Pictor Test Album".into(),
                album_artist: "Pictor Album Artist".into(),
                track_no: "3".into(),
                disc_no: "1".into(),
                year: "2026".into(),
                genre: "Test".into(),
            };
            write_tag_fields(&target, &fields).unwrap();
            let saved = read_tag_fields(&target).unwrap();
            assert_eq!(saved.title, fields.title, "{name}");
            assert_eq!(saved.artist, fields.artist, "{name}");
            assert_eq!(saved.album, fields.album, "{name}");
            assert_eq!(saved.album_artist, fields.album_artist, "{name}");
            assert_eq!(saved.track_no, fields.track_no, "{name}");
            assert_eq!(saved.disc_no, fields.disc_no, "{name}");
            assert_eq!(saved.year, fields.year, "{name}");
            assert_eq!(saved.genre, fields.genre, "{name}");
            let _ = fs::remove_file(target);
        }
    }

    #[test]
    fn folder_cover_is_used_when_embedded_art_is_missing() {
        let directory = temp_path("folder-cover");
        fs::create_dir_all(&directory).unwrap();
        let track = directory.join("tone.mp3");
        fs::copy(fixture("tone.mp3"), &track).unwrap();
        let cover = directory.join("cover.jpg");
        fs::write(&cover, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
        assert_eq!(local_art(&track), Some(cover));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn embedded_front_cover_is_extracted_and_cached() {
        let target = temp_path("embedded-cover.mp3");
        fs::copy(fixture("tone.mp3"), &target).unwrap();
        let mut tagged = lofty::read_from_path(&target).unwrap();
        let tag_type = tagged.primary_tag_type();
        if tagged.primary_tag().is_none() {
            tagged.insert_tag(Tag::new(tag_type));
        }
        tagged
            .primary_tag_mut()
            .unwrap()
            .push_picture(lofty::picture::Picture::new_unchecked(
                PictureType::CoverFront,
                Some(lofty::picture::MimeType::Jpeg),
                None,
                vec![0xFF, 0xD8, 0xFF, 0xD9],
            ));
        tagged
            .save_to_path(&target, WriteOptions::default())
            .unwrap();
        let art = local_art(&target).expect("embedded cover");
        assert!(art.is_file());
        assert!(art.extension().and_then(|value| value.to_str()) == Some("jpg"));
        let _ = fs::remove_file(&art);
        let _ = fs::remove_file(target);
    }

    #[test]
    fn identifies_common_image_headers() {
        assert_eq!(image_extension(&[0xFF, 0xD8, 0xFF, 0xD9]), Some("jpg"));
        assert_eq!(image_extension(b"\x89PNG\r\n\x1a\n"), Some("png"));
        assert_eq!(image_extension(b"RIFFxxxxWEBP"), Some("webp"));
        assert_eq!(image_extension(b"not an image"), None);
    }
}
