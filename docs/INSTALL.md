# Installing FirstLook


Prebuilt binaries are attached to GitHub releases (tags `v*`):

- **Windows**: `FirstLook-Setup-VERSION-x86_64.exe`, an installer that needs no administrator rights. It installs for your user only (under `%LOCALAPPDATA%\Programs\FirstLook`), adds a Start menu entry, optionally a desktop icon and **Open with** entries for `.nc`, `.nc4`, `.cdf`, `.h5`, `.hdf5` and `.he5`, and registers `.firstlook` views and `firstlook://` links so they open in FirstLook. Uninstall from Windows Settings → Apps. `firstlook-windows-x86_64.zip` holds the same files for running without installing. Both include the Linux build that FirstLook installs on clusters.
- **macOS** (Apple Silicon, macOS 11 or later): `firstlook-macos-arm64.zip`, holding `FirstLook.app`. Unzip it and drag it to Applications. It includes the Linux build that FirstLook installs on clusters. File associations and `firstlook://` links are not registered on macOS yet: open files with **File → Open local…** or drag them onto the window. On Intel Macs, [build from source](#build-from-source).
- **Linux**: `firstlook-linux-x86_64.tar.gz`. It is built against glibc 2.28, so it runs on RHEL/Rocky 8 and later without root. [`scripts/bouchet/install.sh`](../scripts/bouchet/install.sh) installs it in your home directory (see [the desktop app on Bouchet](BOUCHET.md#the-desktop-app-on-bouchet)).

Between releases, every CI run on this branch attaches the same files as the artifacts `firstlook-windows-installer`, `firstlook-windows-x86_64`, `firstlook-macos-arm64` and `firstlook-linux-x86_64` (signed in to GitHub: open the run, then **Artifacts**; GitHub wraps each in a zip).

The Windows build is not code-signed yet, so SmartScreen may warn the first time: **More info → Run anyway**. The macOS app is signed ad hoc but not by an Apple Developer ID, so macOS refuses to open it the first time. Either try to open it once, then click **Open Anyway** in System Settings → Privacy & Security, or remove the download quarantine in Terminal: `xattr -dr com.apple.quarantine /Applications/FirstLook.app`.

## Build from source

You need [Rust](https://rustup.rs) (stable) and [CMake](https://cmake.org/download/), which builds the bundled netCDF-C and HDF5 libraries.

- **Windows**: install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the *Desktop development with C++* workload, which includes CMake. Then, in a *Developer PowerShell*:

  ```powershell
  git clone https://github.com/SamDeAbreu/nc-dataview
  cd nc-dataview
  cargo build --release
  .\target\release\firstlook.exe
  ```

- **macOS**: `xcode-select --install` (Apple's compilers), then CMake (`brew install cmake`, or the installer from cmake.org), then:

  ```bash
  cargo build --release
  ./target/release/firstlook path/to/file.nc
  ```

  [`packaging/macos/make-app.sh`](../packaging/macos/make-app.sh) wraps the binary in `FirstLook.app`.

- **Linux** (Debian/Ubuntu): `sudo apt install cmake build-essential libxkbcommon-dev libwayland-dev`, then:

  ```bash
  cargo build --release
  ./target/release/firstlook path/to/file.nc
  ```

The first build compiles netCDF-C and HDF5 and takes a few minutes. Later builds are incremental.
