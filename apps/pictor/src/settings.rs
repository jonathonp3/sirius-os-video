//! Pictor settings and desktop-integration controls.

use super::*;
use gtk::glib;
use std::process::Command as ProcessCommand;
use std::sync::mpsc::TryRecvError;

const VIDEO_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/x-matroska",
    "video/webm",
    "video/ogg",
    "video/x-msvideo",
    "video/mpeg",
    "video/quicktime",
    "video/mp2t",
    "video/x-m4v",
];

pub fn open(ui: &Rc<Ui>, app: &adw::Application) {
    let window = adw::Window::builder()
        .title("Pictor Settings")
        .transient_for(&ui.window)
        .modal(true)
        .default_width(560)
        .default_height(720)
        .build();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Settings", "")));
    let page = adw::PreferencesPage::new();

    let playback_group = adw::PreferencesGroup::new();
    playback_group.set_title("Playback");
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_size_request(190, -1);
    volume.set_valign(gtk::Align::Center);
    let current_volume = ui.player.borrow().volume();
    volume.set_value(current_volume);
    let volume_row = adw::ActionRow::new();
    volume_row.set_title("Volume");
    volume_row.set_subtitle(&format!("{}%", (current_volume * 100.0).round()));
    volume_row.add_suffix(&volume);
    playback_group.add(&volume_row);
    {
        let u = ui.clone();
        let row = volume_row.clone();
        let main_volume = ui.volume.clone();
        volume.connect_value_changed(move |scale| {
            let value = scale.value();
            row.set_subtitle(&format!("{}%", (value * 100.0).round()));
            u.player.borrow().set_volume(value);
            main_volume.set_value(value);
            set_setting(&u.client, "volume", value.to_string());
        });
    }

    let devices = ui.player.borrow().devices().unwrap_or_default();
    let names: Vec<String> = if devices.is_empty() {
        vec!["No output devices".into()]
    } else {
        devices.iter().map(|device| device.name.clone()).collect()
    };
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let device = gtk::DropDown::from_strings(&refs);
    device.set_selected(ui.device.selected());
    device.set_sensitive(!devices.is_empty());
    let device_row = adw::ActionRow::new();
    device_row.set_title("Output device");
    device_row.add_suffix(&device);
    playback_group.add(&device_row);
    {
        let u = ui.clone();
        let main_device = ui.device.clone();
        let names = names.clone();
        device.connect_selected_notify(move |drop| {
            let index = drop.selected() as i64;
            let _ = u.player.borrow().set_device(index);
            main_device.set_selected(index as u32);
            if let Some(name) = names.get(index as usize) {
                set_setting(&u.client, "output_device", name.clone());
            }
        });
    }

    let resume = adw::SwitchRow::new();
    resume.set_title("Resume playback from the last position");
    resume.set_active(ui.resume_enabled.get());
    playback_group.add(&resume);
    {
        let u = ui.clone();
        resume.connect_active_notify(move |row| {
            let enabled = row.is_active();
            u.resume_enabled.set(enabled);
            set_setting(
                &u.client,
                "resume_enabled",
                if enabled { "1" } else { "0" },
            );
        });
    }

    let decode = gtk::DropDown::from_strings(&["Auto", "Prefer hardware", "Software only"]);
    decode.set_selected(ui.decode_mode.get().index());
    let decode_row = adw::ActionRow::new();
    decode_row.set_title("Video decoding");
    decode_row.set_subtitle(
        "Auto lets GStreamer choose its preferred decoder and fall back to software when needed. Prefer hardware raises hardware decoders; Software only forces CPU decoding. Switching reopens the current file at the same position.",
    );
    decode_row.add_suffix(&decode);
    playback_group.add(&decode_row);
    {
        let u = ui.clone();
        decode.connect_selected_notify(move |drop| {
            let mode = DecodeMode::from_index(drop.selected());
            if mode == u.decode_mode.get() {
                return;
            }
            u.decode_mode.set(mode);
            set_setting(&u.client, "decode_mode", mode.setting_value());
            apply_decode_mode(mode);
            if let Err(error) = u.player.borrow_mut().reload_for_decode_mode() {
                eprintln!("decode reload failed: {error}");
            }
        });
    }
    page.add(&playback_group);

    let album_art_group = adw::PreferencesGroup::new();
    album_art_group.set_title("Album art");
    album_art_group.set_description(Some(
        "When no embedded or folder cover exists, Pictor looks up album art online and caches the image locally. Only album art is downloaded; audio tags are not changed automatically.",
    ));
    let download_art = adw::SwitchRow::new();
    download_art.set_title("Download missing album art");
    download_art.set_active(ui.download_album_art.get());
    album_art_group.add(&download_art);
    {
        let u = ui.clone();
        download_art.connect_active_notify(move |row| {
            let enabled = row.is_active();
            u.download_album_art.set(enabled);
            set_setting(
                &u.client,
                "download_album_art",
                if enabled { "1" } else { "0" },
            );
            if enabled {
                refresh_current_album_art(&u);
            }
        });
    }
    page.add(&album_art_group);

    let subtitles_group = adw::PreferencesGroup::new();
    subtitles_group.set_title("Subtitles");
    subtitles_group.set_description(Some(
        "A same-name .srt, .vtt, .ass or .ssa file next to the video is loaded automatically.",
    ));
    let auto_load_subtitles = adw::SwitchRow::new();
    auto_load_subtitles.set_title("Load matching subtitle files");
    auto_load_subtitles.set_active(ui.auto_load_subtitles.get());
    subtitles_group.add(&auto_load_subtitles);
    {
        let u = ui.clone();
        auto_load_subtitles.connect_active_notify(move |row| {
            let enabled = row.is_active();
            u.auto_load_subtitles.set(enabled);
            set_setting(
                &u.client,
                "auto_load_subtitles",
                if enabled { "1" } else { "0" },
            );
        });
    }
    let subtitle_style = ui.player.borrow().subtitle_style();
    let font_size =
        gtk::DropDown::from_strings(&["Default", "Small", "Medium", "Large", "Extra large"]);
    const SUBTITLE_FONT_SIZES: [i32; 5] = [0, 18, 24, 30, 36];
    let font_size_index = SUBTITLE_FONT_SIZES
        .iter()
        .position(|size| *size == subtitle_style.font_size)
        .unwrap_or(0) as u32;
    font_size.set_selected(font_size_index);
    let font_size_row = adw::ActionRow::new();
    font_size_row.set_title("Subtitle font size");
    font_size_row.add_suffix(&font_size);
    subtitles_group.add(&font_size_row);
    {
        let u = ui.clone();
        font_size.connect_selected_notify(move |drop| {
            let Some(size) = SUBTITLE_FONT_SIZES.get(drop.selected() as usize) else {
                return;
            };
            let mut style = u.player.borrow().subtitle_style();
            if style.font_size == *size {
                return;
            }
            style.font_size = *size;
            u.player.borrow_mut().set_subtitle_style(style);
            set_setting(&u.client, "subtitle_font_size", size.to_string());
        });
    }
    let outline = adw::SwitchRow::new();
    outline.set_title("Subtitle outline");
    outline.set_active(subtitle_style.outline);
    subtitles_group.add(&outline);
    {
        let u = ui.clone();
        outline.connect_active_notify(move |row| {
            let mut style = u.player.borrow().subtitle_style();
            style.outline = row.is_active();
            u.player.borrow_mut().set_subtitle_style(style);
            set_setting(
                &u.client,
                "subtitle_outline",
                if style.outline { "1" } else { "0" },
            );
        });
    }
    let background = adw::SwitchRow::new();
    background.set_title("Subtitle background");
    background.set_active(subtitle_style.background);
    subtitles_group.add(&background);
    {
        let u = ui.clone();
        background.connect_active_notify(move |row| {
            let mut style = u.player.borrow().subtitle_style();
            style.background = row.is_active();
            u.player.borrow_mut().set_subtitle_style(style);
            set_setting(
                &u.client,
                "subtitle_background",
                if style.background { "1" } else { "0" },
            );
        });
    }
    page.add(&subtitles_group);

    let window_group = adw::PreferencesGroup::new();
    window_group.set_title("Window");
    let remember = adw::SwitchRow::new();
    remember.set_title("Remember window size");
    remember.set_active(ui.remember_window.get());
    window_group.add(&remember);
    {
        let u = ui.clone();
        remember.connect_active_notify(move |row| {
            let enabled = row.is_active();
            u.remember_window.set(enabled);
            set_setting(
                &u.client,
                "remember_window",
                if enabled { "1" } else { "0" },
            );
        });
    }
    let reset_size = gtk::Button::with_label("Reset");
    let reset_size_row = adw::ActionRow::new();
    reset_size_row.set_title("Reset window size");
    reset_size_row.set_subtitle("The saved size is 1180×760.");
    reset_size_row.add_suffix(&reset_size);
    window_group.add(&reset_size_row);
    {
        let row = reset_size_row.clone();
        reset_size.connect_clicked(move |_| {
            save_window_size(1180, 760);
            row.set_subtitle("Saved window size reset to 1180×760 for the next launch.");
        });
    }
    page.add(&window_group);

    let desktop_group = adw::PreferencesGroup::new();
    desktop_group.set_title("Desktop");
    desktop_group.set_description(Some(if ui.tray_ready {
        "Tray icon active. Closing the window while music is playing keeps it running in the tray. Other windows quit unless Close window to tray is enabled."
    } else {
        "Tray unavailable; closing the window quits Pictor."
    }));
    let close_to_tray = adw::SwitchRow::new();
    close_to_tray.set_title("Close window to tray");
    close_to_tray.set_active(ui.close_to_tray.get());
    close_to_tray.set_sensitive(ui.tray_ready);
    desktop_group.add(&close_to_tray);
    {
        let u = ui.clone();
        close_to_tray.connect_active_notify(move |row| {
            let enabled = row.is_active();
            u.close_to_tray.set(enabled);
            set_setting(&u.client, "close_to_tray", if enabled { "1" } else { "0" });
        });
    }
    let default_player = gtk::Button::with_label("Set as Default");
    let default_player_row = adw::ActionRow::new();
    default_player_row.set_title("Default video player");
    default_player_row.set_subtitle("Open With is provided by the installed desktop entry.");
    default_player_row.add_suffix(&default_player);
    desktop_group.add(&default_player_row);
    {
        let row = default_player_row.clone();
        default_player.connect_clicked(move |_| set_default_player(&row));
    }
    page.add(&desktop_group);

    let updates_group = adw::PreferencesGroup::new();
    updates_group.set_title("Updates");
    updates_group.set_description(Some(
        "Gearlever updates Pictor. A running window keeps using the old version until you restart it.",
    ));
    let version_row = adw::ActionRow::new();
    version_row.set_title("Installed version");
    version_row.set_subtitle(&format!(
        "Running Pictor {}",
        env!("CARGO_PKG_VERSION")
    ));
    updates_group.add(&version_row);
    let check_updates = gtk::Button::with_label("Check");
    let check_updates_row = adw::ActionRow::new();
    check_updates_row.set_title("Check for updates");
    check_updates_row.set_subtitle("Look for a newer Pictor release.");
    check_updates_row.add_suffix(&check_updates);
    updates_group.add(&check_updates_row);
    {
        let row = check_updates_row.clone();
        check_updates.connect_clicked(move |_| check_for_updates(&row));
    }
    let restart = gtk::Button::with_label(if std::env::var_os("APPIMAGE").is_some() {
        "Restart Pictor"
    } else {
        "Quit Pictor"
    });
    let restart_row = adw::ActionRow::new();
    restart_row.set_title("Restart");
    restart_row.set_subtitle("Restart to apply updates.");
    restart_row.add_suffix(&restart);
    updates_group.add(&restart_row);
    {
        let u = ui.clone();
        let a = app.clone();
        restart.connect_clicked(move |_| restart_pictor(&u, &a));
    }
    page.add(&updates_group);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page));
    window.set_content(Some(&toolbar));
    window.present();
}

