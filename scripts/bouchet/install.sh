#!/usr/bin/env bash
# Install FirstLook in your home directory on Bouchet (or any Linux machine
# with glibc 2.28 or newer), for running the desktop app itself on the
# cluster, e.g. in an Open OnDemand remote desktop. No root needed.
#
#   tar xzf firstlook-linux-x86_64.tar.gz && bash firstlook/install.sh
#                        # install the build next to this script (in the tarball)
#   bash install.sh firstlook-linux-x86_64.tar.gz   # install a tarball
#   bash install.sh --download                      # download the latest release
#
# Installs:
#   $PREFIX/bin/firstlook        the program (also what the laptop app's agent uses)
#   $PREFIX/bin/firstlook-gui    a launcher that picks a graphics backend
#   ~/.local/share/applications/firstlook.desktop   a menu entry
set -euo pipefail

# --- Settings you may change ---------------------------------------------
PREFIX="${PREFIX:-$HOME/.local}"
# Where releases are downloaded from. Compute nodes may have no internet
# access; run this on a login node, or copy the tarball over yourself.
RELEASE_URL="${RELEASE_URL:-https://github.com/SamDeAbreu/nc-dataview/releases/latest/download/firstlook-linux-x86_64.tar.gz}"
# ---------------------------------------------------------------------------

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [[ $# -eq 0 && -x $here/firstlook ]]; then
    mkdir -p "$tmp/firstlook"
    cp "$here/firstlook" "$tmp/firstlook/firstlook"
    tarball=
elif [[ $# -ge 1 && $1 != --download ]]; then
    tarball=$1
else
    tarball=$tmp/firstlook.tar.gz
    echo "Downloading $RELEASE_URL"
    if command -v curl >/dev/null; then
        curl -fL --retry 3 -o "$tarball" "$RELEASE_URL"
    else
        wget -O "$tarball" "$RELEASE_URL"
    fi
fi

[[ -n $tarball ]] && tar -C "$tmp" -xzf "$tarball"
mkdir -p "$PREFIX/bin"
install -m 755 "$tmp/firstlook/firstlook" "$PREFIX/bin/firstlook"

cat > "$PREFIX/bin/firstlook-gui" <<'LAUNCHER'
#!/usr/bin/env bash
# Start the FirstLook desktop app. Remote desktops usually have no GPU, so
# use OpenGL (Mesa's software renderer works) unless WGPU_BACKEND is set,
# e.g. WGPU_BACKEND=vulkan on a GPU node.
export WGPU_BACKEND="${WGPU_BACKEND:-gl}"
exec "$(dirname "$0")/firstlook" "$@"
LAUNCHER
chmod 755 "$PREFIX/bin/firstlook-gui"

apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$apps"
cat > "$apps/firstlook.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=FirstLook
Comment=View NetCDF and HDF5 data
Exec=$PREFIX/bin/firstlook-gui %F
Terminal=false
Categories=Science;Education;
MimeType=application/x-netcdf;application/x-hdf5;
DESKTOP

"$PREFIX/bin/firstlook" --version
echo "Installed in $PREFIX/bin. Start it with: $PREFIX/bin/firstlook-gui [FILES]"
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo "Add $PREFIX/bin to your PATH (e.g. in ~/.bashrc) to type just firstlook-gui." ;;
esac
