[Русская версия (Russian)](README.ru.md)

# GoPro HERO (2014) — 1080p@30fps USB UVC Webcam & Live USB Control

Turn a **GoPro HERO (2014, entry-level `CHDHA-301`, codename `Bolinas`, firmware `HD3.20.01.09`, Ambarella A7LS)** into a native **1920×1080 @ 30 fps** USB UVC webcam on Windows 10/11 — **with no microSD card needed** after a one-time setup and **without flashing camera firmware**.

---

## Key Features

- **Native USB UVC Video (`1920×1080 @ 30 fps` MJPEG):** Works over the standard Windows `usbvideo.sys` driver (`UVC 1.0 Device`) — no Zadig or custom kernel drivers required.
- **SD Card Free After Setup:** Installed once into the camera's persistent internal FAT partition (`A:\autoexec.ash`), so you can permanently remove the microSD card and never swap scripts again.
- **Zero Firmware Flashing / Zero Brick Risk:** NAND firmware (`PRI`/`BLD`) and `.text` code sections are never modified. All patches and the `GPW1` USB handler live strictly in RAM and disappear on power-off. Line 1 of the script preserves a single-boot recovery/uninstall hook (`cp d:\gpw_override.ash a:\autoexec.ash`).
- **Live USB Control Bridge (`GPW1` via UVC Extension Unit `ID 10, CS=6`):**
  - Switch encoder resolution on the fly directly from the Windows app (**`1920×1080`**, **`1280×720`**, **`848×480`** @ 30 fps) without rebooting or inserting an SD card.
  - Real hardware ISP control over USB: **Auto/Manual Exposure (AE)**, **Shutter index**, **ISO / AGC**, and **MJPEG Quality (10–100)**.
  - Saved settings are automatically re-applied on connect and live inside the camera, so OBS, Zoom, Telegram, and Discord see the exact same configured image.
- **Rust Desktop App (`GoPro Webcam v0.3.0`):**
  - Automatic camera detection & auto-start.
  - Automatic `1920×1088 → 1920×1080` Ambarella macroblock crop for preview, PNG snapshots, and virtual camera output.
  - Direct bit-exact MJPEG recording (`MOV`, `AVI`, `MKV`, or raw `JPEG` frame sequence) with no re-encoding.
  - Built-in **OBS Virtual Camera** shared-memory output (`NV12`) for Zoom / Telegram / Discord / Teams, plus software FPS thinning (`5–30 fps`).
  - Built-in **Camera Script Flasher** tab for writing/updating/uninstalling via card reader.

---

## Repository Structure

```text
├── README.md                              # English documentation
├── README.ru.md                           # Русская документация
├── LICENSE                                # MIT License
├── build.bat / run.bat                    # Portable Windows build & launch scripts
├── scripts/
│   ├── build_xu_bridge.py                 # Reproducible Thumb-1 assembler for the GPW1 XU handler
│   └── camera/
│       ├── install/
│       │   ├── autoexec.ash               # First-time installer (copies gpw_payload.ash -> a:\autoexec.ash)
│       │   └── gpw_payload.ash            # 1080p30 + GPW1 USB control bridge payload (LF-only)
│       ├── update/
│       │   └── gpw_override.ash           # One-boot updater for cameras already running an internal script
│       ├── fallback_848x480/
│       │   └── gpw_override.ash           # Safe 848x480 fallback script
│       └── uninstall/
│           └── gpw_override.ash           # Factory restore script (removes a:\autoexec.ash)
├── firmware/
│   ├── SHA256SUMS.txt                     # SHA-256 checksums for the stock firmware package
│   └── UPDATE/                            # Unmodified stock GoPro HD3.20.01.09 firmware package
│       ├── HD3.20-firmware.bin
│       ├── update.20.txt
│       └── Version.txt
└── app/                                   # Rust GUI application (egui/eframe + Windows DirectShow COM + OBS VCam)
```

---

## Compatibility & Prerequisites

- **Camera:** GoPro HERO (2014 entry-level `CHDHA-301`, firmware `HD3.20.01.09`, Ambarella A7LS).  
  *(Other Ambarella cameras/firmwares have different RAM addresses — do NOT run these scripts unchanged on a different model or firmware version.)*
