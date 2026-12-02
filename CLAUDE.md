# SimpleCap: notes for working on this repo

A tiny portable Windows 10/11 screenshot and screen recorder written in Rust (edition 2024). Repo: https://github.com/Shumzi/simplecap (public, MIT).

## Product decisions (agreed with the owner; don't change them without asking)
- **Toolbar.** A floating, always-on-top, draggable toolbar at the top center of the screen. There are **no hotkeys**: everything happens from the toolbar. The toolbar is excluded from captures (`WDA_EXCLUDEFROMCAPTURE`).
- **Modes.** Region and Full screen.
  - Region freezes and dims the screen; you drag a rectangle. Esc or right-click cancels.
  - Full screen captures the monitor the toolbar is on.
- **📷 Screenshot.** Saved as PNG and copied to the clipboard. **⏺ Record** runs a 3-2-1 countdown (Cancel button or Esc), then the toolbar turns into ■ Stop plus a timer. There is no pause. From the moment a region is picked until Stop, a red, click-through rectangle marks it (not in the video).
- **🎤 Mic.** The button toggles mute. A ▾ caret picks the mic. The mic name shows under the button with a live level bar.
- **💻 Sound.** System sound via loopback, off by default, with its own level bar.
- **Quality presets.** MP4 H.264+AAC:

  | Preset   | Target size     | FPS |
  |----------|-----------------|-----|
  | Small    | ~3 MB per 30 s  | 30  |
  | Balanced | ~10 MB per 30 s | 30  |
  | High     | ~30 MB per 30 s | 60  |

- **Encoding.** Uses Windows Media Foundation, not FFmpeg.
- **Output folders.** `Pictures\SimpleCap` and `Videos\SimpleCap`, changeable from the 📁 menu. A toast says "Saved" and offers Open / Show in folder.
- **Settings.** Stored in `simplecap.json` next to the exe (portable).
- **Robustness.** It must never crash: errors become toasts, recording runs under `catch_unwind`, and the panic hook writes `simplecap.log`.

## Code map
- `src/main.rs`: adds the panic hook, sets eframe options (wgpu **dx12 only**; glow rendered a white window on Intel Iris Xe).
- `src/app.rs`: state, actions and the state machine. `app/toolbar.rs` draws the toolbar, `app/overlay.rs` is region selection, `app/source.rs` is one audio source (mic or system sound).
  - Phases: Idle → Selecting → Countdown → Recording → Saving.
  - The selection overlay is the *same window* switched to fullscreen. It's DWM-cloaked during the switch, otherwise the old frame flashes stretched across the screen. The window is uncloaked only once the Win32 client size matches and has stayed stable (`maybe_uncloak`).
  - Presentation goes through a DirectComposition visual (`main.rs`), so resizing for a dropdown doesn't stretch the old frame. The newly exposed area can still be blank for one frame. Tried and rejected: a fixed-size transparent window clipped with `SetWindowRgn` (white corners, no native shadow).
  - The toolbar window shrink-wraps to the `with_layout` response rect, not the panel rect.
- `src/border.rs`: the rectangle around the region during countdown and recording, a plain Win32 window excluded from capture.
- `src/recorder.rs`: Windows Graphics Capture (windows-capture 2.0.1) → constant-fps pacer → `VideoEncoder`.
  - Halves the resolution when width > 2560. Dimensions are kept even.
  - Audio is mixed from rings at 48 kHz stereo i16, kept on the wall clock.
- `src/audio.rs`: cpal 0.18 WASAPI `Live` input (mic, or loopback of the default output). It drives the level bars and feeds a `Ring` while recording.
  - Only fatal cpal error kinds mark the stream as failed. Others are notices; treating them as fatal caused a false "Mic disconnected".
- `src/screen.rs`: Win32 helpers: monitor info, GDI grab, exclude-from-capture, cloak, client size, open/show in folder.

## Workflow
- While iterating, use plain `cargo build` (debug). Run the release build only at the end (`opt-level = "z"`, LTO, ~7 MB exe).
- After a release build, copy `target/release/simplecap.exe` to `%LOCALAPPDATA%\Programs\SimpleCap\simplecap.exe`.
  - Win+R → `cap` launches that copy (registry: `HKCU\...\App Paths\cap.exe`).
  - Kill any running `simplecap` first.
- Release flow:
  1. Bump `version` in Cargo.toml.
  2. Build the release exe.
  3. Commit and push.
  4. Run `gh release create vX.Y.Z target/release/simplecap.exe`.
- Testing UI from a script:
  - The window is excluded from screenshots, so you can't see it. Debug builds started with `SIMPLECAP_VISIBLE=1` are visible, so you can film them (ffmpeg `gdigrab`).
  - Drive it with `SetCursorPos`/`mouse_event` from a **DPI-aware** PowerShell (`SetProcessDPIAware`), and click relative to `GetWindowRect`.
  - Verify the output with `ffprobe` (frame count / fps).
  - Delete any test recordings you create.
- The owner's display uses Windows scaling (125–150%). Keep everything DPI-correct.
