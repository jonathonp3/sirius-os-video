use gtk4 as gtk;
use gtk4::gio;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use adw::prelude::*;
use glib::ControlFlow;
use gstreamer as gst;
use gstreamer::prelude::*;
use libadwaita as adw;
use sirius_video_client::Client;
use sirius_video_protocol::*;

thread_local! {
    static CURRENT_UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}

mod player;
mod system_theme;
use player::{ActiveDecoder, Chapter, DecodeMode, LocalPlayer, SubtitleStyle, apply_decode_mode};
mod metadata;
mod mpris;
use mpris::{Command as MprisCommand, MprisSnapshot};
mod idle;
use idle::IdleInhibitor;
mod settings;

#[derive(Clone, Default)]
struct MediaTags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
}

const SPEED_RATES: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const SPEED_LABELS: [&str; 6] = ["0.5×", "0.75×", "1×", "1.25×", "1.5×", "2×"];
const MIN_WINDOW_WIDTH: i32 = 480;
const MIN_WINDOW_HEIGHT: i32 = 320;
const RPM_FUSION_FREE_RELEASE: &str =
    "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm";
const FEDORA_CODEC_PACKAGES: [&str; 8] = [
    "gstreamer1-plugins-base",
    "gstreamer1-plugins-good",
    "gstreamer1-plugins-bad-free",
    "gstreamer1-plugin-gtk4",
    "gstreamer1-plugin-libav",
    "gstreamer1-plugin-dav1d",
    "gstreamer1-plugin-openh264",
    "gstreamer1-plugins-ugly",
];
const FEDORA_ACCELERATION_PACKAGES: [&str; 2] =
    ["mesa-va-drivers-freeworld", "mesa-vulkan-drivers-freeworld"];