- **OS:** Windows 10 / Windows 11 (x64).
- **FFmpeg:** Installed at `C:\Program Files\ffmpeg\bin\ffmpeg.exe` (e.g. `winget install Gyan.FFmpeg` or copy static `ffmpeg.exe` there).
- **Rust toolchain:** `cargo` / `rustc` (to build `app/`).
- **Optional:** **OBS Studio** installed if you want to broadcast through **OBS Virtual Camera** (do not start the Virtual Camera inside OBS itself — the app writes directly to `OBSVirtualCamVideo` shared memory).

---

## Step-by-Step Setup

### 1. First-Time Camera Setup (One-Time microSD Step)

> **Important:** Ambarella `ambsh` requires **Unix `LF` line endings** (no `CR`/`CRLF`). Always copy the `.ash` files directly from `scripts/camera/` without editing them in Windows Notepad.

1. Format or take a working FAT32/exFAT microSD card in your PC card reader.
2. Copy **both** files from [`scripts/camera/install/`](scripts/camera/install/) to the **root directory** of the microSD card:
   - `autoexec.ash`
   - `gpw_payload.ash`
3. Safely eject the microSD card, insert it into the GoPro (USB cable **unplugged**).
4. Power on the GoPro once using the front **Power/Mode** button, wait **~10 seconds**, then power it off.
   - *(Optional check)* Put the microSD back into your PC: you should see `autoexec_installer_done.ash` and `install_check_autoexec.ash` (matching `gpw_payload.ash`). Delete those installer files from the card if you plan to reuse the card.
5. **Remove the microSD card permanently** — the camera now runs directly from its internal `a:\autoexec.ash` on boot.

### 2. Build & Run the Windows App

1. Run [`run.bat`](run.bat) (or run `cargo build --release` inside `app/` and launch `app\target\release\gopro_webcam.exe`).
2. Power on your GoPro (**without an SD card**), wait **~8 seconds**, and connect the USB cable to your PC.
3. Windows will recognize it as **`UVC 1.0 Device`**. The app will auto-connect, open the `1920×1080 @ 30 fps` stream (cropped from encoder `1920×1088`), and display **`● USB-мост GPW1 активен`**.

> **Windows 11 Note:** If `ffmpeg` reports `Could not set video options` or `I/O error`, Windows Camera Frame Server may be sharing/holding the device. Turn off multi-app camera sharing in Windows Camera settings or close other camera apps (OBS, Windows Camera, browsers).

### 3. Using in OBS, Zoom, Telegram, Discord

- **Recommended (with full app preview, ISP controls, and recording):** Keep **"OBS Virtual Camera"** enabled in the app and select **`OBS Virtual Camera`** inside Zoom / Telegram / Discord / Teams.
- **Direct UVC capture:** Stop the preview in `GoPro Webcam` (after configuring resolution/exposure/ISO — settings stay active in camera RAM until power-off) and open **`UVC 1.0 Device`** directly in OBS or another app.

---

## Known Issues

1. **Possible auto-shutdown in HD modes (`1080p` / `720p`) due to suspected overheating:**  
   During extended streaming in HD formats (`1920×1080` or `1280×720`), the camera may power itself off automatically, presumably due to overheating. For long sessions, switch down to `848×480` or provide extra airflow/cooling.
2. **USB cable hot-replug does not restore streaming:**  
   If you unplug the USB cable and plug it back into an already powered-on camera, the video stream will not resume. To recover, unplug the USB cable, power-cycle (reboot) the camera, wait **~8 seconds**, and only then plug the USB cable back in.
3. **Color / ProcAmp controls do not work:**  
   Adjusting color settings (saturation, contrast, brightness, hue, sharpness, etc., as well as manual white balance) does not work — standard UVC Processing Unit controls are not wired to the ISP in this firmware mode, and the experimental manual WB controls have minimal effect.
4. **No audio over USB:**  
   Although the camera has a built-in microphone, it does not capture or transmit audio over USB (the USB mode exposes video-only UVC with no USB Audio / UAC interface). Use a separate microphone for audio.

---

## Updating, Fallback & Factory Uninstall

Because line 1 of `a:\autoexec.ash` executes `cp d:\gpw_override.ash a:\autoexec.ash`:

1. Put the desired `gpw_override.ash` onto the root of a microSD card (you can also use the built-in **"Прошивка камеры"** section in the app):
   - **Update to latest 1080p + GPW1:** [`scripts/camera/update/gpw_override.ash`](scripts/camera/update/gpw_override.ash)
   - **Fallback 848×480:** [`scripts/camera/fallback_848x480/gpw_override.ash`](scripts/camera/fallback_848x480/gpw_override.ash)
   - **Uninstall (restore factory MTP mode):** [`scripts/camera/uninstall/gpw_override.ash`](scripts/camera/uninstall/gpw_override.ash)
2. Insert the card into the camera, power on once for **~10 seconds**, power off, and **remove `gpw_override.ash` (or remove the card)** before the next boot.

---

## Stock Firmware (`HD3.20.01.09`)

The [`firmware/UPDATE/`](firmware/UPDATE/) directory contains the unmodified official GoPro HERO (2014) `HD3.20.01.09` update/recovery package (`HD3.20-firmware.bin`, `update.20.txt`, `Version.txt`), with SHA-256 checksums listed in [`firmware/SHA256SUMS.txt`](firmware/SHA256SUMS.txt):

- `UPDATE/HD3.20-firmware.bin` SHA-256: `1ca3af1a2d12583975caf8fd231610445be022337310a99604abf1b5908bb21e`

To install `HD3.20.01.09` (if your camera is on an older firmware) or perform a clean stock firmware recovery:

1. Copy the entire `UPDATE` folder from `firmware/UPDATE/` to the **root directory** of a FAT32 microSD card.
2. Ensure the battery is well charged (do **not** remove power during flashing).
3. Insert the microSD card into the powered-off camera, turn it on, and wait until the update finishes and the camera restarts.

---

## Technical Notes (Ambarella A7LS / `HD3.20.01.09`)

- **Why `1920×1080` works without patching `.text`:** `rec_sport_dv_func` forces mode index `18` at `0xc052a89c` (`0xc0326646`), which indexes into the `.data` resolution tables at `0xc052cfa4` (NTSC) / `0xc052d3f0` (PAL). Entry `18` (`0xc052d10c` / `0xc052d558`) shares `16:9`, `30000/1001 fps`, and flags (`0x10001`) with `1080p30` and `720p30`. Writing `((h << 16) | w)` to those two `.data` words + raising `dwMaxVideoFrameBufferSize` (`0xc070c955..58`) to `1 MB` enables full `1920×1088` or `1280×720` UVC streaming cleanly.
- **How `GPW1` USB Control Works:** The firmware exposes UVC Extension Unit `ID 10` (`GUID {e307e649-4618-a3ff-82fc-2d8b5f216773}`) with handler slots `0xc070b3c4` in writable `.data`, where `CS=6` (`0xc070b3dc`) is unused. [`scripts/build_xu_bridge.py`](scripts/build_xu_bridge.py) assembles a 172-byte Thumb-1 handler into unused `.data` RAM (`0xc070afa0`, RWX in MMU section `0xc0102748`), flushes D/I-caches via `cpu dcache/icache`, and registers it at `0xc070b3dc`.
- **Supported `GPW1` Operations:**
  - `OP=1` (`READ32`), `OP=2` (`WRITE`, guarded `addr >= 0xc0520000`), `OP=3` (`CALL4`)
  - Live resolution switch: `0xc0326359(1)` → update `0xc052d10c`/`0xc052d558` → `0xc0326359(0)`
  - 3A enable/disable: `0xc08477a8` via `0xc03b8031`
  - Video Exposure & ISO/AGC: `0xc03bd7fd(0, buf)` / `0xc03be37d(0x10, buf)` with `dgain = 4096` (Q12 1.0×)
  - MJPEG quality: `0xc02c3b49(0xba00107b, 0, quality, 0)`
  - *Note:* Manual WB gain controls (`0xc0407925` + `0xc040a479`) are wired experimentally; in testing on `HD3.20.01.09` chroma shift was minimal and requires further ADJ/TWB integration.

---

## Disclaimer & License

Use at your own risk. Although NAND firmware is never written by these scripts, test carefully and keep a microSD card handy for one-boot recovery/uninstall. Code, scripts, and documentation in this repository are released under the [MIT License](LICENSE); the unmodified stock GoPro firmware files in [`firmware/UPDATE/`](firmware/UPDATE/) remain the property of GoPro, Inc. and are provided solely for compatibility and recovery purposes.
