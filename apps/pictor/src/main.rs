use gtk4 as gtk;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use glib::ControlFlow;
use gstreamer as gst;
use gstreamer::prelude::*;
use gtk::prelude::*;
use libadwaita as adw;
use sirius_video_client::Client;
use sirius_video_protocol::*;

struct Ui {
    client: Client,
    window: adw::ApplicationWindow,
    video: gtk::Picture,
    header_title: gtk::Label,
    play_button: gtk::Button,
    progress: gtk::Scale,
    time: gtk::Label,
    volume: gtk::Scale,
    audio: gtk::ComboBoxText,
    subtitle: gtk::ComboBoxText,
    info: gtk::Label,
    playlist: gtk::ListBox,
    status: gtk::Label,
    inhibit: Rc<RefCell<bool>>,
}

fn main() -> glib::ExitCode {
    gst::init().expect("GStreamer initialization failed");
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("pictor {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let app = adw::Application::builder()
        .application_id("org.siriusos.Pictor")
        .build();
    app.connect_activate(build_ui);
    app.run()
}

fn build_ui(app: &adw::Application) {
    let client = match Client::connect_default() {
        Ok(client) => client,
        Err(error) => {
            show_error(&format!(
                "Cannot connect to the sirius-video daemon.\n\n{error}"
            ));
            return;
        }
    };

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Pictor")
        .default_width(1180)
        .default_height(760)
        .build();

    let header_bar = adw::HeaderBar::new();
    let header_title = gtk::Label::new(Some("Nothing playing"));
    header_title.add_css_class("title");
    header_bar.set_title_widget(Some(&header_title));
    let open_files = gtk::Button::with_label("Open files");
    let open_folder = gtk::Button::with_label("Open folder");
    let stop = gtk::Button::with_label("Stop");
    header_bar.pack_start(&open_files);
    header_bar.pack_start(&open_folder);
    header_bar.pack_start(&stop);

    let video = gtk::Picture::new();
    video.set_content_fit(gtk::ContentFit::Contain);
    video.set_vexpand(true);
    video.set_hexpand(true);
    video.add_css_class("video-surface");
    video.set_can_shrink(true);

    // The video is decoded/played by the engine; this client pipeline only
    // receives the frame stream and paints it with a GTK4 sink.
    let sink = match gst::ElementFactory::make("gtk4paintablesink")
        .name("pictor-sink")
        .build()
    {
        Ok(sink) => sink,
        Err(error) => {
            show_error(&format!("Install gstreamer1-plugin-gtk4.\n\n{error}"));
            return;
        }
    };
    let source = match gst::ElementFactory::make("intervideosrc")
        .name("pictor-video")
        .build()
    {
        Ok(source) => source,
        Err(error) => {
            show_error(&format!(
                "The GStreamer inter video plugin is missing.\n\n{error}"
            ));
            return;
        }
    };
    let display_pipeline = gst::Pipeline::new();
    if let Err(error) = display_pipeline.add_many([&source, &sink]) {
        show_error(&format!("Could not build video display pipeline: {error}"));
        return;
    }
    if let Err(error) = source.link(&sink) {
        show_error(&format!("Could not link video display pipeline: {error}"));
        return;
    }
    let object = sink.property::<glib::Object>("paintable");
    if let Ok(paintable) = object.downcast::<gtk::gdk::Paintable>() {
        video.set_paintable(Some(&paintable));
    }
    if let Err(error) = display_pipeline.set_state(gst::State::Playing) {
        show_error(&format!("Could not start video display pipeline: {error}"));
        return;
    }

    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let play_button = gtk::Button::with_label("Play");
    let progress = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    progress.set_hexpand(true);
    progress.set_draw_value(false);
    let time = gtk::Label::new(Some("0:00 / 0:00"));
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_size_request(120, -1);
    volume.set_draw_value(false);
    volume.set_value(0.8);
    controls.append(&play_button);
    controls.append(&progress);
    controls.append(&time);
    controls.append(&gtk::Label::new(Some("Volume")));
    controls.append(&volume);

    let tracks = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let audio = gtk::ComboBoxText::new();
    let subtitle = gtk::ComboBoxText::new();
    tracks.append(&gtk::Label::new(Some("Audio")));
    tracks.append(&audio);
    tracks.append(&gtk::Label::new(Some("Subtitles")));
    tracks.append(&subtitle);
    let info = gtk::Label::new(Some("No media loaded"));
    info.set_xalign(0.0);
    info.set_wrap(true);
    info.add_css_class("dim-label");
    tracks.append(&info);

    let playlist = gtk::ListBox::new();
    playlist.set_selection_mode(gtk::SelectionMode::None);
    playlist.add_css_class("playlist");
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_vexpand(true);
    scrolled.set_child(Some(&playlist));
    let list_heading = gtk::Label::new(Some("Playlist"));
    list_heading.set_xalign(0.0);
    list_heading.add_css_class("heading");

    let status = gtk::Label::new(Some(""));
    status.set_xalign(0.0);
    status.add_css_class("dim-label");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(10);
    content.set_margin_bottom(10);
    content.set_margin_start(10);
    content.set_margin_end(10);
    content.append(&video);
    content.append(&controls);
    content.append(&tracks);
    content.append(&list_heading);
    content.append(&scrolled);
    content.append(&status);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header_bar);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));

    let ui = Rc::new(Ui {
        client,
        window: window.clone(),
        video,
        header_title,
        play_button: play_button.clone(),
        progress: progress.clone(),
        time,
        volume,
        audio,
        subtitle,
        info,
        playlist,
        status,
        inhibit: Rc::new(RefCell::new(false)),
    });

    wire_open(&ui, &open_files, &open_folder);
    wire_transport(&ui, &play_button, &stop, &progress);
    wire_tracks(&ui);
    let poll_ui = ui.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        poll(&poll_ui);
        ControlFlow::Continue
    });
    window.present();
}