fn speed_index(rate: f64) -> u32 {
    SPEED_RATES
        .iter()
        .enumerate()
        .min_by(|(_, left), (_, right)| {
            (rate - **left)
                .abs()
                .partial_cmp(&(rate - **right).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(index, _)| index as u32)
        .unwrap_or(2)
}

struct Ui {
    client: Client,
    window: adw::ApplicationWindow,
    header_bar: adw::HeaderBar,
    video: gtk::Picture,
    album_art: gtk::Picture,
    album_art_frame: gtk::AspectFrame,
    album_art_natural: Rc<Cell<(i32, i32)>>,
    album_art_placeholder: gtk::Box,
    panel_rows_scroll: gtk::ScrolledWindow,
    controls: gtk::Box,
    tracks: gtk::Box,
    playlist_panel: gtk::Box,
    playlist_toggle: gtk::ToggleButton,
    playlist_save: gtk::Button,
    playlist_clear: gtk::Button,
    playlist_export: gtk::Button,
    panels_hidden: Cell<bool>,
    idle_inhibitor: RefCell<Option<IdleInhibitor>>,
    player: RefCell<LocalPlayer>,
    header_title: adw::WindowTitle,
    play_button: gtk::Button,
    header_play: gtk::Button,
    previous: gtk::Button,
    next: gtk::Button,
    queue: RefCell<Vec<PlaylistItem>>,
    track_metadata: RefCell<HashMap<String, metadata::TagFields>>,
    queue_index: Cell<usize>,
    eos_handled: Cell<bool>,
    audio_labels: RefCell<Vec<String>>,
    subtitle_labels: RefCell<Vec<String>>,
    progress: gtk::Scale,
    time: gtk::Label,
    volume: gtk::Scale,
    audio: gtk::DropDown,
    subtitle: gtk::DropDown,
    speed: gtk::DropDown,
    subtitle_delay: gtk::SpinButton,
    chapter: gtk::DropDown,
    chapter_prev: gtk::Button,
    chapter_next: gtk::Button,
    chapters: RefCell<Vec<Chapter>>,
    device: gtk::DropDown,
    info: gtk::Label,
    playlist: gtk::ListBox,
    status: gtk::Label,
    seek_source: RefCell<Option<glib::SourceId>>,
    seek_pending: RefCell<Option<i64>>,
    inhibit: Rc<RefCell<bool>>,
    media_tags: RefCell<MediaTags>,
    current_media: RefCell<Option<MediaInfo>>,
    current_path: RefCell<Option<PathBuf>>,
    remember_window: Rc<Cell<bool>>,
    resume_enabled: Rc<Cell<bool>>,
    close_to_tray: Rc<Cell<bool>>,
    download_album_art: Rc<Cell<bool>>,
    decode_mode: Rc<Cell<DecodeMode>>,
    auto_load_subtitles: Rc<Cell<bool>>,
    tray_ready: bool,
    mpris_snapshot: Arc<Mutex<MprisSnapshot>>,
    mpris_commands: RefCell<Receiver<MprisCommand>>,
    last_resume_save: RefCell<Option<Instant>>,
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
        .flags(gtk::gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_activate(activate);
    app.connect_open(open_files);
    let code = app.run();
    let owns_ui = CURRENT_UI.with(|slot| slot.borrow().is_some());
    if owns_ui && let Ok(client) = Client::connect_default() {
        let _: Result<OkResult, _> = client.call("system.shutdown", &EmptyParams {});
    }
    code
}

fn activate(app: &adw::Application) {
    // A second invocation (for example from the desktop launcher while the
    // Gearlever instance is already open) must present the existing window
    // rather than create a second window behind it.
    if let Some(window) = app.windows().into_iter().find(|window| {
        window
            .title()
            .is_some_and(|title| title.as_str() == "Pictor")
    }) {
        window.present();
        return;
    }
    build_ui(app);
}

fn open_files(app: &adw::Application, files: &[gtk::gio::File], _hint: &str) {
    if CURRENT_UI.with(|slot| slot.borrow().is_none()) {
        build_ui(app);
    }
    let Some(ui) = CURRENT_UI.with(|slot| slot.borrow().clone()) else {
        return;
    };
    let paths: Vec<PathBuf> = files.iter().filter_map(|file| file.path()).collect();
    if !paths.is_empty() {
        open_paths(&ui, &paths);
    }
    ui.window.present();
}

/// Make the icon shipped beside the executable discoverable by `GtkIconTheme`.
///
/// `AdwAboutWindow` renders the application icon by resolving the
/// `application_icon` (or `application-icon`) property through the icon theme.
/// In an AppImage the icon lives in `<AppDir>/usr/share/icons/hicolor`, and
/// AppRun adds that directory to `XDG_DATA_DIRS`. This adds the same directory
/// directly as a theme search path, for launchers that bypass AppRun and for
/// extracted or system-installed builds where the icon sits next to the binary.
fn register_bundled_icon_path() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(usr) = exe.parent().and_then(Path::parent) else {
        return;
    };
    let icons = usr.join("share/icons");
    if !icons.join("hicolor").is_dir() {
        return;
    }
    // hicolor has to be a subdirectory of the added path; adding
    // `.../icons/hicolor` itself does not work.
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    gtk::IconTheme::for_display(&display).add_search_path(&icons);
}

fn build_ui(app: &adw::Application) {
    system_theme::install();
    register_bundled_icon_path();
    let client = match Client::connect_default() {
        Ok(client) => client,
        Err(error) => {
            show_error(&format!(
                "Cannot connect to the sirius-video daemon.\n\n{error}"
            ));
            return;
        }
    };

    let resume_enabled = setting_bool(&client, "resume_enabled", true);
    let remember_window = setting_bool(&client, "remember_window", true);
    let close_to_tray = setting_bool(&client, "close_to_tray", false);
    let download_album_art = setting_bool(&client, "download_album_art", true);
    let decode_mode = DecodeMode::from_setting(setting_string(&client, "decode_mode").as_deref());
    apply_decode_mode(decode_mode);
    let auto_load_subtitles = setting_bool(&client, "auto_load_subtitles", true);
    let subtitle_font_size = setting_f64(&client, "subtitle_font_size", 0.0).round() as i32;
    let subtitle_outline = setting_bool(&client, "subtitle_outline", true);
    let subtitle_background = setting_bool(&client, "subtitle_background", false);
    let playback_rate = setting_f64(&client, "playback_rate", 1.0);
    let subtitle_delay_ms = setting_f64(&client, "subtitle_delay_ms", 0.0).round() as i64;
    let remember_window_flag = Rc::new(Cell::new(remember_window));
    let saved_window = if remember_window {
        load_window_size()
    } else {
        None
    };
    let (window_width, window_height) = saved_window.unwrap_or((1180, 760));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Pictor")
        .default_width(window_width)
        .default_height(window_height)
        .build();
    window.set_size_request(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT);

    let saved_size = Rc::new(RefCell::new(Some((window.width(), window.height()))));
    let size_window = window.clone();
    let remember_window_saver = remember_window_flag.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        if !remember_window_saver.get() {
            return ControlFlow::Continue;
        }
        if size_window.is_maximized() || size_window.is_fullscreen() {
            return ControlFlow::Continue;
        }
        let size = (size_window.width(), size_window.height());
        if size.0 >= MIN_WINDOW_WIDTH
            && size.1 >= MIN_WINDOW_HEIGHT
            && *saved_size.borrow() != Some(size)
        {
            *saved_size.borrow_mut() = Some(size);
            save_window_size(size.0, size.1);
        }
        ControlFlow::Continue
    });

    let (tray_sender, tray_receiver) = std::sync::mpsc::channel();
    let tray_ready = sirius_video_tray::spawn("sirius-video-pictor", "Pictor", tray_sender);
    let (mpris_sender, mpris_commands) = std::sync::mpsc::channel();
    let mpris_snapshot = Arc::new(Mutex::new(MprisSnapshot::default()));
    mpris::spawn(mpris_sender, mpris_snapshot.clone());

    let header_bar = adw::HeaderBar::new();
    let header_play = gtk::Button::from_icon_name("media-playback-start-symbolic");
    header_play.set_tooltip_text(Some("Play"));
    let header_title = adw::WindowTitle::new("Nothing playing", "");
    header_bar.set_title_widget(Some(&header_title));
    let open_files = gtk::Button::from_icon_name("folder-open-symbolic");
    open_files.set_tooltip_text(Some("Open files"));
    let library_button = gtk::Button::from_icon_name("folder-videos-symbolic");
    library_button.set_tooltip_text(Some("Library"));
    let stop = gtk::Button::from_icon_name("media-playback-stop-symbolic");
    stop.set_tooltip_text(Some("Stop"));
    let playlist_toggle = gtk::ToggleButton::new();
    playlist_toggle.set_icon_name("view-list-symbolic");
    playlist_toggle.set_active(false);
    playlist_toggle.set_tooltip_text(Some("Show or hide the playlist"));
    let hide_panels = gtk::Button::from_icon_name("view-conceal-symbolic");
    hide_panels.set_tooltip_text(Some(
        "Hide all panels (F10 or H). Move the mouse to reveal them.",
    ));
    let fullscreen = gtk::Button::from_icon_name("view-fullscreen-symbolic");
    fullscreen.set_tooltip_text(Some(
        "Toggle fullscreen (F11). Press F10 or H to hide or show panels.",
    ));
    let tools_menu = gio::Menu::new();
    tools_menu.append(Some("Codecs & Tags"), Some("win.codec-details"));
    tools_menu.append(Some("Codec Support"), Some("win.codec-support"));
    let settings_section = gio::Menu::new();
    settings_section.append(Some("Settings"), Some("win.settings"));
    settings_section.append(Some("About Pictor"), Some("win.about"));
    tools_menu.append_section(None, &settings_section);
    let tools = gtk::MenuButton::new();
    tools.set_icon_name("open-menu-symbolic");
    tools.set_primary(true);
    tools.set_tooltip_text(Some("Main menu"));
    tools.set_menu_model(Some(&tools_menu));
    let playback_menu = gtk::MenuButton::new();
    playback_menu.set_icon_name("media-view-subtitles-symbolic");
    playback_menu.set_tooltip_text(Some("Audio, subtitles, output and speed"));
    header_bar.pack_start(&open_files);
    header_bar.pack_start(&library_button);
    header_bar.pack_start(&stop);
    header_bar.pack_start(&header_play);
    header_bar.pack_end(&tools);
    header_bar.pack_end(&playback_menu);
    header_bar.pack_end(&fullscreen);
    header_bar.pack_end(&playlist_toggle);
    header_bar.pack_end(&hide_panels);

    let video = gtk::Picture::new();
    video.set_content_fit(gtk::ContentFit::Contain);
    video.set_vexpand(true);
    video.set_hexpand(true);
    video.add_css_class("video-surface");
    video.set_can_shrink(true);
    let album_art = gtk::Picture::new();
    album_art.set_content_fit(gtk::ContentFit::Contain);
    album_art.set_vexpand(true);
    album_art.set_hexpand(true);
    album_art.set_can_shrink(true);
    let album_art_frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, false);
    album_art_frame.set_size_request(320, 320);
    album_art_frame.set_halign(gtk::Align::Center);
    album_art_frame.set_valign(gtk::Align::Center);
    album_art_frame.set_hexpand(false);
    album_art_frame.set_vexpand(false);
    album_art_frame.set_visible(false);
    album_art_frame.set_child(Some(&album_art));
    let album_art_placeholder = gtk::Box::new(gtk::Orientation::Vertical, 8);
    album_art_placeholder.set_halign(gtk::Align::Center);
    album_art_placeholder.set_valign(gtk::Align::Center);
    album_art_placeholder.set_visible(false);
    let placeholder_icon = gtk::Image::from_icon_name("audio-x-generic-symbolic");
    placeholder_icon.set_pixel_size(96);
    let placeholder_label = gtk::Label::new(Some("No album art"));
    placeholder_label.add_css_class("dim-label");
    album_art_placeholder.append(&placeholder_icon);
    album_art_placeholder.append(&placeholder_label);
    let media_overlay = gtk::Overlay::new();
    media_overlay.set_vexpand(true);
    media_overlay.set_hexpand(true);
    media_overlay.set_child(Some(&video));
    media_overlay.add_overlay(&album_art_frame);
    media_overlay.add_overlay(&album_art_placeholder);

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
    let mut local_player = match LocalPlayer::new(&sink) {
        Ok(player) => player,
        Err(error) => {
            show_error(&format!("Could not create the video player: {error}"));
            return;
        }
    };
    local_player.set_volume(setting_f64(&client, "volume", 0.8));
    let _ = local_player.set_rate(playback_rate);
    local_player.set_subtitle_delay(subtitle_delay_ms);
    local_player.set_subtitle_style(SubtitleStyle {
        font_size: subtitle_font_size,
        outline: subtitle_outline,
        background: subtitle_background,
    });
    let object = sink.property::<glib::Object>("paintable");
    if let Ok(paintable) = object.downcast::<gtk::gdk::Paintable>() {
        video.set_paintable(Some(&paintable));
    }

    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let previous = gtk::Button::from_icon_name("media-skip-backward-symbolic");
    previous.set_tooltip_text(Some("Previous"));
    previous.add_css_class("flat");
    let play_button = gtk::Button::from_icon_name("media-playback-start-symbolic");
    play_button.set_tooltip_text(Some("Play"));
    play_button.add_css_class("flat");
    let next = gtk::Button::from_icon_name("media-skip-forward-symbolic");
    next.set_tooltip_text(Some("Next"));
    next.add_css_class("flat");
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
    let volume_icon = gtk::Image::from_icon_name("audio-volume-high-symbolic");
    volume_icon.set_tooltip_text(Some("Volume"));
    controls.append(&volume_icon);
    controls.append(&volume);

    let tracks = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let audio = gtk::DropDown::from_strings(&["Audio"]);
    let subtitle = gtk::DropDown::from_strings(&["Off"]);
    let device = gtk::DropDown::from_strings(&["System default"]);
    let info = gtk::Label::new(Some("No media loaded"));
    info.set_xalign(0.0);
    info.set_wrap(true);
    info.add_css_class("dim-label");
    tracks.append(&info);

    let speed = gtk::DropDown::from_strings(&SPEED_LABELS);
    speed.set_tooltip_text(Some("Playback speed"));
    speed.set_selected(speed_index(playback_rate));
    let subtitle_delay = gtk::SpinButton::with_range(-5_000.0, 5_000.0, 50.0);
    subtitle_delay.set_digits(0);
    subtitle_delay.set_numeric(true);
    subtitle_delay.set_value(subtitle_delay_ms as f64);
    subtitle_delay.set_tooltip_text(Some("Subtitle delay in milliseconds"));
    let load_subtitle = gtk::Button::with_label("Load subtitle");
    load_subtitle.set_tooltip_text(Some("Load an external subtitle file"));
    let chapter = gtk::DropDown::from_strings(&["No chapters"]);
    chapter.set_sensitive(false);
    let chapter_prev = gtk::Button::from_icon_name("media-skip-backward-symbolic");
    chapter_prev.set_tooltip_text(Some("Previous chapter"));
    let chapter_next = gtk::Button::from_icon_name("media-skip-forward-symbolic");
    chapter_next.set_tooltip_text(Some("Next chapter"));
    let chapter_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    chapter_box.set_hexpand(true);
    chapter_box.append(&chapter_prev);
    chapter_box.append(&chapter);
    chapter_box.append(&chapter_next);

    let playback_menu_content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    playback_menu_content.set_margin_top(10);
    playback_menu_content.set_margin_bottom(10);
    playback_menu_content.set_margin_start(10);
    playback_menu_content.set_margin_end(10);
    playback_menu_content.set_size_request(320, -1);
    let playback_heading = gtk::Label::new(Some("Playback"));
    playback_heading.set_xalign(0.0);
    playback_heading.add_css_class("heading");
    playback_menu_content.append(&playback_heading);
    let playback_grid = gtk::Grid::new();
    playback_grid.set_row_spacing(8);
    playback_grid.set_column_spacing(12);
    playback_grid.set_hexpand(true);
    let menu_label = |text: &str| {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        label.add_css_class("dim-label");
        label
    };
    playback_grid.attach(&menu_label("Audio"), 0, 0, 1, 1);
    playback_grid.attach(&audio, 1, 0, 1, 1);
    playback_grid.attach(&menu_label("Output"), 0, 1, 1, 1);
    playback_grid.attach(&device, 1, 1, 1, 1);
    playback_grid.attach(&menu_label("Subtitles"), 0, 2, 1, 1);
    playback_grid.attach(&subtitle, 1, 2, 1, 1);
    playback_grid.attach(&menu_label("Subtitle delay (ms)"), 0, 3, 1, 1);
    playback_grid.attach(&subtitle_delay, 1, 3, 1, 1);
    load_subtitle.set_hexpand(true);
    playback_grid.attach(&load_subtitle, 0, 4, 2, 1);
    playback_grid.attach(&menu_label("Speed"), 0, 5, 1, 1);
    playback_grid.attach(&speed, 1, 5, 1, 1);
    playback_grid.attach(&menu_label("Chapter"), 0, 6, 1, 1);
    playback_grid.attach(&chapter_box, 1, 6, 1, 1);
    subtitle_delay.set_hexpand(true);
    subtitle_delay.set_halign(gtk::Align::Fill);
    chapter.set_hexpand(true);
    chapter.set_halign(gtk::Align::Fill);
    for dropdown in [&audio, &subtitle, &device, &speed, &chapter] {
        dropdown.set_hexpand(true);
        dropdown.set_halign(gtk::Align::Fill);
    }
    playback_menu_content.append(&playback_grid);
    let playback_popover = gtk::Popover::new();
    playback_popover.set_child(Some(&playback_menu_content));
    playback_menu.set_popover(Some(&playback_popover));

    let playlist = gtk::ListBox::new();
    playlist.set_selection_mode(gtk::SelectionMode::None);
    playlist.add_css_class("playlist");
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_vexpand(true);
    scrolled.set_child(Some(&playlist));
    let list_heading = gtk::Label::new(Some("Playlist"));
    list_heading.set_xalign(0.0);
    list_heading.set_hexpand(true);
    list_heading.add_css_class("heading");
    let playlist_save = gtk::Button::from_icon_name("document-save-symbolic");
    playlist_save.set_tooltip_text(Some("Save the current queue as a playlist"));
    playlist_save.set_sensitive(false);
    playlist_save.add_css_class("flat");
    let playlist_clear = gtk::Button::from_icon_name("edit-clear-all-symbolic");
    playlist_clear.set_tooltip_text(Some("Clear the playlist and stop playback"));
    playlist_clear.set_sensitive(false);
    playlist_clear.add_css_class("flat");
    let playlist_export = gtk::Button::with_label("Export playlist…");
    playlist_export.set_sensitive(false);
    let playlist_overflow_content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    playlist_overflow_content.set_margin_top(6);
    playlist_overflow_content.set_margin_bottom(6);
    playlist_overflow_content.set_margin_start(6);
    playlist_overflow_content.set_margin_end(6);
    let playlist_library = gtk::Button::with_label("Open in Library");
    playlist_overflow_content.append(&playlist_export);
    playlist_overflow_content.append(&playlist_library);
    let playlist_overflow_popover = gtk::Popover::new();
    playlist_overflow_popover.set_child(Some(&playlist_overflow_content));
    let playlist_overflow = gtk::MenuButton::new();
    playlist_overflow.set_icon_name("open-menu-symbolic");
    playlist_overflow.set_tooltip_text(Some("More playlist actions"));
    playlist_overflow.set_popover(Some(&playlist_overflow_popover));
    let playlist_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    playlist_header.append(&list_heading);
    playlist_header.append(&playlist_save);
    playlist_header.append(&playlist_clear);
    playlist_header.append(&playlist_overflow);

    let status = gtk::Label::new(Some(""));
    status.set_xalign(0.0);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.add_css_class("dim-label");
    status.set_margin_top(4);
    status.set_margin_bottom(6);
    status.set_margin_start(12);
    status.set_margin_end(12);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(10);
    content.set_margin_bottom(10);
    content.set_margin_start(10);
    content.set_margin_end(10);
    let panel_rows = gtk::Box::new(gtk::Orientation::Vertical, 8);
    panel_rows.append(&controls);
    panel_rows.append(&tracks);
    let panel_rows_scroll = gtk::ScrolledWindow::new();
    panel_rows_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    panel_rows_scroll.set_propagate_natural_height(true);
    panel_rows_scroll.set_child(Some(&panel_rows));
    content.append(&media_overlay);
    content.append(&panel_rows_scroll);
    let playlist_panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
    playlist_panel.set_vexpand(true);
    playlist_panel.set_visible(false);
    playlist_panel.append(&playlist_header);
    playlist_panel.append(&scrolled);
    content.append(&playlist_panel);
    let playlist_panel_toggle = playlist_panel.clone();
    playlist_toggle.connect_toggled(move |button| {
        let visible = button.is_active();
        playlist_panel_toggle.set_visible(visible);
        button.set_icon_name(if visible {
            "view-conceal-symbolic"
        } else {
            "view-list-symbolic"
        });
        button.set_tooltip_text(Some(if visible {
            "Hide playlist"
        } else {
            "Show playlist"
        }));
    });
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header_bar);
    toolbar.add_bottom_bar(&status);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));

    let ui = Rc::new(Ui {
        client,
        window: window.clone(),
        header_bar: header_bar.clone(),
        video: video.clone(),
        album_art,
        album_art_frame: album_art_frame.clone(),
        album_art_natural: Rc::new(Cell::new((360, 360))),
        album_art_placeholder,
        panel_rows_scroll: panel_rows_scroll.clone(),
        controls,
        tracks,
        playlist_panel,
        playlist_toggle: playlist_toggle.clone(),
        playlist_save: playlist_save.clone(),
        playlist_clear: playlist_clear.clone(),
        playlist_export: playlist_export.clone(),
        panels_hidden: Cell::new(false),
        idle_inhibitor: RefCell::new(None),
        player: RefCell::new(local_player),
        header_title,
        play_button: play_button.clone(),
        header_play: header_play.clone(),
        previous: previous.clone(),
        next: next.clone(),
        queue: RefCell::new(Vec::new()),
        track_metadata: RefCell::new(HashMap::new()),
        queue_index: Cell::new(0),
        eos_handled: Cell::new(false),
        audio_labels: RefCell::new(Vec::new()),
        subtitle_labels: RefCell::new(Vec::new()),
        progress: progress.clone(),
        time,
        volume,
        audio,
        subtitle,
        speed,
        subtitle_delay,
        chapter,
        chapter_prev: chapter_prev.clone(),
        chapter_next: chapter_next.clone(),
        chapters: RefCell::new(Vec::new()),
        device: device.clone(),
        info,
        playlist,
        status,
        seek_source: RefCell::new(None),
        seek_pending: RefCell::new(None),
        inhibit: Rc::new(RefCell::new(false)),
        media_tags: RefCell::new(MediaTags::default()),
        current_media: RefCell::new(None),
        current_path: RefCell::new(None),
        remember_window: remember_window_flag,
        resume_enabled: Rc::new(Cell::new(resume_enabled)),
        close_to_tray: Rc::new(Cell::new(close_to_tray)),
        download_album_art: Rc::new(Cell::new(download_album_art)),
        decode_mode: Rc::new(Cell::new(decode_mode)),
        auto_load_subtitles: Rc::new(Cell::new(auto_load_subtitles)),
        tray_ready,
        mpris_snapshot,
        mpris_commands: RefCell::new(mpris_commands),
        last_resume_save: RefCell::new(None),
    });

    wire_open(&ui, &open_files);
    wire_transport(&ui, &play_button, &stop, &progress);
    wire_shortcuts(&ui);
    wire_queue(&ui);
    wire_tracks(&ui);
    wire_playback_extras(&ui, &load_subtitle);
    wire_library(&ui, &library_button);
    wire_playlist_controls(&ui, &playlist_library, &playlist_overflow_popover);
    let settings_app = app.clone();
    add_ui_action(&ui, "settings", move |ui| {
        settings::open(ui, &settings_app);
    });
    add_ui_action(&ui, "codec-details", |ui| show_media_details(ui));
    add_ui_action(&ui, "codec-support", |ui| show_codec_support(&ui.window));
    add_ui_action(&ui, "about", |ui| show_about(&ui.window));
    let responsive_art = ui.album_art_frame.clone();
    let responsive_art_natural = ui.album_art_natural.clone();
    let responsive_window = window.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
        let width = responsive_window.width();
        let height = responsive_window.height();
        if width <= 0 || height <= 0 {
            return ControlFlow::Continue;
        }
        let horizontal = (width - 80).max(140);
        let vertical = (height - 320).max(140);
        let natural = responsive_art_natural.get();
        let natural_max = natural.0.max(natural.1).max(140);
        let size = horizontal
            .min(vertical)
            .min(natural_max)
            .clamp(140, 360);
        responsive_art.set_size_request(size, size);
        ControlFlow::Continue
    });
    let full_ui = ui.clone();
    let fullscreen_icon = fullscreen.clone();
    window.connect_fullscreened_notify(move |window| {
        fullscreen_icon.set_icon_name(if window.is_fullscreen() {
            "view-restore-symbolic"
        } else {
            "view-fullscreen-symbolic"
        });
        show_panels(&full_ui, true);
    });
    wire_devices(&ui);
    let hide_ui = ui.clone();
    hide_panels.connect_clicked(move |_| {
        show_panels(&hide_ui, false);
    });
    let video_ui = ui.clone();
    let video_click = gtk::GestureClick::new();
    video_click.set_button(gtk::gdk::BUTTON_PRIMARY);
    video_click.connect_released(move |_, n_press, _, _| {
        if n_press == 2 {
            show_panels(&video_ui, video_ui.panels_hidden.get());
        }
    });
    ui.video.add_controller(video_click);
    let fullscreen_window = window.clone();
    fullscreen.connect_clicked(move |_| {
        if fullscreen_window.is_fullscreen() {
            fullscreen_window.unfullscreen();
        } else {
            fullscreen_window.fullscreen();
        }
    });
    let poll_ui = ui.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
        poll(&poll_ui);
        ControlFlow::Continue
    });
    let tray_ui = ui.clone();
    let tray_app = app.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
        while let Ok(action) = tray_receiver.try_recv() {
            match action {
                sirius_video_tray::Action::Show => tray_ui.window.present(),
                sirius_video_tray::Action::Hide => {
                    save_resume(&tray_ui);
                    tray_ui.window.set_visible(false);
                }
                sirius_video_tray::Action::Quit => {
                    save_resume(&tray_ui);
                    let _: Result<OkResult, _> =
                        tray_ui.client.call("system.shutdown", &EmptyParams {});
                    tray_app.quit();
                }
            }
        }
        ControlFlow::Continue
    });
    let close_ui = ui.clone();
    let close_client = ui.client.clone();
    window.connect_close_request(move |_| {
        save_resume(&close_ui);
        if close_ui.tray_ready {
            if !close_ui.close_to_tray.get() && !audio_playback_active(&close_ui) {
                let _: Result<OkResult, _> = close_client.call("system.shutdown", &EmptyParams {});
                return glib::Propagation::Proceed;
            }
            close_ui.window.set_visible(false);
            glib::Propagation::Stop
        } else {
            let _: Result<OkResult, _> = close_client.call("system.shutdown", &EmptyParams {});
            glib::Propagation::Proceed
        }
    });
    CURRENT_UI.with(|slot| {
        *slot.borrow_mut() = Some(ui.clone());
    });
    window.present();
}

