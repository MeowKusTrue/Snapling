<p align="center">
  <img src="assets/brand/app-icon.svg" width="96" alt="Snapling logo">
</p>

<h1 align="center">Snapling</h1>

<p align="center">A fast screenshot tool: select, annotate, recognize text, translate, record, stitch long pages. Everything stays on your computer.</p>

<p align="center">
  <a href="https://github.com/MeowKusTrue/Snapling/releases/latest/download/Snapling-Setup.exe"><img src="assets/brand/download-windows.svg" width="340" alt="Download Snapling for Windows"></a>
</p>

<p align="center"><sub>One click downloads <b>Snapling-Setup.exe</b>. Open it and Snapling installs itself, no admin rights needed.<br>
<a href="https://github.com/MeowKusTrue/Snapling/releases/latest/download/Snapling-portable.zip">Portable version (zip)</a> · <a href="https://github.com/MeowKusTrue/Snapling/releases">All versions</a></sub></p>

<p align="center">
  <a href="https://github.com/MeowKusTrue/Snapling/releases/latest"><img src="https://img.shields.io/github/v/release/MeowKusTrue/Snapling?label=latest" alt="Latest release"></a>
  <a href="https://github.com/MeowKusTrue/Snapling/releases"><img src="https://img.shields.io/github/downloads/MeowKusTrue/Snapling/total" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/MeowKusTrue/Snapling" alt="License: MIT"></a>
</p>

<p align="center"><a href="README.ru.md">Читать на русском</a></p>

![Gallery](assets/screenshots/gallery-en.png)

## Features

- **Selection:** an area, a window, an element inside a window or the whole screen. Freeform outline, drag handles, arrow keys, and a magnifier at the cursor.
- **Annotation right on the screen:** arrows, lines, shapes, pen, marker, text, numbered steps and blur, before or after you select.
- **Color picker:** turn it on with its button and click: the color is copied as HEX, RGB, HSL, HSV or CMYK.
- **Text:** recognition without internet, with small text enlarged first. Windows OCR or PaddleOCR.
- **Translation right on the picture:** point at a text and its translation appears above it, or show everything at once. 14 languages. Offline with OPUS-MT, or online through DeepL, Yandex and Google with your own key, or MyMemory without a key. Online translation is off until you choose it.
- **Screen recording:** GIF or MP4 with system sound and microphone, pause, quality up to 60 fps, a countdown and cancel. The frame and timer never get into the file; an MP4 stays playable after a crash.
- **Instant replay:** keeps the last minutes in memory and saves them with a hotkey (Windows).
- **Video editing:** cut and join pieces, or open the studio for backgrounds, zoom, captions, music and sound levels (Windows).
- **Shrink to a size:** pick 8, 10, 25 or 50 MB or type your own. Snapling tries a few pieces first and shows the expected size, the picture before and after, and what gets worse. MP4 and GIF, the original stays (Windows).
- **Blur in video:** outline a face or a number and the blur follows it. Snapling warns about the pieces where it lost sight of it (Windows).
- **Long screenshots:** scrolls the page by itself, or you turn the wheel and it stitches. Sticky headers stay single.
- **Pin:** keep a shot on top of all windows, zoom it with the wheel.
- **Pin opacity:** Ctrl+wheel adjusts transparency; the copied image stays opaque.
- **QR codes:** select a code and click QR (or press Q). The gallery reads them too. Decode locally, copy its contents, and open HTTP(S) links only on an explicit click. Linux/macOS also accept `snapling --qr`.
- **Redaction:** H selects an opaque rectangle in the overlay/editor. Exported pixels are replaced. Projects containing redaction are flattened on save so they do not embed the hidden original; existing source files are not erased.
- **Styles:** straight, curved and angled arrows with seven ends, dashes and dots; eight looks for text with any installed font; twelve for numbers, counted 1 2 3, A B C or I II III, with a pointer you pull out of the number. Every tool remembers its own color, size and opacity.
- **OCR spelling:** Check spelling proposes local dictionary corrections, applied only when selected. Restore OCR recovers the original text; Translate again uses your edits. Windows uses installed ru-RU/en-US spelling dictionaries; Linux uses Hunspell with ru_RU/en_US dictionaries. Text/translation results open in front, with an optional Keep on top toggle.
- **Gallery:** every shot and recording in one window, search by the text on them, favourites and tags, and the same actions as in the notification.
- **Editor:** the same tools with undo, zoom, moving and stretching shapes, blur with a brush, a rectangle or an oval, text frames and saving as PNG, WebP or JPEG. A `.snapling.json` project next to the image lets you reopen it and fix arrows and text later.
- **Settings:** hotkeys pressed right on the keyboard with conflict search, four themes including pure black, three sound sets or your own sounds, a proxy, settings import and export.
- **Languages:** English and Russian. A new language is one TOML file.

| | |
|---|---|
| ![Translation on the picture](assets/screenshots/translate-en.png) | ![Blur that follows in video](assets/screenshots/blur-en.png) |

