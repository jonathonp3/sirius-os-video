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
    let window = gtk::Window::builder()
        .title("Pictor Settings")
        .transient_for(&ui.window)
        .modal(true)
        .default_width(500)
        .default_height(650)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(20);
    content.set_margin_end(20);

    content.append(&section("PLAYBACK"));
    let volume_label = gtk::Label::new(None);
    volume_label.set_xalign(0.0);
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_hexpand(true);
    let current_volume = ui.player.borrow().volume();
    volume.set_value(current_volume);
    volume_label.set_text(&format!("Volume · {}%", (current_volume * 100.0).round()));
    content.append(&volume_label);
    content.append(&volume);
    {
        let u = ui.clone();
        let label = volume_label.clone();
        let main_volume = ui.volume.clone();
        volume.connect_value_changed(move |scale| {
            let value = scale.value();
            label.set_text(&format!("Volume · {}%", (value * 100.0).round()));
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
    let device_label = gtk::Label::new(Some("Output device"));
    device_label.set_xalign(0.0);
    content.append(&device_label);
    content.append(&device);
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

    let resume = gtk::Switch::new();
    resume.set_active(ui.resume_enabled.get());
    resume.set_halign(gtk::Align::End);
    let resume_row = row("Resume playback from the last position", &resume);
    content.append(&resume_row);
    {
        let u = ui.clone();
        resume.connect_active_notify(move |switch| {
            let enabled = switch.is_active();
            u.resume_enabled.set(enabled);
            set_setting(&u.client, "resume_enabled", if enabled { "1" } else { "0" });
        });
    }

    let decode_label = gtk::Label::new(Some("Video decoding"));
    decode_label.set_xalign(0.0);
    let decode = gtk::DropDown::from_strings(&["Auto", "Prefer hardware", "Software only"]);
    decode.set_selected(ui.decode_mode.get().index());
    content.append(&decode_label);
    content.append(&decode);
    let decode_note = gtk::Label::new(Some(
        "Auto lets GStreamer choose its preferred decoder and fall back to software when needed. Prefer hardware raises hardware decoders; Software only forces CPU decoding. Switching reopens the current file at the same position.",
    ));
    decode_note.set_xalign(0.0);
    decode_note.set_wrap(true);
    decode_note.add_css_class("dim-label");
    content.append(&decode_note);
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

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&section("ALBUM ART"));
    let download_art = gtk::Switch::new();
    download_art.set_active(ui.download_album_art.get());
    download_art.set_halign(gtk::Align::End);
    content.append(&row("Download missing album art", &download_art));
    let art_note = gtk::Label::new(Some(
        "When no embedded or folder cover exists, Pictor looks up album art online and caches the image locally. Only album art is downloaded; audio tags are not changed automatically.",
    ));
    art_note.set_xalign(0.0);
    art_note.set_wrap(true);
    art_note.add_css_class("dim-label");
    content.append(&art_note);
    {
        let u = ui.clone();
        download_art.connect_active_notify(move |switch| {
            let enabled = switch.is_active();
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

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&section("SUBTITLES"));
    let auto_load_subtitles = gtk::Switch::new();
    auto_load_subtitles.set_active(ui.auto_load_subtitles.get());
    auto_load_subtitles.set_halign(gtk::Align::End);
    content.append(&row("Load matching subtitle files", &auto_load_subtitles));
    let subtitle_note = gtk::Label::new(Some(
        "A same-name .srt, .vtt, .ass or .ssa file next to the video is loaded automatically.",
    ));
    subtitle_note.set_xalign(0.0);
    subtitle_note.set_wrap(true);
    subtitle_note.add_css_class("dim-label");
    content.append(&subtitle_note);
    {
        let u = ui.clone();
        auto_load_subtitles.connect_active_notify(move |switch| {
            let enabled = switch.is_active();
            u.auto_load_subtitles.set(enabled);
            set_setting(
                &u.client,
                "auto_load_subtitles",
                if enabled { "1" } else { "0" },
            );
        });
    }
    let subtitle_style = ui.player.borrow().subtitle_style();
    let font_size_label = gtk::Label::new(Some("Subtitle font size"));
    font_size_label.set_xalign(0.0);
    let font_size =
        gtk::DropDown::from_strings(&["Default", "Small", "Medium", "Large", "Extra large"]);
    const SUBTITLE_FONT_SIZES: [i32; 5] = [0, 18, 24, 30, 36];
    let font_size_index = SUBTITLE_FONT_SIZES
        .iter()
        .position(|size| *size == subtitle_style.font_size)
        .unwrap_or(0) as u32;
    font_size.set_selected(font_size_index);
    content.append(&font_size_label);
    content.append(&font_size);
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
    let outline = gtk::Switch::new();
    outline.set_active(subtitle_style.outline);
    outline.set_halign(gtk::Align::End);
    content.append(&row("Subtitle outline", &outline));
    {
        let u = ui.clone();
        outline.connect_active_notify(move |switch| {
            let mut style = u.player.borrow().subtitle_style();
            style.outline = switch.is_active();
            u.player.borrow_mut().set_subtitle_style(style);
            set_setting(
                &u.client,
                "subtitle_outline",
                if style.outline { "1" } else { "0" },
            );
        });
    }
    let background = gtk::Switch::new();
    background.set_active(subtitle_style.background);
    background.set_halign(gtk::Align::End);
    content.append(&row("Subtitle background", &background));
    {
        let u = ui.clone();
        background.connect_active_notify(move |switch| {
            let mut style = u.player.borrow().subtitle_style();
            style.background = switch.is_active();
            u.player.borrow_mut().set_subtitle_style(style);
            set_setting(
                &u.client,
                "subtitle_background",
                if style.background { "1" } else { "0" },
            );
        });
    }

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&section("WINDOW"));
    let remember = gtk::Switch::new();
    remember.set_active(ui.remember_window.get());
    remember.set_halign(gtk::Align::End);
    content.append(&row("Remember window size", &remember));
    {
        let u = ui.clone();
        remember.connect_active_notify(move |switch| {
            let enabled = switch.is_active();
            u.remember_window.set(enabled);
            set_setting(
                &u.client,
                "remember_window",
                if enabled { "1" } else { "0" },
            );
        });
    }
    let reset_size = gtk::Button::with_label("Reset window size");
    let reset_label = gtk::Label::new(Some("The saved size is 1180×760."));
    reset_label.set_xalign(0.0);
    reset_label.add_css_class("dim-label");
    {
        let label = reset_label.clone();
        reset_size.connect_clicked(move |_| {
            save_window_size(1180, 760);
            label.set_text("Saved window size reset to 1180×760 for the next launch.");
        });
    }
    content.append(&reset_size);
    content.append(&reset_label);

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&section("DESKTOP"));
    let integration = gtk::Label::new(Some(if ui.tray_ready {
        "Tray icon active. Closing the window while music is playing keeps it running in the tray. Other windows quit unless Close window to tray is enabled."
    } else {
        "Tray unavailable; closing the window quits Pictor."
    }));
    integration.set_xalign(0.0);
    integration.set_wrap(true);
    integration.add_css_class("dim-label");
    content.append(&integration);
    let close_to_tray = gtk::Switch::new();
    close_to_tray.set_active(ui.close_to_tray.get());
    close_to_tray.set_halign(gtk::Align::End);
    close_to_tray.set_sensitive(ui.tray_ready);
    content.append(&row("Close window to tray", &close_to_tray));
    {
        let u = ui.clone();
        close_to_tray.connect_active_notify(move |switch| {
            let enabled = switch.is_active();
            u.close_to_tray.set(enabled);
            set_setting(&u.client, "close_to_tray", if enabled { "1" } else { "0" });
        });
    }
    let default_player = gtk::Button::with_label("Set as default video player");
    let desktop_status = gtk::Label::new(Some(
        "Open With is provided by the installed desktop entry.",
    ));
    desktop_status.set_xalign(0.0);
    desktop_status.set_wrap(true);
    desktop_status.add_css_class("dim-label");
    {
        let label = desktop_status.clone();
        default_player.connect_clicked(move |_| set_default_player(&label));
    }
    content.append(&default_player);
    content.append(&desktop_status);

    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&section("UPDATES"));
    let version = gtk::Label::new(Some(&format!(
        "Running Pictor {}",
        env!("CARGO_PKG_VERSION")
    )));
    version.set_xalign(0.0);
    content.append(&version);
    let update_note = gtk::Label::new(Some(
        "Gearlever updates Pictor. A running window keeps using the old version until you restart it.",
    ));
    update_note.set_xalign(0.0);
    update_note.set_wrap(true);
    update_note.add_css_class("dim-label");
    content.append(&update_note);
    let update_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let check_updates = gtk::Button::with_label("Check for updates");
    let restart = gtk::Button::with_label(if std::env::var_os("APPIMAGE").is_some() {
        "Restart Pictor"
    } else {
        "Quit Pictor"
    });
    update_buttons.append(&check_updates);
    update_buttons.append(&restart);
    let update_status = gtk::Label::new(None);
    update_status.set_xalign(0.0);
    update_status.set_wrap(true);
    {
        let label = update_status.clone();
        check_updates.connect_clicked(move |_| check_for_updates(&label));
    }
    {
        let u = ui.clone();
        let a = app.clone();
        restart.connect_clicked(move |_| restart_pictor(&u, &a));
    }
    content.append(&update_buttons);
    content.append(&update_status);

    let close = gtk::Button::with_label("Close");
    close.set_halign(gtk::Align::End);
    let close_window = window.clone();
    close.connect_clicked(move |_| close_window.close());
    content.append(&close);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&content));
    window.set_child(Some(&scroll));
    window.present();
}

fn section(title: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("section-title");
    label
}

fn row(label: &str, control: &gtk::Switch) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let title = gtk::Label::new(Some(label));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    row.append(&title);
    row.append(control);
    row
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

fn set_default_player(status: &gtk::Label) {
    let Some(desktop_id) = pictor_desktop_id() else {
        status.set_text(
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
        status.set_text("Pictor is now the default player for common video formats.");
    } else {
        status.set_text(&format!(
            "Could not set {failed} of {} video associations. Check the install and try again.",
            VIDEO_MIME_TYPES.len()
        ));
    }
}

fn check_for_updates(status: &gtk::Label) {
    status.set_text("Checking for updates…");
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
                    status.set_text(&format!(
                        "Pictor {latest} is available. Update through Gearlever, then restart Pictor."
                    ));
                } else {
                    status.set_text(&format!("Pictor is up to date ({current})."));
                }
                glib::ControlFlow::Break
            }
            Ok(None) => {
                status.set_text(
                    "Could not check for updates. Open the releases page in your browser.",
                );
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => {
                status.set_text("Update check stopped unexpectedly.");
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
