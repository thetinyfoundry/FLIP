# macOS installation

FLIP for macOS runs natively on macOS 15 Sequoia or later (Apple Silicon and Intel) under the same `GPL-3.0-only` license and architecture as the Windows edition. All conversions run locally on your Mac.

## Build from source

Prerequisites:

- **Xcode Command Line Tools** (`xcode-select --install`, provides Swift compiler and Apple SDKs)
- **Rust stable toolchain** (`rustup.rs`)
- **Node.js 22+ & pnpm** (or Bun for running the TypeScript test suite)

Build and test from the repository root:

```bash
./src/Flip.MacOS/native-bridge/build.sh
pnpm --dir src/Flip.MacOS install --frozen-lockfile
pnpm --dir src/Flip.MacOS run build
pnpm --dir src/Flip.MacOS run test
cargo test --manifest-path src/Flip.MacOS/src-tauri/Cargo.toml
```

To produce a distributable `.app` and `.dmg`:

```bash
./src/Flip.MacOS/packaging/create-dmg.sh
```

## macOS Permissions

FLIP avoids polling private data and relies solely on standard macOS entitlements:

1. **Accessibility**: required only for global drag-plus-key gesture detection (`Drag + Down Arrow`, `Option+F`) and Force Touch haptic triggers.
2. **Finder Automation**: required when invoking the idle shortcut (`Option+F`) or Gaze Orb so FLIP can ask Finder for the currently selected files.
3. **Input Monitoring**: optional when using extra mouse buttons (`Button 2..5`) to summon the wheel.

You can check or open every permission directly in **Settings → Activation & Input**.

## Finder Quick Action & CLI

From **Settings → Activation & Input**, install the **"Convert with FLIP"** Finder Quick Action into `~/Library/Services` and optionally link the `flip` CLI into `/usr/local/bin` or `~/.local/bin`:

```bash
flip convert --to webp photo.png
flip --convert pdf --files report.docx --report report.json
flip wheel photo.png
flip batch *.jpg
flip --test-input
flip --test-conversions
```

## Optional external engines

Built-in Apple frameworks (`ImageIO`, `PDFKit`, `Apple Vision OCR`, `AVFoundation`) plus pure-Rust exporters cover images, PDF/A-2b, spreadsheets (`XLSX`, `XLSM`, `XLTX`, `XLS`, `ODS`, `CSV`, `TSV`, `JSON`), markup/documents (`MD`, `HTML`, `DOCX`, `EPUB`, `FB2`, `RST`, `RTF`), archives (`ZIP`, `TAR`, `TGZ`), 3D meshes (`STL`, `OBJ`, `PLY`, `GLB`, `GLTF`, `3MF`, `DAE`), DXF/SVG vector, and Geo (`GPX`, `KML`, `GeoJSON`).

Install optional Homebrew formulas for broader codec and suite coverage:

```bash
brew install ffmpeg pandoc whisper-cpp libreoffice calibre ghostscript
```

## Uninstall

Before deleting `FLIP.app`, run `flip --disable-startup` or turn off Launch at Login in Settings, remove any installed Quick Action in **Settings → Activation & Input**, and optionally remove `~/Library/Application Support/FLIP`.
