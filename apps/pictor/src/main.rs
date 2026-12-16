use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use glib::ControlFlow;
use gstreamer as gst;
use gstreamer::prelude::*;
use libadwaita as adw;
use sirius_video_client::Client;
use sirius_video_protocol::*;

struct Ui {
    client: Client,
    window: adw::ApplicationWindow,
    video: gtk::Picture,
    header_title: gtk::Label,
    play_button: gtk::Button,
    previous: gtk::Button,
    next: gtk::Button,
    queue: RefCell<Vec<PlaylistItem>>,
    queue_index: Cell<usize>,
    eos_handled: Cell<bool>,
    progress: gtk::Scale,
    time: gtk::Label,
    volume: gtk::Scale,
    audio: gtk::DropDown,
    subtitle: gtk::DropDown,
    device: gtk::DropDown,
    info: gtk::Label,
    playlist: gtk::ListBox,
    status: gtk::Label,
    display: RefCell<Option<gst::Pipeline>>,
    seek_source: RefCell<Option<glib::SourceId>>,
    seek_pending: RefCell<Option<i64>>,
    display_reconnecting: Cell<bool>,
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

    let (window_width, window_height) = load_window_size().unwrap_or((1180, 760));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Pictor")
        .default_width(window_width)
        .default_height(window_height)
        .build();
    window.set_size_request(900, 600);

    let shortcut_client = client.clone();
    let shortcut_window = window.clone();
    let shortcuts = gtk::EventControllerKey::new();
    shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
    shortcuts.connect_key_pressed(move |_, key, _, _| match key {
        gtk::gdk::Key::space => {
            let state = shortcut_client
                .call::<PlayerState>("player.state", &EmptyParams {})
                .ok();
            let method = if state.as_ref().is_some_and(|state| state.state == "playing") {
                "player.pause"
            } else {
                "player.play"
            };
            let _ = shortcut_client.call::<OkResult>(method, &EmptyParams {});
            glib::Propagation::Stop
        }
        gtk::gdk::Key::Left => {
            if let Ok(state) = shortcut_client.call::<PlayerState>("player.state", &EmptyParams {})
            {
                let _ = shortcut_client.call::<OkResult>(
                    "player.seek",
                    &SeekParams {
                        position_ms: (state.position_ms - 5000).max(0),
                    },
                );
            }
            glib::Propagation::Stop
        }
        gtk::gdk::Key::Right => {
            if let Ok(state) = shortcut_client.call::<PlayerState>("player.state", &EmptyParams {})
            {
                let target = if state.duration_ms > 0 {
                    (state.position_ms + 5000).min(state.duration_ms)
                } else {
                    state.position_ms + 5000
                };
                let _ = shortcut_client.call::<OkResult>(
                    "player.seek",
                    &SeekParams {
                        position_ms: target,
                    },
                );
            }
            glib::Propagation::Stop
        }
        gtk::gdk::Key::F11 => {
            if shortcut_window.is_fullscreen() {
                shortcut_window.unfullscreen();
            } else {
                shortcut_window.fullscreen();
            }
            glib::Propagation::Stop
        }
        gtk::gdk::Key::Escape => {
            if shortcut_window.is_fullscreen() {
                shortcut_window.unfullscreen();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
        _ => glib::Propagation::Proceed,
    });
    window.add_controller(shortcuts);
    let saved_size = Rc::new(RefCell::new(Some((window.width(), window.height()))));
    let size_window = window.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        if size_window.is_maximized() || size_window.is_fullscreen() {
            return ControlFlow::Continue;
        }
        let size = (size_window.width(), size_window.height());
        if size.0 >= 900 && size.1 >= 600 && *saved_size.borrow() != Some(size) {
            *saved_size.borrow_mut() = Some(size);
            save_window_size(size.0, size.1);
        }
        ControlFlow::Continue
    });

    let close_client = client.clone();
    window.connect_close_request(move |_| {
        let _: Result<OkResult, _> = close_client.call("system.shutdown", &EmptyParams {});
        glib::Propagation::Proceed
    });

