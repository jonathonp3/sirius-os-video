//! Music tag editing and album-art lookup for Pictor.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::{Accessor, ItemKey, Tag};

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

fn read_string(tag: Option<&Tag>, key: &ItemKey) -> String {
    tag.and_then(|tag| tag.get_string(key))
        .unwrap_or("")
        .to_string()
}

pub fn read_tag_fields(path: &Path) -> Result<TagFields, String> {
    let tagged = lofty::read_from_path(path).map_err(|error| error.to_string())?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    Ok(TagFields {
        title: read_string(tag, &ItemKey::TrackTitle),
        artist: read_string(tag, &ItemKey::TrackArtist),
        album: read_string(tag, &ItemKey::AlbumTitle),
        album_artist: read_string(tag, &ItemKey::AlbumArtist),
        track_no: tag
            .and_then(|tag| tag.track())
            .map(|value| value.to_string())
            .unwrap_or_default(),
        disc_no: tag
            .and_then(|tag| tag.disk())
            .map(|value| value.to_string())
            .unwrap_or_default(),
        year: tag
            .and_then(|tag| tag.year())
            .map(|value| value.to_string())
            .unwrap_or_default(),
        genre: read_string(tag, &ItemKey::Genre),
    })
}

fn set_text(tag: &mut Tag, key: ItemKey, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        tag.remove_key(&key);
    } else {
        tag.insert_text(key, value.to_string());
    }
}

fn set_number(tag: &mut Tag, value: &str, kind: NumberField) {
    let value = value.trim();
    match kind {
        NumberField::Track => {
            if value.is_empty() {
                tag.remove_track();
            } else if let Ok(number) = value.parse::<u32>() {
                tag.set_track(number);
            }
        }
        NumberField::Disc => {
            if value.is_empty() {
                tag.remove_disk();
            } else if let Ok(number) = value.parse::<u32>() {
                tag.set_disk(number);
            }
        }
        NumberField::Year => {
            if value.is_empty() {
                tag.remove_year();
            } else if let Ok(number) = value.parse::<u32>() {
                tag.set_year(number);
            }
        }
    }
}

enum NumberField {
    Track,
    Disc,
    Year,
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

    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() {
        return Err("Refusing to edit a symlink".into());
    }
    if !metadata.is_file() {
        return Err("Not a regular file".into());
    }
    if metadata.permissions().readonly() {
        return Err("File is read-only".into());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("bin");
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("media");
    let temp = path.with_file_name(format!(
        ".{stem}.pictor-tag-{}.{extension}",
        std::process::id()
    ));
    fs::copy(path, &temp).map_err(|error| format!("Could not prepare tag write: {error}"))?;
    fs::set_permissions(&temp, metadata.permissions())
        .map_err(|error| format!("Could not preserve permissions: {error}"))?;

    let result = (|| {
        let mut tagged =
            lofty::read_from_path(&temp).map_err(|error| format!("Cannot read tags: {error}"))?;
        let tag_type = tagged.primary_tag_type();
        if tagged.primary_tag().is_none() {
            tagged.insert_tag(Tag::new(tag_type));
        }
        let tag = tagged
            .primary_tag_mut()
            .ok_or_else(|| "This file has no writable tag container".to_string())?;
        set_text(tag, ItemKey::TrackTitle, &fields.title);
        set_text(tag, ItemKey::TrackArtist, &fields.artist);
        set_text(tag, ItemKey::AlbumTitle, &fields.album);
        set_text(tag, ItemKey::AlbumArtist, &fields.album_artist);
        set_number(tag, &fields.track_no, NumberField::Track);
        set_number(tag, &fields.disc_no, NumberField::Disc);
        set_number(tag, &fields.year, NumberField::Year);
        set_text(tag, ItemKey::Genre, &fields.genre);
        tagged
            .save_to_path(&temp, WriteOptions::default())
            .map_err(|error| format!("Could not save tags: {error}"))?;
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    let saved = match read_tag_fields(&temp) {
        Ok(saved) => saved,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(format!("Could not verify saved tags: {error}"));
        }
    };
    for (name, expected, actual) in [
        ("title", &fields.title, &saved.title),
        ("artist", &fields.artist, &saved.artist),
        ("album", &fields.album, &saved.album),
        ("album artist", &fields.album_artist, &saved.album_artist),
        ("track number", &fields.track_no, &saved.track_no),
        ("disc number", &fields.disc_no, &saved.disc_no),
        ("year", &fields.year, &saved.year),
        ("genre", &fields.genre, &saved.genre),
    ] {
        if expected.trim() != actual.trim() {
            let _ = fs::remove_file(&temp);
            return Err(format!("{name} did not save correctly"));
        }
    }
    if let Err(error) = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&temp)
        .and_then(|file| file.sync_all())
    {
        let _ = fs::remove_file(&temp);
        return Err(format!("Could not sync tags: {error}"));
    }
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("Could not replace media file: {error}")
    })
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

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else {
        None
    }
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
