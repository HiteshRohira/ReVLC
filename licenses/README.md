# Licences

ReVLC is Copyright (C) 2026 Hitesh Rohira, and free software under the GNU
General Public License, version 3 or (at your option) any later version. See
`LICENSE` (in the source code, the repository's top-level `LICENSE`).

ReVLC comes with ABSOLUTELY NO WARRANTY, to the extent permitted by law.

## libVLC and VLC plugins

The macOS and Windows packages include libVLC 3.0.24 and VLC plugins and data files (Lua scripts,
HRTF data) from VideoLAN's official VLC 3.0.24 builds, unmodified, with a
few plugins ReVLC doesn't need left out.

- libVLC (`libvlc`, `libvlccore`) is under the GNU Lesser General Public
  License, version 2.1 or later: `vlc/COPYING.LIB`.
- The plugins are under the GNU General Public License, version 2 or later,
  or the LGPL, version 2.1 or later: `vlc/COPYING`. Some contain third-party
  libraries under their own compatible licences. Those that encode video and
  audio when converting or streaming include x264 and x265 (GPL, version 2
  or later) and TwoLAME (LGPL, version 2.1 or later).

Their complete source code, including the build recipes and patches for the
third-party libraries (`contrib/` in the tarball), is available from
VideoLAN: https://download.videolan.org/pub/videolan/vlc/3.0.24/

The experimental Linux package uses your distribution's libVLC 3 and VLC
plugin packages instead of bundling these libraries. Their version, source
packages, patches and notices are provided by the distribution's package
manager (`apt source vlc` on Mint/Ubuntu with source repositories enabled).

"VLC" is a trademark of VideoLAN. ReVLC is an independent project and is not
affiliated with or endorsed by VideoLAN.

## Lua

ReVLC includes the Lua 5.1.5 interpreter, unmodified, to run extensions. It
is Copyright (C) 1994-2012 Lua.org, PUC-Rio, under the MIT licence:
https://www.lua.org/license.html

## Rust and JavaScript dependencies

The licences and copyright notices of the Rust crates and JavaScript
packages compiled into ReVLC are in `THIRD-PARTY-RUST.txt` and
`THIRD-PARTY-JS.txt`. Regenerate them with `scripts/third-party-licenses.sh`
after changing dependencies.

## Media

The subtitle preview in Settings is a still from Tears of Steel,
(CC) Blender Foundation, https://studio.blender.org/projects/tears-of-steel/,
under the Creative Commons Attribution 3.0 licence:
https://creativecommons.org/licenses/by/3.0/
