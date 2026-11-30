#!/usr/bin/env bash
# Paquetes del cliente de AgentDesk para Linux. Corre DENTRO de un contenedor de la
# distro destino, con el repo montado en /src (ver build-linux-packages.ps1):
#
#   debian12    debian:12      -> agentdesk_<V>_debian12_amd64.deb
#   ubuntu2404  ubuntu:24.04   -> agentdesk_<V>_ubuntu24.04_amd64.deb
#   rpm         fedora:41      -> agentdesk-<V>-1.fc41.x86_64.rpm  (ffmpeg de RPM Fusion)
#   appimage    ubuntu:22.04   -> agentdesk-<V>-x86_64.AppImage    (trae su ffmpeg)
#
# Cada paquete enlaza contra el ffmpeg (libavcodec) de su distro, que cambia de versión
# entre distros: por eso hay un paquete por familia y un AppImage para el resto.
# El binario queda en /opt/agentdesk/agentdesk y el postinst corre `--install`
# (servicio systemd, acceso directo e ícono), igual que el instalador de Windows.
set -euo pipefail
TARGET="${1:?uso: package.sh debian12|ubuntu2404|rpm|appimage}"
cd /src
V=$(grep -m1 -E '^version\s*=' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')
OUT=/src/dist/linux
mkdir -p "$OUT"
export CARGO_TARGET_DIR=/target
export PATH="/usr/local/cargo/bin:$HOME/.cargo/bin:$PATH"

deb_deps() {
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends \
    ca-certificates curl build-essential pkg-config cmake clang git file dpkg-dev \
    libx11-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libxcb1-dev libxcb-xkb-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libwayland-dev libfontconfig1-dev libfreetype-dev \
    libvulkan-dev libasound2-dev libssl-dev \
    libavcodec-dev libavutil-dev libpulse-dev libpipewire-0.3-dev libspa-0.2-dev \
    libxrandr-dev libxfixes-dev libxtst-dev libxdamage-dev libcups2-dev libdbus-1-dev >/dev/null
}

rustup_install() {
  if ! command -v cargo >/dev/null 2>&1; then
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
    export PATH="$HOME/.cargo/bin:$PATH"
  fi
}

build() {
  cargo build --release --locked -p agentdesk-desktop-gpui --bin agentdesk-desktop-gpui
  strip -o /tmp/agentdesk /target/release/agentdesk-desktop-gpui
}

# Paquetes Debian que proveen las bibliotecas enlazadas (sin libc, que siempre está).
deb_depends() {
  local libs pkgs
  libs=$(ldd /tmp/agentdesk | awk '/=> \//{print $3}')
  pkgs=$(for l in $libs; do dpkg -S "$(readlink -f "$l")" 2>/dev/null || dpkg -S "$l" 2>/dev/null; done \
    | cut -d: -f1 | sort -u | grep -v -E '^(libc6|libgcc-s1)$' || true)
  echo "libc6, $(echo "$pkgs" | paste -sd, - | sed 's/,/, /g'), libvulkan1, systemd, policykit-1 | pkexec"
}

make_deb() {
  local tag="$1" root=/tmp/debroot
  rm -rf "$root"; mkdir -p "$root/DEBIAN" "$root/opt/agentdesk"
  install -m 0755 /tmp/agentdesk "$root/opt/agentdesk/agentdesk"
  cat > "$root/DEBIAN/control" <<EOF
Package: agentdesk
Version: $V
Section: net
Priority: optional
Architecture: amd64
Maintainer: AgentDesk <soporte@agentdesk.local>
Depends: $(deb_depends)
Recommends: mesa-vulkan-drivers, xdg-desktop-portal, pipewire
Homepage: https://agentdesk.dolan.com.ar
Description: AgentDesk: soporte remoto y RMM self-hosted
 Cliente de AgentDesk para conectarse a otros equipos y dejar este accesible
 (servicio systemd agentdesk). X11 y Wayland, video H.264 y audio.
EOF
  cat > "$root/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
  /opt/agentdesk/agentdesk --install || echo "AgentDesk: no se pudo instalar el servicio; probá: sudo /opt/agentdesk/agentdesk --install"
fi
exit 0
EOF
  cat > "$root/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
  systemctl disable --now agentdesk.service >/dev/null 2>&1 || true
  rm -f /etc/systemd/system/agentdesk.service /usr/local/bin/agentdesk \
        /usr/share/applications/agentdesk.desktop /usr/share/icons/hicolor/256x256/apps/agentdesk.png
  systemctl daemon-reload >/dev/null 2>&1 || true
fi
exit 0
EOF
  chmod 0755 "$root/DEBIAN/postinst" "$root/DEBIAN/prerm"
  dpkg-deb --root-owner-group --build "$root" "$OUT/agentdesk_${V}_${tag}_amd64.deb" >/dev/null
  echo "Depends: $(deb_depends)"
}

case "$TARGET" in
  debian12|ubuntu2404)
    deb_deps; rustup_install; build
    [ "$TARGET" = debian12 ] && make_deb debian12 || make_deb ubuntu24.04
    ;;
  rpm)
    dnf -y -q install "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm" >/dev/null
    dnf -y -q swap ffmpeg-free ffmpeg --allowerasing >/dev/null 2>&1 || true
    dnf -y -q install gcc gcc-c++ make cmake clang pkgconf-pkg-config git file rpm-build \
      libX11-devel libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel wayland-devel \
      fontconfig-devel freetype-devel vulkan-loader-devel alsa-lib-devel openssl-devel \
      ffmpeg-devel pulseaudio-libs-devel pipewire-devel libXrandr-devel libXfixes-devel \
      libXtst-devel libXdamage-devel cups-devel dbus-devel >/dev/null
    rustup_install; build
    top=/tmp/rpmbuild; rm -rf "$top"; mkdir -p "$top"/{SPECS,BUILD,RPMS,SOURCES,BUILDROOT}
    cp /tmp/agentdesk "$top/SOURCES/agentdesk"
    cat > "$top/SPECS/agentdesk.spec" <<EOF
