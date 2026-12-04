#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod daily;
mod fetch;
mod font;
mod app;
mod desk;

use config::Config;
use protein_engine::Renderer;

const HELP: &str = "\
ascii-protein-wallpaper - real proteins, drawn in text, on your desktop

Usage: ascii-protein-wallpaper [COMMAND]

  start                 start the wallpaper in the background
  stop                  stop it
  (no command)          run it here, until this terminal closes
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

/// Set for the copy that `start` leaves running.
const BACKGROUND: &str = "APW_BACKGROUND";

fn main() {
    // Started without a console window, so borrow the one it was typed in.
    #[cfg(windows)]
    if std::env::var_os(BACKGROUND).is_none() {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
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
        ["start"] => start(),
        ["stop"] => desk::stop(),
        ["install"] => install(),
        ["uninstall"] => uninstall(),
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

fn run() -> Result<(), String> {
    app::run()
}

/// Start a copy that is free of this terminal, and wait to see that it works.
fn start() -> Result<(), String> {
    use std::process::{Command, Stdio};
    let fail = |e: std::io::Error| format!("It could not start: {e}");
    let log = config::cache_dir().join("start.log");
    config::write_atomic(&log, b"").map_err(fail)?;
    let out = std::fs::OpenOptions::new().append(true).open(&log).map_err(fail)?;
    let mut c = Command::new(std::env::current_exe().map_err(fail)?);
    c.env(BACKGROUND, "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(out);
    if let Some(home) = std::env::home_dir() {
        c.current_dir(home);
    }
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0000_0008); // DETACHED_PROCESS
    }
    let mut child = c.spawn().map_err(fail)?;
    for _ in 0..20 {
        if child.try_wait().map_err(fail)?.is_some() {
            let why = std::fs::read_to_string(&log).unwrap_or_default();
            return Err(if why.trim().is_empty() { "It could not start.".into() } else { why.trim().into() });
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("Started. You can close this terminal.");
    Ok(())
}

#[cfg(target_os = "linux")]
fn autostart() -> std::path::PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("autostart/ascii-protein-wallpaper.desktop")
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "macos")]
fn autostart() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/LaunchAgents/ascii-protein-wallpaper.plist")
}

#[cfg(target_os = "macos")]
fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>ascii-protein-wallpaper</string>\n<key>ProgramArguments</key><array><string>{exe}</string></array>\n<key>RunAtLoad</key><true/>\n<key>ProcessType</key><string>Interactive</string>\n</dict></plist>\n"
    );
    let p = autostart();
    config::write_atomic(&p, text.as_bytes()).map_err(|e| e.to_string())?;
    println!("The wallpaper will start when you log in.\nAdded {}", p.display());
    Ok(())
}

#[cfg(unix)]
fn uninstall() -> Result<(), String> {
    match std::fs::remove_file(autostart()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn reg(args: &[&str]) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let o = std::process::Command::new("reg").args(args).creation_flags(NO_WINDOW).output();
    Ok(o.map_err(|e| e.to_string())?.status.success())
}

#[cfg(windows)]
fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = format!("\"{}\"", exe.display());
    if !reg(&["add", RUN_KEY, "/v", "AsciiProteinWallpaper", "/t", "REG_SZ", "/d", &exe, "/f"])? {
        return Err("could not add it to the programs that start when you log in".into());
    }
    println!("The wallpaper will start when you log in.");
    Ok(())
}

#[cfg(windows)]
fn uninstall() -> Result<(), String> {
    // Not being there is fine too.
    reg(&["delete", RUN_KEY, "/v", "AsciiProteinWallpaper", "/f"]).map(drop)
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
