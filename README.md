<p align="center"><img src="docs/icon.png" width="96" alt=""></p>

<h1 align="center">FontDropper</h1>

<p align="center"><b>Drop a font download on the window. The fonts get installed and the download is cleared away.</b><br>
For Windows and macOS (Apple Silicon). Written in Rust. No installer, no admin rights.</p>

<p align="center"><a href="https://github.com/iclickthemouse/fontdropper/releases/latest"><b>Download the latest release</b></a></p>

---

## Why this exists

You find a font you like on dafont or Google Fonts and click Download. Then you try five more.

Your Downloads folder now has `Poppins.zip`, `Poppins (1).zip` (you clicked twice), a
`Poppins` folder you unzipped to look inside, a `__MACOSX` folder nobody asked for, a
`bebas_neue.zip` you already installed last week, and a few `OFL.txt` files.

Getting one of those fonts into your design app takes about ten steps:

1. Open the zip.
2. Extract it.
3. Open the folder.
4. Find the right `.ttf` or `.otf` among the licences and readmes.
5. Select the styles.
6. Install.
7. Go back to Downloads.
8. Delete the zip.
9. Delete the folder.
10. Wonder which `(1)` was which.

**FontDropper does all of that in one drag.** Drop the zip (or a folder, or a pile of
font files) on the window:

- the fonts inside are found and installed for your user account,
- each font is shown in its own typeface so you can see what you got,
- the download you dropped goes to the Recycle Bin (Trash on a Mac),
- identical re-downloads like `Poppins (1).zip` and the folder you unzipped from it go too.

![FontDropper after dropping a zip, a folder and a font file](docs/screenshot.png)

<sub>Fonts in the screenshot: Poppins, Abril Fatface, Monoton and Pacifico, all under the SIL Open Font License.</sub>

## What it handles

| You drop | What happens |
|---|---|
| `.zip` `.rar` `.7z` `.tar` `.tar.gz` | Fonts are pulled out, including from archives inside the archive (e.g. `OTF.zip` inside `Family.zip`). |
| A folder | Searched recursively, including any archives in it. |
| `.ttf` `.otf` `.ttc` `.otc` | Installed directly. |

- **Duplicates inside a drop.** Identical files are installed once. When the same font comes as both OTF and TTF, only one is installed (OTF by default; there's a toggle). `__MACOSX` and `._` junk is ignored.
- **Already installed.** An identical font that's already installed is skipped. A newer version of a font you installed before replaces the old one under the same file name.
- **Tidy Downloads…** scans your Downloads folder for font downloads you no longer need: everything in them is already installed, or they're identical copies of another download. It lists them with checkboxes before it removes anything.

## What it will never delete

Deleting things automatically needs to be boring and predictable, so the rules are strict.
The original is **kept** when:

- any font in it failed to install, or the system already has a different version of it,
- the archive is password-protected or damaged,
- it contains nothing installable (web fonts like WOFF/WOFF2, Type 1 and bitmap fonts),
- it's a folder that also holds other files (a `.psd`, a `.docx`…). Only its font files are removed and the folder stays,
- it's a drive or volume root, or a personal or system folder (Downloads, Desktop, Documents, your home folder, Windows, Program Files, Applications, Library…).

A copy next to the original (a `(1)` re-download, an unzipped folder) is only removed after
its contents are checked, file by file, against the original. Removed items go to the
Recycle Bin or Trash unless you switch that off.

## Install

### Windows

Download `FontDropper-<version>-windows-x64.exe` from the [latest release](https://github.com/iclickthemouse/fontdropper/releases/latest) and run it. It's a single file; put it anywhere.

You can also drop items onto `FontDropper.exe` itself in Explorer, or onto its taskbar pin.

Fonts are installed the same way Explorer's **Install** button does it: copied to
`%LOCALAPPDATA%\Microsoft\Windows\Fonts` under a tidy name (`Poppins-Bold.ttf`), registered
under `HKCU\...\Fonts`, and announced to running apps so they show up without a restart.

### macOS (Apple Silicon)

Download `FontDropper-<version>-macos-arm64.dmg`, open it and drag FontDropper to Applications.

The app isn't notarized by Apple yet, so the first time you open it macOS will say it can't
verify the developer. Click **Done**, then open **System Settings → Privacy & Security**,
scroll down and click **Open Anyway**. You only need to do this once.

Fonts are copied to `~/Library/Fonts`, which macOS picks up on its own. The first time you
use **Tidy Downloads…**, macOS asks whether FontDropper may access your Downloads folder.

On a Mac, drop files onto the window. Dropping onto the Dock icon isn't supported yet.

## Command line

```
FontDropper --cli [--keep] [--permanent] [--no-sweep] [--prefer-ttf] PATHS...
FontDropper --cli --scan DIR      # list leftovers in DIR, removes nothing
```

`FONTDROPPER_SANDBOX=<folder>` installs into that folder instead of your real fonts (the
tests use this). `FONTDROPPER_DOWNLOADS=<folder>` points the Tidy dialog at another folder.

## Building from source

You need Rust (stable, 1.88 or newer) and a C++ compiler, because the RAR support compiles
C++: the Visual Studio C++ build tools on Windows, or the Xcode command line tools on a Mac.

```
cargo build --release      # target/release/FontDropper(.exe)
cargo test                 # unit tests + sandboxed end-to-end tests using the system's own fonts
scripts/package-macos.sh   # on a Mac: dist/FontDropper.app and a .dmg
```

On Windows, if linking fails with `LNK1104` because the project is in a very deep folder,
set a shorter output path first: `$env:CARGO_TARGET_DIR = "C:\build\fontdropper"`.

Every push is built and tested on Windows and macOS by GitHub Actions
([`.github/workflows/build.yml`](.github/workflows/build.yml)). Pushing a `v*` tag publishes
a release with the Windows `.exe` and the macOS `.dmg` attached.

## How it's put together

| File | Purpose |
|---|---|
| `src/engine.rs` | One drop end to end: collect, identify, dedupe, install, clean up |
| `src/extract.rs` | ZIP / 7z / RAR / TAR(.GZ) extraction, nested archives, zip-bomb limits |
| `src/fontmeta.rs` | Font sniffing and names (via `ttf-parser`) |
| `src/installer.rs` | Per-user install: registry and GDI on Windows, `~/Library/Fonts` on macOS |
| `src/cleanup.rs` | Recycle Bin / Trash, protected folders, sibling duplicates, Downloads scan |
| `src/ui.rs` | The window ([egui](https://github.com/emilk/egui)) |
| `src/cli.rs` | `--cli` mode |
| `src/icon.rs` | The app icon, drawn in code (`build.rs` embeds it in the `.exe`, `examples/make_icns.rs` makes the `.icns`) |

RAR support uses the [`unrar`](https://crates.io/crates/unrar) crate, which bundles RARLAB's
UnRAR source under its own licence (free to use for extracting; it may not be used to
re-create the RAR compression format).

## License

FontDropper is released under the [MIT License](LICENSE): use it, change it and share it freely.
The bundled UnRAR code keeps its own licence, described above.