Name:           agentdesk
Version:        $V
Release:        1%{?dist}
Summary:        AgentDesk: soporte remoto y RMM self-hosted
License:        MIT OR Apache-2.0
URL:            https://agentdesk.dolan.com.ar
Source0:        agentdesk
Requires:       vulkan-loader, systemd, polkit
Recommends:     mesa-vulkan-drivers, xdg-desktop-portal
%global debug_package %{nil}
%global __strip /bin/true

%description
Cliente de AgentDesk para conectarse a otros equipos y dejar este accesible
(servicio systemd agentdesk). X11 y Wayland, video H.264 y audio.
Necesita ffmpeg con H.264 (RPM Fusion).

%install
install -D -m 0755 %{SOURCE0} %{buildroot}/opt/agentdesk/agentdesk

%post
/opt/agentdesk/agentdesk --install || echo "AgentDesk: probá: sudo /opt/agentdesk/agentdesk --install"

%preun
if [ \$1 -eq 0 ]; then
  systemctl disable --now agentdesk.service >/dev/null 2>&1 || :
  rm -f /etc/systemd/system/agentdesk.service /usr/local/bin/agentdesk /usr/share/applications/agentdesk.desktop /usr/share/icons/hicolor/256x256/apps/agentdesk.png
  systemctl daemon-reload >/dev/null 2>&1 || :
fi

%files
/opt/agentdesk/agentdesk
EOF
    rpmbuild --define "_topdir $top" -bb "$top/SPECS/agentdesk.spec" >/dev/null
    cp "$top"/RPMS/x86_64/*.rpm "$OUT/"
    rpm -qp --requires "$top"/RPMS/x86_64/*.rpm | grep -E 'avcodec|avutil' || true
    ;;
  appimage)
    deb_deps; rustup_install
    apt-get install -y -qq --no-install-recommends file desktop-file-utils >/dev/null
    build
    app=/tmp/AppDir; rm -rf "$app"; mkdir -p "$app/usr/bin" "$app/usr/lib"
    install -m 0755 /tmp/agentdesk "$app/usr/bin/agentdesk"
    # ffmpeg y todo lo que arrastra; lo de base (glibc, gráficos, sonido, X11/Wayland)
    # queda del sistema para no chocar con los drivers.
    skip='^(libc|libm|libdl|librt|libpthread|libresolv|ld-linux-x86-64|libgcc_s|libstdc\+\+|libGL|libEGL|libGLX|libGLdispatch|libdrm|libgbm|libvulkan|libX11|libX11-xcb|libxcb(-[a-z0-9]+)*|libXau|libXdmcp|libwayland-|libxkbcommon(-x11)?|libpulse|libpulse-simple|libpipewire-0\.3|libdbus-1|libsystemd|libasound|libfontconfig|libfreetype|libexpat|libz|libudev)\.so'
    for lib in $(ldd /tmp/agentdesk | awk '/=> \//{print $3}'); do
      base=$(basename "$lib")
      echo "$base" | grep -qE "$skip" && continue
      cp -L "$lib" "$app/usr/lib/$base"
    done
    cp /src/logos/agentdesk-icono.png "$app/agentdesk.png"
    cat > "$app/agentdesk.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=AgentDesk
Comment=Escritorio remoto y RMM
Exec=agentdesk
Icon=agentdesk
Terminal=false
Categories=Network;RemoteAccess;
EOF
    cat > "$app/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/agentdesk" "$@"
EOF
    chmod 0755 "$app/AppRun"
    tool=/tmp/appimagetool
    [ -x "$tool" ] || curl -fsSL -o "$tool" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
    chmod 0755 "$tool"
    ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$app" "$OUT/agentdesk-${V}-x86_64.AppImage" >/dev/null
    ls "$app/usr/lib"
    ;;
  *) echo "destino desconocido: $TARGET" >&2; exit 2 ;;
esac
ls -l "$OUT"
