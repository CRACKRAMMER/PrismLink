%{!?pkg_version:%define pkg_version 0.3.0}
%{!?pkg_release:%define pkg_release 1%{?dist}}
%{!?_unitdir:%define _unitdir /usr/lib/systemd/system}
%{!?_userunitdir:%define _userunitdir /usr/lib/systemd/user}
%{!?_udevrulesdir:%define _udevrulesdir /usr/lib/udev/rules.d}
%{!?_sysctldir:%define _sysctldir /usr/lib/sysctl.d}
%global debug_package %{nil}

Name:           prismlink
Version:        %{pkg_version}
Release:        %{pkg_release}
Summary:        Unified cross-platform competitive low-latency remote desktop & game streaming
License:        MPL-2.0
URL:            https://github.com/CRACKRAMMER/PrismLink

%if "%{?prebuilt_dir}" == ""
BuildRequires:  cargo rust clang cmake pkgconfig pnpm nodejs protobuf-compiler
BuildRequires:  pipewire-devel opus-devel libva-devel ffmpeg-free-devel vulkan-loader-devel
%endif
Requires:       pipewire-libs opus libva vulkan-loader
Recommends:     (libayatana-appindicator-gtk3 or libappindicator-gtk3)

%description
PrismLink provides GPU zero-copy Wayland streaming, multi-channel Opus audio,
WebRTC AEC3 voice uplink, anti-loop lazy clipboard, zero-knowledge relay,
and a built-in str0m WebRTC gateway in a single unified desktop binary.

%build
%if "%{?prebuilt_dir}" == ""
pnpm install --frozen-lockfile
pnpm --filter @prismlink/web build
pnpm --filter @prismlink/desktop-launcher build
cargo build --release --locked --bin prismlink-relay
cargo build --release --locked --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml --bin prismlink
%endif