fn show_panels(ui: &Rc<Ui>, visible: bool) {
    ui.header_bar.set_visible(visible);
    ui.panel_rows_scroll.set_visible(visible);
    ui.controls.set_visible(visible);
    ui.tracks.set_visible(visible);
    ui.status.set_visible(visible);
    ui.playlist_panel
        .set_visible(visible && ui.playlist_toggle.is_active());
    ui.panels_hidden.set(!visible);
}

fn add_ui_action<F>(ui: &Rc<Ui>, name: &str, handler: F)
where
    F: Fn(&Rc<Ui>) + 'static,
{
    let weak = Rc::downgrade(ui);
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| {
        if let Some(ui) = weak.upgrade() {
            handler(&ui);
        }
    });
    ui.window.add_action(&action);
}

fn wire_shortcuts(ui: &Rc<Ui>) {
    let u = ui.clone();
    let shortcut_window = ui.window.clone();
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::F10 || key == gtk::gdk::Key::h {
            show_panels(&u, u.panels_hidden.get());
            return glib::Propagation::Stop;
        }
        match key {
            gtk::gdk::Key::space => {
                let state = u.player.borrow().state();
                if state.state == "playing" {
                    let _ = u.player.borrow().pause();
                    save_resume(&u);
                } else {
                    let _ = u.player.borrow().play();
                }
                glib::Propagation::Stop
            }
            gtk::gdk::Key::Left => {
                let state = u.player.borrow().state();
                seek_to(&u, (state.position_ms - 5000).max(0));
                glib::Propagation::Stop
            }
            gtk::gdk::Key::Right => {
                let state = u.player.borrow().state();
                let target = if state.duration_ms > 0 {
                    (state.position_ms + 5000).min(state.duration_ms)
                } else {
                    state.position_ms + 5000
                };
                seek_to(&u, target);
                glib::Propagation::Stop
            }
            gtk::gdk::Key::F11 => {
                if u.window.is_fullscreen() {
                    u.window.unfullscreen();
                } else {
                    u.window.fullscreen();
                }
                glib::Propagation::Stop
            }
            gtk::gdk::Key::Escape => {
                if u.window.is_fullscreen() {
                    u.window.unfullscreen();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
            _ => glib::Propagation::Proceed,
        }
    });
    shortcut_window.add_controller(controller);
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
                let mut paths = Vec::new();
                for index in 0..model.n_items() {
                    if let Some(file) = model
                        .item(index)
                        .and_then(|item| item.downcast::<gtk::gio::File>().ok())
                        && let Some(path) = file.path()
                    {
                        paths.push(path);
                    }
                }
                open_paths(&ui, &paths);
            }
        });
    });
}

fn wire_library(ui: &Rc<Ui>, button: &gtk::Button) {
    let u = ui.clone();
    button.connect_clicked(move |_| open_library_window(&u));
}

fn wire_playlist_controls(ui: &Rc<Ui>, open_library: &gtk::Button, popover: &gtk::Popover) {
    let u = ui.clone();
    ui.playlist_save
        .connect_clicked(move |_| prompt_save_playlist(&u));
    let u = ui.clone();
    ui.playlist_clear
        .connect_clicked(move |_| clear_main_playlist(&u));
    let u = ui.clone();
    let close_popover = popover.clone();
    ui.playlist_export.connect_clicked(move |_| {
        close_popover.popdown();
        export_main_playlist(&u);
    });
    let u = ui.clone();
    let close_popover = popover.clone();
    open_library.connect_clicked(move |_| {
        close_popover.popdown();
        open_library_window(&u);
    });
}

fn queue_snapshot(queue: &[PlaylistItem]) -> Vec<PlaylistItemInput> {
    queue
        .iter()
        .map(|item| PlaylistItemInput {
            path: item.path.clone(),
            title: item.title.clone(),
            duration_ms: item.duration_ms,
        })
        .collect()
}

fn prompt_save_playlist(ui: &Rc<Ui>) {
    let items = ui.queue.borrow().clone();
    if items.is_empty() {
        ui.status.set_text("Playlist is empty");
        return;
    }
    let snapshot = queue_snapshot(&items);
    let dialog_window = gtk::Window::builder()
        .title("Save playlist")
        .transient_for(&ui.window)
        .modal(true)
        .default_width(380)
        .build();
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 8);
    box_.set_margin_top(16);
    box_.set_margin_bottom(16);
    box_.set_margin_start(16);
    box_.set_margin_end(16);
    let label = gtk::Label::new(Some("Playlist name"));
    label.set_xalign(0.0);
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("Playlist name"));
    entry.set_activates_default(true);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Save");
    save.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&save);
    box_.append(&label);
    box_.append(&entry);
    box_.append(&buttons);
    dialog_window.set_child(Some(&box_));
    dialog_window.set_default_widget(Some(&save));
    let close_dialog = dialog_window.clone();
    cancel.connect_clicked(move |_| close_dialog.close());
    let save_ui = ui.clone();
    let save_entry = entry.clone();
    let save_dialog = dialog_window.clone();
    save.connect_clicked(move |_| {
        let name = save_entry.text().to_string();
        if name.trim().is_empty() {
            save_ui.status.set_text("Enter a playlist name");
            return;
        }
        let params = PlaylistCreateFromItemsParams {
            name: name.clone(),
            items: snapshot.clone(),
        };
        match save_ui
            .client
            .call::<PlaylistCreateFromItemsResult>("playlist.create_from_items", &params)
        {
            Ok(playlist) => {
                save_ui.status.set_text(&format!(
                    "Saved playlist “{}” ({} item(s))",
                    playlist.name,
                    playlist.items.len()
                ));
                save_dialog.close();
            }
            Err(error) => save_ui
                .status
                .set_text(&format!("Save playlist failed: {error}")),
        }
    });
    dialog_window.present();
}

fn export_main_playlist(ui: &Rc<Ui>) {
    let items = ui.queue.borrow().clone();
    if items.is_empty() {
        ui.status.set_text("Playlist is empty");
        return;
    }
    let snapshot = queue_snapshot(&items);
    let dialog = gtk::FileDialog::new();
    dialog.set_title("Export playlist as M3U8");
    dialog.set_initial_name(Some("playlist.m3u8"));
    if let Some(directory) = last_directory(ui) {
        dialog.set_initial_folder(Some(&gtk::gio::File::for_path(&directory)));
    }
    let parent = ui.window.clone();
    let ui = ui.clone();
    dialog.save(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else { return };
        let Some(path) = file.path() else { return };
        if let Some(parent) = path.parent() {
            remember_directory(&ui, parent);
        }
        match ui.client.call::<PlaylistExportItemsResult>(
            "playlist.export_items",
            &PlaylistExportItemsParams {
                items: snapshot.clone(),
                path: path.to_string_lossy().to_string(),
                relative: Some(true),
                force: Some(true),
            },
        ) {
            Ok(result) => {
                if result.missing.is_empty() {
                    ui.status
                        .set_text(&format!("Exported {} item(s)", result.count));
                } else {
                    ui.status.set_text(&format!(
                        "Exported {} item(s); {} missing",
                        result.count,
                        result.missing.len()
                    ));
                }
            }
            Err(error) => ui.status.set_text(&format!("Export failed: {error}")),
        }
    });
}

fn clear_main_playlist(ui: &Rc<Ui>) {
    let has_items = !ui.queue.borrow().is_empty();
    if !has_items {
        return;
    }
    save_resume(ui);
    let _ = ui.player.borrow_mut().stop();
    ui.queue.borrow_mut().clear();
    ui.queue_index.set(0);
    ui.eos_handled.set(false);
    ui.header_title.set_title("Nothing playing");
    ui.header_title.set_subtitle("");
    refresh_main_playlist(ui);
    ui.status.set_text("Playlist cleared");
}

fn wire_devices(ui: &Rc<Ui>) {
    let state = ui.player.borrow().state();
    ui.volume.set_value(state.volume);
    let devices = ui.player.borrow().devices().unwrap_or_default();
    let names: Vec<String> = devices.iter().map(|device| device.name.clone()).collect();
    let saved = setting_string(&ui.client, "output_device");
    let selected = devices
        .iter()
        .position(|device| Some(&device.name) == saved.as_ref())
        .unwrap_or(0);
    if selected > 0 {
        let _ = ui.player.borrow().set_device(selected as i64);
    }
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let model = gtk::StringList::new(&refs);
    ui.device.set_model(Some(&model));
    ui.device.set_selected(selected as u32);
    let u = ui.clone();
    ui.device.connect_selected_notify(move |drop| {
        let index = drop.selected() as i64;
        let _ = u.player.borrow().set_device(index);
        if let Some(name) = names.get(index as usize) {
            let _ = u.client.call::<OkResult>(
                "settings.set",
                &SettingsSetParams {
                    key: "output_device".into(),
                    value: name.clone(),
                },
            );
        }
    });
}

fn show_about(parent: &adw::ApplicationWindow) {
    let window = adw::AboutWindow::builder()
        .transient_for(parent)
        .modal(true)
        .application_name("Pictor")
        .application_icon("org.siriusos.Pictor")
        .developer_name("Sirius OS")
        .version(env!("CARGO_PKG_VERSION"))
        .copyright("© 2026 Sirius OS contributors")
        .comments("Local video player for Sirius OS\nPowered by Rust, GTK4 and GStreamer")
        .website("https://github.com/jonathonp3/sirius-os-video")
        .license_type(gtk::License::MitX11)
        .build();
    window.present();
}

fn tag_entry(value: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_text(value);
    entry.set_hexpand(true);
    entry
}

