# ASCII Protein Wallpaper

Real proteins, drawn in text, turning slowly on your desktop.

![Green fluorescent protein drawn in text](docs/preview.png)

## Install

    curl -fsSL https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.sh | sh

That downloads the program, starts it, and sets it to start when you log in. No admin password needed.

| System | Works? |
| --- | --- |
| Linux with X11 (tested on Ubuntu 24.04, GNOME) | yes |
| Linux with Wayland | not yet |
| macOS | not yet |
| Windows | not yet |

To find out whether you have X11 or Wayland, run `echo $XDG_SESSION_TYPE`. On Ubuntu you can pick
"Ubuntu on Xorg" from the gear on the login screen.

**Stop it:** `ascii-protein-wallpaper stop`

**Remove it:** `curl -fsSL https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.sh | sh -s -- --remove`

**Build it yourself** with [Rust](https://rustup.rs): `cargo build --release`, then `./target/release/ascii-protein-wallpaper`.

## Use

The small code in the bottom-left corner is the protein on screen.

- **Change protein:** click the code, type a new one, press Enter. Esc cancels.
- **AlphaFold models:** type `AF-` and a UniProt code, such as `AF-P69905`.
- **Protein of the day:** type `daily`.
- **More options:** point at the code, then click `more`. `axis` picks what the protein spins about: `vertical` like a turntable, `horizontal` to tumble, or `protein` for its own long axis. `style` switches between ribbons, sticks (every bond) and spheres (every atom). The very largest structures always use the solid surface. `daily` turns the protein of the day on or off, and `random` picks another protein.
- **Move and turn it:** click `arrange`. Drag to turn it any way you like, right-drag (or Shift-drag) to move, scroll to zoom. You can also drag the code to another corner. Click `done` or press Enter to keep the changes. Click `cancel` or press Esc to undo them. After 20 quiet seconds it keeps them by itself.
- **Random protein:** type `random`, or click `random` under `more`. It picks from the protein-of-the-day list and turns daily mode off.
- **Menu:** point at the code. Click a word to change info, motion or color. Scroll over `speed`, `detail` or `zoom` to change it, or click its left half for less and its right half for more. `reset` asks once more before it undoes these. The menu stays a moment after you move away, then fades.

Everything else is in one settings file. Every line is explained there, and saved changes show up right away.

    ascii-protein-wallpaper config                  # where the file is
    ascii-protein-wallpaper set color.mode sasa     # change one setting
    ascii-protein-wallpaper show 1AON               # change protein
    ascii-protein-wallpaper random                  # random pick from the list
    ascii-protein-wallpaper list                    # protein-of-the-day picks
    ascii-protein-wallpaper snapshot 1AON out.png   # save a picture

## Colors

| Mode | What the colors mean |
| --- | --- |
| auto | secondary; chain for very large structures |
| mono | one color, shaded by distance |
| secondary | helix, strand, coil, DNA/RNA |
| sasa | buried to exposed (relative solvent-accessible surface area) |
| hydrophobicity | likes water to avoids water (Kyte-Doolittle scale) |
| chain | one color per chain |
| sequence | start of the chain to the end |
| plddt | AlphaFold's confidence; AlphaFold models only |

You can change any mode's colors under `[palette]` without changing what they mean.

## Good to know

- Very large structures are drawn as a solid surface. The biggest are drawn with fewer points.
- For structures too big for an exact `sasa`, exposure is estimated from crowding.
- Downloads are kept in `~/.cache/ascii-protein-wallpaper`. Delete that folder any time.
- Drawing stops while windows cover the protein or the screen is off.
- GNOME's Activities overview still shows your normal wallpaper. Set that to a plain dark color to match.

## How it is built

- `engine/` turns a structure file into colored characters. It knows nothing about desktops.
- `app/` handles downloads, settings, and the X11 desktop.

Ideas were studied in [StrucTTY](https://github.com/steineggerlab/StrucTTY) and
[mmterm](https://github.com/jgreener64/mmterm), both MIT licensed. No code was copied from either.
The protein-of-the-day names and notes were written by an AI and have not been checked against a source.
Structures come from [RCSB PDB](https://www.rcsb.org) and [AlphaFold DB](https://alphafold.ebi.ac.uk).