fn desktop_entry_available(desktop_id: &str) -> bool {
    gtk::glib::user_data_dir()
        .join("applications")
        .join(desktop_id)
        .exists()
        || std::path::Path::new("/usr/share/applications")
            .join(desktop_id)
            .exists()
}

fn pictor_desktop_id() -> Option<String> {
    for desktop_id in ["org.siriusos.Pictor.desktop", "pictor.desktop"] {
        if desktop_entry_available(desktop_id) {
            return Some(desktop_id.to_string());
        }
    }
    None
}

fn set_mime_default(mime: &str, desktop_id: &str) -> Result<(), String> {
    if let Ok(output) = std::process::Command::new("gio")
        .args(["mime", mime, desktop_id])
        .output()
    {
        if output.status.success() {
            return Ok(());
        }
    }
    match std::process::Command::new("xdg-mime")
        .args(["default", desktop_id, mime])
        .output()
    {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if message.is_empty() {
                format!("could not set {mime}")
            } else {
                message
            })
        }
        Err(error) => Err(format!("could not run xdg-mime: {error}")),
    }
}

fn set_default_player(status: &adw::ActionRow) {
    let Some(desktop_id) = pictor_desktop_id() else {
        status.set_subtitle(
            "No installed Pictor desktop entry found; integrate Pictor with Gearlever first.",
        );
        return;
    };
    let mut failed = 0;
    for mime in VIDEO_MIME_TYPES {
        if set_mime_default(mime, &desktop_id).is_err() {
            failed += 1;
        }
    }
    if failed == 0 {
        status.set_subtitle("Pictor is now the default player for common video formats.");
    } else {
        status.set_subtitle(&format!(
            "Could not set {failed} of {} video associations. Check the install and try again.",
            VIDEO_MIME_TYPES.len()
        ));
    }
}