fn show_tag_editor(ui: &Rc<Ui>, path: &Path, on_saved: Option<Rc<dyn Fn()>>) {
    let window = gtk::Window::builder()
        .title("Properties & tags")
        .transient_for(&ui.window)
        .default_width(540)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    let path_label = gtk::Label::new(Some(&path.to_string_lossy()));
    path_label.set_xalign(0.0);
    path_label.set_wrap(true);
    path_label.set_selectable(true);
    content.append(&path_label);
    let size = std::fs::metadata(path)
        .map(|metadata| format_size(metadata.len()))
        .unwrap_or_else(|_| "—".into());
    let file_info = gtk::Label::new(Some(&format!("File size: {size}")));
    file_info.set_xalign(0.0);
    file_info.add_css_class("dim-label");
    content.append(&file_info);
    let initial = match metadata::read_tag_fields(path) {
        Ok(fields) => fields,
        Err(error) => {
            let warning = gtk::Label::new(Some(&format!("Could not read existing tags: {error}")));
            warning.set_xalign(0.0);
            warning.set_wrap(true);
            warning.add_css_class("dim-label");
            content.append(&warning);
            metadata::TagFields::default()
        }
    };
    let title_entry = tag_entry(&initial.title);
    let artist_entry = tag_entry(&initial.artist);
    let album_entry = tag_entry(&initial.album);
    let album_artist_entry = tag_entry(&initial.album_artist);
    let track_entry = tag_entry(&initial.track_no);
    let disc_entry = tag_entry(&initial.disc_no);
    let year_entry = tag_entry(&initial.year);
    let genre_entry = tag_entry(&initial.genre);
    let grid = gtk::Grid::new();
    grid.set_row_spacing(8);
    grid.set_column_spacing(12);
    for (row, (label, entry)) in [
        ("Title", title_entry.clone()),
        ("Artist", artist_entry.clone()),
        ("Album", album_entry.clone()),
        ("Album artist", album_artist_entry.clone()),
        ("Track number", track_entry.clone()),
        ("Disc number", disc_entry.clone()),
        ("Year", year_entry.clone()),
        ("Genre", genre_entry.clone()),
    ]
    .into_iter()
    .enumerate()
    {
        let label = gtk::Label::new(Some(label));
        label.set_xalign(0.0);
        label.add_css_class("dim-label");
        grid.attach(&label, 0, row as i32, 1, 1);
        grid.attach(&entry, 1, row as i32, 1, 1);
    }
    content.append(&grid);
    let note = gtk::Label::new(Some(
        "Tags are written to this media file. Playlist titles are updated automatically.",
    ));
    note.set_xalign(0.0);
    note.set_wrap(true);
    note.add_css_class("dim-label");
    content.append(&note);
    let error = gtk::Label::new(None);
    error.set_xalign(0.0);
    error.set_wrap(true);
    error.set_visible(false);
    content.append(&error);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Save tags");
    save.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&save);
    content.append(&buttons);
    window.set_child(Some(&content));

    let window_cancel = window.clone();
    cancel.connect_clicked(move |_| window_cancel.close());
    let ui_save = ui.clone();
    let path_save = path.to_path_buf();
    let window_save = window.clone();
    let error_save = error.clone();
    let on_saved_save = on_saved.clone();
    save.connect_clicked(move |_| {
        let fields = metadata::TagFields {
            title: title_entry.text().to_string(),
            artist: artist_entry.text().to_string(),
            album: album_entry.text().to_string(),
            album_artist: album_artist_entry.text().to_string(),
            track_no: track_entry.text().to_string(),
            disc_no: disc_entry.text().to_string(),
            year: year_entry.text().to_string(),
            genre: genre_entry.text().to_string(),
        };
        if let Err(error) = metadata::write_tag_fields(&path_save, &fields) {
            error_save.set_text(&format!("Could not save tags: {error}"));
            error_save.set_visible(true);
            return;
        }
        let path_text = path_save.to_string_lossy().to_string();
        ui_save
            .track_metadata
            .borrow_mut()
            .insert(path_text.clone(), fields.clone());
        let display_title = if fields.title.trim().is_empty() {
            path_save
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        } else {
            fields.title.trim().to_string()
        };
        let _: Result<serde_json::Value, _> = ui_save.client.call(
            "playlist.update_title",
            &PlaylistUpdateTitleParams {
                path: path_text.clone(),
                title: display_title.clone(),
            },
        );
        if ui_save.current_path.borrow().as_deref() == Some(path_save.as_path()) {
            refresh_current_metadata(&ui_save, &path_save);
        }
        let mut queue_changed = false;
        for item in ui_save.queue.borrow_mut().iter_mut() {
            if item.path == path_text {
                item.title = display_title.clone();
                queue_changed = true;
            }
        }
        if queue_changed {
            refresh_main_playlist(&ui_save);
        }
        if let Some(callback) = &on_saved_save {
            callback();
        }
        ui_save.status.set_text(&format!(
            "Saved tags for {}",
            path_save
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ));
        window_save.close();
    });
    window.present();
}

fn show_media_details(ui: &Rc<Ui>) {
    let window = gtk::Window::builder()
        .title("Codecs & tags")
        .transient_for(&ui.window)
        .default_width(680)
        .default_height(740)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(20);
    content.set_margin_end(20);
    let state = ui.player.borrow().state();
    let path = state
        .uri
        .as_deref()
        .and_then(|uri| gst::glib::filename_from_uri(uri).ok().map(|(path, _)| path));
    let info = ui.current_media.borrow().clone();
    if let (Some(path), Some(info)) = (path, info) {
        content.append(&tool_section("FILE"));
        let file_grid = detail_grid();
        let mut row = 0;
        detail_row(&file_grid, row, "Path", path.to_string_lossy().to_string());
        row += 1;
        if let Ok(metadata) = std::fs::metadata(&path) {
            detail_row(&file_grid, row, "Size", format_size(metadata.len()));
            row += 1;
        }
        detail_row(&file_grid, row, "Duration", format_time(info.duration_ms));
        row += 1;
        detail_row(
            &file_grid,
            row,
            "Container",
            info.container
                .as_deref()
                .map(display_container)
                .unwrap_or_else(|| "—".into()),
        );
        content.append(&file_grid);

        content.append(&tool_section("CODECS"));
        let codec_grid = detail_grid();
        let mut row = 0;
        detail_row(
            &codec_grid,
            row,
            "Video",
            info.video_codec
                .as_deref()
                .map(display_codec)
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        let resolution = match (info.width, info.height) {
            (Some(width), Some(height)) => format!("{width}×{height}"),
            _ => "—".into(),
        };
        detail_row(&codec_grid, row, "Resolution", resolution);
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Video bitrate",
            info.bitrate
                .map(format_bitrate)
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Frame rate",
            info.frame_rate
                .map(|rate| format!("{rate:.2} fps"))
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Video depth",
            info.video_depth
                .map(|depth| format!("{depth}-bit"))
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Audio",
            info.audio_codec
                .as_deref()
                .map(display_codec)
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Audio bitrate",
            info.audio_bitrate
                .map(|rate| format_bitrate(rate as u64))
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Sample rate",
            info.sample_rate
                .map(|rate| format!("{rate} Hz"))
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Channels",
            info.audio_channels
                .map(|channels| channels.to_string())
                .unwrap_or_else(|| "—".into()),
        );
        row += 1;
        detail_row(
            &codec_grid,
            row,
            "Decode mode",
            ui.decode_mode.get().label().to_string(),
        );
        row += 1;
        let active_decoders = ui.player.borrow().active_decoders();
        detail_row(
            &codec_grid,
            row,
            "Active decoder",
            format_active_decoders(&active_decoders),
        );
        row += 1;
        let audio_tracks = if info.audio_tracks.is_empty() {
            "—".into()
        } else {
            info.audio_tracks
                .iter()
                .map(|track| track.label.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        detail_row(&codec_grid, row, "Audio tracks", audio_tracks);
        row += 1;
        let subtitle_tracks = if info.subtitle_tracks.is_empty() {
            "—".into()
        } else {
            info.subtitle_tracks
                .iter()
                .map(|track| track.label.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        detail_row(&codec_grid, row, "Subtitle tracks", subtitle_tracks);
        row += 1;
        let subtitle_languages = if info.subtitle_languages.is_empty() {
            "—".into()
        } else {
            info.subtitle_languages.join(", ")
        };
        detail_row(&codec_grid, row, "Subtitle languages", subtitle_languages);
        content.append(&codec_grid);

        let chapters = ui.player.borrow().chapters();
        if !chapters.is_empty() {
            content.append(&tool_section("CHAPTERS"));
            let chapter_grid = detail_grid();
            for (row, chapter) in chapters.iter().enumerate() {
                detail_row(
                    &chapter_grid,
                    row as i32,
                    &format_time(chapter.start_ms),
                    chapter.title.clone(),
                );
            }
            content.append(&chapter_grid);
        }

        content.append(&tool_section("TAGS"));
        if info.tags.is_empty() {
            let empty = gtk::Label::new(Some("No tags found in this file."));
            empty.set_xalign(0.0);
            empty.add_css_class("dim-label");
            content.append(&empty);
        } else {
            let tag_grid = detail_grid();
            for (row, tag) in info.tags.iter().enumerate() {
                detail_row(
                    &tag_grid,
                    row as i32,
                    &pretty_tag_key(&tag.key),
                    tag.value.clone(),
                );
            }
            content.append(&tag_grid);
        }
        let edit_tags = gtk::Button::with_label("Edit tags…");
        let ui_edit = ui.clone();
        let path_edit = path.clone();
        edit_tags.connect_clicked(move |_| {
            show_tag_editor(&ui_edit, &path_edit, None);
        });
        content.append(&edit_tags);
    } else {
        let empty = gtk::Label::new(Some(
            "No media loaded. Open a video or audio file to inspect its codecs and tags.",
        ));
        empty.set_wrap(true);
        empty.add_css_class("dim-label");
        content.append(&empty);
    }
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&content));
    window.set_child(Some(&scroll));
    window.present();
}

fn show_codec_support(parent: &adw::ApplicationWindow) {
    let window = gtk::Window::builder()
        .title("Codec support")
        .transient_for(parent)
        .default_width(640)
        .default_height(680)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(20);
    content.set_margin_end(20);
    let version = gst::version_string();
    let version = version.strip_prefix("GStreamer ").unwrap_or(&version);
    let intro = gtk::Label::new(Some(&format!(
        "Host GStreamer {version} — availability depends on installed plugins."
    )));
    intro.set_xalign(0.0);
    intro.set_wrap(true);
    intro.add_css_class("dim-label");
    content.append(&intro);
    content.append(&tool_section("VIDEO DECODERS"));
    content.append(&codec_support_grid(&[
        (
            "H.264 / AVC",
            &["avdec_h264", "vah264dec", "vaapih264dec", "openh264dec"],
        ),
        (
            "H.265 / HEVC",
            &[
                "avdec_h265",
                "avdec_hevc",
                "vah265dec",
                "vaapihevcdec",
                "v4l2slh265dec",
            ],
        ),
        ("VP8", &["vp8dec", "vavp8dec", "vaapivp8dec"]),
        ("VP9", &["vp9dec", "vavp9dec", "vaapivp9dec"]),
        ("AV1", &["dav1ddec", "avdec_av1", "vaav1dec", "vaapiav1dec"]),
        ("MPEG-2", &["mpeg2dec", "avdec_mpeg2video"]),
        ("MPEG-4", &["avdec_mpeg4"]),
        ("Theora", &["theoradec"]),
    ]));
    content.append(&tool_section("AUDIO DECODERS"));
    content.append(&codec_support_grid(&[
        ("AAC", &["avdec_aac", "faad", "fdkaacdec"]),
        ("MP3", &["mpg123audiodec", "avdec_mp3"]),
        ("Opus", &["opusdec"]),
        ("Vorbis", &["vorbisdec"]),
        ("FLAC", &["flacdec"]),
        ("AC-3", &["a52dec", "avdec_ac3"]),
        ("E-AC-3", &["avdec_eac3"]),
        ("DTS", &["avdec_dca"]),
        ("ALAC", &["avdec_alac"]),
    ]));
    content.append(&tool_section("CONTAINER DEMUXERS"));
    content.append(&codec_support_grid(&[
        ("MP4 / MOV", &["qtdemux"]),
        ("Matroska / WebM", &["matroskademux"]),
        ("AVI", &["avidemux"]),
        ("MPEG-TS", &["tsdemux"]),
        ("MPEG-PS", &["mpegpsdemux"]),
        ("Ogg", &["oggdemux"]),
        ("FLV", &["flvdemux"]),
    ]));
    let help = codec_install_help();
    content.append(&tool_section("HARDWARE ACCELERATION"));
    let hardware_intro = gtk::Label::new(Some(
        "Hardware decoding is optional. Pictor uses it when the GPU driver and GStreamer expose hardware decoders, and falls back to software decoding otherwise.",
    ));
    hardware_intro.set_xalign(0.0);
    hardware_intro.set_wrap(true);
    hardware_intro.add_css_class("dim-label");
    content.append(&hardware_intro);
    let hardware_grid = detail_grid();
    detail_row(
        &hardware_grid,
        0,
        "Supported GPUs",
        "AMD and Intel GPUs via VA-API. NVIDIA GPUs use the driver-provided NVDEC path instead of these Mesa packages.".into(),
    );
    detail_row(
        &hardware_grid,
        1,
        "mesa-va-drivers-freeworld",
        "VA-API drivers for AMD/Intel GPUs, including codec support omitted from Fedora's default Mesa build.".into(),
    );
    detail_row(
        &hardware_grid,
        2,
        "mesa-vulkan-drivers-freeworld",
        "Full Vulkan drivers for AMD/Intel GPUs; used by Vulkan-based rendering and video paths, not a codec by itself.".into(),
    );
    detail_row(
        &hardware_grid,
        3,
        "gstreamer1-plugins-bad-free",
        "On GStreamer 1.28+, provides the VA-API plugin and vah264dec, vah265dec, vavp9dec, and vaav1dec. Older Fedora releases may use gstreamer1-vaapi for legacy vaapi*dec elements.".into(),
    );
    content.append(&hardware_grid);
    codec_command_row(
        &content,
        "Install Mesa hardware acceleration drivers (AMD/Intel)",
        &help.acceleration_command,
        "Copy command",
    );
    let hardware_note = gtk::Label::new(Some(
        "Hardware decoder availability depends on the GPU, kernel driver, and installed GStreamer plugins. The Mesa freeworld packages come from RPM Fusion Free.",
    ));
    hardware_note.set_xalign(0.0);
    hardware_note.set_wrap(true);
    hardware_note.add_css_class("dim-label");
    content.append(&hardware_note);
    content.append(&tool_section("INSTALL HELP"));
    let help_platform = gtk::Label::new(Some(&help.platform));
    help_platform.set_xalign(0.0);
    help_platform.add_css_class("dim-label");
    content.append(&help_platform);
    codec_command_row(
        &content,
        "Step 1 — Enable RPM Fusion Free (skip if already enabled)",
        &help.repository_command,
        "Copy Step 1",
    );
    codec_command_row(
        &content,
        "Step 2 — Install Pictor codec packages",
        &help.install_command,
        "Copy Step 2",
    );
    let help_note = gtk::Label::new(Some(help.note));
    help_note.set_xalign(0.0);
    help_note.set_wrap(true);
    help_note.add_css_class("dim-label");
    content.append(&help_note);
    content.append(&tool_section("AFTER INSTALL"));
    let after_install = gtk::Label::new(Some(
        "Restart Pictor after installation (reboot if required). Reopen Tools → Codec support and confirm the decoder rows show elements such as avdec_h264, dav1ddec, or vaapih264dec instead of Missing. Pictor uses hardware decoders when the GPU exposes them.",
    ));
    after_install.set_xalign(0.0);
    after_install.set_wrap(true);
    after_install.add_css_class("dim-label");
    content.append(&after_install);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&content));
    window.set_child(Some(&scroll));
    window.present();
}

