mod config;
mod daily;
mod fetch;
mod font;
#[cfg(target_os = "linux")]
mod x11;

use config::Config;
use protein_engine::Renderer;

const HELP: &str = "\
ascii-protein-wallpaper - real proteins, drawn in text, on your desktop

Usage: ascii-protein-wallpaper [COMMAND]

  (no command)          start the wallpaper
  stop                  stop it
  show CODE             show a protein (PDB or AlphaFold code)
  random                show a random pick from the list
  daily                 show the protein of the day
  set NAME VALUE        change a setting, e.g. set color.mode sasa
  config                print where the settings file is
  list                  list the protein-of-the-day picks
  install               start by itself when you log in
  uninstall             stop starting by itself
  snapshot CODE FILE.png [--size 1920x1080] [--turn DEGREES] [--set NAME=VALUE]...
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let r = match a.as_slice() {
        [] | ["run"] => run(),
        ["show", code] => match fetch::normalize(code) {
            None => Err(format!("{code} is not a PDB code")),
            Some(c) => Config::save(&[("pdb", &c), ("daily", "false")]).map(drop),
        },
        ["random"] => Config::load().and_then(|c| {
            let now = if c.daily { daily::for_day(daily::day()).code.to_string() } else { c.pdb };
            Config::save(&[("pdb", daily::random(&now).code), ("daily", "false")]).map(drop)
        }),
        ["daily"] => Config::save(&[("daily", "true")]).map(drop),
        ["set", k, v] => Config::save(&[(k, v)]).map(drop),
        ["config"] => Config::load().map(drop).or(Ok(())).map(|_: ()| println!("{}", Config::path().display())),
        ["list"] => {
            let today = daily::for_day(daily::day()).code;
            for p in daily::list() {
                println!("{} {}  {:<34} {}", if p.code == today { '*' } else { ' ' }, p.code, p.name, p.note);
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        ["stop"] => x11::stop(),
        ["install"] => install(),
        ["uninstall"] => match std::fs::remove_file(autostart()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        },
        ["snapshot", code, file, rest @ ..] => snapshot(code, file, rest),
        ["-h" | "--help" | "help"] => {
            print!("{HELP}");
            Ok(())
        }
        _ => Err(format!("I did not understand that.\n\n{HELP}")),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
fn run() -> Result<(), String> {
    x11::run()
}
#[cfg(not(target_os = "linux"))]
fn run() -> Result<(), String> {
    Err("The live wallpaper only works on Linux so far.".into())
}

fn autostart() -> std::path::PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("autostart/ascii-protein-wallpaper.desktop")
}

fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy().replace('\\', "\\\\\\\\").replace('"', "\\\\\"").replace('$', "\\\\$").replace('%', "%%");
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=ASCII Protein Wallpaper\nComment=Proteins drawn in text\nExec=\"{exe}\"\nX-GNOME-Autostart-Delay=3\nNoDisplay=true\n"
    );
    let p = autostart();
    config::write_atomic(&p, text.as_bytes()).map_err(|e| e.to_string())?;
    println!("The wallpaper will start when you log in.\nAdded {}", p.display());
    Ok(())
}

/// Draw one still picture. Used for judging looks without touching the desktop.
fn snapshot(code: &str, file: &str, rest: &[&str]) -> Result<(), String> {
    let (mut w, mut h, mut turn, mut text) = (1920, 1080, 0f32, config::TEMPLATE.to_string());
    if rest.len() % 2 != 0 {
        return Err("each option needs a value".into());
    }
    for o in rest.chunks(2) {
        match o[0] {
            "--size" => {
                let (a, b) = o[1].split_once('x').ok_or("size looks like 1920x1080")?;
                (w, h) = (a.parse().map_err(|_| "bad size")?, b.parse().map_err(|_| "bad size")?);
            }
            "--turn" => turn = o[1].parse().map_err(|_| "bad turn")?,
            "--set" => {
                let (k, v) = o[1].split_once('=').ok_or("use --set name=value")?;
                text = config::edit(&text, &[(k, v)])?;
            }
            x => return Err(format!("unknown option {x}")),
        }
    }
    if !(100..=8000).contains(&w) || !(100..=8000).contains(&h) {
        return Err("size must be between 100 and 8000".into());
    }
    let cfg = Config::parse(&text)?;
    let t0 = std::time::Instant::now();
    let m = fetch::load(code).map_err(|e| format!("{code}: {e}"))?;
    let loaded = t0.elapsed();
    let mut face = font::Face::for_protein(&cfg.text, 1.0)?;
    let glyphs = face.glyph_set(&cfg.text.characters);
    let view = cfg.engine_view(w / face.w, h / face.h, (face.w as f32, face.h as f32), (w as f32, h as f32));
    let mut r = Renderer::default();
    r.draw(&m, &view, &glyphs, turn.to_radians(), 1.0);
    let t1 = std::time::Instant::now();
    for k in 1..=10 {
        r.draw(&m, &view, &glyphs, (turn + k as f32 * 0.4 - 4.0).to_radians(), 1.0);
    }
    let per = t1.elapsed() / 10;
    let mut c = font::Canvas::new(w, h, cfg.background());
    for (i, cell) in r.frame.cells.iter().enumerate() {
        if cell.ch != b' ' {
            let (x, y) = (i % view.cols * face.w, i / view.cols * face.h);
            c.put(&mut face, x, y, cell.ch as char, cell.rgb, cfg.background());
        }
    }
    let rgb: Vec<u8> = c.px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let out = std::fs::File::create(file).map_err(|e| format!("{file}: {e}"))?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(out), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.write_header().and_then(|mut x| x.write_image_data(&rgb)).map_err(|e| e.to_string())?;
    println!(
        "{code}: {} residues, {} copies of chains, load {:.1?}, {:.1?} per frame{}",
        m.residue_count(), m.instances.len(), loaded, per, m.note.map_or(String::new(), |n| format!(", {n}"))
    );
    Ok(())
}