    let header_bar = adw::HeaderBar::new();
    let header_title = gtk::Label::new(Some("Nothing playing"));
    header_title.add_css_class("title");
    header_bar.set_title_widget(Some(&header_title));
    let open_files = gtk::Button::with_label("Open files");
    let library_button = gtk::Button::with_label("Library");
    let stop = gtk::Button::with_label("Stop");
    let playlist_toggle = gtk::ToggleButton::with_label("Hide playlist");
    playlist_toggle.set_active(true);
    playlist_toggle.set_tooltip_text(Some("Show or hide the playlist"));
    let fullscreen = gtk::Button::with_label("Fullscreen");
    let about = gtk::Button::with_label("About");
    header_bar.pack_start(&open_files);
    header_bar.pack_start(&library_button);
    header_bar.pack_start(&stop);
    header_bar.pack_end(&about);
    header_bar.pack_end(&fullscreen);
    header_bar.pack_end(&playlist_toggle);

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
        .property("sync", false)
        .build()
    {
        Ok(sink) => sink,
        Err(error) => {
            show_error(&format!("Install gstreamer1-plugin-gtk4.\n\n{error}"));
            return;
        }
    };
    let frame_socket = frame_socket_path();
    let source = match gst::ElementFactory::make("shmsrc")
        .name("pictor-video")
        .property("socket-path", frame_socket.to_string_lossy().to_string())
        .property("is-live", true)
        .build()
    {
        Ok(source) => source,
        Err(error) => {
            show_error(&format!(
                "The GStreamer shared-memory plugin is missing.\n\n{error}"
            ));
            return;
        }
    };
    let depay = match gst::ElementFactory::make("gdpdepay").build() {
        Ok(depay) => depay,
        Err(error) => {
            show_error(&format!("The GStreamer GDP plugin is missing.\n\n{error}"));
            return;
        }
    };
    let queue = match gst::ElementFactory::make("queue").build() {
        Ok(queue) => queue,
        Err(error) => {
            show_error(&format!("Could not create display queue: {error}"));
            return;
        }
    };
    let display_pipeline = gst::Pipeline::new();
    if let Err(error) = display_pipeline.add_many([&source, &depay, &queue, &sink]) {
        show_error(&format!("Could not build video display pipeline: {error}"));
        return;
    }
    if let Err(error) = source
        .link(&depay)
        .and_then(|_| depay.link(&queue))
        .and_then(|_| queue.link(&sink))
    {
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
    let previous = gtk::Button::with_label("Previous");
    let play_button = gtk::Button::with_label("Play");
    let next = gtk::Button::with_label("Next");
    let progress = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    progress.set_hexpand(true);
    progress.set_draw_value(false);
    let time = gtk::Label::new(Some("0:00 / 0:00"));
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_size_request(120, -1);
    volume.set_draw_value(false);
    volume.set_value(0.8);
    controls.append(&previous);
    controls.append(&play_button);
    controls.append(&next);
    controls.append(&progress);
    controls.append(&time);
    controls.append(&gtk::Label::new(Some("Volume")));
    controls.append(&volume);

    let tracks = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let audio = gtk::DropDown::from_strings(&["Audio"]);
    let subtitle = gtk::DropDown::from_strings(&["Off"]);
    tracks.append(&gtk::Label::new(Some("Audio")));
    tracks.append(&audio);
    tracks.append(&gtk::Label::new(Some("Subtitles")));
    tracks.append(&subtitle);
    let device = gtk::DropDown::from_strings(&["System default"]);
    tracks.append(&gtk::Label::new(Some("Output")));
    tracks.append(&device);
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
    let playlist_panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
    playlist_panel.set_vexpand(true);
    playlist_panel.append(&list_heading);
    playlist_panel.append(&scrolled);
    content.append(&playlist_panel);
    content.append(&status);
    let playlist_panel_toggle = playlist_panel.clone();
    playlist_toggle.connect_toggled(move |button| {
        let visible = button.is_active();
        playlist_panel_toggle.set_visible(visible);
        button.set_label(if visible {
            "Hide playlist"
        } else {
            "Show playlist"
        });
    });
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
        previous: previous.clone(),
        next: next.clone(),
        queue: RefCell::new(Vec::new()),
        queue_index: Cell::new(0),
        eos_handled: Cell::new(false),
        progress: progress.clone(),
        time,
        volume,
        audio,
        subtitle,
        device: device.clone(),
        info,
        playlist,
        status,
        display: RefCell::new(Some(display_pipeline.clone())),
        seek_source: RefCell::new(None),
        seek_pending: RefCell::new(None),
        display_reconnecting: Cell::new(false),
        inhibit: Rc::new(RefCell::new(false)),
    });

    wire_open(&ui, &open_files);
    wire_transport(&ui, &play_button, &stop, &progress);
    wire_queue(&ui);
    wire_tracks(&ui);
    wire_library(&ui, &library_button);
    wire_devices(&ui);
    let fullscreen_window = window.clone();
    fullscreen.connect_clicked(move |_| {
        if fullscreen_window.is_fullscreen() {
            fullscreen_window.unfullscreen();
        } else {
            fullscreen_window.fullscreen();
        }
    });
    let about_parent = window.clone();
    about.connect_clicked(move |_| show_about(&about_parent));
    let poll_ui = ui.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        poll(&poll_ui);
        ControlFlow::Continue
    });
    window.present();
}

fn wire_open(ui: &Rc<Ui>, open_files: &gtk::Button) {
    let u = ui.clone();
    open_files.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Open media files");
        dialog.set_modal(true);
        if let Some(directory) = last_directory(&u) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&directory)));
        }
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
                                if let Some(parent) = path.parent() {
                                    remember_directory(&ui, parent);
                                }
                                open_file(&ui, &path);
                            }
                        }
                    }
                }
            }
        });
    });
}

fn wire_library(ui: &Rc<Ui>, button: &gtk::Button) {
    let u = ui.clone();
    button.connect_clicked(move |_| open_library_window(&u));
}

fn wire_devices(ui: &Rc<Ui>) {
    if let Ok(state) = ui
        .client
        .call::<PlayerState>("player.state", &EmptyParams {})
    {
        ui.volume.set_value(state.volume);
    }
    if let Ok(result) = ui
        .client
        .call::<PlayerDevicesResult>("player.devices", &EmptyParams {})
    {
        let names: Vec<String> = result
            .devices
            .iter()
            .map(|device| device.name.clone())
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.device.set_model(Some(&model));
        ui.device.set_selected(0);
    }
    let u = ui.clone();
    ui.device.connect_selected_notify(move |drop| {
        let index = drop.selected() as i64;
        let _: Result<OkResult, _> = u
            .client
            .call("player.set_device", &SetDeviceParams { index });
    });
}

