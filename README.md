# SimpleCap

A tiny, portable screenshot + screen recorder for Windows 10/11. It's a single ~11 MB `.exe` with no installer, no editor and no settings maze.

![toolbar](docs/toolbar.png)

## What it does

- **Floating toolbar** that stays on top. Drag it anywhere. It never shows up in your screenshots or recordings.
- **Region or Full screen.** In Region mode the screen freezes and dims so you can drag a rectangle (Esc or right-click cancels).
- **📷 Screenshot.** Saved as PNG *and* copied to the clipboard.
- **⏺ Record.** 3-2-1 countdown, then the toolbar shrinks to **■ Stop + timer**. Saves an MP4 (H.264 + AAC).
- **🎤 Mic.** Click to mute or unmute. **▾** picks the microphone, and the mic in use is shown under the button with a live level bar.
- **💻 Sound.** Sits next to the mic. Turn it on to also record what your computer plays, mixed with the mic. It has its own live level bar, so you can see it's working.
- **Quality**:

  | Preset   | Size (approx.)   | FPS |
  |----------|------------------|-----|
  | Small    | ~3 MB per 30 s   | 30  |
  | Balanced | ~10 MB per 30 s  | 30  |
  | High     | ~30 MB per 30 s  | 60  |

- Works properly at 125% / 150% display scaling (per-monitor DPI aware).

Files go to `Pictures\SimpleCap` and `Videos\SimpleCap` (change them from the 📁 menu).
Settings are remembered in `simplecap.json` next to the exe, so the app stays fully portable.

## Download

Grab `simplecap.exe` from the [latest release](../../releases/latest) and run it. That's it.

## How it works

- Screen capture: Windows Graphics Capture ([windows-capture](https://github.com/NiiightmareXD/windows-capture))
- Encoding: Windows' built-in Media Foundation H.264/AAC encoder (hardware-accelerated when available). No FFmpeg needed.
- Audio: WASAPI via [cpal](https://github.com/RustAudio/cpal) (system sound through loopback)
- UI: [egui](https://github.com/emilk/egui) on DirectX 12

## Build

```
cargo build --release
```

## License

MIT
