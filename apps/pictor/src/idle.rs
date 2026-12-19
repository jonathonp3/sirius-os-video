use glib::prelude::ToVariant;
use gtk4::gio;

#[derive(Clone, Copy)]
enum Backend {
    GnomeSessionManager,
    ScreenSaver,
}

pub struct IdleInhibitor {
    connection: gio::DBusConnection,
    backend: Backend,
    cookie: u32,
}

impl IdleInhibitor {
    pub fn acquire() -> Option<Self> {
        let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        if let Some(cookie) = inhibit_gnome_session(&connection) {
            return Some(Self {
                connection,
                backend: Backend::GnomeSessionManager,
                cookie,
            });
        }
        if let Some(cookie) = inhibit_screensaver(&connection) {
            return Some(Self {
                connection,
                backend: Backend::ScreenSaver,
                cookie,
            });
        }
        None
    }

    pub fn release(self) {
        let (bus_name, object_path, interface, method) = match self.backend {
            Backend::GnomeSessionManager => (
                "org.gnome.SessionManager",
                "/org/gnome/SessionManager",
                "org.gnome.SessionManager",
                "Uninhibit",
            ),
            Backend::ScreenSaver => (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
                "UnInhibit",
            ),
        };
        let parameters = (self.cookie,).to_variant();
        let _ = self.connection.call_sync(
            Some(bus_name),
            object_path,
            interface,
            method,
            Some(&parameters),
            Some(glib::VariantTy::UNIT),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        );
    }
}

fn inhibit_gnome_session(connection: &gio::DBusConnection) -> Option<u32> {
    let parameters = ("org.siriusos.Pictor", 0u32, "Playing video", 12u32).to_variant();
    let reply_type = glib::VariantTy::new("(u)").ok()?;
    let reply = connection
        .call_sync(
            Some("org.gnome.SessionManager"),
            "/org/gnome/SessionManager",
            "org.gnome.SessionManager",
            "Inhibit",
            Some(&parameters),
            Some(reply_type),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).get::<u32>()
}

fn inhibit_screensaver(connection: &gio::DBusConnection) -> Option<u32> {
    let parameters = ("Pictor", "Playing video").to_variant();
    let reply_type = glib::VariantTy::new("(u)").ok()?;
    let reply = connection
        .call_sync(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            Some(&parameters),
            Some(reply_type),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).get::<u32>()
}