fn show_about(parent: &adw::ApplicationWindow) {
    let window = gtk::Window::builder()
        .title("About Pictor")
        .transient_for(parent)
        .default_width(420)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    let title = gtk::Label::new(Some("Pictor"));
    title.add_css_class("title-1");
    let version = gtk::Label::new(Some(&format!("Version {}", env!("CARGO_PKG_VERSION"))));
    let comment = gtk::Label::new(Some(
        "Local video player for Sirius OS\nPowered by Rust, GTK4 and GStreamer",
    ));
    comment.set_wrap(true);
    comment.add_css_class("dim-label");
    content.append(&title);
    content.append(&version);
    content.append(&comment);
    window.set_child(Some(&content));
    window.present();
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
        *u.seek_pending.borrow_mut() = Some(value as i64);
        if let Some(source) = u.seek_source.borrow_mut().take() {
            source.remove();
        }
        let delayed = u.clone();
        let source = glib::timeout_add_local(std::time::Duration::from_millis(180), move || {
            let position = delayed.seek_pending.borrow_mut().take();
            *delayed.seek_source.borrow_mut() = None;
            if let Some(position) = position {
                seek_to(&delayed, position);
            }
            ControlFlow::Break
        });
        *u.seek_source.borrow_mut() = Some(source);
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

fn seek_to(ui: &Rc<Ui>, position_ms: i64) {
    // Never touch the engine while the display client is being reconnected:
    // shmsink's seek can block until a client is attached, and the RPC thread
    // holds the player mutex while it waits. Queue the latest position instead.
    if ui.display_reconnecting.get() {
        *ui.seek_pending.borrow_mut() = Some(position_ms);
        return;
    }
    ui.display_reconnecting.set(true);
    // Seek the engine while the display client is still attached.
    let _ = ui
        .client
        .call::<OkResult>("player.seek", &SeekParams { position_ms });
    if let Some(display) = ui.display.borrow().as_ref() {
        let _ = display.set_state(gst::State::Null);
        let _ = display.set_state(gst::State::Playing);
    }
    ui.display_reconnecting.set(false);
    // Apply the latest drag position after the reconnected client settles.
    if ui.seek_pending.borrow().is_some() && ui.seek_source.borrow().is_none() {
        let delayed = ui.clone();
        let source = glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            *delayed.seek_source.borrow_mut() = None;
            if let Some(position) = delayed.seek_pending.borrow_mut().take() {
                seek_to(&delayed, position);
            }
            ControlFlow::Break
        });
        *ui.seek_source.borrow_mut() = Some(source);
    }
}

