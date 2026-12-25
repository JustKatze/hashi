<p align="center">
  <img src="assets/logo-squircle.png" alt="Hashi Logo" width="96" height="96" />
</p>

<h1 align="center">Hashi (橋 · はし)</h1>

<p align="center">
  <strong>A fast, minimalist SFTP, FTP &amp; FTPS client built with Rust and <a href="https://github.com/anomalyco/rune">Rune</a>.</strong><br />
  Native GPU-rendered desktop app for <strong>macOS</strong>, <strong>Linux</strong>, and <strong>Windows</strong> — zero Electron, zero OpenSSL.
</p>

<p align="center">
  <a href="https://github.com/JustKatze/hashi/actions/workflows/ci.yml">
    <img src="https://github.com/JustKatze/hashi/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
  <a href="https://github.com/JustKatze/hashi/releases">
    <img src="https://img.shields.io/github/v/release/JustKatze/hashi?color=B8432E" alt="Release" />
  </a>
  <img src="https://img.shields.io/badge/Rust-2024-orange?logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/License-MIT-blue" alt="MIT License" />
</p>

---

## Screenshots

<table>
  <tr>
    <td align="center"><strong>Light Mode</strong></td>
    <td align="center"><strong>Dark Mode</strong></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/light.png" alt="Hashi Light Mode" width="100%" /></td>
    <td><img src="docs/screenshots/dark.png" alt="Hashi Dark Mode" width="100%" /></td>
  </tr>
</table>

---

## Features

- **Pure-Rust Protocols (zero OpenSSL / C dependencies)**
  - **SFTP** powered by `russh` + `russh-sftp` with SHA-256 host-key verification, a warning when a known server's key changes, passphrase-protected keys, cipher display, and live latency monitoring.
  - **FTP & Explicit FTPS** powered by `suppaftp` + `rustls` + `webpki-roots`. FTPS servers need a certificate from a public CA; self-signed ones are refused.
  - Passwords and passphrases are never written to disk.
- **1Password, Bitwarden & System SSH-Agent**
  - Auto-detects **1Password SSH-Agent**, **Bitwarden SSH-Agent**, and the **System SSH-Agent** on macOS, Linux, and Windows.
  - Lists available public keys live and signs directly through the agent — private keys never leave your vault.
- **WinSCP-Style AutoSync („Verzeichnis synchron halten“)**
  - Toggle live AutoSync (`⚡`) to recursively watch your local directory (`notify`), debounce rapid editor saves, ignore `.git`/`target`/`node_modules`/temp files, and automatically upload changes to the server.
- **Dual-Pane File Browser & Concurrent Transfer Queue**
  - `手元 Lokal` & `遠隔 Remote` panes with clickable breadcrumbs, sortable columns (`NAME`, `GRÖSSE`, `GEÄNDERT`, `RECHTE`), saved connection profiles (`VERBINDUNGEN · 連結`), and 4 parallel transfers with live progress bars and throughput.
  - Transfer whole folders, cancel and retry transfers, create, rename, delete (`F2`, `Del`) and change permissions.
  - Existing files are only replaced after asking, and only once the new file has arrived completely.
- **Native GPU UI & Custom Window Chrome**
  - Built on [Rune](https://github.com/anomalyco/rune) with analytic spring animations, Light & Dark themes, hover tooltips, and a custom cross-platform titlebar/navbar.

---

## Download

Prebuilt installers and binaries are published on the [**Releases**](https://github.com/JustKatze/hashi/releases) page:

| Platform | Package |
| :--- | :--- |
| **macOS** (Apple Silicon & Intel) | `.pkg` Installer & `.dmg` (`Hashi.app`) |
| **Windows** (x64) | Standalone `.exe` & portable `.zip` |
| **Arch Linux** (x64) | `.pkg.tar.zst` (`sudo pacman -U hashi-*.pkg.tar.zst`) |
| **Fedora / RHEL / openSUSE** (x64) | `.rpm` (`sudo dnf install ./hashi-*.rpm`) |
| **Ubuntu / Debian** (x64) | `.deb` (`sudo apt install ./hashi-*.deb`) |
| **Other Linux** (x64) | `.tar.gz` |

The Linux builds need glibc 2.36 or newer: Debian 12, Ubuntu 24.04, a current Fedora or Arch, or anything newer.

---

## Build from Source

```sh
git clone https://github.com/JustKatze/hashi.git
cd hashi
cargo run --release --bin hashi
```

### Linux Runtime Dependencies

Rune dynamically loads Wayland/XKB libraries at runtime:

- **Arch Linux**: `sudo pacman -S libxkbcommon wayland`
- **Debian / Ubuntu**: `sudo apt install libxkbcommon0 libwayland-client0 libxkbcommon-x11-0 mesa-vulkan-drivers`
- **Fedora**: `sudo dnf install libxkbcommon libwayland-client`

### Tests & Headless Snapshots

```sh
# Run all unit, server & headless UI tests
cargo test --workspace

# Render deterministic Light & Dark PNG snapshots headlessly
cargo build --bin hashi
./target/debug/hashi --snap light.png --scene light --size 1280x800 --scale 2 --settle
./target/debug/hashi --snap dark.png  --scene dark  --size 1280x800 --scale 2 --settle
```

The server tests start a local `sshd` and a small FTP server. They need OpenSSH and the Python package `pyftpdlib`, and are skipped if those are missing. Set `HASHI_REQUIRE_SERVERS=1` to fail instead.

### Linux Packages

```sh
# Needs dpkg-deb, rpmbuild and zstd
cargo build --release --bin hashi
scripts/package-linux.sh target/release/hashi out
```

### License

MIT — see [LICENSE](LICENSE).
