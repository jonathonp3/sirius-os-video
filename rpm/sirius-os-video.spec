%global debug_package %{nil}

%global _pictor_source_version @PICTOR_VERSION@
%global _pictor_rpm_version %(echo %{_pictor_source_version} | tr '-' '.')

Name:           sirius-os-video
Version:        %{_pictor_rpm_version}
Release:        1%{?dist}
Summary:        Native video player for Sirius OS
License:        MIT
URL:            https://github.com/jonathonp3/sirius-os-video
BuildArch:      x86_64

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  binutils
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel
BuildRequires:  libadwaita-devel
BuildRequires:  gstreamer1-devel
BuildRequires:  gstreamer1-plugins-base-devel
BuildRequires:  gstreamer1-plugins-bad-free-devel

Requires:       gtk4
Requires:       libadwaita
Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-bad-free
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugin-libav
Requires:       gstreamer1-plugin-gtk4
Recommends:     pipewire-gstreamer
Recommends:     gstreamer1-plugin-dav1d
Recommends:     gstreamer1-plugin-openh264
Recommends:     gstreamer1-plugins-ugly-free

Source0:        sirius-os-video-%{_pictor_source_version}.tar.gz
Source1:        sirius-os-video-%{_pictor_source_version}-vendor.tar.xz

%description
Pictor is the native video player for Sirius OS. It is a Rust GTK4 and
libadwaita application using GStreamer for playback and a local video-engine
daemon for library and playback services.

The package includes the pictor application, its video-engine daemon, a
launcher that starts the daemon when needed, desktop entry, icons, AppStream
metadata, license, and README.

%prep
%setup -q -n sirius-os-video-%{_pictor_source_version}
cd sirius-os-video
tar -xJf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
cd sirius-os-video
export CARGO_NET_OFFLINE=true
cargo build --release --locked --offline -p pictor -p sirius-video-engine

%install
install -Dpm0755 sirius-os-video/target/release/pictor \
  %{buildroot}%{_libexecdir}/sirius-video/pictor
install -Dpm0755 sirius-os-video/target/release/sirius-video \
  %{buildroot}%{_libexecdir}/sirius-video/sirius-video
install -Dpm0755 sirius-os-video/packaging/pictor-rpm-launcher.sh \
  %{buildroot}%{_bindir}/pictor

install -Dpm0644 sirius-os-video/apps/pictor/packaging/org.siriusos.Pictor.desktop \
  %{buildroot}%{_datadir}/applications/org.siriusos.Pictor.desktop
install -Dpm0644 sirius-os-video/apps/pictor/packaging/org.siriusos.Pictor.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/org.siriusos.Pictor.svg
install -Dpm0644 sirius-os-video/apps/pictor/packaging/org.siriusos.Pictor.png \
  %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/org.siriusos.Pictor.png
install -Dpm0644 sirius-os-video/apps/pictor/packaging/org.siriusos.Pictor.metainfo.xml \
  %{buildroot}%{_datadir}/metainfo/org.siriusos.Pictor.metainfo.xml

%post
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%postun
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%files
%{_bindir}/pictor
%{_libexecdir}/sirius-video/pictor
%{_libexecdir}/sirius-video/sirius-video
%{_datadir}/applications/org.siriusos.Pictor.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.siriusos.Pictor.svg
%{_datadir}/icons/hicolor/256x256/apps/org.siriusos.Pictor.png
%{_datadir}/metainfo/org.siriusos.Pictor.metainfo.xml
%license LICENSE
%doc sirius-os-video/README.md

%changelog
* Fri Jan 02 2027 Jonathon P <jonathon@sirius-os> - 0.8.23-1
- Add the headless MCP stdio bridge to the bundled video engine and expose it
  through the Pictor AppImage for agent control of playback, tracks, audio
  devices, media info, playlists, and the read-only library.

* Thu Dec 31 2026 Jonathon P <jonathon@sirius-os> - 0.8.22-1
- Fix playback after seeking backward from the end of a video.
- Clear cached EOS state and queued EOS messages when a seek succeeds.

* Tue Dec 29 2026 Jonathon P <jonathon@sirius-os> - 0.8.20-1
- Add the initial COPR RPM build for Pictor.
- Build with vendored Cargo dependencies for offline builds.
- Include the video-engine daemon and a launcher for it.
