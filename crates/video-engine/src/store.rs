use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, params};
use sirius_video_protocol::*;

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS roots (path TEXT PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS playlists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS playlist_items (entry_id INTEGER PRIMARY KEY AUTOINCREMENT, playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE, path TEXT NOT NULL, title TEXT NOT NULL, duration_ms INTEGER NOT NULL DEFAULT 0, position INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS resume (path TEXT PRIMARY KEY, position_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        Ok(Self { conn })
    }

    pub fn roots(&self) -> Result<Vec<LibraryRoot>> {
        let mut statement = self
            .conn
            .prepare("SELECT path, name FROM roots ORDER BY name COLLATE NOCASE")?;
        let rows = statement
            .query_map([], |row| {
                Ok(LibraryRoot {
                    path: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_root(&self, path: &Path) -> Result<LibraryRoot> {
        let canonical = path
            .canonicalize()
            .with_context(|| format!("resolving {}", path.display()))?;
        if !canonical.is_dir() {
            return Err(anyhow!("not a folder: {}", canonical.display()));
        }
        let name = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Library")
            .to_string();
        let path = canonical.to_string_lossy().to_string();
        self.conn.execute(
            "INSERT OR IGNORE INTO roots(path, name) VALUES (?1, ?2)",
            params![path, name],
        )?;
        Ok(LibraryRoot { path, name })
    }

    pub fn remove_root(&self, path: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM roots WHERE path = ?1", params![path])?
            > 0)
    }

    pub fn list_directory(&self, path: &Path) -> Result<DirectoryListResult> {
        let canonical = path.canonicalize().unwrap_or_else(|_| PathBuf::from(path));
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&canonical)
            .with_context(|| format!("reading {}", canonical.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let metadata = entry.metadata().ok();
            let is_dir = metadata.as_ref().is_some_and(|meta| meta.is_dir());
            let size_bytes = metadata
                .as_ref()
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .unwrap_or(0);
            entries.push(DirectoryEntry {
                name: entry.file_name().to_string_lossy().to_string(),
                path: path.to_string_lossy().to_string(),
                is_dir,
                is_media: !is_dir && is_media(&path),
                size_bytes,
            });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(DirectoryListResult {
            path: canonical.to_string_lossy().to_string(),
            entries,
        })
    }

    pub fn playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let mut statement = self.conn.prepare(
            "SELECT p.id, p.name, COUNT(i.entry_id) FROM playlists p LEFT JOIN playlist_items i ON i.playlist_id = p.id GROUP BY p.id ORDER BY p.name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(PlaylistSummary {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    count: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn playlist(&self, id: i64) -> Result<PlaylistGetResult> {
        let name: String = self
            .conn
            .query_row(
                "SELECT name FROM playlists WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .map_err(|_| anyhow!("playlist not found"))?;
        let mut statement = self.conn.prepare("SELECT entry_id, position, path, title, duration_ms FROM playlist_items WHERE playlist_id = ?1 ORDER BY position, entry_id")?;
        let items = statement
            .query_map(params![id], |row| {
                Ok(PlaylistItem {
                    entry_id: row.get(0)?,
                    position: row.get(1)?,
                    path: row.get(2)?,
                    title: row.get(3)?,
                    duration_ms: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(PlaylistGetResult { id, name, items })
    }

    pub fn create_playlist(&self, name: &str) -> Result<PlaylistGetResult> {
        let name = name.trim();
        if name.is_empty() {
            return Err(anyhow!("playlist name is empty"));
        }
        let now = now();
        self.conn.execute(
            "INSERT INTO playlists(name, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![name, now],
        )?;
        self.playlist(self.conn.last_insert_rowid())
    }

    pub fn create_playlist_from_items(
        &self,
        name: &str,
        items: &[PlaylistItemInput],
    ) -> Result<PlaylistGetResult> {
        let name = name.trim();
        if name.is_empty() {
            return Err(anyhow!("playlist name is empty"));
        }
        if items.is_empty() {
            return Err(anyhow!("playlist has no items"));
        }
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO playlists(name, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![name, now()],
        )?;
        let id = transaction.last_insert_rowid();
        for (position, item) in items.iter().enumerate() {
            transaction.execute(
                "INSERT INTO playlist_items(playlist_id, path, title, duration_ms, position) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    item.path,
                    item.title,
                    item.duration_ms,
                    position as i64
                ],
            )?;
        }
        transaction.commit()?;
        self.playlist(id)
    }

    pub fn rename_playlist(&self, id: i64, name: &str) -> Result<PlaylistGetResult> {
        let name = name.trim();
        if name.is_empty() {
            return Err(anyhow!("playlist name is empty"));
        }
        self.conn.execute(
            "UPDATE playlists SET name = ?1, updated_at = ?2 WHERE id = ?3",
            params![name, now(), id],
        )?;
        self.playlist(id)
    }

    pub fn delete_playlist(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM playlists WHERE id = ?1", params![id])?
            > 0)
    }

    pub fn add_items(&self, id: i64, paths: &[String]) -> Result<PlaylistGetResult> {
        let existing: Vec<PlaylistItem> = self.playlist(id)?.items;
        let mut position = existing
            .iter()
            .map(|item| item.position)
            .max()
            .unwrap_or(-1)
            + 1;
        for path in paths {
            let path = PathBuf::from(path);
            if !path.is_file() {
                continue;
            }
            let title = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Untitled")
                .to_string();
            self.conn.execute("INSERT INTO playlist_items(playlist_id, path, title, position) VALUES (?1, ?2, ?3, ?4)", params![id, path.to_string_lossy(), title, position])?;
            position += 1;
        }
        self.conn.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now(), id],
        )?;
        self.playlist(id)
    }

    pub fn remove_items(&self, id: i64, entry_ids: &[i64]) -> Result<PlaylistGetResult> {
        for entry_id in entry_ids {
            self.conn.execute(
                "DELETE FROM playlist_items WHERE entry_id = ?1 AND playlist_id = ?2",
                params![entry_id, id],
            )?;
        }
        self.reorder_positions(id)?;
        self.playlist(id)
    }

    pub fn reorder_items(&self, id: i64, entry_ids: &[i64]) -> Result<PlaylistGetResult> {
        let current: Vec<i64> = self
            .playlist(id)?
            .items
            .iter()
            .map(|item| item.entry_id)
            .collect();
        if current.len() != entry_ids.len()
            || !current.iter().all(|entry| entry_ids.contains(entry))
        {
            return Err(anyhow!("reorder must contain exactly the current entries"));
        }
        for (position, entry_id) in entry_ids.iter().enumerate() {
            self.conn.execute(
                "UPDATE playlist_items SET position = ?1 WHERE entry_id = ?2 AND playlist_id = ?3",
                params![position as i64, entry_id, id],
            )?;
        }
        self.playlist(id)
    }

    pub fn update_title_for_path(&self, path: &str, title: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute(
                "UPDATE playlist_items SET title = ?1 WHERE path = ?2",
                params![title, path],
            )?
            > 0)
    }

    fn reorder_positions(&self, id: i64) -> Result<()> {
        let items = self.playlist(id)?.items;
        for (position, item) in items.iter().enumerate() {
            self.conn.execute(
                "UPDATE playlist_items SET position = ?1 WHERE entry_id = ?2",
                params![position as i64, item.entry_id],
            )?;
        }
        Ok(())
    }

    pub fn export(
        &self,
        id: i64,
        target: &Path,
        relative: bool,
        force: bool,
    ) -> Result<PlaylistExportResult> {
        let playlist = self.playlist(id)?;
        self.write_m3u(
            &playlist
                .items
                .into_iter()
                .map(|item| (item.path, item.title))
                .collect::<Vec<_>>(),
            target,
            relative,
            force,
        )
    }

    pub fn export_items(
        &self,
        items: &[PlaylistItemInput],
        target: &Path,
        relative: bool,
        force: bool,
    ) -> Result<PlaylistExportResult> {
        self.write_m3u(
            &items
                .iter()
                .map(|item| (item.path.clone(), item.title.clone()))
                .collect::<Vec<_>>(),
            target,
            relative,
            force,
        )
    }

    fn write_m3u(
        &self,
        items: &[(String, String)],
        target: &Path,
        relative: bool,
        force: bool,
    ) -> Result<PlaylistExportResult> {
        if target.exists() && !force {
            return Err(anyhow!("target exists: {}", target.display()));
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut body = String::from("#EXTM3U\n");
        let mut missing = Vec::new();
        let mut count = 0;
        for (path, title) in items {
            let path = Path::new(path);
            if !path.is_file() {
                missing.push(path.to_string_lossy().to_string());
                continue;
            }
            let display = if relative {
                path.strip_prefix(parent)
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|_| path.to_string_lossy().to_string())
            } else {
                path.to_string_lossy().to_string()
            };
            body.push_str(&format!("#EXTINF:-1,{title}\n{display}\n"));
            count += 1;
        }
        std::fs::write(target, body)?;
        Ok(PlaylistExportResult {
            path: target.to_string_lossy().to_string(),
            count,
            missing,
        })
    }

    pub fn import(&self, source: &Path) -> Result<PlaylistGetResult> {
        let name = source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Imported playlist")
            .to_string();
        let playlist = self.create_playlist(&name)?;
        let parent = source.parent().unwrap_or_else(|| Path::new("."));
        let text = std::fs::read_to_string(source)?;
        let mut paths = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let path = PathBuf::from(line);
            let path = if path.is_absolute() {
                path
            } else {
                parent.join(path)
            };
            paths.push(path.to_string_lossy().to_string());
        }
        self.add_items(playlist.id, &paths)
    }

    pub fn resume(&self, path: &str) -> Option<i64> {
        self.conn
            .query_row(
                "SELECT position_ms FROM resume WHERE path = ?1",
                params![path],
                |row| row.get(0),
            )
            .ok()
    }

    pub fn save_resume(&self, path: &str, position_ms: i64, duration_ms: i64) -> Result<()> {
        self.conn.execute("INSERT INTO resume(path, position_ms, duration_ms) VALUES (?1, ?2, ?3) ON CONFLICT(path) DO UPDATE SET position_ms=excluded.position_ms, duration_ms=excluded.duration_ms", params![path, position_ms, duration_ms])?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .ok())
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
        Ok(())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn is_media(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "mp4"
            | "mkv"
            | "webm"
            | "mov"
            | "avi"
            | "ts"
            | "m4v"
            | "mp3"
            | "flac"
            | "m4a"
            | "aac"
            | "alac"
            | "ogg"
            | "opus"
            | "wav"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_apple_lossless_audio() {
        assert!(is_media(Path::new("track.alac")));
        assert!(is_media(Path::new("track.m4a")));
        assert!(!is_media(Path::new("notes.txt")));
    }

    #[test]
    fn updates_stored_playlist_titles_for_a_path() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "sirius-video-store-title-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let media = root.join("track.mp3");
        std::fs::write(&media, b"placeholder").unwrap();
        let store = Store::open(&root.join("video.db")).unwrap();
        let playlist = store.create_playlist("Music").unwrap();
        let playlist = store
            .add_items(playlist.id, &[media.to_string_lossy().to_string()])
            .unwrap();
        assert_eq!(playlist.items[0].title, "track.mp3");
        assert!(
            store
                .update_title_for_path(&media.to_string_lossy(), "Edited title")
                .unwrap()
        );
        assert_eq!(
            store.playlist(playlist.id).unwrap().items[0].title,
            "Edited title"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saves_queue_snapshots_with_titles_and_exports_current_items() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "sirius-video-store-queue-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let first = root.join("one.mp3");
        let second = root.join("two.flac");
        std::fs::write(&first, b"one").unwrap();
        std::fs::write(&second, b"two").unwrap();
        let store = Store::open(&root.join("video.db")).unwrap();
        let items = vec![
            PlaylistItemInput {
                path: first.to_string_lossy().to_string(),
                title: "First title".to_string(),
                duration_ms: 1000,
            },
            PlaylistItemInput {
                path: second.to_string_lossy().to_string(),
                title: "Second title".to_string(),
                duration_ms: 2000,
            },
        ];
        let playlist = store.create_playlist_from_items("Saved queue", &items).unwrap();
        assert_eq!(playlist.items.len(), 2);
        assert_eq!(playlist.items[0].title, "First title");
        assert_eq!(playlist.items[1].position, 1);

        let exported = root.join("queue.m3u8");
        let result = store
            .export_items(&items, &exported, false, true)
            .unwrap();
        assert_eq!(result.count, 2);
        let body = std::fs::read_to_string(&exported).unwrap();
        assert!(body.contains("#EXTINF:-1,First title\n"));
        assert!(body.contains(&second.to_string_lossy().to_string()));
        let _ = std::fs::remove_dir_all(root);
    }
}
