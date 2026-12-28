# About window icon

## Symptom

The launcher and dock icon are correct, but Pictor's About window shows a
broken-image placeholder (`image-missing`) instead of the app icon.

This appeared when About moved to `adw::AboutWindow` in commit `006f9aa`; the
previous hand-built About page had no icon at all.

## Cause

`show_about()` in `apps/pictor/src/main.rs` passes
`.application_icon("org.siriusos.Pictor")`. `AdwAboutWindow` paints that as a
`GtkImage` with an icon *name*, so `GtkIconTheme` looks it up in the hicolor
theme. The desktop entry's `Icon=` key is not used by the About window.

Two packaging details hid the bundled icon from the icon theme:

- The AppImage contains
  `usr/share/icons/hicolor/{scalable,256x256}/apps/org.siriusos.Pictor.{svg,png}`,
  but the AppImage runtime sets `APPDIR` without putting `$APPDIR/usr/share`
  on `XDG_DATA_DIRS`. (`APPDIR` alone is not searched by GTK.)
- Gearlever writes an *absolute* icon path into its generated desktop entry
  (`Icon=/home/<user>/.local/appimages/.icons/pictor`). That keeps the launcher
  and dock icon working, but it does not add the icon to the theme.

When the name is unresolved, GTK falls back to
`/usr/share/icons/Adwaita/scalable/status/image-missing.svg`.

Verified with a `GtkIconTheme` probe against the published AppImage that
showed the bug: without the data dir, `has_icon("org.siriusos.Pictor")` was
false; with `XDG_DATA_DIRS="$APPDIR/usr/share:..."` or
`gtk_icon_theme_add_search_path("$APPDIR/usr/share/icons")` it resolved to the
bundled SVG. A host `hicolor/index.theme` or icon cache is not required.

## Fix

1. `apps/pictor/packaging/package-appimage.sh` exports this in `AppRun`:

   ```sh
   export XDG_DATA_DIRS="$HERE/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
   ```

2. `register_bundled_icon_path()` in `apps/pictor/src/main.rs` adds
   `<exe-dir>/../share/icons` to the default `GtkIconTheme` when it contains a
   `hicolor` directory. This covers launchers that bypass `AppRun`, and direct
   runs from an extracted AppDir. The added path must be `.../share/icons`, not
   `.../share/icons/hicolor`.

Keep these names in sync; they are the contract:

| Thing | Value |
| --- | --- |
| Application ID | `org.siriusos.Pictor` |
| `.application_icon(...)` in `show_about()` | `org.siriusos.Pictor` |
| Desktop entry `Icon=` (packaging source) | `org.siriusos.Pictor` |
| Icon files | `org.siriusos.Pictor.svg` and `org.siriusos.Pictor.png` |

Both the scalable SVG and the 256px PNG must stay in the AppImage; the SVG is
the one GTK selects at the About window's 128px size.

## If the About icon disappears again

Run these checks, in order:

```sh
# 1. Is the icon actually inside the AppImage, and does AppRun export the path?
./Pictor-<version>.AppImage --appimage-extract
ls squashfs-root/usr/share/icons/hicolor/*/apps/org.siriusos.Pictor.*
grep -n 'XDG_DATA_DIRS' squashfs-root/AppRun

# 2. Do the app, desktop file, and icon names still agree?
grep -n 'application_icon' apps/pictor/src/main.rs
grep -n '^Icon=' apps/pictor/packaging/org.siriusos.Pictor.desktop

# 3. Does the Gearlever-generated desktop entry point at an existing icon?
grep -E '^(Icon|Exec)=' ~/.local/share/applications/pictor.desktop
```

- If no icon files or no `XDG_DATA_DIRS` export appear in step 1, the packaging
  regressed; restore them.
- If the names in step 2 differ, fix the mismatch (do not rename only one).
- Gearlever's absolute `Icon=` in step 3 is normal. The file it points at only
  supplies the launcher/dock icon, so its existence does not prove the About
  window is fixed.
- If steps 1–3 are all correct but the About icon is still missing, libadwaita
  likely changed how `AdwAboutWindow` loads `application-icon` (for example to
  a `GIcon` or a bundled resource). Check the current libadwaita AboutWindow
  template/API and pass an icon form it supports, or embed the icon and
  register it through `GtkIconTheme` resource/search paths. The
  `XDG_DATA_DIRS` fix only helps while the About window resolves an icon *name*
  through `GtkIconTheme`.

A quick runtime confirmation: the About window should render the Pictor icon
at the top; a broken-image glyph means `GtkIconTheme` still cannot see
`org.siriusos.Pictor`.

Last verified: 2026-12-28 with GTK 4.24 and libadwaita 1.10.
