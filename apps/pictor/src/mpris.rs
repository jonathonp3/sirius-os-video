//! MPRIS integration for Pictor's in-process player.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use mpris_server::{Metadata, PlaybackStatus, Player, Time};

#[derive(Debug, Clone)]
pub struct MprisSnapshot {
    pub state: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: f64,
    pub rate: f64,
    pub can_next: bool,
    pub can_previous: bool,
}

impl Default for MprisSnapshot {
    fn default() -> Self {
        Self {
            state: String::new(),
            title: String::new(),
            artist: None,
            album: None,
            position_ms: 0,
            duration_ms: 0,
            volume: 0.8,
            rate: 1.0,
            can_next: false,
            can_previous: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    SeekBy(i64),
    SeekTo(i64),
    SetVolume(f64),
    SetRate(f64),
}

pub fn spawn(sender: Sender<Command>, snapshot: Arc<Mutex<MprisSnapshot>>) {
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(_) => return,
        };
        runtime.block_on(async move {
            let player = match Player::builder("org.siriusos.Pictor")
                .identity("Pictor")
                .desktop_entry("org.siriusos.Pictor")
                .can_quit(true)
                .can_control(true)
                .can_play(true)
                .can_pause(true)
                .can_go_next(true)
                .can_go_previous(true)
                .can_seek(true)
                .minimum_rate(0.25)
                .maximum_rate(4.0)
                .build()
                .await
            {
                Ok(player) => player,
                Err(_) => return,
            };

            player.connect_play({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Play);
                }
            });
            player.connect_pause({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Pause);
                }
            });
            player.connect_stop({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Stop);
                }
            });
            player.connect_play_pause({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Toggle);
                }
            });
            player.connect_next({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Next);
                }
            });
            player.connect_previous({
                let send = sender.clone();
                move |_| {
                    let _ = send.send(Command::Previous);
                }
            });
            player.connect_seek({
                let send = sender.clone();
                move |_, offset| {
                    let _ = send.send(Command::SeekBy(offset.as_micros() / 1000));
                }
            });
            player.connect_set_position({
                let send = sender.clone();
                move |_, _, position| {
                    let _ = send.send(Command::SeekTo(position.as_micros() / 1000));
                }
            });
            player.connect_set_volume({
                let send = sender.clone();
                move |_, volume| {
                    let _ = send.send(Command::SetVolume(volume));
                }
            });
            player.connect_set_rate({
                let send = sender.clone();
                move |_, rate| {
                    let _ = send.send(Command::SetRate(rate));
                }
            });

            let update_player = &player;
            let update = async move {
                let mut last_metadata: Option<(String, Option<String>, Option<String>, i64)> = None;
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    let snapshot = match snapshot.lock() {
                        Ok(snapshot) => snapshot.clone(),
                        Err(_) => continue,
                    };
                    let status = match snapshot.state.as_str() {
                        "playing" => PlaybackStatus::Playing,
                        "paused" => PlaybackStatus::Paused,
                        _ => PlaybackStatus::Stopped,
                    };
                    let _ = update_player.set_playback_status(status).await;
                    let identity = (
                        snapshot.title.clone(),
                        snapshot.artist.clone(),
                        snapshot.album.clone(),
                        snapshot.duration_ms,
                    );
                    if last_metadata.as_ref() != Some(&identity) {
                        last_metadata = Some(identity);
                        let title = if snapshot.title.is_empty() {
                            "Nothing playing".to_string()
                        } else {
                            snapshot.title.clone()
                        };
                        let mut builder = Metadata::builder()
                            .title(title)
                            .length(Time::from_millis(snapshot.duration_ms));
                        if let Some(artist) = &snapshot.artist {
                            builder = builder.artist([artist.clone()]);
                        }
                        if let Some(album) = &snapshot.album {
                            builder = builder.album(album.clone());
                        }
                        let _ = update_player.set_metadata(builder.build()).await;
                    }
                    update_player.set_position(Time::from_millis(snapshot.position_ms));
                    let _ = update_player.set_volume(snapshot.volume).await;
                    let _ = update_player.set_rate(snapshot.rate).await;
                    let _ = update_player.set_can_go_next(snapshot.can_next).await;
                    let _ = update_player
                        .set_can_go_previous(snapshot.can_previous)
                        .await;
                }
            };
            tokio::join!(player.run(), update);
        });
    });
}
