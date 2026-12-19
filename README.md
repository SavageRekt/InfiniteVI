# InfiniteVI

Custom Windows/Linux fork and native launcher (`Infinite`). Built to stop fighting shaders, hitches, and broken configs.

No bloat, no drama—it just runs.

## Quick Start

### Windows
1. Grab the latest `InfiniteVI-win64-*.zip` from [Releases](https://github.com/SavageRekt/InfiniteVI/releases).
2. Extract it anywhere and run `infinite-launcher.exe`.
3. Point it at your game files and save, turn on **Ray Reconstruction** for clean reflections, and play.

### Linux (Wine / Proton)
1. Grab `InfiniteVI-win64-*.zip` from [Releases](https://github.com/SavageRekt/InfiniteVI/releases) and extract it (or build the native Linux launcher with `cd launcher && cargo build --release`).
2. Run `./target/release/infinite-launcher` (with Proton/Wine + VKD3D-Proton installed—the launcher detects Proton Experimental automatically and configures the isolated prefix, DXVK/VKD3D DLLs, `WINEFSYNC`/`WINEESYNC`, and `win11` app default).
3. Point it at your game files and save, turn on **Ray Reconstruction** if supported, and play.

## What's Inside
- **`Infinite` Launcher** — Profile X/S switching, save manager, Ray Reconstruction (`LARP_RR`), diagnostics (`LARP_DIAG`), and live `infinite-ipc` telemetry (FPS, VRAM, RT/BLAS/SER, Stop/Restart).
- **Drop-In Setup** — `infinite.exe` and `shader-replace/` resolve straight next to the launcher.
- **Clean Releases** — No proprietary NVIDIA/Microsoft DLLs or junk logs bundled.

## Credits
Built on top of the upstream ecosystem—full respect to everyone who laid the groundwork:
- **LarpCity (`larp`) & the original runner authors** for the core D3D12 translation layer.
- **VODKA, CNF, VIctory, and XCL** for runtime research and tooling.
- **egui / eframe** and the Rust open-source community.

## License
GPL-3.0-or-later — see `launcher/LICENSE` and `runner/LICENSE`.