fn wire_open(ui: &Rc<Ui>, open_files: &gtk::Button, open_folder: &gtk::Button) {
    let u = ui.clone();
    open_files.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Open media files");
        dialog.set_modal(true);
        let parent = u.window.clone();
        let ui = u.clone();
        dialog.open_multiple(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            if let Ok(model) = result {
                for index in 0..model.n_items() {
                    if let Some(file) = model
                        .item(index)
                        .and_then(|item| item.downcast::<gtk::gio::File>().ok())
                    {
                        if let Some(path) = file.path() {
                            ui.playlist.append(&track_row(&ui, &path));
                            if index == 0 {
                                open_file(&ui, &path);
                            }
                        }
                    }
                }
            }
        });
    });
    let u = ui.clone();
    open_folder.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Open folder");
        dialog.set_modal(true);
        let parent = u.window.clone();
        let ui = u.clone();
        dialog.select_folder(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            let Some(folder) = file.path() else { return };
            let Ok(entries) = std::fs::read_dir(folder) else {
                return;
            };
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_file() && is_media(path))
                .collect();
            paths.sort();
            let first = paths.first().cloned();
            for path in paths {
                ui.playlist.append(&track_row(&ui, &path));
            }
            if let Some(path) = first {
                open_file(&ui, &path);
            }
        });
    });
}

fn wire_transport(
    ui: &Rc<Ui>,
    play_button: &gtk::Button,
    stop: &gtk::Button,
    progress: &gtk::Scale,
) {
    let u = ui.clone();
    play_button.connect_clicked(move |_| {
        let state = u
            .client
            .call::<PlayerState>("player.state", &EmptyParams {})
            .ok();
        let method = if state.as_ref().is_some_and(|state| state.state == "playing") {
            "player.pause"
        } else {
            "player.play"
        };
        let _ = u.client.call::<OkResult>(method, &EmptyParams {});
    });
    let u = ui.clone();
    stop.connect_clicked(move |_| {
        let _ = u.client.call::<OkResult>("player.stop", &EmptyParams {});
        u.header_title.set_text("Nothing playing");
        u.video.set_paintable(None::<&gtk::gdk::Paintable>);
    });
    let u = ui.clone();
    progress.connect_change_value(move |_, _, value| {
        let _ = u.client.call::<OkResult>(
            "player.seek",
            &SeekParams {
                position_ms: value as i64,
            },
        );
        glib::Propagation::Proceed
    });
    let u = ui.clone();
    ui.volume.connect_value_changed(move |scale| {
        let _ = u.client.call::<OkResult>(
            "player.volume",
            &VolumeParams {
                volume: scale.value(),
            },
        );
    });
}

fn wire_tracks(ui: &Rc<Ui>) {
    let u = ui.clone();
    ui.audio.connect_changed(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        if let Some(index) = combo.active() {
            let _ = u.client.call::<OkResult>(
                "player.select_audio",
                &SelectTrackParams {
                    index: index as i64,
                },
            );
        }
    });
    let u = ui.clone();
    ui.subtitle.connect_changed(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        if let Some(index) = combo.active() {
            let _ = u.client.call::<OkResult>(
                "player.select_subtitle",
                &SelectTrackParams {
                    index: index as i64 - 1,
                },
            );
        }
    });
}