fn check_for_updates(status: &adw::ActionRow) {
    status.set_subtitle("Checking for updates…");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = std::process::Command::new("curl")
            .args([
                "-fsSL",
                "--max-time",
                "8",
                "-H",
                "User-Agent: Pictor-Update-Check",
                "https://api.github.com/repos/jonathonp3/sirius-os-video/releases/tags/latest",
            ])
            .output()
            .ok()
            .and_then(|output| {
                if !output.status.success() {
                    return None;
                }
                let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
                let assets = value.get("assets")?.as_array()?;
                assets.iter().find_map(|asset| {
                    let name = asset.get("name")?.as_str()?;
                    name.strip_prefix("Pictor-")
                        .and_then(|name| name.strip_suffix(".AppImage"))
                        .map(str::to_string)
                })
            });
        let _ = sender.send(result);
    });
    let status = status.clone();
    glib::timeout_add_local(
        std::time::Duration::from_millis(150),
        move || match receiver.try_recv() {
            Ok(Some(latest)) => {
                let current = env!("CARGO_PKG_VERSION");
                if version_newer(&latest, current) {
                    status.set_subtitle(&format!(
                        "Pictor {latest} is available. Update through Gearlever, then restart Pictor."
                    ));
                } else {
                    status.set_subtitle(&format!("Pictor is up to date ({current})."));
                }
                glib::ControlFlow::Break
            }
            Ok(None) => {
                status.set_subtitle(
                    "Could not check for updates. Open the releases page in your browser.",
                );
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => {
                status.set_subtitle("Update check stopped unexpectedly.");
                glib::ControlFlow::Break
            }
        },
    );
}

fn version_newer(latest: &str, current: &str) -> bool {
    let parse = |version: &str| -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    parse(latest) > parse(current)
}

fn restart_pictor(ui: &Rc<Ui>, app: &adw::Application) {
    save_resume(ui);
    let _: Result<OkResult, _> = ui.client.call("system.shutdown", &EmptyParams {});
    if let Some(image) = std::env::var_os("APPIMAGE") {
        let _ = ProcessCommand::new("sh")
            .args(["-c", "sleep 1; exec \"$1\"", "sh"])
            .arg(image)
            .spawn();
    }
    app.quit();
}
