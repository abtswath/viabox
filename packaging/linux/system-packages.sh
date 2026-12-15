#!/usr/bin/env bash
set -euo pipefail

bundle=${1:?Missing bundle}
stage=${2:?Missing staging directory}
version=${3:?Missing version}
architecture=${4:?Missing architecture}
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

case "$architecture" in
    amd64) rpm_arch=x86_64 ;;
    arm64) rpm_arch=aarch64 ;;
    *) exit 1 ;;
esac

prefix="viabox-$version-linux-$architecture"
payload="$stage/payload"
install -d "$payload/usr/lib/viabox" "$payload/usr/bin"
cp -a "$bundle/." "$payload/usr/lib/viabox/"
ln -s ../lib/viabox/viabox "$payload/usr/bin/viabox"
install -m 755 "$here"/{viabox-tun,viabox-tun-access} "$payload/usr/lib/viabox/"
install -Dm644 "$here/com.viabox.tun.policy" "$payload/usr/share/polkit-1/actions/com.viabox.tun.policy"
install -Dm644 "$here/viabox.desktop" "$payload/usr/share/applications/viabox.desktop"
install -Dm644 "$here/../../assets/icon.svg" "$payload/usr/share/icons/hicolor/scalable/apps/viabox.svg"
desktop-file-validate "$payload/usr/share/applications/viabox.desktop"

# A tilde sorts prereleases before the corresponding stable version in both formats.
native_version=${version/-/~}
rpm_root="$stage/rpmbuild"
mkdir -p "$rpm_root"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS,db}
rpmdb --dbpath "$rpm_root/db" --initdb

cat > "$rpm_root/SPECS/viabox.spec" <<EOF
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}
Name: viabox
Version: $native_version
Release: 1
Summary: Desktop GUI for sing-box
License: GPL-3.0-only
URL: https://github.com/abtswath/viabox
Requires: polkit, util-linux, glib2, dbus-tools, libxkbcommon-x11, vulkan-loader, fontconfig

%description
ViaBox manages sing-box subscriptions, routing and traffic statistics.

%install
mkdir -p "%{buildroot}"
cp -a "%{payload}/." "%{buildroot}/"

%files
/usr/bin/viabox
/usr/lib/viabox
/usr/share/applications/viabox.desktop
/usr/share/icons/hicolor/scalable/apps/viabox.svg
/usr/share/polkit-1/actions/com.viabox.tun.policy
EOF

rpmbuild -bb --dbpath "$rpm_root/db" --target "$rpm_arch" --define "_topdir $rpm_root" \
    --define "payload $payload" "$rpm_root/SPECS/viabox.spec"
cp "$rpm_root/RPMS/$rpm_arch/viabox-$native_version-1.$rpm_arch.rpm" "$stage/$prefix.rpm"
rpm --dbpath "$rpm_root/db" -qpl "$stage/$prefix.rpm" > "$stage/rpm-files.txt"

install -d -m 0755 "$payload/DEBIAN"
cat > "$payload/DEBIAN/control" <<EOF
Package: viabox
Version: $native_version
Architecture: $architecture
Section: net
Priority: optional
Maintainer: ViaBox <abtswath@users.noreply.github.com>
Homepage: https://github.com/abtswath/viabox
Depends: libc6, libx11-6, libxcb1, libxkbcommon-x11-0, libwayland-client0, libfontconfig1, libvulkan1, libglib2.0-bin, dbus-bin, pkexec, util-linux, bash
Recommends: libkf6config-bin | libkf5config-bin
Description: Desktop GUI for sing-box
 ViaBox manages sing-box subscriptions, routing and traffic statistics.
EOF

dpkg-deb --root-owner-group --build "$payload" "$stage/$prefix.deb"
dpkg-deb --contents "$stage/$prefix.deb" > "$stage/deb-files.txt"

for file in usr/lib/viabox/{viabox,sing-box,libcronet.so,viabox-tun,viabox-tun-access} usr/share/applications/viabox.desktop usr/share/polkit-1/actions/com.viabox.tun.policy; do
    grep -Fqx "/$file" "$stage/rpm-files.txt"
    grep -Fq "./$file" "$stage/deb-files.txt"
done