struct CodecInstallHelp {
    platform: String,
    repository_command: String,
    install_command: String,
    acceleration_command: String,
    note: &'static str,
}

fn codec_install_help() -> CodecInstallHelp {
    if Path::new("/run/ostree-booted").exists() {
        CodecInstallHelp {
            platform: "Detected: Fedora Silverblue / Fedora Atomic".into(),
            repository_command: format_install_command(
                "sudo rpm-ostree install",
                &[RPM_FUSION_FREE_RELEASE],
                true,
            ),
            install_command: format_install_command(
                "sudo rpm-ostree install",
                &FEDORA_CODEC_PACKAGES,
                true,
            ),
            acceleration_command: format_install_command(
                "sudo rpm-ostree install",
                &FEDORA_ACCELERATION_PACKAGES,
                true,
            ),
            note: "Step 1 and Step 2 include the required reboots. Skip Step 1 if RPM Fusion Free is already enabled.",
        }
    } else {
        CodecInstallHelp {
            platform: "Detected: Fedora Workstation".into(),
            repository_command: format_install_command(
                "sudo dnf install",
                &[RPM_FUSION_FREE_RELEASE],
                false,
            ),
            install_command: format_install_command(
                "sudo dnf install",
                &FEDORA_CODEC_PACKAGES,
                false,
            ),
            acceleration_command: format_install_command(
                "sudo dnf install",
                &FEDORA_ACCELERATION_PACKAGES,
                false,
            ),
            note: "Skip Step 1 if RPM Fusion Free is already enabled. Restart Pictor after Step 2.",
        }
    }
}

fn format_install_command(prefix: &str, packages: &[&str], reboot: bool) -> String {
    let mut command = format!("{prefix} \\\n");
    for (index, package) in packages.iter().enumerate() {
        command.push_str("  ");
        command.push_str(package);
        if index + 1 != packages.len() {
            command.push_str(" \\");
        }
        command.push('\n');
    }
    if reboot {
        command.push_str("systemctl reboot");
    }
    command.trim_end().to_string()
}

fn codec_command_row(parent: &gtk::Box, title: &str, command: &str, copy_label: &str) {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let title_label = gtk::Label::new(Some(title));
    title_label.set_xalign(0.0);
    title_label.add_css_class("dim-label");
    let command_label = gtk::Label::new(Some(command));
    command_label.set_xalign(0.0);
    command_label.set_wrap(true);
    command_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    command_label.set_selectable(true);
    command_label.add_css_class("monospace");
    let copy_button = gtk::Button::with_label(copy_label);
    copy_button.set_halign(gtk::Align::Start);
    let command_for_copy = command.to_string();
    let reset_label = copy_label.to_string();
    copy_button.connect_clicked(move |button| {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&command_for_copy);
        }
        button.set_label("Copied");
        let reset_button = button.clone();
        let reset_label = reset_label.clone();
        glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            reset_button.set_label(&reset_label);
        });
    });
    row.append(&title_label);
    row.append(&command_label);
    row.append(&copy_button);
    parent.append(&row);
}

fn codec_support_grid(rows: &[(&str, &[&str])]) -> gtk::Grid {
    let grid = detail_grid();
    for (row, (label, elements)) in rows.iter().enumerate() {
        let available: Vec<&str> = elements
            .iter()
            .copied()
            .filter(|element| gst::ElementFactory::find(element).is_some())
            .collect();
        let status = if available.is_empty() {
            "Missing".to_string()
        } else {
            available.join(", ")
        };
        detail_row(&grid, row as i32, label, status);
    }
    grid
}

fn format_active_decoders(decoders: &[ActiveDecoder]) -> String {
    if decoders.is_empty() {
        return "—".into();
    }
    decoders
        .iter()
        .map(|decoder| {
            if decoder.hardware {
                format!("{} (hardware)", decoder.name)
            } else {
                decoder.name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_section(title: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("section-title");
    label
}

fn detail_grid() -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.set_column_spacing(18);
    grid.set_row_spacing(6);
    grid.set_hexpand(true);
    grid
}

fn detail_row(grid: &gtk::Grid, row: i32, label: &str, value: String) {
    let key = gtk::Label::new(Some(label));
    key.set_xalign(0.0);
    key.set_valign(gtk::Align::Start);
    key.add_css_class("dim-label");
    let value = gtk::Label::new(Some(&value));
    value.set_xalign(0.0);
    value.set_selectable(true);
    value.set_wrap(true);
    value.set_hexpand(true);
    grid.attach(&key, 0, row, 1, 1);
    grid.attach(&value, 1, row, 1, 1);
}

fn pretty_tag_key(key: &str) -> String {
    let mut result = String::new();
    let mut uppercase = true;
    for character in key.replace(['-', '_'], " ").chars() {
        if character.is_whitespace() {
            result.push(' ');
            uppercase = true;
        } else if uppercase {
            result.extend(character.to_uppercase());
            uppercase = false;
        } else {
            result.push(character);
        }
    }
    result
}

fn display_container(container: &str) -> String {
    match container {
        "video/x-matroska" => "Matroska".into(),
        "video/quicktime" | "video/mp4" => "MP4 / QuickTime".into(),
        "video/webm" => "WebM".into(),
        "video/x-msvideo" => "AVI".into(),
        "video/mpeg" => "MPEG".into(),
        "audio/x-flac" => "FLAC".into(),
        other => other.to_string(),
    }
}

fn display_codec(codec: &str) -> String {
    match codec {
        "video/x-h264" => "H.264 / AVC".into(),
        "video/x-h265" => "H.265 / HEVC".into(),
        "video/x-vp8" => "VP8".into(),
        "video/x-vp9" => "VP9".into(),
        "video/x-av1" => "AV1".into(),
        "video/x-mpeg2" | "video/mpeg" => "MPEG-2".into(),
        "video/x-mpeg4" | "video/x-msmpeg4" => "MPEG-4".into(),
        "audio/x-aac" => "AAC".into(),
        "audio/x-alac" => "ALAC".into(),
        "audio/mpeg" | "audio/x-mp3" => "MP3".into(),
        "audio/x-opus" => "Opus".into(),
        "audio/x-vorbis" => "Vorbis".into(),
        "audio/x-flac" => "FLAC".into(),
        "audio/x-ac3" => "AC-3".into(),
        "audio/x-eac3" => "E-AC-3".into(),
        "audio/x-dts" => "DTS".into(),
        other => other.to_string(),
    }
}

fn format_bitrate(bitrate: u64) -> String {
    if bitrate >= 1_000_000 {
        format!("{:.2} Mbps", bitrate as f64 / 1_000_000.0)
    } else if bitrate >= 1_000 {
        format!("{:.0} kbps", bitrate as f64 / 1_000.0)
    } else if bitrate > 0 {
        format!("{bitrate} bps")
    } else {
        "—".into()
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn wire_transport(
    ui: &Rc<Ui>,
    play_button: &gtk::Button,
    stop: &gtk::Button,
    progress: &gtk::Scale,
) {
    let u = ui.clone();
    play_button.connect_clicked(move |_| {
        let state = u.player.borrow().state();
        if state.state == "playing" {
            let _ = u.player.borrow().pause();
            save_resume(&u);
        } else {
            let _ = u.player.borrow().play();
        }
    });
    let u = ui.clone();
    ui.header_play.connect_clicked(move |_| {
        let state = u.player.borrow().state();
        if state.state == "playing" {
            let _ = u.player.borrow().pause();
            save_resume(&u);
        } else {
            let _ = u.player.borrow().play();
        }
    });
    let u = ui.clone();
    stop.connect_clicked(move |_| {
        save_resume(&u);
        let _ = u.player.borrow_mut().stop();
        u.header_title.set_title("Nothing playing");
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
            if let Some(position) = delayed.seek_pending.borrow().as_ref() {
                let _ = position;
            }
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
        u.player.borrow().set_volume(scale.value());
        let _ = u.client.call::<OkResult>(
            "settings.set",
            &SettingsSetParams {
                key: "volume".into(),
                value: scale.value().to_string(),
            },
        );
    });
}

fn seek_to(ui: &Rc<Ui>, position_ms: i64) {
    if let Err(error) = ui.player.borrow().seek(position_ms) {
        ui.status.set_text(&format!("Seek failed: {error}"));
    }
    if ui.seek_pending.borrow().is_some() && ui.seek_source.borrow().is_none() {
        let delayed = ui.clone();
        let source = glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            *delayed.seek_source.borrow_mut() = None;
            if let Some(position) = delayed.seek_pending.borrow_mut().take() {
                seek_to(&delayed, position);
            }
            ControlFlow::Break
        });
        *ui.seek_source.borrow_mut() = Some(source);
    }
    save_resume(ui);
}

fn wire_tracks(ui: &Rc<Ui>) {
    let u = ui.clone();
    ui.audio.connect_selected_notify(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        u.player.borrow().set_audio(combo.selected() as i64);
    });
    let u = ui.clone();
    ui.subtitle.connect_selected_notify(move |combo| {
        if *u.inhibit.borrow() {
            return;
        }
        u.player.borrow().set_subtitle(combo.selected() as i64 - 1);
    });
}

fn wire_playback_extras(ui: &Rc<Ui>, load_subtitle: &gtk::Button) {
    let u = ui.clone();
    ui.speed.connect_selected_notify(move |drop| {
        let rate = SPEED_RATES
            .get(drop.selected() as usize)
            .copied()
            .unwrap_or(1.0);
        let _ = u.player.borrow_mut().set_rate(rate);
        set_setting(&u.client, "playback_rate", rate.to_string());
    });
    let u = ui.clone();
    ui.subtitle_delay.connect_value_changed(move |spin| {
        let delay = spin.value().round() as i64;
        u.player.borrow_mut().set_subtitle_delay(delay);
        set_setting(&u.client, "subtitle_delay_ms", delay.to_string());
    });
    let u = ui.clone();
    ui.chapter.connect_selected_notify(move |drop| {
        if *u.inhibit.borrow() {
            return;
        }
        let start = u
            .chapters
            .borrow()
            .get(drop.selected() as usize)
            .map(|chapter| chapter.start_ms);
        if let Some(start) = start {
            seek_to(&u, start);
        }
    });
    let u = ui.clone();
    ui.chapter_prev
        .connect_clicked(move |_| jump_chapter(&u, -1));
    let u = ui.clone();
    ui.chapter_next
        .connect_clicked(move |_| jump_chapter(&u, 1));
    let u = ui.clone();
    load_subtitle.connect_clicked(move |_| {
        if u.player.borrow().state().uri.is_none() {
            u.status.set_text("Open media before loading subtitles");
            return;
        }
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Load subtitle file");
        let parent = u.window.clone();
        let ui = u.clone();
        dialog.open(Some(&parent), gtk::gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            let Some(path) = file.path() else { return };
            let Ok(uri) = gst::glib::filename_to_uri(&path, None) else {
                ui.status.set_text("Invalid subtitle path");
                return;
            };
            if let Err(error) = ui.player.borrow_mut().set_subtitle_file(&uri) {
                ui.status
                    .set_text(&format!("Subtitle load failed: {error}"));
            } else {
                ui.status
                    .set_text(&format!("Loaded subtitle {}", path.display()));
            }
        });
    });
}

fn jump_chapter(ui: &Rc<Ui>, delta: isize) {
    let position = ui.player.borrow().state().position_ms;
    let chapters = ui.player.borrow().chapters();
    if chapters.is_empty() {
        return;
    }
    let target = if delta > 0 {
        chapters
            .iter()
            .find(|chapter| chapter.start_ms > position + 250)
            .map(|chapter| chapter.start_ms)
    } else {
        chapters
            .iter()
            .rev()
            .find(|chapter| chapter.start_ms + 250 < position)
            .map(|chapter| chapter.start_ms)
    };
    if let Some(target) = target {
        seek_to(ui, target);
    }
}

fn track_title(path: &std::path::Path) -> String {
    metadata::read_tag_fields(path)
        .ok()
        .map(|fields| fields.title.trim().to_string())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        })
}

