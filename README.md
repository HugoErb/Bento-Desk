# Bento Desk

Bento Desk organizes Windows desktop icons into Bentos: translucent boxes on the desktop that hold your real icons. It is free, open-source (MIT) and written in Rust.

Bento Desk never loads code into other processes. It has no shell extension and no DLL, so nothing of it runs inside the programs that open a file dialog or a context menu, games included.

## Features

- **Bentos** with real desktop icons: double-click, rename, right-click and drag work as usual. Create a Bento by holding the right mouse button on an empty desktop area and dragging, or from the tray menu.
- **Move and resize** with magnetism to screen edges and to other Bentos. With a gap of 0 px, two bordered Bentos share a single border line.
- **Screen width**: one click sets a Bento to the full screen width, 1/2, 1/3, 2/3, 1/4 or 3/4, aligned on the nearest column so that several Bentos fill the screen exactly.
- **Fit height to content**: an option per Bento. The height follows the icons added or removed, the width and the spacing, and never goes past the bottom of the screen.
- **Lock**: a locked Bento cannot be moved, resized or merged, and icons cannot be added or removed. A padlock trembles next to its title when it refuses an action.
- **Roll-up**: double-click the title to keep only the title bar. A rolled-up Bento opens on click or hover and rolls up again when the mouse leaves it, after an adjustable delay. The roll-up is animated at the screen refresh rate, with an adjustable duration (100 to 1000 ms), or instant. During the animation the icons are revealed or hidden pixel by pixel by the moving edge.
- **Quick-hide**: hide all icons and Bentos with a keyboard shortcut, from the tray menu, or after a delay without activity. Each Bento can stay visible.
- **Appearance**: color picker (saturation and brightness area, hue bar, hexadecimal field), presets including pure black, transparency, blurred wallpaper background, title color, background and alignment, font picker with search and preview, per Bento or globally. Copy and paste a style between Bentos. Follows the Windows light or dark theme and accent color.
- **Border**: thickness, solid, dashed, dotted or double line, choice of sides, color (automatic, Windows accent, Bento color or custom) with transparency and gradient, another color or visibility on hover, inner glow, line under the title, one corner radius for all or one per corner.
- **Chameleon**: the Bento color adapts to the wallpaper under it.
- **Sorting rules**: new icons go to the right Bento by name, extension, type, shortcut target or date, with a rule tester and "sort now".
- **Sort inside a Bento** by name, type, date, size or number of launches.
- **Folder portals**: a Bento that shows any folder, with navigation, the shell context menu and drag and drop in both directions.
- **Tabs** in a Bento, and **desktop pages** switched by shortcut or at screen edges.
- **Peek**: a shortcut (Ctrl+Alt+D by default) shows your Bentos above all windows.
- **Layouts per display configuration**, snapshots, swapping the Bentos of two monitors, Per-Monitor V2 DPI.
- **Game mode**: everything pauses while a full-screen application or a listed program is in the foreground.
- Settings window in French and English, with a "restore defaults" button on each page, export and import of everything in one file, debug package.

## Install

Requirements: Windows 10 (tested on 22H2), x64 or ARM64. Windows 11 is supported on a best-effort basis. No administrator rights are needed.

### With the installer (recommended)

1. Open the [Releases page](https://github.com/HugoErb/Bento-Desk/releases) and download `BentoDesk-<version>-x64-setup.exe` (or `-arm64-setup.exe` on an ARM64 PC).
2. Optional: check the file against `SHA256SUMS-x64.txt` from the same release:
   ```
   certutil -hashfile BentoDesk-<version>-x64-setup.exe SHA256
   ```
3. Run the installer. The executables are not signed, so Windows SmartScreen may show "Windows protected your PC". Click **More info**, then **Run anyway**.
4. Choose the language, accept the license and choose the options:
   - **Start Bento Desk with Windows** (checked by default).
   - **Create a desktop shortcut** to the settings (unchecked by default).
5. Click **Install**, then **Finish** to start Bento Desk.

Bento Desk is installed for the current user in `%LOCALAPPDATA%\Programs\Bento Desk`. The Start menu gets a "Bento Desk" entry and a "Bento Desk settings" entry.

To update, run the installer of the new version. It closes the running app, replaces the files and keeps your Bentos and settings.

### Portable

1. Download `BentoDesk-<version>-x64-portable.zip` (or `-arm64-portable.zip`) from the [Releases page](https://github.com/HugoErb/Bento-Desk/releases).
2. Unzip it into a folder where you can write, for example on a USB drive.
3. Run `bento-desk.exe`.

The `portable.txt` file in the folder keeps the settings and Bentos in a `data` folder next to the executable, instead of `%APPDATA%\BentoDesk`. In portable mode, "Start with Windows" can be enabled from the tray menu.

### Uninstall

Open **Settings > Apps > Apps & features**, select **Bento Desk** and click **Uninstall**. The uninstaller stops the app, restores the Explorer options "Auto arrange icons" and "Align icons to grid", and removes the startup entry. Your icons stay on the desktop. Your settings stay in `%APPDATA%\BentoDesk`; delete that folder to remove them too.

For the portable version, choose **Quit** in the tray menu, then delete the folder.

## Usage

1. Start Bento Desk. An icon appears in the notification area.
2. Draw a Bento: hold the right mouse button on an empty desktop area and drag.
3. Drag desktop icons into the Bento.
4. Right-click a Bento title for its menu: rename, roll-up, sort, spacing, fit height to content, screen width, tabs, portal, style, page, lock, delete, settings.
5. Open the settings from the tray icon or from the menu of a Bento.

Data is stored in `%APPDATA%\BentoDesk` (`config.json`, `state.json`, snapshots and logs). Deleting a Bento never deletes the icons it holds: you choose to put them back on the desktop or to leave them where they are.

If something goes wrong, "Recover all icons" in the tray menu, or the Troubleshooting section of the settings, brings every icon back to the visible desktop. The Troubleshooting section can also restore the Explorer options "Auto arrange icons" and "Align icons to grid".

## Build from source

Requirements: Rust (stable, edition 2024) and the MSVC build tools with a Windows SDK.

```
cargo build --release
```

The binaries are `target/release/bento-desk.exe` (resident app) and `target/release/bento-settings.exe` (settings window, started on demand). Create an empty `portable.txt` next to them to keep the data in a local `data` folder while testing.

Checks run by the CI:

```
bash scripts/check-no-injection.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The installer is built with [Inno Setup](https://jrsoftware.org/isinfo.php) 6:

```
ISCC.exe /DAppVersion=0.1.5 installer\bento-desk.iss
```

## Project layout

| Path | Content |
|---|---|
| `crates/bento-core` | Domain model, rules, sorting, grid and snapping, multi-monitor geometry. No `unsafe`. |
| `crates/bento-config` | JSON files with schema versions and migrations, export and import. |
| `crates/bento-win` | All Windows calls (the only crate with `unsafe`), with RAII wrappers. |
| `crates/bento-render` | Direct2D and DirectWrite drawing of Bentos, menus and Peek. |
| `apps/bento-desk` | Resident app: desktop layer, tray, IPC, logs. |
| `apps/bento-settings` | Settings window (Slint). |
| `installer` | Inno Setup script. |

## License

MIT, see [LICENSE](LICENSE).

The settings window is built with [Slint](https://slint.dev), used under the Slint Royalty-free Desktop, Mobile, and Web Application License 2.0, which requires the attribution shown in the About section of the settings.