fn track_row(ui: &Rc<Ui>, path: &std::path::Path) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let label = gtk::Label::new(Some(
        &path.file_name().unwrap_or_default().to_string_lossy(),
    ));
    label.set_xalign(0.0);
    row.set_child(Some(&label));
    let path = path.to_path_buf();
    let ui = ui.clone();
    let click = gtk::GestureClick::new();
    click.connect_released(move |_, _, _, _| {
        open_file(&ui, &path);
    });
    row.add_controller(click);
    row
}

fn open_file(ui: &Rc<Ui>, path: &std::path::Path) {
    let Ok(uri) = gst::glib::filename_to_uri(path, None) else {
        ui.status.set_text("Invalid file path");
        return;
    };
    let ui = ui.clone();
    if let Err(error) = ui.client.call::<OkResult>(
        "player.open",
        &OpenParams {
            uri: uri.to_string(),
        },
    ) {
        ui.status.set_text(&format!("Open failed: {error}"));
        return;
    }
    let _ = ui.client.call::<OkResult>("player.play", &EmptyParams {});
    ui.header_title.set_text(
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_ref(),
    );
    if let Ok(info) = ui.client.call::<MediaInfo>(
        "media.info",
        &MediaInfoParams {
            uri: uri.to_string(),
        },
    ) {
        let video = match (info.width, info.height) {
            (Some(width), Some(height)) => format!("{width}×{height}"),
            _ => "audio only".into(),
        };
        ui.info.set_text(&format!(
            "{}  |  video: {}  |  audio: {} {} Hz / {} ch  |  {}",
            video,
            info.video_codec.as_deref().unwrap_or("—"),
            info.audio_codec.as_deref().unwrap_or("—"),
            info.sample_rate
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".into()),
            info.audio_channels
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".into()),
            format_time(info.duration_ms),
        ));
    }
}

fn poll(ui: &Rc<Ui>) {
    let Ok(state) = ui
        .client
        .call::<PlayerState>("player.state", &EmptyParams {})
    else {
        return;
    };
    ui.play_button.set_label(if state.state == "playing" {
        "Pause"
    } else {
        "Play"
    });
    ui.progress.set_range(0.0, state.duration_ms.max(1) as f64);
    if !ui.progress.has_focus() {
        ui.progress.set_value(state.position_ms as f64);
    }
    ui.time.set_text(&format!(
        "{} / {}",
        format_time(state.position_ms),
        format_time(state.duration_ms)
    ));
    *ui.inhibit.borrow_mut() = true;
    if ui.audio.active().map(|index| index as usize) != Some(state.current_audio.max(0) as usize)
        || ui.audio.active().is_none()
    {
        ui.audio.remove_all();
        for track in &state.audio_tracks {
            ui.audio.append_text(&track.label);
        }
        if !state.audio_tracks.is_empty() {
            ui.audio.set_active(Some(state.current_audio.max(0) as u32));
        }
    }
    if ui.subtitle.active().map(|index| index as usize)
        != Some(state.current_subtitle.max(0) as usize)
        || ui.subtitle.active().is_none()
    {
        ui.subtitle.remove_all();
        ui.subtitle.append_text("Off");
        for track in &state.subtitle_tracks {
            ui.subtitle.append_text(&track.label);
        }
        ui.subtitle.set_active(Some(if state.current_subtitle < 0 {
            0
        } else {
            state.current_subtitle as u32 + 1
        }));
    }
    *ui.inhibit.borrow_mut() = false;
    if state.state != "playing" && state.state != "paused" && state.uri.is_none() {
        ui.status.set_text("Open a media file to begin");
    }
}

fn format_time(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn is_media(path: &std::path::Path) -> bool {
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
            | "ogg"
            | "opus"
            | "wav"
    )
}

fn show_error(message: &str) {
    let window = gtk::Window::builder()
        .title("Pictor")
        .default_width(520)
        .build();
    let label = gtk::Label::new(Some(message));
    label.set_wrap(true);
    label.set_margin_top(24);
    label.set_margin_bottom(24);
    label.set_margin_start(24);
    label.set_margin_end(24);
    window.set_child(Some(&label));
    window.present();
}