fn playlist_tags(ui: &Rc<Ui>, path: &Path) -> metadata::TagFields {
    let key = path.to_string_lossy().to_string();
    if let Some(fields) = ui.track_metadata.borrow().get(&key) {
        return fields.clone();
    }
    let fields = metadata::read_tag_fields(path).unwrap_or_default();
    ui.track_metadata.borrow_mut().insert(key, fields.clone());
    fields
}

fn playlist_metadata_text(fields: &metadata::TagFields) -> String {
    fn value_or_dash(value: &str) -> &str {
        let value = value.trim();
        if value.is_empty() { "—" } else { value }
    }
    format!(
        "Album: {} · Genre: {} · Year: {}",
        value_or_dash(&fields.album),
        value_or_dash(&fields.genre),
        value_or_dash(&fields.year)
    )
}

fn track_row(
    ui: &Rc<Ui>,
    path: &std::path::Path,
    title: &str,
    queue_index: usize,
) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let fields = playlist_tags(ui, path);
    let metadata = playlist_metadata_text(&fields);
    let title_label = gtk::Label::new(Some(title));
    title_label.set_xalign(0.0);
    title_label.set_hexpand(true);
    title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let metadata_label = gtk::Label::new(Some(&metadata));
    metadata_label.set_xalign(0.0);
    metadata_label.set_hexpand(true);
    metadata_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    metadata_label.add_css_class("dim-label");
    metadata_label.set_tooltip_text(Some(&metadata));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
    content.set_hexpand(true);
    content.append(&title_label);
    content.append(&metadata_label);
    row.set_child(Some(&content));
    let path = path.to_path_buf();
    let ui = ui.clone();
    let ui_click = ui.clone();
    let click = gtk::GestureClick::new();
    click.connect_released(move |_, _, _, _| {
        play_queue_index(&ui_click, queue_index);
    });
    row.add_controller(click);
    let ui_menu = ui.clone();
    let path_menu = path.clone();
    let row_menu = row.clone();
    let right = gtk::GestureClick::new();
    right.set_button(3);
    right.connect_pressed(move |_, _, _, _| {
        let popover = gtk::Popover::new();
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 4);
        menu.set_margin_top(6);
        menu.set_margin_bottom(6);
        menu.set_margin_start(6);
        menu.set_margin_end(6);
        let play = gtk::Button::with_label("Play");
        let play_ui = ui_menu.clone();
        play.connect_clicked(move |_| {
            play_queue_index(&play_ui, queue_index);
        });
        let properties = gtk::Button::with_label("Properties & Tags…");
        let properties_ui = ui_menu.clone();
        let properties_path = path_menu.clone();
        let properties_popover = popover.clone();
        properties.connect_clicked(move |_| {
            properties_popover.popdown();
            show_tag_editor(&properties_ui, &properties_path, None);
        });
        menu.append(&play);
        menu.append(&properties);
        popover.set_child(Some(&menu));
        popover.set_parent(&row_menu);
        popover.popup();
    });
    row.add_controller(right);
    row
}

fn refresh_main_playlist(ui: &Rc<Ui>) {
    clear_list(&ui.playlist);
    let items = ui.queue.borrow().clone();
    let has_items = !items.is_empty();
    ui.playlist_save.set_sensitive(has_items);
    ui.playlist_clear.set_sensitive(has_items);
    ui.playlist_export.set_sensitive(has_items);
    for (index, item) in items.iter().enumerate() {
        ui.playlist
            .append(&track_row(ui, Path::new(&item.path), &item.title, index));
    }
}

fn play_queue_index(ui: &Rc<Ui>, index: usize) {
    let path = ui
        .queue
        .borrow()
        .get(index)
        .map(|item| PathBuf::from(&item.path));
    let Some(path) = path else {
        return;
    };
    ui.queue_index.set(index);
    ui.eos_handled.set(false);
    open_path(ui, &path);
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
    refresh_main_playlist(ui);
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

fn open_file_append(ui: &Rc<Ui>, path: &std::path::Path) {
    let mut queue = ui.queue.borrow_mut();
    let index = queue.len();
    queue.push(PlaylistItem {
        entry_id: index as i64,
        position: index as i64,
        path: path.to_string_lossy().to_string(),
        title: track_title(path),
        duration_ms: 0,
    });
    drop(queue);
    ui.queue_index.set(index);
    ui.eos_handled.set(false);
    refresh_main_playlist(ui);
    open_path(ui, path);
}

fn find_matching_subtitle(path: &std::path::Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_string_lossy();
    let directory = path.parent()?;
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        let candidate = entry.path();
        if !candidate.is_file() {
            continue;
        }
        let Some(candidate_stem) = candidate.file_stem() else {
            continue;
        };
        if candidate_stem.to_string_lossy() != stem {
            continue;
        }
        let Some(extension) = candidate.extension() else {
            continue;
        };
        let extension = extension.to_string_lossy().to_ascii_lowercase();
        if let Some(index) = ["srt", "vtt", "ass", "ssa"]
            .iter()
            .position(|candidate| *candidate == extension)
        {
            candidates.push((index, candidate));
        }
    }
    candidates
        .into_iter()
        .min_by_key(|(index, _)| *index)
        .map(|(_, candidate)| candidate)
}

fn open_paths(ui: &Rc<Ui>, paths: &[PathBuf]) {
    let paths: Vec<PathBuf> = {
        let mut seen = HashSet::new();
        paths
            .iter()
            .filter(|path| seen.insert((*path).clone()))
            .cloned()
            .collect()
    };
    let paths = paths.as_slice();
    if paths.is_empty() {
        return;
    }
    let base = ui.queue.borrow().len();
    let active = matches!(
        ui.player.borrow().state().state.as_str(),
        "playing" | "paused"
    );
    let starts_playback = base == 0 || !active;
    let items: Vec<PlaylistItem> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| PlaylistItem {
            entry_id: (base + index) as i64,
            position: (base + index) as i64,
            path: path.to_string_lossy().to_string(),
            title: track_title(path),
            duration_ms: 0,
        })
        .collect();
    if base == 0 {
        *ui.queue.borrow_mut() = items;
        ui.queue_index.set(0);
    } else {
        ui.queue.borrow_mut().extend(items);
        if starts_playback {
            ui.queue_index.set(base);
        }
    }
    ui.eos_handled.set(false);
    refresh_main_playlist(ui);
    if let Some(parent) = paths[0].parent() {
        remember_directory(ui, parent);
    }
    if starts_playback {
        open_path(ui, &paths[0]);
    } else {
        ui.status
            .set_text(&format!("Added {} item(s) to playlist", paths.len()));
    }
}

