Name:           fettle
Version:        0.2.1
Release:        1%{?dist}
Summary:        Tests every part of a phone running mainline Linux
License:        GPL-3.0-or-later AND MIT AND (MIT OR Apache-2.0)
URL:            https://github.com/miromraz/fettle
Source0:        fettle_%{version}.orig.tar.gz
Source1:        fettle_%{version}.orig-vendor.tar.gz
ExclusiveArch:  aarch64
BuildRequires:  cargo >= 1.85
BuildRequires:  rust >= 1.85
BuildRequires:  gcc
BuildRequires:  pkgconfig(gtk4) >= 4.16
BuildRequires:  pkgconfig(libadwaita-1) >= 1.6
Requires:       hicolor-icon-theme
Requires:       polkit
Recommends:     iw
Recommends:     libcamera-tools
Recommends:     pulseaudio-utils
%if 0%{?suse_version}
Requires:       gstreamer-plugins-base
Requires:       gstreamer-plugins-good
Recommends:     libvulkan1
Recommends:     pipewire-tools
%else
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Recommends:     vulkan-loader
Recommends:     pipewire-utils
%endif
%global debug_package %{nil}

%description
Fettle uses the parts of a phone for real and measures the result: it plays a
tone and listens for it, lights the torch and looks for it with the camera,
compares pictures from the video engine with the originals, and puts the phone
to sleep and wakes it again.

The package has a command line program and an app for touch screens. The parts
of the Pixel 4a, the Galaxy A52 4G and the Gemini PDA are known to it. On other
phones it tests what Linux offers.

%prep
%autosetup -a1
mkdir -p .cargo
printf '[source.crates-io]\nreplace-with = "vendored"\n[source.vendored]\ndirectory = "vendor"\n' > .cargo/config.toml

%build
cargo build --release --locked --offline

%check
cargo test --lib --locked --offline

%install
mkdir -p out && cp target/release/fettle target/release/fettle-gtk out/
DESTDIR=%{buildroot} ./install.sh %{_prefix}

%files
%license LICENSE
%doc README.md
%{_bindir}/fettle
%{_bindir}/fettle-gtk
%{_datadir}/applications/io.github.miromraz.Fettle.desktop
%{_datadir}/metainfo/io.github.miromraz.Fettle.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.miromraz.Fettle.svg
%{_datadir}/polkit-1/actions/io.github.miromraz.Fettle.policy

%changelog
