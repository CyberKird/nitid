# Nitid

Low-latency live preview for capture cards on Windows (made and tested with the Elgato Game Capture HD60 S). A small D3D11 window that shows the card's video and nothing else, made to sit under tools like Lossless Scaling. Formerly called Elgato Preview.

<a href="https://ko-fi.com/joltarise"><img src="https://raw.githubusercontent.com/CyberKird/.github/main/assets/ko-fi-button.svg" alt="Support me on Ko-fi" width="200"></a>

Unofficial. Not affiliated with or endorsed by Elgato or Corsair.

## Download

Get `Nitid-win-x64.zip` from the [latest release](https://github.com/CyberKird/nitid/releases/latest), unzip it anywhere and run `Nitid.exe`. No installer and no .NET needed. Keep the files that come with the exe next to it, including the `models` folder. You still need the Elgato driver for your card.

Windows may show a SmartScreen warning because the exe is not code-signed. The release has a `.sha256` file to check the download.

Tested with the HD60 S. Cards that appear as a normal Windows camera, like the 4K S, should work, but I have not tried them.

## What it does

- Reads the card through Media Foundation and renders with Direct3D 11. YUY2 is converted in the shader, so there is no extra conversion pass.
- Upscaling with AMD FSR 1 by default, plus an AI 2x upscaler, bicubic, pixel-exact and bilinear (`S`), with adjustable sharpening (`R`).
- Optional looks: faithful clarity, debanding or your own `.cube` LUT (`U`).
- Optional playback of the card's audio through WASAPI, kept in sync with the picture.
- Skip repeated frames (`D`): the window follows the game's real frame rate instead of the card's fixed 60, so frame generation tools see the true source rate.
- Frame generation (`G`, experimental): RIFE 4.22 lite through ONNX Runtime DirectML, for 1080p sources. It builds the in-between frames on the GPU and outputs 60, 90 or 120 fps (`O`). `A` picks it automatically.
- When there is no picture, the card on the screen names the cause (disabled in Windows, no driver, busy, unplugged, camera privacy, no signal, black picture) and the next step. "Copy diagnostics" puts a text for a bug report on the clipboard, without your name or folders.
- Stats overlay (`I`), vsync, exclusive fullscreen, always on top.

## Keys

| Key | Action |
| --- | --- |
| `F2` | Settings |
| `F` / `F11` / `Alt+Enter` | Fullscreen |
| `L` | 1080p window |
| `S` | Cycle scaler |
| `R` | Cycle sharpening |
| `U` | Cycle looks |
| `B` (hold) | The original picture: no look, no sharpening, plain bicubic |
| `D` | Skip repeated frames |
| `G` | Frame generation |
| `A` | Auto (frame generation and rate) |
| `O` | Output rate 60 / 90 / 120 |
| `H` | Steady HUD (frame generation) |
| `V` | Vsync |
| `Up` / `Down` | Volume of the card's sound |
| `N` | Mute |
| `E` | Exclusive fullscreen |
| `I` | Stats |
| `T` | Always on top |
| `Esc` | Quit |

Right click opens the same options as a menu. Settings are stored in `%APPDATA%\Nitid\settings.json` (moved over automatically from `%APPDATA%\ElgatoPreview` on first start).

## Build

Windows 10 or 11, the Rust toolchain named in `rust-toolchain.toml` (rustup installs it by itself) and the MSVC build tools. The two ONNX Runtime DLLs are taken from the NuGet cache, so these packages must be there once: `Microsoft.ML.OnnxRuntime.DirectML` 1.24.4 and `Microsoft.AI.DirectML` 1.15.4.

```
cargo build --release
```

`tools/package.ps1` puts the release zip together.

Versions up to 0.4.2 were written in C#; their source is at the `v0.4.2` tag.

## License

[GPL-3.0-or-later](LICENSE). The interface uses [GPUI](https://github.com/zed-industries/gpui) (Apache 2.0, with changes, in `vendor/gpui`) and the Chivo font (SIL OFL 1.1). Frame generation runs on [ONNX Runtime](https://github.com/microsoft/onnxruntime) (MIT) with Microsoft DirectML. The model is [RIFE](https://github.com/hzwer/Practical-RIFE) 4.22 lite (MIT), exported to ONNX. See [NOTICE](NOTICE).
