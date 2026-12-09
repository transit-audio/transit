# transit app icon

The wordmark's first lowercase t (outline unchanged) in charcoal `#1B1C1E` on the app's accent blue
`#4CB1F0`, on a rounded square with transparent corners (960 px tile on a 1024 canvas). A pale-t-on-charcoal
variant for dark surfaces lives in `assets/brand/`.

| File | What it is |
|---|---|
| `transit.svg` | Canonical vector master |
| `transit-1024.png` | 1024 px raster |
| `transit-macos-512.png` | macOS window/Dock icon of the bare binary (Apple grid: 824/1024 body, transparent margin); `transit.app` leaves the Dock to its bundle icon |
| `transit.icon/` | macOS 26 icon source (`icon.json` and the layer `Assets/t.svg`), generated; see below |
| `transit.icns` | macOS bundle icon, PNG entries 16 to 1024 px, on the Apple grid; document icons and the fallback |
| `transit.ico` | Windows icon: 16, 20, 24, 32, 40, 48, 64, 96, 128, 256 px; embedded by `apps/transit/build.rs` and used by the MSI |
| `hicolor/<size>x<size>/apps/transit.png` | Linux/FreeBSD icon theme: 16, 24, 32, 48, 64, 128, 256, 512 px, plus `scalable/apps/transit.svg` |

Regenerate with `packaging/icons.sh` (needs `resvg` and `python3`, and `iconutil` on macOS for the `.icns`). The committed
rasters, `.ico` and `.icns` came from the owner's export of the same SVG; the `.icns` and the macOS PNG were
assembled with Pillow (Lanczos) from the 1024 PNG because `iconutil` is macOS-only.

## macOS appearance variants (`transit.icon`)

macOS 26 and later redraw a classic bitmap icon for the dark, clear and tinted icon styles by
guessing a foreground and putting it on the system's own background. For this icon that kept the
charcoal t and dropped the blue tile: a dark t on a dark tile (#727). `transit.icon` gives the system
our layers instead: the t as one layer and the tile as the icon's background fill, each with its own
colors per appearance.

| Appearance | t | Tile |
|---|---|---|
| Default | `#1B1C1E` | `#4CB1F0` |
| Dark | `#F6F6F8` | `#1B1C1E` (the pair in `assets/brand/transit-icon-dark.svg`) |
| Clear, tinted | derived by the system from the layer | |

Flat: no glass, specular highlight or translucency (the shadow is left at the system default). `packaging/macos/app-icon.py` writes the folder
from `transit.svg` (standard library only, any OS, byte-for-byte reproducible; `--check` compares the
committed files). The layer is the `approved-t` group, scaled by 1024/960 so the 960 px tile maps
onto the full 1024 layer square (the system applies the icon shape and margin).

`packaging/macos/compile-app-icon.sh` compiles it with `actool` from Xcode 26 or later into
`Assets.car`, which `package.sh` puts in `transit.app/Contents/Resources` (`CFBundleIconName` =
`transit`, beside `CFBundleIconFile` for the `.icns`). On macOS 11 to 15 the bundle is expected to show Xcode's
rendering of the same `.icon`.

Xcode 26's asset compiler crashed on the macOS 15 runner image (`IBPlatformToolFailureException`,
"The tool closed the connection (AssetCatalogAgent-AssetRuntime)"), so CI compiles the icon on a
macOS 26 runner with that image's default Xcode: `packaging/macos/icon-job.sh` runs the generator's
`--check`, requires `actool` of major version exactly 26 (it fails with the installed Xcode list
when the image's default moves on), compiles, checks and prints the `assetutil` listing. The
release's `app-icon` job runs it and hands `Assets.car` to the `macos-dmg` job as an artifact; that
job builds the binary on the macOS 15 image with its default Xcode and SDK and passes the catalog to
`package.sh` through `TRANSIT_ICON_CAR`. The `macos-icon` workflow runs the same script on every
change to these files and weekly. Locally, without `TRANSIT_ICON_CAR`, `package.sh` compiles the
icon itself, which needs Xcode 26 on macOS 26 (`TRANSIT_ICON_XCODE` picks an Xcode for that one
step).

License: part of the project under MIT OR Apache-2.0. The artwork is by its owner, @derekmwright.
