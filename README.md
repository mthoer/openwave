<p align="center">
  <img src="icons/openwave.svg" alt="OpenWave logo" width="128" height="128">
</p>

<h1 align="center">OpenWave (Atomic fork)</h1>

<p align="center">
  <strong>Elgato Wave controls, native to Linux — built for Bazzite and Fedora Atomic.</strong><br>
  Built with Rust, GTK4, and libadwaita.
</p>

<p align="center">
  <a href="#install-on-bazzite--fedora-atomic">Install</a> ·
  <a href="#everyday-use">Usage</a> ·
  <a href="#troubleshooting">Troubleshooting</a> ·
  <a href="#development">Development</a> ·
  <a href="https://github.com/rikkichy/openwave#readme">Upstream README</a>
</p>

This is a fork of [rikkichy/openwave](https://github.com/rikkichy/openwave), an open-source, reverse-engineered alternative to Elgato Wave Link for **Wave XLR**, **XLR Dock** and **Wave:3** hardware on Linux. OpenWave is an independent project, not an Elgato product.

The fork is set up for one kind of system: an **image-based Fedora desktop** (Bazzite, Silverblue, Kinoite) where `/usr` is read-only and `/home` is a link to `/var/home`. OpenWave is **built in a distrobox** and **installed into `~/.local` on the host**, so nothing has to be layered with `rpm-ostree` for the build. This README covers that route. For the one-line installer on mutable distributions, Nix, the experimental Flatpak and packaging details, see the **[upstream README](https://github.com/rikkichy/openwave#readme)**; everything described there still applies to this code.

## What the fork adds

- **Channel-strip console** — Each source is a strip with its icon, input trim, meter and one vertical send fader per mix. Mixes are colour-coded; their master faders and output choice form a docked output section.
- **Headset/speaker switch** — One header-bar or tray click moves the system output between the Wave's headphone jack and your speakers. A Wave left on its digital (IEC958) profile is moved back to analog first.
- **Silent-microphone recovery** — Some units come back from Wave Link on another computer recording only exact zeros. A USB reset fixes that without replugging: from the device panel, with `openwave-probe reset`, or automatically by the capture service. A muted unit is never reset. See [Microphone records only silence](docs/troubleshooting.md#microphone-records-only-silence).
- **German translation** — The interface follows the desktop language; translations are compiled into the binary.
- **Fedora Atomic support** — `scripts/atomic-dev.sh` builds in a distrobox and installs on the host. Paths under the `/home` → `/var/home` link are resolved correctly in the Makefile, the setup checks and the service management.
- **USB rule through polkit** — First-run setup of a `~/.local` installation publishes the udev rule after a single system authorization prompt, without `sudo` in a terminal.
- **Checks on every pull request** — Tests, translations, a RustSec audit and a coverage gate that requires full coverage of changed lines.

The device protocol, mixer, scenes, DSP, tray and uninstaller are upstream's and work as described there.

## Supported devices

|Device|USB ID|Available controls|
|---|---|---|
|**Wave XLR**|`0fd9:007d`|Gain, mute, 48 V phantom power, headphone volume, low impedance mode|
|**XLR Dock** (`00a6` variant)|`0fd9:00a6`|Gain, mute, 48 V phantom power, headphone volume, low impedance mode|
|**Wave:3**|`0fd9:0070`|Gain, mute, headphone volume, monitor mix|
|**XLR Dock MK.2**|`0fd9:00c7`|Gain, mute, 48 V phantom power, headphone volume, low impedance mode, hardware monitor mix|

This fork is developed with a **Wave XLR**. The other profiles come unchanged from upstream; see [hardware support](docs/hardware-support.md) for what has been verified on which unit.

**Before enabling 48 V, check what your microphone needs.** Scenes and calibration never change phantom power.

## Install on Bazzite / Fedora Atomic

Only the **build** runs in the container. OpenWave itself, its capture service and the USB rule live on the **host**, where the real PipeWire session, ALSA cards and USB devices are.

### 1. Host packages

The host needs the runtime libraries and tools. Bazzite ships almost all of them; check with:

```sh
rpm -q gtk4 libadwaita libusb1 pipewire-utils alsa-utils pulseaudio-utils polkit ladspa-swh-plugins
command -v wpctl
```

`ladspa-swh-plugins` is usually missing. Without it OpenWave runs, but the **gate and compressor** effects cannot be enabled. It is the only package worth layering:

```sh
rpm-ostree install ladspa-swh-plugins   # then reboot
```

### 2. Build container

Create a distrobox with the **same Fedora release as the host**, so the binaries match the host's GTK, libadwaita and libusb:

```sh
distrobox create --name openwave-build --image registry.fedoraproject.org/fedora:$(rpm -E %fedora)
distrobox enter openwave-build -- sudo dnf install -y gcc make pkgconf gtk4-devel libadwaita-devel libusb1-devel rustup
distrobox enter openwave-build -- rustup-init -y --profile minimal --default-toolchain none
```

Rustup installs into `~/.cargo`, which the container shares with the host. The first build fetches the pinned toolchain (Rust **1.98.1**, from `rust-toolchain.toml`) by itself. Any existing Fedora distrobox with these packages works as well.

### 3. Clone, configure, install

```sh
git clone https://github.com/mthoer/openwave.git ~/Projekte/openwave
cd ~/Projekte/openwave
cp .env.example .env.local      # set OPENWAVE_DISTROBOX=openwave-build
scripts/atomic-dev.sh install
```

`.env.local` holds the machine-specific settings and is never committed:

|Variable|Meaning|
|---|---|
|`OPENWAVE_DISTROBOX`|Container to build in. Empty: build directly on the host.|
|`OPENWAVE_PREFIX`|Installation prefix on the host. Default: `$HOME/.local`.|

`install` builds the release binaries in the container and runs `make install PREFIX=~/.local` on the host:

|Path|Contents|
|---|---|
|`~/.local/bin`|`openwave`, `openwave-daemon`, `openwave-diag`, `openwave-probe`|
|`~/.local/libexec`|`openwave-maintenance` (private helper, never run it directly)|
|`~/.local/share/openwave`|Assets and the installation receipt used by the uninstaller|
|`~/.local/share/applications`|App launcher|

Make sure `~/.local/bin` is on your `PATH` (Fedora's default `~/.bashrc` adds it). **Never use `sudo make install`** or run the GUI as root.

### 4. First start and setup

Start **OpenWave** from the app menu or with `openwave`. First-run setup offers three things:

- **USB permissions** — a polkit prompt asks for authorization; a root-owned system shell then writes exactly this rule to `/etc/udev/rules.d/99-openwave.rules` and reloads udev. The script is visible in the prompt's details. Reconnect the device afterwards if asked.

  ```udev
  SUBSYSTEM=="usb", ATTR{idVendor}=="0fd9", ATTR{idProduct}=="007d", MODE="0666"
  SUBSYSTEM=="usb", ATTR{idVendor}=="0fd9", ATTR{idProduct}=="00a6", MODE="0666"
  SUBSYSTEM=="usb", ATTR{idVendor}=="0fd9", ATTR{idProduct}=="0070", MODE="0666"
  SUBSYSTEM=="usb", ATTR{idVendor}=="0fd9", ATTR{idProduct}=="00c7", MODE="0666"
  ```

  You can also install the rule yourself with exactly this content; any other content makes setup ask again. An existing rule with foreign content is left alone.
- **Audio configuration** — per-user WirePlumber/PipeWire files under `~/.config`. They take effect the next time the audio services start; OpenWave does not restart them for you.
- **Capture service** — the user unit `openwave.service` in `~/.config/systemd/user`, which keeps the Wave's input alive. Check it with `systemctl --user status openwave.service`.

More background: [Bazzite and Fedora Atomic installation](docs/install-bazzite.md).

### Update

```sh
cd ~/Projekte/openwave
scripts/atomic-dev.sh update
```

`update` switches to `main`, fast-forwards it from this fork and reinstalls. It refuses to run with uncommitted changes. Afterwards quit the running OpenWave (**tray menu → Quit**) and start it again; restart the capture service with `systemctl --user restart openwave.service`.

## Everyday use

```sh
openwave            # open the window
openwave --hide     # start in the tray (needs a tray host; otherwise the window stays)
openwave --help
```

- **Start at login** — set in the app's preferences.
- **Tray** — **Application menu → Settings → Tray icon color** chooses white or black. The icon turns **red** while a connected microphone is muted.
- **Reset USB connection** — in the device panel, when the microphone records only silence. **Application settings → Reset silent microphone** lets the capture service do it automatically.
- **Reload interface** — **Application menu → Reload interface** rebuilds stale controls without touching audio routing or device settings.

### Switch between headset and speakers

The button next to **Scenes** shows where the system output (the one games, browsers and players follow) currently plays: **Headset**, **Speakers** or **Other output**. Click it to switch to the other side; the tray menu offers the same as **Switch to speakers / Switch to headset**.

Open the arrow beside the button once to choose both sides. **Headset** defaults to *Automatic*, the analog output of the connected Wave; **Speakers** starts unset, so pick your speakers there. Desktop pickers often list a Wave twice, as analog and digital (IEC958) output, and only the analog one reaches the headphone jack; the switch always targets analog and moves a Wave's card back to its analog profile, keeping the microphone. Mix outputs are not changed.

The switch works only while OpenWave runs (window or tray); the capture service alone cannot switch. It is also a session-bus action, for example for a global shortcut:

```sh
gapplication action com.github.openwave switch-output "'toggle'"   # or 'headset', 'speakers'
```

### Mixing

- Add application or hardware **sources** and independent **mixes**. Each source has a trim, each source-to-mix send its own level and mute: effective level is **trim × send**.
- Application streams are claimed by one source and moved into its intake, not duplicated.
- Choose an **output** per mix, or **Not monitored** for capture-only use. Personal defaults to Automatic.
- In OBS, Discord and similar apps, select the published input **`openwave_capture_<mix>`** of the mix you want to send.
- **Scenes** store matrix levels and serial-bound hardware settings, never phantom power.
- **Capture DSP**: low cut, gate, compressor, EQ, delay and mono, with a calibration that proposes settings and applies nothing until you accept. Gate and compressor need `ladspa-swh-plugins` on the host.

Keep a voice app's return audio out of the mix you send as its microphone. Routing details, scenes and the session-bus actions are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Troubleshooting

|Problem|Where to look|
|---|---|
|Microphone records only silence|Device panel → **Reset USB connection**, or `openwave-probe reset`; see [troubleshooting](docs/troubleshooting.md#microphone-records-only-silence)|
|Device missing, USB reads fail|Is `/etc/udev/rules.d/99-openwave.rules` present with the content above? Reconnect the device|
|Setup fails with "symlink ancestry" or "managed externally"|Update to the current `main`; both were `/var/home` link issues fixed in this fork|
|Gate or compressor cannot be enabled|`rpm-ostree install ladspa-swh-plugins`, reboot|
|Crackles, xruns, silent mixes|[docs/troubleshooting.md](docs/troubleshooting.md)|

For a problem report, start with privacy-reduced diagnostics and review them before sharing:

```sh
openwave-diag -o openwave-diagnostics.txt
```

`--full` adds private details. Quit OpenWave, including the tray, before `openwave-diag --device` or `openwave-probe dump|watch|poke`: the device serves vendor requests to one process at a time.

Health monitoring is **observation-only**. `openwave-daemon --auto-recover` allows bounded disruptive remedies, `--usb-reset-on-silence` the USB reset regardless of the GUI setting. Do not start a second daemon next to the installed service.

## Uninstall

A `~/.local` installation cannot remove the USB rule itself: its helper is user-owned and is never elevated. Remove the rule first:

```sh
sudo rm /etc/udev/rules.d/99-openwave.rules && sudo udevadm control --reload
```

Then use **Application menu → Uninstall OpenWave…**, or from a terminal as your normal user:

```sh
openwave --uninstall --dry-run          # show what would be removed
openwave --uninstall                    # remove, with confirmation
openwave --uninstall --delete-settings  # also remove settings and saved scenes
```

This removes the files in `~/.local`, the capture service, the audio configuration and start-at-login entries. If the rule is still present, removal stops after the service and integration and reports it; remove the rule and run it again. Settings and scenes are kept unless you ask otherwise; PipeWire, GTK and layered packages are not touched. The checkout is not needed. Details: [upstream README → Uninstall](https://github.com/rikkichy/openwave#uninstall).

## Development

Everything runs through `scripts/atomic-dev.sh`:

```sh
scripts/atomic-dev.sh build            # cargo build --release in the container
scripts/atomic-dev.sh test [args]      # cargo test in the container
scripts/atomic-dev.sh install          # build, then make install on the host
scripts/atomic-dev.sh run [args]       # run the freshly built GUI on the host
scripts/atomic-dev.sh snapshot out.png # render the window to a PNG and quit
```

- **Workflow** — `main` is protected: work on a branch and open a pull request against `mthoer/openwave:main`. Required checks must pass.
- **CI** — tests in an isolated, device-free audio and GTK session; translation check; RustSec audit (also weekly); coverage with a gate of **100 % on changed lines** (`scripts/coverage-merge.py`, `diff-cover`). Dependabot keeps dependencies current.
- **Local test results** — some tests depend on the CI environment (`rpm`, `bwrap`, root) and fail inside a distrobox even on unchanged code. Compare failure lists before and after a change instead of expecting a clean run; CI decides.
- **Translations** — mark interface text with `tr("…")`, `trf("… {name} …", …)` or `n_("…")`, then run `scripts/i18n-extract.py --update` and translate in [`po/de.po`](po). CI runs `--check`. Technical errors, logs and CLI diagnostics stay English.
- **Privacy** — commits carry no personal data; machine-specific values belong in `.env.local`.

### Architecture

|Crate|Responsibility|
|---|---|
|[`openwave-core`](crates/openwave-core/src)|Device profiles, USB protocol blocks, state schemas, routing, scenes, DSP and health policy, translations|
|[`openwave-runtime`](crates/openwave-runtime/src)|libusb devices, controller, PipeWire mixer, capture service, setup, installation receipts and removal, diagnostics|
|[`openwave-desktop`](crates/openwave-desktop/src)|GTK/libadwaita interface, session-bus actions, tray|

Further reading: [architecture, state and actions](docs/ARCHITECTURE.md), [USB protocol](docs/protocol.md), [hardware scope](docs/hardware-support.md), [Atomic installation](docs/install-bazzite.md), [troubleshooting](docs/troubleshooting.md), and the [upstream README](https://github.com/rikkichy/openwave#readme) for the installer, Nix, Flatpak and packaging.

## Credits

OpenWave was created by [rikkichy](https://github.com/rikkichy/openwave). The USB protocol was reverse-engineered from the macOS Wave Link application using Frida. Documentation and adapted contributions incorporate work by Zedwil / NyleGarcia. Inspired by [GoXLR-on-Linux/goxlr-utility](https://github.com/GoXLR-on-Linux/goxlr-utility).

## License

[MIT License](LICENSE), as upstream.