fn wire_tracks(ui: &Rc<Ui>) {
    let u = ui.clone();
    ui.audio.connect_selected_notify(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        let _ = u.client.call::<OkResult>(
            "player.select_audio",
            &SelectTrackParams {
                index: combo.selected() as i64,
            },
        );
    });
    let u = ui.clone();
    ui.subtitle.connect_selected_notify(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        let _ = u.client.call::<OkResult>(
            "player.select_subtitle",
            &SelectTrackParams {
                index: combo.selected() as i64 - 1,
            },
        );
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

fn open_playlist_entry(ui: &Rc<Ui>, playlist_id: i64, index: usize) {
    let Ok(playlist) = ui
        .client
        .call::<PlaylistGetResult>("playlist.get", &PlaylistGetParams { id: playlist_id })
    else {
        ui.status.set_text("Cannot open playlist");
        return;
    };
    let Some(item) = playlist.items.get(index) else {
        return;
    };
    let path = PathBuf::from(&item.path);
    *ui.queue.borrow_mut() = playlist.items;
    ui.queue_index.set(index);
    ui.eos_handled.set(false);
    open_path(ui, &path);
}

fn play_step(ui: &Rc<Ui>, delta: isize, manual: bool) {
    let queue = ui.queue.borrow();
    if queue.is_empty() {
        if manual {
            ui.status.set_text("Playlist is empty");
        }
        return;
    }
    let current = ui.queue_index.get() as isize + delta;
    if current < 0 || current as usize >= queue.len() {
        if manual {
            ui.status.set_text("End of playlist");
        }
        return;
    }
    let path = PathBuf::from(&queue[current as usize].path);
    let index = current as usize;
    drop(queue);
    ui.queue_index.set(index);
    ui.eos_handled.set(false);
    open_path(ui, &path);
}

fn wire_queue(ui: &Rc<Ui>) {
    let u = ui.clone();
    ui.previous
        .connect_clicked(move |_| play_step(&u, -1, true));
    let u = ui.clone();
    ui.next.connect_clicked(move |_| play_step(&u, 1, true));
}

fn open_file(ui: &Rc<Ui>, path: &std::path::Path) {
    ui.queue.borrow_mut().clear();
    ui.queue_index.set(0);
    ui.eos_handled.set(false);
    open_path(ui, path);
}

fn open_path(ui: &Rc<Ui>, path: &std::path::Path) {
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
    // The shared-memory source stays connected to the old stream at EOS.
    // Recreate its state after every open so the new media replaces the
    // previous frame instead of leaving DS9 (or the last frame) on screen.
    if let Some(display) = ui.display.borrow().as_ref() {
        let _ = display.set_state(gst::State::Null);
        let _ = display.set_state(gst::State::Playing);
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
    if ui.seek_pending.borrow().is_none() && !ui.progress.has_focus() {
        ui.progress.set_value(state.position_ms as f64);
    }
    ui.time.set_text(&format!(
        "{} / {}",
        format_time(state.position_ms),
        format_time(state.duration_ms)
    ));
    if state.eos {
        if !ui.eos_handled.get() {
            ui.eos_handled.set(true);
            play_step(ui, 1, false);
        }
    } else {
        ui.eos_handled.set(false);
    }
    *ui.inhibit.borrow_mut() = true;
    let audio_count = ui.audio.model().map(|model| model.n_items()).unwrap_or(0);
    if ui.audio.selected() as usize != state.current_audio.max(0) as usize
        || audio_count != state.audio_tracks.len() as u32
    {
        let labels: Vec<String> = if state.audio_tracks.is_empty() {
            vec!["No audio track".into()]
        } else {
            state
                .audio_tracks
                .iter()
                .map(|track| track.label.clone())
                .collect()
        };
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.audio.set_model(Some(&model));
        if !state.audio_tracks.is_empty() {
            ui.audio.set_selected(state.current_audio.max(0) as u32);
        }
    }
    let subtitle_count = ui
        .subtitle
        .model()
        .map(|model| model.n_items())
        .unwrap_or(0);
    let subtitle_target = if state.current_subtitle < 0 {
        0
    } else {
        state.current_subtitle as u32 + 1
    };
    if ui.subtitle.selected() != subtitle_target
        || subtitle_count != state.subtitle_tracks.len() as u32 + 1
    {
        let mut labels = vec!["Off".to_string()];
        labels.extend(
            state
                .subtitle_tracks
                .iter()
                .map(|track| track.label.clone()),
        );
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.subtitle.set_model(Some(&model));
        ui.subtitle.set_selected(subtitle_target);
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

fn frame_socket_path() -> PathBuf {
    if let Ok(path) = std::env::var("SIRIUS_VIDEO_FRAME_SOCKET") {
        return PathBuf::from(path);
    }
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
        .join("sirius-video-frame.sock")
}

fn last_directory(ui: &Rc<Ui>) -> Option<PathBuf> {
    let result = ui
        .client
        .call::<SettingsGetResult>(
            "settings.get",
            &SettingsGetParams {
                key: "last_directory".into(),
            },
        )
        .ok()?;
    let path = PathBuf::from(result.value?);
    path.is_dir().then_some(path)
}

fn remember_directory(ui: &Rc<Ui>, path: &Path) {
    let value = path.to_string_lossy().to_string();
    let _ = ui.client.call::<OkResult>(
        "settings.set",
        &SettingsSetParams {
            key: "last_directory".into(),
            value,
        },
    );
}

fn window_config_path() -> PathBuf {
    if let Ok(config) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(config).join("sirius-os-video/window.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config/sirius-os-video/window.json");
    }
    PathBuf::from("video-window.json")
}

fn load_window_size() -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(window_config_path()).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let width = value.get("width")?.as_i64()? as i32;
    let height = value.get("height")?.as_i64()? as i32;
    if width >= 900 && height >= 600 {
        Some((width, height))
    } else {
        None
    }
}

fn save_window_size(width: i32, height: i32) {
    let path = window_config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        path,
        serde_json::json!({ "width": width, "height": height }).to_string(),
    );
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

#[derive(Clone)]
enum LibraryMode {
    Directory(PathBuf),
    Playlist(i64, String),
}

struct LibraryState {
    mode: LibraryMode,
    selected: HashSet<String>,
    anchor: Option<String>,
    order: Vec<String>,
    entry_ids: HashMap<String, i64>,
    playlists: Vec<PlaylistSummary>,
}

fn refresh_library_roots(
    ui: &Rc<Ui>,
    roots_list: &gtk::ListBox,
    state: &Rc<RefCell<LibraryState>>,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
    playlists_list: &gtk::ListBox,
) {
    clear_list(roots_list);
    let result = ui
        .client
        .call::<LibraryRootsResult>("library.roots", &EmptyParams {});
    if let Ok(result) = result {
        for root in result.roots {
            let row = gtk::ListBoxRow::new();
            let name = gtk::Label::new(Some(&root.name));
            name.set_xalign(0.0);
            row.set_child(Some(&name));
            let path = root.path.clone();
            let click = gtk::GestureClick::new();
            let ui = ui.clone();
            let state = state.clone();
            let content = content.clone();
            let label = label.clone();
            let status = status.clone();
            let playlists_list = playlists_list.clone();
            click.connect_released(move |_, _, _, _| {
                state.borrow_mut().mode = LibraryMode::Directory(PathBuf::from(&path));
                state.borrow_mut().selected.clear();
                refresh_library_content(&ui, &state, &content, &label, &status, &playlists_list);
            });
            row.add_controller(click);
            roots_list.append(&row);
        }
    }
}

fn refresh_library_playlists(
    ui: &Rc<Ui>,
    playlists_list: &gtk::ListBox,
    state: &Rc<RefCell<LibraryState>>,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
) {
    clear_list(playlists_list);
    let result = ui
        .client
        .call::<PlaylistListResult>("playlist.list", &EmptyParams {});
    if let Ok(result) = result {
        state.borrow_mut().playlists = result.playlists.clone();
        for playlist in result.playlists {
            let row = gtk::ListBoxRow::new();
            let name = gtk::Label::new(Some(&format!("{} ({})", playlist.name, playlist.count)));
            name.set_xalign(0.0);
            row.set_child(Some(&name));
            let id = playlist.id;
            let playlist_name = playlist.name.clone();
            let click = gtk::GestureClick::new();
            let ui = ui.clone();
            let state = state.clone();
            let content = content.clone();
            let label = label.clone();
            let status = status.clone();
            let playlists_for_click = playlists_list.clone();
            click.connect_released(move |_, _, _, _| {
                state.borrow_mut().mode = LibraryMode::Playlist(id, playlist_name.clone());
                state.borrow_mut().selected.clear();
                refresh_library_content(
                    &ui,
                    &state,
                    &content,
                    &label,
                    &status,
                    &playlists_for_click,
                );
            });
            row.add_controller(click);
            playlists_list.append(&row);
        }
    }
}

fn refresh_library_content(
    ui: &Rc<Ui>,
    state: &Rc<RefCell<LibraryState>>,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
    playlists_list: &gtk::ListBox,
) {
    clear_list(content);
    let mode = state.borrow().mode.clone();
    match mode {
        LibraryMode::Directory(path) => {
            let result = ui.client.call::<DirectoryListResult>(
                "library.list",
                &DirectoryListParams {
                    path: Some(path.to_string_lossy().to_string()),
                },
            );
            match result {
                Ok(result) => {
                    label.set_text(&result.path);
                    remember_directory(ui, Path::new(&result.path));
                    state.borrow_mut().order = result
                        .entries
                        .iter()
                        .map(|entry| entry.path.clone())
                        .collect();
                    for entry in result.entries {
                        let row = library_item_row(
                            ui,
                            state,
                            content,
                            label,
                            status,
                            playlists_list,
                            entry.path.clone(),
                            entry.name.clone(),
                            entry.is_dir,
                            entry.is_media,
                            None,
                            None,
                            0,
                        );
                        content.append(&row);
                    }
                }
                Err(error) => status.set_text(&format!("Cannot read folder: {error}")),
            }
        }
        LibraryMode::Playlist(id, name) => {
            label.set_text(&format!("Playlist: {name}"));
            match ui
                .client
                .call::<PlaylistGetResult>("playlist.get", &PlaylistGetParams { id })
            {
                Ok(playlist) => {
                    state.borrow_mut().order = playlist
                        .items
                        .iter()
                        .map(|item| item.path.clone())
                        .collect();
                    let mut ids = HashMap::new();
                    for (index, item) in playlist.items.into_iter().enumerate() {
                        ids.insert(item.path.clone(), item.entry_id);
                        let row = library_item_row(
                            ui,
                            state,
                            content,
                            label,
                            status,
                            playlists_list,
                            item.path.clone(),
                            item.title.clone(),
                            false,
                            true,
                            Some(item.entry_id),
                            Some(id),
                            index,
                        );
                        content.append(&row);
                    }
                    state.borrow_mut().entry_ids = ids;
                }
                Err(error) => status.set_text(&format!("Cannot open playlist: {error}")),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn library_item_row(
    ui: &Rc<Ui>,
    state: &Rc<RefCell<LibraryState>>,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
    playlists_list: &gtk::ListBox,
    path: String,
    title: String,
    is_dir: bool,
    is_media: bool,
    playlist_entry: Option<i64>,
    playlist_id: Option<i64>,
    playlist_index: usize,
) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_activatable(false);
    row.add_css_class("track-row");
    if state.borrow().selected.contains(&path) {
        row.add_css_class("selected");
    }
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let icon = gtk::Image::from_icon_name(if is_dir {
        "folder-symbolic"
    } else {
        "video-x-generic-symbolic"
    });
    let label_widget = gtk::Label::new(Some(&title));
    label_widget.set_xalign(0.0);
    label_widget.set_hexpand(true);
    line.append(&icon);
    line.append(&label_widget);
    row.set_child(Some(&line));

    let left = gtk::GestureClick::new();
    left.set_button(1);
    let ui_left = ui.clone();
    let state_left = state.clone();
    let content_left = content.clone();
    let label_left = label.clone();
    let status_left = status.clone();
    let playlists_left = playlists_list.clone();
    let path_left = path.clone();
    left.connect_released(move |gesture, _, _, _| {
        let modifiers = gesture.current_event_state();
        let ctrl = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK);
        if ctrl || shift {
            let mut state = state_left.borrow_mut();
            if shift {
                let order = state.order.clone();
                let anchor = state.anchor.clone().unwrap_or_else(|| path_left.clone());
                if let (Some(a), Some(b)) = (
                    order.iter().position(|p| p == &anchor),
                    order.iter().position(|p| p == &path_left),
                ) {
                    let (start, end) = if a <= b { (a, b) } else { (b, a) };
                    for path in &order[start..=end] {
                        state.selected.insert(path.clone());
                    }
                } else {
                    state.selected.insert(path_left.clone());
                }
            } else if !state.selected.remove(&path_left) {
                state.selected.insert(path_left.clone());
            }
            state.anchor = Some(path_left.clone());
            drop(state);
            refresh_library_content(
                &ui_left,
                &state_left,
                &content_left,
                &label_left,
                &status_left,
                &playlists_left,
            );
            content_left.grab_focus();
            return;
        }
        {
            let mut state = state_left.borrow_mut();
            state.selected.clear();
            state.selected.insert(path_left.clone());
            state.anchor = Some(path_left.clone());
            if is_dir {
                state.mode = LibraryMode::Directory(PathBuf::from(&path_left));
            }
        }
        if is_dir {
            refresh_library_content(
                &ui_left,
                &state_left,
                &content_left,
                &label_left,
                &status_left,
                &playlists_left,
            );
        } else if let Some(id) = playlist_id {
            open_playlist_entry(&ui_left, id, playlist_index);
        } else if is_media {
            open_file(&ui_left, std::path::Path::new(&path_left));
        }
        content_left.grab_focus();
    });
    row.add_controller(left);

    let right = gtk::GestureClick::new();
    right.set_button(3);
    let ui_right = ui.clone();
    let state_right = state.clone();
    let content_right = content.clone();
    let label_right = label.clone();
    let status_right = status.clone();
    let playlists_right = playlists_list.clone();
    let path_right = path.clone();
    let row_right = row.clone();
    right.connect_pressed(move |_, _, _, _| {
        let popover = gtk::Popover::new();
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 4);
        menu.set_margin_top(6);
        menu.set_margin_bottom(6);
        menu.set_margin_start(6);
        menu.set_margin_end(6);
        let paths: Vec<String> = {
            let state = state_right.borrow();
            if state.selected.contains(&path_right) && state.selected.len() > 1 {
                state
                    .order
                    .iter()
                    .filter(|path| state.selected.contains(*path))
                    .cloned()
                    .collect()
            } else {
                vec![path_right.clone()]
            }
        };
        let play = gtk::Button::with_label("Play");
        let play_ui = ui_right.clone();
        let play_path = path_right.clone();
        play.connect_clicked(move |_| {
            open_file(&play_ui, std::path::Path::new(&play_path));
        });
        menu.append(&play);
        let heading = gtk::Label::new(Some("Add selected to:"));
        heading.set_xalign(0.0);
        heading.add_css_class("dim-label");
        menu.append(&heading);
        for playlist in state_right.borrow().playlists.clone() {
            let button = gtk::Button::with_label(&playlist.name);
            let client = ui_right.client.clone();
            let state = state_right.clone();
            let content = content_right.clone();
            let label = label_right.clone();
            let status = status_right.clone();
            let playlists = playlists_right.clone();
            let ui = ui_right.clone();
            let paths = paths.clone();
            button.connect_clicked(move |_| {
                match client.call::<PlaylistGetResult>(
                    "playlist.add",
                    &PlaylistAddParams {
                        id: playlist.id,
                        paths: paths.clone(),
                    },
                ) {
                    Ok(_) => status.set_text(&format!(
                        "Added {} item(s) to {}",
                        paths.len(),
                        playlist.name
                    )),
                    Err(error) => status.set_text(&format!("Add failed: {error}")),
                }
                refresh_library_playlists(&ui, &playlists, &state, &content, &label, &status);
                refresh_library_content(&ui, &state, &content, &label, &status, &playlists);
            });
            menu.append(&button);
        }
        if let (Some(entry_id), LibraryMode::Playlist(id, _)) =
            (playlist_entry, state_right.borrow().mode.clone())
        {
            let remove = gtk::Button::with_label("Remove from playlist");
            let client = ui_right.client.clone();
            let state = state_right.clone();
            let content = content_right.clone();
            let label = label_right.clone();
            let status = status_right.clone();
            let playlists = playlists_right.clone();
            let ui = ui_right.clone();
            remove.connect_clicked(move |_| {
                let _ = client.call::<PlaylistGetResult>(
                    "playlist.remove",
                    &PlaylistRemoveParams {
                        id,
                        entry_ids: vec![entry_id],
                    },
                );
                status.set_text("Removed from playlist");
                refresh_library_playlists(&ui, &playlists, &state, &content, &label, &status);
                refresh_library_content(&ui, &state, &content, &label, &status, &playlists);
            });
            menu.append(&remove);
        }
        popover.set_child(Some(&menu));
        popover.set_parent(&row_right);
        popover.popup();
    });
    row.add_controller(right);
    row
}

fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn open_library_window(ui: &Rc<Ui>) {
    let window = gtk::Window::builder()
        .title("Pictor Library")
        .transient_for(&ui.window)
        .default_width(1050)
        .default_height(680)
        .build();
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 8);
    sidebar.set_margin_top(10);
    sidebar.set_margin_bottom(10);
    sidebar.set_margin_start(10);
    sidebar.set_margin_end(10);
    sidebar.set_size_request(260, -1);
    let library_heading = gtk::Label::new(Some("Library"));
    library_heading.set_xalign(0.0);
    library_heading.add_css_class("heading");
    sidebar.append(&library_heading);
    let roots_list = gtk::ListBox::new();
    roots_list.set_selection_mode(gtk::SelectionMode::None);
    sidebar.append(&roots_list);
    let add_root = gtk::Button::with_label("Add folder");
    sidebar.append(&add_root);
    sidebar.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let playlist_heading = gtk::Label::new(Some("Playlists"));
    playlist_heading.set_xalign(0.0);
    playlist_heading.add_css_class("heading");
    sidebar.append(&playlist_heading);
    let playlists_list = gtk::ListBox::new();
    playlists_list.set_selection_mode(gtk::SelectionMode::None);
    sidebar.append(&playlists_list);
    let new_playlist = gtk::Entry::new();
    new_playlist.set_placeholder_text(Some("New playlist name"));
    sidebar.append(&new_playlist);
    let create_playlist = gtk::Button::with_label("Create playlist");
    sidebar.append(&create_playlist);
    let playlist_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let rename_playlist = gtk::Button::with_label("Rename");
    let export_playlist = gtk::Button::with_label("Export");
    let import_playlist = gtk::Button::with_label("Import");
    playlist_actions.append(&rename_playlist);
    playlist_actions.append(&export_playlist);
    playlist_actions.append(&import_playlist);
    sidebar.append(&playlist_actions);

    let content = gtk::ListBox::new();
    content.set_selection_mode(gtk::SelectionMode::None);
    content.set_focusable(true);
    content.set_activate_on_single_click(false);
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_vexpand(true);
    scrolled.set_child(Some(&content));
    let label = gtk::Label::new(Some("Select a library folder or playlist"));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    let status = gtk::Label::new(Some("Ctrl/Shift-click or Shift+Arrow to select"));
    status.set_xalign(0.0);
    status.add_css_class("dim-label");
    let right = gtk::Box::new(gtk::Orientation::Vertical, 8);
    right.set_margin_top(10);
    right.set_margin_bottom(10);
    right.set_margin_start(10);
    right.set_margin_end(10);
    right.append(&label);
    right.append(&scrolled);
    right.append(&status);

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_start_child(Some(&sidebar));
    paned.set_end_child(Some(&right));
    paned.set_position(280);
    window.set_child(Some(&paned));

    let state = Rc::new(RefCell::new(LibraryState {
        mode: LibraryMode::Directory(PathBuf::new()),
        selected: HashSet::new(),
        anchor: None,
        order: Vec::new(),
        entry_ids: HashMap::new(),
        playlists: Vec::new(),
    }));

    refresh_library_roots(
        ui,
        &roots_list,
        &state,
        &content,
        &label,
        &status,
        &playlists_list,
    );
    refresh_library_playlists(ui, &playlists_list, &state, &content, &label, &status);
    let initial = last_directory(ui).or_else(|| {
        ui.client
            .call::<LibraryRootsResult>("library.roots", &EmptyParams {})
            .ok()
            .and_then(|result| result.roots.first().map(|root| PathBuf::from(&root.path)))
    });
    if let Some(path) = initial {
        {
            let mut state = state.borrow_mut();
            state.mode = LibraryMode::Directory(path);
        }
        refresh_library_content(ui, &state, &content, &label, &status, &playlists_list);
    }

    let add_ui = ui.clone();
    let add_roots = roots_list.clone();
    let add_content = content.clone();
    let add_label = label.clone();
    let add_status = status.clone();
    let add_state = state.clone();
    let add_playlists = playlists_list.clone();
    add_root.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Add library folder");
        if let Some(directory) = last_directory(&add_ui) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&directory)));
        }
        let parent = add_ui.window.clone();
        let client = add_ui.client.clone();
        let roots = add_roots.clone();
        let content = add_content.clone();
        let label = add_label.clone();
        let status = add_status.clone();
        let ui = add_ui.clone();
        let state = add_state.clone();
        let playlists = add_playlists.clone();
        dialog.select_folder(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            let Some(path) = file.path() else { return };
            let path_string = path.to_string_lossy().to_string();
            remember_directory(&ui, &path);
            let _ = client.call::<LibraryRootsResult>(
                "library.add_root",
                &AddRootParams {
                    path: path_string.clone(),
                },
            );
            state.borrow_mut().mode = LibraryMode::Directory(path);
            refresh_library_roots(&ui, &roots, &state, &content, &label, &status, &playlists);
            refresh_library_content(&ui, &state, &content, &label, &status, &playlists);
        });
    });

    let create_ui = ui.clone();
    let create_list = playlists_list.clone();
    let create_content = content.clone();
    let create_label = label.clone();
    let create_status = status.clone();
    let create_state = state.clone();
    create_playlist.connect_clicked(move |_| {
        let name = new_playlist.text().to_string();
        if name.trim().is_empty() {
            create_status.set_text("Enter a playlist name");
            return;
        }
        if let Ok(playlist) = create_ui
            .client
            .call::<PlaylistGetResult>("playlist.create", &PlaylistCreateParams { name })
        {
            create_state.borrow_mut().mode =
                LibraryMode::Playlist(playlist.id, playlist.name.clone());
            new_playlist.set_text("");
            refresh_library_playlists(
                &create_ui,
                &create_list,
                &create_state,
                &create_content,
                &create_label,
                &create_status,
            );
            refresh_library_content(
                &create_ui,
                &create_state,
                &create_content,
                &create_label,
                &create_status,
                &create_list,
            );
        }
    });

    let rename_ui = ui.clone();
    let rename_state = state.clone();
    let rename_list = playlists_list.clone();
    let rename_content = content.clone();
    let rename_label = label.clone();
    let rename_status = status.clone();
    let rename_window = window.clone();
    rename_playlist.connect_clicked(move |_| {
        let current = match rename_state.borrow().mode.clone() {
            LibraryMode::Playlist(id, name) => Some((id, name)),
            _ => None,
        };
        let Some((id, name)) = current else {
            rename_status.set_text("Select a playlist first");
            return;
        };
        let dialog_window = gtk::Window::builder()
            .title("Rename playlist")
            .transient_for(&rename_window)
            .default_width(360)
            .build();
        let box_ = gtk::Box::new(gtk::Orientation::Vertical, 8);
        box_.set_margin_top(16);
        box_.set_margin_bottom(16);
        box_.set_margin_start(16);
        box_.set_margin_end(16);
        let entry = gtk::Entry::new();
        entry.set_text(&name);
        let apply = gtk::Button::with_label("Rename");
        box_.append(&entry);
        box_.append(&apply);
        dialog_window.set_child(Some(&box_));
        let apply_ui = rename_ui.clone();
        let apply_state = rename_state.clone();
        let apply_list = rename_list.clone();
        let apply_content = rename_content.clone();
        let apply_label = rename_label.clone();
        let apply_status = rename_status.clone();
        let apply_window = dialog_window.clone();
        apply.connect_clicked(move |_| {
            let new_name = entry.text().to_string();
            if new_name.trim().is_empty() {
                apply_status.set_text("Enter a playlist name");
                return;
            }
            match apply_ui.client.call::<PlaylistGetResult>(
                "playlist.rename",
                &PlaylistRenameRequest {
                    id,
                    name: new_name.clone(),
                },
            ) {
                Ok(playlist) => {
                    apply_state.borrow_mut().mode =
                        LibraryMode::Playlist(playlist.id, playlist.name.clone());
                    apply_status.set_text("Playlist renamed");
                    refresh_library_playlists(
                        &apply_ui,
                        &apply_list,
                        &apply_state,
                        &apply_content,
                        &apply_label,
                        &apply_status,
                    );
                    refresh_library_content(
                        &apply_ui,
                        &apply_state,
                        &apply_content,
                        &apply_label,
                        &apply_status,
                        &apply_list,
                    );
                    apply_window.close();
                }
                Err(error) => apply_status.set_text(&format!("Rename failed: {error}")),
            }
        });
        dialog_window.present();
    });

    let export_ui = ui.clone();
    let export_state = state.clone();
    let export_status = status.clone();
    let export_window = window.clone();
    export_playlist.connect_clicked(move |_| {
        let id = match export_state.borrow().mode {
            LibraryMode::Playlist(id, _) => id,
            _ => {
                export_status.set_text("Select a playlist first");
                return;
            }
        };
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Export playlist as M3U8");
        dialog.set_initial_name(Some("playlist.m3u8"));
        if let Some(directory) = last_directory(&export_ui) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&directory)));
        }
        let parent = export_window.clone();
        let client = export_ui.client.clone();
        let status = export_status.clone();
        let export_remember = export_ui.clone();
        dialog.save(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            let Some(path) = file.path() else { return };
            if let Some(parent) = path.parent() {
                remember_directory(&export_remember, parent);
            }
            match client.call::<PlaylistExportResult>(
                "playlist.export",
                &PlaylistExportParams {
                    id,
                    path: path.to_string_lossy().to_string(),
                    relative: Some(true),
                    force: Some(true),
                },
            ) {
                Ok(result) => status.set_text(&format!("Exported {} item(s)", result.count)),
                Err(error) => status.set_text(&format!("Export failed: {error}")),
            }
        });
    });

    let import_ui = ui.clone();
    let import_state = state.clone();
    let import_list = playlists_list.clone();
    let import_content = content.clone();
    let import_label = label.clone();
    let import_status = status.clone();
    let import_window = window.clone();
    import_playlist.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Import M3U8 playlist");
        if let Some(directory) = last_directory(&import_ui) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&directory)));
        }
        let parent = import_window.clone();
        let ui = import_ui.clone();
        let state = import_state.clone();
        let list = import_list.clone();
        let content = import_content.clone();
        let label = import_label.clone();
        let status = import_status.clone();
        dialog.open(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            let Some(path) = file.path() else { return };
            if let Some(parent) = path.parent() {
                remember_directory(&ui, parent);
            }
            match ui.client.call::<PlaylistGetResult>(
                "playlist.import",
                &PlaylistImportParams {
                    path: path.to_string_lossy().to_string(),
                },
            ) {
                Ok(playlist) => {
                    state.borrow_mut().mode =
                        LibraryMode::Playlist(playlist.id, playlist.name.clone());
                    status.set_text(&format!("Imported {}", playlist.name));
                    refresh_library_playlists(&ui, &list, &state, &content, &label, &status);
                    refresh_library_content(&ui, &state, &content, &label, &status, &list);
                }
                Err(error) => status.set_text(&format!("Import failed: {error}")),
            }
        });
    });

    // Keyboard range selection in the file/playlist list.
    let key_state = state.clone();
    let key_ui = ui.clone();
    let key_content = content.clone();
    let key_label = label.clone();
    let key_status = status.clone();
    let key_playlists = playlists_list.clone();
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |controller, key, _, _| {
        if !controller
            .current_event_state()
            .contains(gtk::gdk::ModifierType::SHIFT_MASK)
        {
            return glib::Propagation::Proceed;
        }
        let delta = match key {
            gtk::gdk::Key::Up => -1,
            gtk::gdk::Key::Down => 1,
            _ => return glib::Propagation::Proceed,
        };
        let mut state = key_state.borrow_mut();
        let order = state.order.clone();
        if order.is_empty() {
            return glib::Propagation::Proceed;
        }
        let anchor = state.anchor.clone().unwrap_or_else(|| order[0].clone());
        let focus = state
            .selected
            .iter()
            .find(|path| order.contains(path))
            .cloned()
            .unwrap_or_else(|| anchor.clone());
        let focus_index = order.iter().position(|path| path == &focus).unwrap_or(0) as i32;
        let next = focus_index + delta;
        if next < 0 || next as usize >= order.len() {
            return glib::Propagation::Stop;
        }
        let anchor_index = order
            .iter()
            .position(|path| path == &anchor)
            .unwrap_or(focus_index as usize) as i32;
        let (start, end) = if anchor_index <= next {
            (anchor_index, next)
        } else {
            (next, anchor_index)
        };
        state.selected.clear();
        for path in &order[start as usize..=end as usize] {
            state.selected.insert(path.clone());
        }
        state.anchor = Some(anchor);
        drop(state);
        refresh_library_content(
            &key_ui,
            &key_state,
            &key_content,
            &key_label,
            &key_status,
            &key_playlists,
        );
        glib::Propagation::Stop
    });
    content.add_controller(keys);

    window.present();
}
