# ASCII Protein Wallpaper

Real proteins, drawn in text, turning slowly on your desktop.

![Demo: changing the protein, arranging it, and setting it to spin](docs/preview.gif)

## Install

Paste one line into a terminal. It downloads the program, starts it, and sets it to start when you log in.
No admin password needed.

**Mac or Linux**

    curl -fsSL https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.sh | sh

**Windows** (in PowerShell)

    irm https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.ps1 | iex

| System | Works? |
| --- | --- |
| Linux with X11 | yes |
| macOS | yes, new: tell us if something is off |
| Windows 10 and 11 | yes, new: tell us if something is off |
| Linux with Wayland | not yet |

On Linux, `echo $XDG_SESSION_TYPE` says whether you have X11 or Wayland. On Ubuntu 24.04 you can pick
"Ubuntu on Xorg" from the gear on the login screen.

**Stop it:** `ascii-protein-wallpaper stop`

**Start it again:** `ascii-protein-wallpaper start`

**Remove it on Mac or Linux:**
`curl -fsSL https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.sh | sh -s -- --remove`

**Remove it on Windows:** run `ascii-protein-wallpaper stop` and `ascii-protein-wallpaper uninstall`, then delete the
folder `%LOCALAPPDATA%\Programs\ascii-protein-wallpaper`.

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

- **Mac top bar:** macOS colors the top bar from your own desktop picture. To make it blend in, run `ascii-protein-wallpaper set desktop.match_menu_bar true`. This swaps your desktop picture for a plain dark one. `stop` puts yours back. After a crash, run `stop` to put it back. It only changes the main screen and the Space you are in, and moving or changing pictures may not come back exactly as they were. It needs "Reduce transparency" to be off in System Settings, under Accessibility.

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
- Downloads are kept in `~/.cache/ascii-protein-wallpaper`, or `%LOCALAPPDATA%\ascii-protein-wallpaper` on Windows. Delete that folder any time.
- Drawing stops while windows cover the protein or the screen is off.
- GNOME's Activities overview still shows your normal wallpaper. Set that to a plain dark color to match.

## Gallery

Real desktops, at normal speed.

**Ribonuclease inhibitor (2BNH)**, zoomed in so it runs off the screen. Colored by shape: helices and strands.

![Ribonuclease inhibitor (2BNH) as a desktop wallpaper](docs/gallery/2BNH.gif)

**Top7 (1QYS)**, the first protein with a shape designed by computer, small in the corner and spinning fast. Colored by shape.

![Top7 (1QYS) as a desktop wallpaper](docs/gallery/1QYS.gif)

**Archaeal proteasome (1PMA)**, seen from the top, looking down its central hole. Large characters, colored by shape, standing still.

![Archaeal proteasome (1PMA) as a desktop wallpaper](docs/gallery/1PMA.png)

**Cowpea chlorotic mottle virus (1CWP)**, the virus's whole outer shell, small in the middle and spinning fast. One color per protein chain.

![Cowpea chlorotic mottle virus (1CWP) as a desktop wallpaper](docs/gallery/1CWP.gif)

**Clathrin cage (1XI4)**, zoomed in so far that its top half fills the screen. Drawn as a solid surface, one color per protein chain, turning slowly.

![Clathrin cage (1XI4) as a desktop wallpaper](docs/gallery/1XI4.gif)

**GCN4 leucine zipper (1YSA)**, two long helices gripping DNA like tweezers. Drawn as sticks, every bond showing, colored by how much each part likes water, standing still.

![GCN4 leucine zipper (1YSA) as a desktop wallpaper](docs/gallery/1YSA.png)

**Toll-like receptors 1 and 2 (2Z7X)**, two horseshoes that detect bacteria, filling the screen. Drawn as spheres, one per atom, one color per protein chain, swaying back and forth.

![Toll-like receptors 1 and 2 (2Z7X) as a desktop wallpaper](docs/gallery/2Z7X.gif)

## How it is built

- `engine/` turns a structure file into colored characters. It knows nothing about desktops.
- `app/` handles downloads, settings, and the menu. `app/src/desk/` has one file for each system's desktop.

Ideas were studied in [StrucTTY](https://github.com/steineggerlab/StrucTTY) and
[mmterm](https://github.com/jgreener64/mmterm), both MIT licensed. No code was copied from either.
The protein-of-the-day names and notes were written by an AI and have not been checked against a source.
Structures come from [RCSB PDB](https://www.rcsb.org) and [AlphaFold DB](https://alphafold.ebi.ac.uk).
