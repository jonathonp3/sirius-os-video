//! StatusNotifierItem tray for Pictor.

use std::sync::mpsc::Sender;

pub use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{Icon, Tray};

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Show,
    Hide,
    Quit,
}

struct AppTray {
    id: String,
    title: String,
    sender: Sender<Action>,
}

impl Tray for AppTray {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn icon_name(&self) -> String {
        "video-x-generic".into()
    }
    fn title(&self) -> String {
        self.title.clone()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let size = 32usize;
        let mut data = vec![0u8; size * size * 4];
        for y in 0..size {
            for x in 0..size {
                let dx = x as i32 - 16;
                let dy = y as i32 - 16;
                let inside = (2..=29).contains(&x)
                    && (2..=29).contains(&y)
                    && !(x < 7 && y < 7)
                    && !(x > 24 && y < 7)
                    && !(x < 7 && y > 24)
                    && !(x > 24 && y > 24);
                let mut pixel = [0u8, 0, 0, 0];
                if inside {
                    pixel = [255, 30, 40, 44];
                }
                if dx * dx + dy * dy <= 11 * 11 {
                    pixel = [255, 118, 167, 167];
                }
                // Play triangle centered in the badge.
                if (-4..=5).contains(&dx) && dy.abs() <= dx + 5 {
                    pixel = [255, 15, 30, 32];
                }
                let index = (y * size + x) * 4;
                data[index..index + 4].copy_from_slice(&pixel);
            }
        }
        vec![Icon {
            width: size as i32,
            height: size as i32,
            data,
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.sender.send(Action::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let show = self.sender.clone();
        let hide = self.sender.clone();
        let quit = self.sender.clone();
        let title = self.title.clone();
        vec![
            StandardItem {
                label: format!("Show {title}"),
                icon_name: "window-new".into(),
                activate: Box::new(move |_| {
                    let _ = show.send(Action::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: format!("Hide {title} to tray"),
                icon_name: "window-minimize".into(),
                activate: Box::new(move |_| {
                    let _ = hide.send(Action::Hide);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: format!("Quit {title}"),
                icon_name: "application-exit".into(),
                activate: Box::new(move |_| {
                    let _ = quit.send(Action::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn(id: &str, title: &str, sender: Sender<Action>) -> bool {
    let tray = AppTray {
        id: id.into(),
        title: title.into(),
        sender,
    };
    match tray.spawn() {
        Ok(handle) => {
            std::mem::forget(handle);
            true
        }
        Err(_) => false,
    }
}