fn open_path(ui: &Rc<Ui>, path: &std::path::Path) {
    save_resume(ui);
    *ui.current_path.borrow_mut() = Some(path.to_path_buf());
    let Ok(uri) = gst::glib::filename_to_uri(path, None) else {
        ui.status.set_text("Invalid file path");
        return;
    };
    let matched_subtitle = if ui.auto_load_subtitles.get() {
        find_matching_subtitle(path)
    } else {
        None
    };
    let subtitle_uri = matched_subtitle
        .as_ref()
        .and_then(|subtitle| gst::glib::filename_to_uri(subtitle, None).ok());
    if let Err(error) = ui
        .player
        .borrow_mut()
        .open(uri.as_str(), subtitle_uri.as_deref())
    {
        ui.status.set_text(&format!("Open failed: {error}"));
        return;
    }
    let info = ui.player.borrow_mut().info(uri.as_str()).ok();
    *ui.current_media.borrow_mut() = info.clone();
    if let Some(info) = &info {
        *ui.media_tags.borrow_mut() = MediaTags {
            title: info.title.clone(),
            artist: info.artist.clone(),
            album: info.album.clone(),
        };
        ui.info.set_text(&media_summary(info));
    } else {
        *ui.media_tags.borrow_mut() = MediaTags::default();
        ui.info.set_text("No media loaded");
    }
    update_album_art(ui, path, info.as_ref());
    if ui.resume_enabled.get() {
        let resume = ui
            .client
            .call::<ResumeGetResult>(
                "resume.get",
                &ResumeGetParams {
                    path: path.to_string_lossy().to_string(),
                },
            )
            .ok()
            .and_then(|result| result.position_ms);
        let duration = info.as_ref().map(|value| value.duration_ms).unwrap_or(0);
        if let Some(position) = resume
            .filter(|position| *position > 1_000 && (duration == 0 || *position < duration - 5_000))
            && ui.player.borrow().seek(position).is_ok()
        {
            ui.status
                .set_text(&format!("Resumed at {}", format_time(position)));
        }
    }
    if let Err(error) = ui.player.borrow().play() {
        ui.status.set_text(&format!("Play failed: {error}"));
        return;
    }
    if let Some(subtitle) = matched_subtitle {
        ui.status.set_text(&format!(
            "Auto-loaded subtitle: {}",
            subtitle.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    remember_recent(ui, path);
    let title = info
        .as_ref()
        .and_then(|value| value.title.clone())
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    ui.header_title.set_title(&title);
}

fn media_summary(info: &MediaInfo) -> String {
    let video = match (info.width, info.height) {
        (Some(width), Some(height)) => format!("{width}×{height}"),
        _ => "audio only".into(),
    };
    format!(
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
    )
}

fn is_audio_only(info: &MediaInfo) -> bool {
    info.width.is_none() && info.height.is_none()
}

fn set_audio_art(ui: &Rc<Ui>, art: Option<&Path>, audio_only: bool) {
    if !audio_only {
        ui.video.set_visible(true);
        ui.album_art_frame.set_visible(false);
        ui.album_art_placeholder.set_visible(false);
        return;
    }
    ui.video.set_visible(false);
    match art {
        Some(path) => {
            ui.album_art.set_filename(Some(path));
            if let Some(texture) = ui
                .album_art
                .paintable()
                .and_then(|paintable| paintable.downcast::<gtk::gdk::Texture>().ok())
            {
                ui.album_art_natural
                    .set((texture.width(), texture.height()));
            }
            ui.album_art_frame.set_visible(true);
            ui.album_art_placeholder.set_visible(false);
        }
        None => {
            ui.album_art_frame.set_visible(false);
            ui.album_art_placeholder.set_visible(true);
        }
    }
}

fn update_album_art(ui: &Rc<Ui>, path: &Path, info: Option<&MediaInfo>) {
    let Some(info) = info.filter(|info| is_audio_only(info)) else {
        set_audio_art(ui, None, false);
        return;
    };
    if let Some(art) = metadata::local_art(path) {
        set_audio_art(ui, Some(&art), true);
        return;
    }
    set_audio_art(ui, None, true);
    if !ui.download_album_art.get() {
        return;
    }
    let mut artist = info.artist.clone().unwrap_or_default();
    let mut album = info.album.clone().unwrap_or_default();
    let mut title = info.title.clone().unwrap_or_default();
    if artist.is_empty() && album.is_empty() && title.is_empty()
        && let Ok(fields) = metadata::read_tag_fields(path)
    {
        artist = fields.artist;
        album = fields.album;
        title = fields.title;
    }
    if artist.is_empty() && album.is_empty() && title.is_empty() {
        return;
    }
    let current_path = path.to_path_buf();
    std::thread::spawn(move || {
        let result = metadata::online_art(&artist, &album, &title);
        glib::MainContext::default().invoke(move || {
            let Some(ui) = CURRENT_UI.with(|slot| slot.borrow().clone()) else {
                return;
            };
            if ui.current_path.borrow().as_deref() != Some(current_path.as_path()) {
                return;
            }
            match result {
                Ok(art) => set_audio_art(&ui, Some(&art), true),
                Err(error) => eprintln!("album art lookup failed: {error}"),
            }
        });
    });
}

fn refresh_current_album_art(ui: &Rc<Ui>) {
    let path = ui.current_path.borrow().clone();
    let info = ui.current_media.borrow().clone();
    if let Some(path) = path {
        update_album_art(ui, &path, info.as_ref());
    }
}

fn refresh_current_metadata(ui: &Rc<Ui>, path: &Path) {
    let Ok(uri) = gst::glib::filename_to_uri(path, None) else {
        return;
    };
    let info = ui.player.borrow_mut().info(uri.as_str()).ok();
    *ui.current_media.borrow_mut() = info.clone();
    if let Some(info) = info.as_ref() {
        *ui.media_tags.borrow_mut() = MediaTags {
            title: info.title.clone(),
            artist: info.artist.clone(),
            album: info.album.clone(),
        };
        ui.info.set_text(&media_summary(info));
        let title = info
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            });
        ui.header_title.set_title(&title);
    }
    update_album_art(ui, path, info.as_ref());
}

fn audio_playback_active(ui: &Rc<Ui>) -> bool {
    let state = ui.player.borrow().state();
    if state.uri.is_none()
        || state.eos
        || (state.state != "playing" && state.state != "paused")
    {
        return false;
    }
    ui.current_media
        .borrow()
        .as_ref()
        .is_some_and(is_audio_only)
}

fn sync_idle_inhibitor(ui: &Rc<Ui>, playing: bool) {
    if playing {
        if ui.idle_inhibitor.borrow().is_none() {
            if let Some(inhibitor) = IdleInhibitor::acquire() {
                *ui.idle_inhibitor.borrow_mut() = Some(inhibitor);
            }
        }
    } else if let Some(inhibitor) = ui.idle_inhibitor.borrow_mut().take() {
        inhibitor.release();
    }
}

fn poll(ui: &Rc<Ui>) {
    handle_mpris_commands(ui);
    let state = ui.player.borrow().state();
    sync_idle_inhibitor(ui, state.state == "playing" && !state.eos);
    let hardware_error = ui.player.borrow().take_hardware_error();
    if let Some(error) = hardware_error {
        if ui.decode_mode.get() != DecodeMode::SoftwareOnly {
            apply_decode_mode(DecodeMode::SoftwareOnly);
            ui.decode_mode.set(DecodeMode::SoftwareOnly);
            set_setting(
                &ui.client,
                "decode_mode",
                DecodeMode::SoftwareOnly.setting_value(),
            );
            ui.status
                .set_text("Hardware decoder failed; switched to software decoding");
            if let Err(reload_error) = ui.player.borrow_mut().reload_for_decode_mode() {
                ui.status
                    .set_text(&format!("Hardware fallback failed: {reload_error}"));
            }
            eprintln!("hardware decoder failed, falling back to software: {error}");
        } else {
            ui.status.set_text(&format!("Playback error: {error}"));
        }
    }
    maybe_save_resume(ui, &state);
    let queue_text = {
        let queue = ui.queue.borrow();
        if queue.is_empty() {
            String::new()
        } else {
            let index = ui.queue_index.get().min(queue.len() - 1);
            let title = queue
                .get(index)
                .map(|item| item.title.clone())
                .unwrap_or_else(|| "Untitled".into());
            format!("Queue {}/{} · {}", index + 1, queue.len(), title)
        }
    };
    ui.header_title.set_subtitle(&queue_text);
    let playing = state.state == "playing";
    ui.play_button.set_icon_name(if playing {
        "media-playback-pause-symbolic"
    } else {
        "media-playback-start-symbolic"
    });
    ui.play_button
        .set_tooltip_text(Some(if playing { "Pause" } else { "Play" }));
    ui.header_play.set_icon_name(if playing {
        "media-playback-pause-symbolic"
    } else {
        "media-playback-start-symbolic"
    });
    ui.header_play
        .set_tooltip_text(Some(if playing { "Pause" } else { "Play" }));
    ui.progress.set_range(0.0, state.duration_ms.max(1) as f64);
    if ui.seek_pending.borrow().is_none() && !ui.progress.has_focus() {
        ui.progress.set_value(state.position_ms as f64);
    }
    let pending_position = *ui.seek_pending.borrow();
    let display_position = pending_position.unwrap_or(state.position_ms);
    let mut time_text = format!(
        "{} / {}",
        format_time(display_position),
        format_time(state.duration_ms)
    );
    if pending_position.is_some() {
        let chapters = ui.player.borrow().chapters();
        if let Some(chapter) = chapters
            .iter()
            .rev()
            .find(|chapter| chapter.start_ms <= display_position)
        {
            time_text.push_str(&format!(" · {}", chapter.title));
        }
    }
    ui.time.set_text(&time_text);
    if state.eos {
        if !ui.eos_handled.get() {
            ui.eos_handled.set(true);
            play_step(ui, 1, false);
        }
    } else {
        ui.eos_handled.set(false);
    }
    *ui.inhibit.borrow_mut() = true;
    let audio_labels: Vec<String> = if state.audio_tracks.is_empty() {
        vec!["No audio track".into()]
    } else {
        state
            .audio_tracks
            .iter()
            .map(|track| track.label.clone())
            .collect()
    };
    let audio_target = state.current_audio.max(0) as u32;
    if *ui.audio_labels.borrow() != audio_labels || ui.audio.selected() != audio_target {
        let refs: Vec<&str> = audio_labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.audio.set_model(Some(&model));
        if !state.audio_tracks.is_empty() {
            ui.audio.set_selected(audio_target);
        }
        *ui.audio_labels.borrow_mut() = audio_labels;
    }
    let mut subtitle_labels = vec!["Off".to_string()];
    subtitle_labels.extend(
        state
            .subtitle_tracks
            .iter()
            .map(|track| track.label.clone()),
    );
    let subtitle_target = if state.current_subtitle < 0 {
        0
    } else {
        state.current_subtitle as u32 + 1
    };
    if *ui.subtitle_labels.borrow() != subtitle_labels || ui.subtitle.selected() != subtitle_target
    {
        let refs: Vec<&str> = subtitle_labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.subtitle.set_model(Some(&model));
        ui.subtitle.set_selected(subtitle_target);
        *ui.subtitle_labels.borrow_mut() = subtitle_labels;
    }
    let chapters = ui.player.borrow().chapters();
    let chapters_changed = {
        let old = ui.chapters.borrow();
        old.len() != chapters.len()
            || old
                .iter()
                .zip(&chapters)
                .any(|(left, right)| left.start_ms != right.start_ms || left.title != right.title)
    };
    let current_chapter = chapters
        .iter()
        .rposition(|chapter| chapter.start_ms <= state.position_ms)
        .unwrap_or(0);
    if chapters_changed {
        *ui.chapters.borrow_mut() = chapters.clone();
        let labels: Vec<String> = if chapters.is_empty() {
            vec!["No chapters".into()]
        } else {
            chapters
                .iter()
                .map(|chapter| chapter.title.clone())
                .collect()
        };
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        ui.chapter.set_model(Some(&model));
        ui.chapter.set_sensitive(!chapters.is_empty());
    }
    if !chapters.is_empty() && ui.chapter.selected() != current_chapter as u32 {
        ui.chapter.set_selected(current_chapter as u32);
    }
    ui.chapter_prev
        .set_sensitive(current_chapter > 0 && !chapters.is_empty());
    ui.chapter_next
        .set_sensitive(current_chapter + 1 < chapters.len() && !chapters.is_empty());
    *ui.inhibit.borrow_mut() = false;
    if state.state != "playing" && state.state != "paused" && state.uri.is_none() {
        ui.status.set_text("Open a media file to begin");
    }
    update_mpris_snapshot(ui, &state);
}

fn handle_mpris_commands(ui: &Rc<Ui>) {
    let commands: Vec<MprisCommand> = ui.mpris_commands.borrow().try_iter().collect();
    for command in commands {
        match command {
            MprisCommand::Play => {
                let _ = ui.player.borrow().play();
            }
            MprisCommand::Pause => {
                let _ = ui.player.borrow().pause();
                save_resume(ui);
            }
            MprisCommand::Toggle => {
                let state = ui.player.borrow().state();
                if state.state == "playing" {
                    let _ = ui.player.borrow().pause();
                    save_resume(ui);
                } else {
                    let _ = ui.player.borrow().play();
                }
            }
            MprisCommand::Stop => {
                save_resume(ui);
                let _ = ui.player.borrow_mut().stop();
                ui.header_title.set_title("Nothing playing");
            }
            MprisCommand::Next => play_step(ui, 1, true),
            MprisCommand::Previous => play_step(ui, -1, true),
            MprisCommand::SeekBy(delta) => {
                let state = ui.player.borrow().state();
                let target = if state.duration_ms > 0 {
                    (state.position_ms + delta).clamp(0, state.duration_ms)
                } else {
                    (state.position_ms + delta).max(0)
                };
                seek_to(ui, target);
            }
            MprisCommand::SeekTo(position) => seek_to(ui, position.max(0)),
            MprisCommand::SetVolume(volume) => {
                ui.player.borrow().set_volume(volume);
                ui.volume.set_value(volume.clamp(0.0, 1.0));
            }
            MprisCommand::SetRate(rate) => {
                let _ = ui.player.borrow_mut().set_rate(rate);
                ui.speed.set_selected(speed_index(rate));
                set_setting(&ui.client, "playback_rate", rate.to_string());
            }
        }
    }
}

fn update_mpris_snapshot(ui: &Rc<Ui>, state: &PlayerState) {
    let tags = ui.media_tags.borrow().clone();
    let title = tags.title.unwrap_or_else(|| {
        state
            .uri
            .as_deref()
            .and_then(|uri| gst::glib::filename_from_uri(uri).ok())
            .and_then(|(path, _)| {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_default()
    });
    let can_next = {
        let queue = ui.queue.borrow();
        ui.queue_index.get() + 1 < queue.len()
    };
    let snapshot = MprisSnapshot {
        state: if state.eos {
            "stopped".into()
        } else {
            state.state.clone()
        },
        title,
        artist: tags.artist,
        album: tags.album,
        position_ms: state.position_ms,
        duration_ms: state.duration_ms,
        volume: state.volume,
        rate: ui.player.borrow().rate(),
        can_next,
        can_previous: ui.queue_index.get() > 0,
    };
    if let Ok(mut shared) = ui.mpris_snapshot.lock() {
        *shared = snapshot;
    }
}

fn format_time(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn setting_string(client: &Client, key: &str) -> Option<String> {
    client
        .call::<SettingsGetResult>("settings.get", &SettingsGetParams { key: key.into() })
        .ok()
        .and_then(|result| result.value)
}

fn setting_bool(client: &Client, key: &str, default: bool) -> bool {
    setting_string(client, key)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(default)
}

fn setting_f64(client: &Client, key: &str, default: f64) -> f64 {
    setting_string(client, key)
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(default)
}

fn set_setting(client: &Client, key: &str, value: impl Into<String>) {
    let _: Result<OkResult, _> = client.call(
        "settings.set",
        &SettingsSetParams {
            key: key.into(),
            value: value.into(),
        },
    );
}

fn save_resume(ui: &Rc<Ui>) {
    if !ui.resume_enabled.get() {
        return;
    }
    let state = ui.player.borrow().state();
    let Some(uri) = state.uri.as_deref() else {
        return;
    };
    if state.duration_ms <= 0 {
        return;
    }
    let Ok((path, _)) = gst::glib::filename_from_uri(uri) else {
        return;
    };
    let position = state.position_ms.clamp(0, state.duration_ms);
    let _: Result<OkResult, _> = ui.client.call(
        "resume.set",
        &ResumeSetParams {
            path: path.to_string_lossy().to_string(),
            position_ms: position,
            duration_ms: state.duration_ms,
        },
    );
    *ui.last_resume_save.borrow_mut() = Some(Instant::now());
}

fn maybe_save_resume(ui: &Rc<Ui>, state: &PlayerState) {
    if !ui.resume_enabled.get() || state.state != "playing" || state.duration_ms <= 0 {
        return;
    }
    let due = ui
        .last_resume_save
        .borrow()
        .map(|saved| saved.elapsed() >= std::time::Duration::from_secs(2))
        .unwrap_or(true);
    if due {
        save_resume(ui);
    }
}

fn last_directory(ui: &Rc<Ui>) -> Option<PathBuf> {
    let path = PathBuf::from(setting_string(&ui.client, "last_directory")?);
    path.is_dir().then_some(path)
}

fn remember_directory(ui: &Rc<Ui>, path: &Path) {
    set_setting(
        &ui.client,
        "last_directory",
        path.to_string_lossy().to_string(),
    );
}

fn recent_paths(ui: &Rc<Ui>) -> Vec<String> {
    setting_string(&ui.client, "recent_paths")
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default()
}

fn remember_recent(ui: &Rc<Ui>, path: &Path) {
    let path = path.to_string_lossy().to_string();
    let mut recent = recent_paths(ui);
    recent.retain(|entry| entry != &path);
    recent.insert(0, path);
    recent.truncate(20);
    if let Ok(value) = serde_json::to_string(&recent) {
        set_setting(&ui.client, "recent_paths", value);
    }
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
    if width >= MIN_WINDOW_WIDTH && height >= MIN_WINDOW_HEIGHT {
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
    Recent,
}

struct LibraryState {
    mode: LibraryMode,
    filter: String,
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
    let filter = state.borrow().filter.trim().to_lowercase();
    let matches = |text: &str, path: &str| {
        filter.is_empty()
            || text.to_lowercase().contains(&filter)
            || path.to_lowercase().contains(&filter)
    };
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
                    let entries: Vec<_> = result
                        .entries
                        .into_iter()
                        .filter(|entry| matches(&entry.name, &entry.path))
                        .collect();
                    state.borrow_mut().order =
                        entries.iter().map(|entry| entry.path.clone()).collect();
                    let total = entries.len();
                    for entry in entries {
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
                            total,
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
                    let mut ids = HashMap::new();
                    for item in &playlist.items {
                        ids.insert(item.path.clone(), item.entry_id);
                    }
                    let items: Vec<_> = playlist
                        .items
                        .into_iter()
                        .filter(|item| matches(&item.title, &item.path))
                        .collect();
                    state.borrow_mut().order = items.iter().map(|item| item.path.clone()).collect();
                    state.borrow_mut().entry_ids = ids;
                    let total = items.len();
                    for (index, item) in items.into_iter().enumerate() {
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
                            total,
                        );
                        content.append(&row);
                    }
                }
                Err(error) => status.set_text(&format!("Cannot open playlist: {error}")),
            }
        }
        LibraryMode::Recent => {
            label.set_text("Recently played");
            let paths: Vec<String> = recent_paths(ui)
                .into_iter()
                .filter(|path| matches("", path))
                .filter(|path| Path::new(path).is_file())
                .collect();
            state.borrow_mut().order = paths.clone();
            let total = paths.len();
            for path in paths {
                let title = Path::new(&path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let row = library_item_row(
                    ui,
                    state,
                    content,
                    label,
                    status,
                    playlists_list,
                    path,
                    title,
                    false,
                    true,
                    None,
                    None,
                    0,
                    total,
                );
                content.append(&row);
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
    playlist_total: usize,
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
    if let (Some(entry_id), Some(id)) = (playlist_entry, playlist_id) {
        let up = gtk::Button::with_label("↑");
        up.set_tooltip_text(Some("Move up"));
        up.set_sensitive(playlist_index > 0);
        let down = gtk::Button::with_label("↓");
        down.set_tooltip_text(Some("Move down"));
        down.set_sensitive(playlist_index + 1 < playlist_total);
        {
            let ui = ui.clone();
            let state = state.clone();
            let content = content.clone();
            let label = label.clone();
            let status = status.clone();
            let playlists = playlists_list.clone();
            up.connect_clicked(move |_| {
                move_playlist_entry(
                    &ui, &state, &content, &label, &status, &playlists, id, entry_id, -1,
                );
            });
        }
        {
            let ui = ui.clone();
            let state = state.clone();
            let content = content.clone();
            let label = label.clone();
            let status = status.clone();
            let playlists = playlists_list.clone();
            down.connect_clicked(move |_| {
                move_playlist_entry(
                    &ui, &state, &content, &label, &status, &playlists, id, entry_id, 1,
                );
            });
        }
        line.append(&up);
        line.append(&down);
    }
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
            open_file_append(&ui_left, std::path::Path::new(&path_left));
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
            open_file_append(&play_ui, std::path::Path::new(&play_path));
        });
        menu.append(&play);
        if !is_dir {
            let properties = gtk::Button::with_label("Properties & Tags…");
            let properties_ui = ui_right.clone();
            let properties_path = path_right.clone();
            let properties_state = state_right.clone();
            let properties_content = content_right.clone();
            let properties_label = label_right.clone();
            let properties_status = status_right.clone();
            let properties_playlists = playlists_right.clone();
            let properties_popover = popover.clone();
            properties.connect_clicked(move |_| {
                properties_popover.popdown();
                let refresh_ui = properties_ui.clone();
                let refresh_state = properties_state.clone();
                let refresh_content = properties_content.clone();
                let refresh_label = properties_label.clone();
                let refresh_status = properties_status.clone();
                let refresh_playlists = properties_playlists.clone();
                let refresh: Rc<dyn Fn()> = Rc::new(move || {
                    refresh_library_content(
                        &refresh_ui,
                        &refresh_state,
                        &refresh_content,
                        &refresh_label,
                        &refresh_status,
                        &refresh_playlists,
                    );
                });
                show_tag_editor(&properties_ui, Path::new(&properties_path), Some(refresh));
            });
            menu.append(&properties);
        }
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
        if let LibraryMode::Playlist(id, _) = state_right.borrow().mode.clone() {
            let mut entry_ids: Vec<i64> = paths
                .iter()
                .filter_map(|path| state_right.borrow().entry_ids.get(path).copied())
                .collect();
            if entry_ids.is_empty()
                && let Some(entry_id) = playlist_entry
            {
                entry_ids.push(entry_id);
            }
            if entry_ids.is_empty() {
                return;
            }
            let remove = gtk::Button::with_label(if entry_ids.len() > 1 {
                "Remove selected from playlist"
            } else {
                "Remove from playlist"
            });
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
                        entry_ids: entry_ids.clone(),
                    },
                );
                status.set_text(&format!("Removed {} item(s)", entry_ids.len()));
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

#[allow(clippy::too_many_arguments)]
fn move_playlist_entry(
    ui: &Rc<Ui>,
    state: &Rc<RefCell<LibraryState>>,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
    playlists: &gtk::ListBox,
    playlist_id: i64,
    entry_id: i64,
    delta: isize,
) {
    let Ok(playlist) = ui
        .client
        .call::<PlaylistGetResult>("playlist.get", &PlaylistGetParams { id: playlist_id })
    else {
        status.set_text("Cannot load playlist");
        return;
    };
    let Some(index) = playlist
        .items
        .iter()
        .position(|item| item.entry_id == entry_id)
    else {
        return;
    };
    let target = index as isize + delta;
    if target < 0 || target as usize >= playlist.items.len() {
        return;
    }
    let mut entry_ids: Vec<i64> = playlist.items.iter().map(|item| item.entry_id).collect();
    entry_ids.swap(index, target as usize);
    match ui.client.call::<PlaylistGetResult>(
        "playlist.reorder",
        &PlaylistReorderParams {
            id: playlist_id,
            entry_ids,
        },
    ) {
        Ok(_) => {
            status.set_text("Playlist reordered");
            refresh_library_playlists(ui, playlists, state, content, label, status);
            refresh_library_content(ui, state, content, label, status, playlists);
        }
        Err(error) => status.set_text(&format!("Reorder failed: {error}")),
    }
}

#[allow(clippy::too_many_arguments)]
fn confirm_delete_playlist(
    ui: &Rc<Ui>,
    state: &Rc<RefCell<LibraryState>>,
    playlists: &gtk::ListBox,
    content: &gtk::ListBox,
    label: &gtk::Label,
    status: &gtk::Label,
    parent: &impl IsA<gtk::Window>,
    playlist_id: i64,
    playlist_name: &str,
) {
    let dialog = gtk::Window::builder()
        .title("Delete playlist")
        .transient_for(parent)
        .modal(true)
        .default_width(380)
        .build();
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 10);
    box_.set_margin_top(16);
    box_.set_margin_bottom(16);
    box_.set_margin_start(16);
    box_.set_margin_end(16);
    let message = gtk::Label::new(Some(&format!(
        "Delete playlist “{playlist_name}”? The media files are not deleted."
    )));
    message.set_wrap(true);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let delete = gtk::Button::with_label("Delete");
    delete.add_css_class("destructive-action");
    buttons.append(&cancel);
    buttons.append(&delete);
    box_.append(&message);
    box_.append(&buttons);
    dialog.set_child(Some(&box_));
    let close_dialog = dialog.clone();
    cancel.connect_clicked(move |_| close_dialog.close());
    let ui = ui.clone();
    let state = state.clone();
    let playlists = playlists.clone();
    let content = content.clone();
    let label = label.clone();
    let status = status.clone();
    let close_dialog = dialog.clone();
    let playlist_name = playlist_name.to_string();
    delete.connect_clicked(move |_| {
        match ui
            .client
            .call::<OkResult>("playlist.delete", &PlaylistDeleteParams { id: playlist_id })
        {
            Ok(_) => {
                {
                    let mut state = state.borrow_mut();
                    state.mode = LibraryMode::Recent;
                    state.selected.clear();
                }
                status.set_text(&format!("Deleted playlist “{playlist_name}”"));
                refresh_library_playlists(&ui, &playlists, &state, &content, &label, &status);
                refresh_library_content(&ui, &state, &content, &label, &status, &playlists);
                close_dialog.close();
            }
            Err(error) => status.set_text(&format!("Delete failed: {error}")),
        }
    });
    dialog.present();
}

fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn open_library_window(ui: &Rc<Ui>) {
    let window = adw::Window::builder()
        .title("Pictor Library")
        .transient_for(&ui.window)
        .default_width(1050)
        .default_height(680)
        .build();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Library", "")));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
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
    let recent = gtk::Button::with_label("Recently played");
    sidebar.append(&recent);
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
    let delete_playlist = gtk::Button::with_label("Delete");
    delete_playlist.add_css_class("destructive-action");
    playlist_actions.append(&rename_playlist);
    playlist_actions.append(&export_playlist);
    playlist_actions.append(&import_playlist);
    sidebar.append(&playlist_actions);
    sidebar.append(&delete_playlist);
    let remove_selected = gtk::Button::with_label("Remove selected from playlist");
    sidebar.append(&remove_selected);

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
    label.set_hexpand(true);
    label.add_css_class("heading");
    let filter_entry = gtk::SearchEntry::new();
    filter_entry.set_placeholder_text(Some("Filter this list"));
    filter_entry.set_hexpand(true);
    let refresh = gtk::Button::with_label("Refresh");
    let right_top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    right_top.append(&label);
    right_top.append(&filter_entry);
    right_top.append(&refresh);
    let status = gtk::Label::new(Some("Ctrl/Shift-click or Shift+Arrow to select"));
    status.set_xalign(0.0);
    status.add_css_class("dim-label");
    let right = gtk::Box::new(gtk::Orientation::Vertical, 8);
    right.set_margin_top(10);
    right.set_margin_bottom(10);
    right.set_margin_start(10);
    right.set_margin_end(10);
    right.append(&right_top);
    right.append(&scrolled);
    right.append(&status);

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_start_child(Some(&sidebar));
    paned.set_end_child(Some(&right));
    paned.set_position(280);
    toolbar.set_content(Some(&paned));
    window.set_content(Some(&toolbar));

    let state = Rc::new(RefCell::new(LibraryState {
        mode: LibraryMode::Directory(PathBuf::new()),
        filter: String::new(),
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

    let filter_ui = ui.clone();
    let filter_state = state.clone();
    let filter_content = content.clone();
    let filter_label = label.clone();
    let filter_status = status.clone();
    let filter_playlists = playlists_list.clone();
    filter_entry.connect_search_changed(move |entry| {
        {
            let mut state = filter_state.borrow_mut();
            state.filter = entry.text().to_string();
            state.selected.clear();
            state.anchor = None;
        }
        refresh_library_content(
            &filter_ui,
            &filter_state,
            &filter_content,
            &filter_label,
            &filter_status,
            &filter_playlists,
        );
    });

    let recent_ui = ui.clone();
    let recent_state = state.clone();
    let recent_content = content.clone();
    let recent_label = label.clone();
    let recent_status = status.clone();
    let recent_playlists = playlists_list.clone();
    recent.connect_clicked(move |_| {
        {
            let mut state = recent_state.borrow_mut();
            state.mode = LibraryMode::Recent;
            state.selected.clear();
            state.anchor = None;
        }
        refresh_library_content(
            &recent_ui,
            &recent_state,
            &recent_content,
            &recent_label,
            &recent_status,
            &recent_playlists,
        );
    });

    let refresh_ui = ui.clone();
    let refresh_roots = roots_list.clone();
    let refresh_state = state.clone();
    let refresh_content = content.clone();
    let refresh_label = label.clone();
    let refresh_status = status.clone();
    let refresh_playlists = playlists_list.clone();
    refresh.connect_clicked(move |_| {
        refresh_library_roots(
            &refresh_ui,
            &refresh_roots,
            &refresh_state,
            &refresh_content,
            &refresh_label,
            &refresh_status,
            &refresh_playlists,
        );
        refresh_library_playlists(
            &refresh_ui,
            &refresh_playlists,
            &refresh_state,
            &refresh_content,
            &refresh_label,
            &refresh_status,
        );
        refresh_library_content(
            &refresh_ui,
            &refresh_state,
            &refresh_content,
            &refresh_label,
            &refresh_status,
            &refresh_playlists,
        );
    });

    let remove_ui = ui.clone();
    let remove_state = state.clone();
    let remove_content = content.clone();
    let remove_label = label.clone();
    let remove_status = status.clone();
    let remove_playlists = playlists_list.clone();
    remove_selected.connect_clicked(move |_| {
        let mode = remove_state.borrow().mode.clone();
        let LibraryMode::Playlist(id, _) = mode else {
            remove_status.set_text("Select a playlist first");
            return;
        };
        let mut entry_ids: Vec<i64> = {
            let state = remove_state.borrow();
            state
                .order
                .iter()
                .filter(|path| state.selected.contains(*path))
                .filter_map(|path| state.entry_ids.get(path).copied())
                .collect()
        };
        entry_ids.sort_unstable();
        entry_ids.dedup();
        if entry_ids.is_empty() {
            remove_status.set_text("Select playlist entries first");
            return;
        }
        match remove_ui.client.call::<PlaylistGetResult>(
            "playlist.remove",
            &PlaylistRemoveParams {
                id,
                entry_ids: entry_ids.clone(),
            },
        ) {
            Ok(_) => remove_status.set_text(&format!("Removed {} item(s)", entry_ids.len())),
            Err(error) => remove_status.set_text(&format!("Remove failed: {error}")),
        }
        refresh_library_playlists(
            &remove_ui,
            &remove_playlists,
            &remove_state,
            &remove_content,
            &remove_label,
            &remove_status,
        );
        refresh_library_content(
            &remove_ui,
            &remove_state,
            &remove_content,
            &remove_label,
            &remove_status,
            &remove_playlists,
        );
    });

    let delete_ui = ui.clone();
    let delete_state = state.clone();
    let delete_playlists = playlists_list.clone();
    let delete_content = content.clone();
    let delete_label = label.clone();
    let delete_status = status.clone();
    let delete_window = window.clone();
    delete_playlist.connect_clicked(move |_| {
        let current = match delete_state.borrow().mode.clone() {
            LibraryMode::Playlist(id, name) => Some((id, name)),
            _ => None,
        };
        let Some((id, name)) = current else {
            delete_status.set_text("Select a playlist first");
            return;
        };
        confirm_delete_playlist(
            &delete_ui,
            &delete_state,
            &delete_playlists,
            &delete_content,
            &delete_label,
            &delete_status,
            &delete_window,
            id,
            &name,
        );
    });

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_metadata_text_labels_album_genre_and_year() {
        let fields = metadata::TagFields {
            album: "Kind of Blue".to_string(),
            genre: "Jazz".to_string(),
            year: "1959".to_string(),
            ..Default::default()
        };
        assert_eq!(
            playlist_metadata_text(&fields),
            "Album: Kind of Blue · Genre: Jazz · Year: 1959"
        );
        assert_eq!(
            playlist_metadata_text(&metadata::TagFields::default()),
            "Album: — · Genre: — · Year: —"
        );
    }
}
