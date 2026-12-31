# Bundled Sweet and Space-dark overlays

Pictor follows the system theme and reloads these color overlays when GNOME's
`gtk-theme` name or light/dark color scheme changes.

Layout:

```text
themes/libadwaita/<theme-variant>/light.css
themes/libadwaita/<theme-variant>/dark.css
```

A user can override a bundled variant by placing a CSS file at:

```text
~/.local/share/themes/<gtk-theme>/libadwaita/light.css
~/.local/share/themes/<gtk-theme>/libadwaita/dark.css
```

The files are generated from the Sweet and Space-dark GTK4 theme palettes.
