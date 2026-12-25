# The programs are ready: nothing is compiled, stripped or looked through here.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none

Name: deskweave
Version: @VERSION@
Release: 1
Summary: @NAME@: your computers and your phone, working as one desk
License: GPL-3.0-only
URL: https://github.com/henildevs/deskweave
BuildArch: x86_64
# By hand: the window loads most of these only while it runs. By the names of the files, which Fedora and
# openSUSE share.
AutoReqProv: no
Requires: libc.so.6(GLIBC_2.35)(64bit) libgcc_s.so.1()(64bit) libfontconfig.so.1()(64bit)
Requires: libX11.so.6()(64bit) libX11-xcb.so.1()(64bit) libXcursor.so.1()(64bit) libXi.so.6()(64bit)
Requires: libxkbcommon.so.0()(64bit) libxkbcommon-x11.so.0()(64bit) libwayland-client.so.0()(64bit)
Recommends: xdg-desktop-portal

%description
One mouse and keyboard for several computers with Linux, macOS or Windows,
a shared clipboard, and files from one to the other. The notifications of an
Android phone, through the KDE Connect app.

%install
cp -a "%{root}/." "%{buildroot}/"

# rpmbuild stops if a file is missing here, or if one stands here that is not there.
%files
/usr/bin/deskweave
/usr/bin/deskweaved
/usr/bin/deskweave-ui
/usr/share/applications/deskweave.desktop
/usr/share/icons/hicolor/512x512/apps/deskweave.png
/usr/share/metainfo/io.github.henildevs.deskweave.metainfo.xml
/usr/share/doc/deskweave

%preun