%install
%if "%{?prebuilt_dir}" != ""
install -Dm755 %{prebuilt_dir}/bin/prismlink %{buildroot}%{_bindir}/prismlink
install -Dm755 %{prebuilt_dir}/bin/prismlink-relay %{buildroot}%{_bindir}/prismlink-relay
install -Dm644 %{prebuilt_dir}/packaging/linux/com.crackrammer.prismlink.desktop %{buildroot}%{_datadir}/applications/com.crackrammer.prismlink.desktop
install -Dm644 %{prebuilt_dir}/packaging/linux/com.crackrammer.prismlink.stream.desktop %{buildroot}%{_datadir}/applications/com.crackrammer.prismlink.stream.desktop
install -Dm644 %{prebuilt_dir}/icons/128x128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png
install -Dm644 %{prebuilt_dir}/icons/512x512.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png
install -Dm644 %{prebuilt_dir}/icons/com.crackrammer.prismlink.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg
install -Dm644 %{prebuilt_dir}/icons/stream-128x128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.stream.png
install -Dm644 %{prebuilt_dir}/icons/stream-512x512.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.stream.png
install -Dm644 %{prebuilt_dir}/icons/com.crackrammer.prismlink.stream.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.stream.svg
install -Dm644 %{prebuilt_dir}/packaging/linux/prismlink.service %{buildroot}%{_userunitdir}/prismlink.service
install -Dm644 %{prebuilt_dir}/packaging/linux/prismlink-daemon.service %{buildroot}%{_userunitdir}/prismlink-daemon.service
install -Dm644 %{prebuilt_dir}/packaging/linux/prismlink-greeter.service %{buildroot}%{_unitdir}/prismlink-greeter.service
install -Dm644 %{prebuilt_dir}/packaging/linux/50-prismlink-unlock.rules %{buildroot}%{_datadir}/prismlink/50-prismlink-unlock.rules
install -Dm755 %{prebuilt_dir}/packaging/linux/setup-sddm-unattended.sh %{buildroot}%{_datadir}/prismlink/setup-sddm-unattended.sh
install -Dm644 %{prebuilt_dir}/packaging/relay/prismlink-relay.service %{buildroot}%{_unitdir}/prismlink-relay.service
install -Dm644 %{prebuilt_dir}/packaging/linux/99-prismlink-uinput.rules %{buildroot}%{_udevrulesdir}/99-prismlink-uinput.rules
install -Dm644 %{prebuilt_dir}/packaging/linux/99-prismlink.conf %{buildroot}%{_sysctldir}/99-prismlink.conf
%else
install -Dm755 apps/desktop-launcher/src-tauri/target/release/prismlink %{buildroot}%{_bindir}/prismlink
install -Dm755 target/release/prismlink-relay %{buildroot}%{_bindir}/prismlink-relay
install -Dm644 packaging/linux/com.crackrammer.prismlink.desktop %{buildroot}%{_datadir}/applications/com.crackrammer.prismlink.desktop
install -Dm644 packaging/linux/com.crackrammer.prismlink.stream.desktop %{buildroot}%{_datadir}/applications/com.crackrammer.prismlink.stream.desktop
install -Dm644 apps/desktop-launcher/src-tauri/icons/128x128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png
install -Dm644 apps/desktop-launcher/src-tauri/icons/icon.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png
install -Dm644 apps/desktop-launcher/public/favicon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg
install -Dm644 crates/client-desktop/assets/stream-window-icon-128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.stream.png
install -Dm644 crates/client-desktop/assets/stream-window-icon-512.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.stream.png
install -Dm644 crates/client-desktop/assets/stream-window-icon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.stream.svg
install -Dm644 packaging/linux/prismlink.service %{buildroot}%{_userunitdir}/prismlink.service
install -Dm644 packaging/linux/prismlink-daemon.service %{buildroot}%{_userunitdir}/prismlink-daemon.service
install -Dm644 packaging/linux/prismlink-greeter.service %{buildroot}%{_unitdir}/prismlink-greeter.service
install -Dm644 packaging/linux/50-prismlink-unlock.rules %{buildroot}%{_datadir}/prismlink/50-prismlink-unlock.rules
install -Dm755 packaging/linux/setup-sddm-unattended.sh %{buildroot}%{_datadir}/prismlink/setup-sddm-unattended.sh
install -Dm644 packaging/relay/prismlink-relay.service %{buildroot}%{_unitdir}/prismlink-relay.service
install -Dm644 packaging/linux/99-prismlink-uinput.rules %{buildroot}%{_udevrulesdir}/99-prismlink-uinput.rules
install -Dm644 packaging/linux/99-prismlink.conf %{buildroot}%{_sysctldir}/99-prismlink.conf
%endif

%files
%{_bindir}/prismlink
%{_bindir}/prismlink-relay
%{_datadir}/applications/com.crackrammer.prismlink.desktop
%{_datadir}/applications/com.crackrammer.prismlink.stream.desktop
%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png
%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png
%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg
%{_datadir}/icons/hicolor/128x128/apps/com.crackrammer.prismlink.stream.png
%{_datadir}/icons/hicolor/512x512/apps/com.crackrammer.prismlink.stream.png
%{_datadir}/icons/hicolor/scalable/apps/com.crackrammer.prismlink.stream.svg
%{_userunitdir}/prismlink.service
%{_userunitdir}/prismlink-daemon.service
%{_unitdir}/prismlink-greeter.service
%{_unitdir}/prismlink-relay.service
%{_datadir}/prismlink/50-prismlink-unlock.rules
%{_datadir}/prismlink/setup-sddm-unattended.sh
%{_udevrulesdir}/99-prismlink-uinput.rules
%{_sysctldir}/99-prismlink.conf

%post
if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || true
  udevadm trigger /dev/uinput /dev/uhid || true
fi
if command -v sysctl >/dev/null 2>&1; then
  sysctl -p %{_sysctldir}/99-prismlink.conf >/dev/null 2>&1 || true
fi