## Privacy

Snapling goes online only for things you turn on or press: downloading a model or music, online translation, sharing a link. The one exception is the check for updates: it is on by default and can be turned off in the settings. API keys stay in the system keyring, never in files or logs.

## Install

### Windows

**[Download Snapling-Setup.exe](https://github.com/MeowKusTrue/Snapling/releases/latest/download/Snapling-Setup.exe)** and open it. It asks for a folder and needs no admin rights.

| File | Who needs it |
|---|---|
| `Snapling-Setup.exe` | Everyone. Installs for the current user. |
| `Snapling-portable.zip` | If you want Snapling in a folder of your choice. Settings stay next to it, and it updates itself. |

Requires Windows 10 2004 or newer, x64. To free the PrtScn key from the Snipping Tool, press **Fix** on the welcome screen.

### Arch, CachyOS

Support is early. There is a ready [Linux x86_64 build](#linux-downloads-and-updates), or build from source:

```bash
git clone https://github.com/MeowKusTrue/Snapling.git
cd Snapling/packaging/aur
makepkg -si
```

It needs `grim`, `slurp`, `wl-clipboard` and `pipewire`. Optional: `wf-recorder` and `ffmpeg` for recording, `wlrctl` for long screenshots, `libnotify`, `libsecret`, `zenity`. Linux OCR uses PaddleOCR; its model is downloaded only after confirmation.

KDE/Wayland uses `spectacle` for capture and native region selection, and KGlobalAccel
for shortcuts while the tray is running. Recording and scrolling screenshots are not
supported on KDE. See [KDE setup and verification](KDE-WAYLAND-VERIFICATION.md) for conflicts,
monitor scaling, limitations and test commands. Generic Wayland protocol checks need
`wayland-info` from `wayland-utils`.

Wayland gives apps no global hotkeys, so bind them in `hyprland.conf`:

```
exec-once = snapling
bind = , Print, exec, snapling --region
bind = SHIFT, Print, exec, snapling --screen
bind = CTRL, Print, exec, snapling --record
bind = CTRL SHIFT, Print, exec, snapling --long
bind = SUPER SHIFT, O, exec, snapling --ocr

windowrulev2 = fullscreen, title:^(Snapling)$
windowrulev2 = noanim, title:^(Snapling)$
windowrulev2 = float, title:^(Snapling pin)$
windowrulev2 = pin, title:^(Snapling pin)$
```

`snapling --record` a second time stops the recording, `snapling --record-cancel` drops it. On X11 use the same flags with `xclip` and `ffmpeg`.

`snapling --help` lists the available commands, and `snapling --version` prints the version, commit and target. An unknown flag exits with code 2 instead of opening the GUI.

### macOS

Early: capture, selection and windows, without a tray, recording or long screenshots. Build from source.

## Build

You need [Rust](https://rustup.rs). The Windows installer also needs [Inno Setup 6](https://jrsoftware.org/isdl.php).

```bash
cargo run                  # run from source
cargo test --workspace     # tests
python tools/package.py    # target/dist: installer and portable zip
```

Pushing a tag like `v1.0.0` builds a release through `.github/workflows/release.yml`.

## Translations

Each language is one file in [`assets/i18n`](assets/i18n). Copy `en.toml`, change `_name` and translate the right side. Run `python tools/i18n_sync.py` after adding strings. You can also drop a file into the `i18n` folder next to the settings, without rebuilding.

## Credits

Built on ideas and code from [EiSen](https://github.com/thucne/EiSen). Libraries, fonts, models and sounds are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

[MIT](LICENSE)

### Linux downloads and updates

GitHub releases include a ready-to-run **Linux x86_64** binary and a `.tar.gz` bundle with an icon and `install.sh`. Extract the bundle and run `./install.sh` as your desktop user (Python 3 required, no sudo or Rust build). It installs into `~/.local/bin` and the application menu. Desktop capture/portal dependencies remain specific to KDE/Hyprland; use `snapling --doctor`.

For this user installation, **Settings → About → Download and install** verifies the official release's SHA-256, checks the executable architecture, atomically replaces the binary and restarts the tray. The previous executable is kept as `.snapling-update-previous` next to it; a failed new tray startup restores it. Other open Snapling windows/captures and active recordings block installation instead of losing unsaved work. A download can be cancelled.

Both **Check at startup** and **Automatically install at startup** are opt-in and off by default. Automatic installation only runs for the user installation when it is idle. The updater uses the configured proxy, or the Linux desktop's HTTP/SOCKS proxy. Checksums are delivered over GitHub HTTPS; they are not a separate publisher signing-key verification mechanism.

An Arch/AUR installation in `/usr/bin`, Flatpak, AppImage or a development build is **not overwritten** by the built-in updater: use its original package/update channel. If multiple copies exist, `snapling --version` refers to the one resolved by your shell; the running application may have been started from a different desktop entry. Keep one preferred installation channel. Releases currently provide a Linux x86_64 build; no ARM release is advertised.
