//! Shared entry point for `magicinput` (command line) and `magicinputw` (Windows background, no window).

#[cfg(target_os = "macos")]
mod airdrop;
#[cfg(target_os = "macos")]
mod circle;
mod config;
mod core;
mod geom;
mod keymap;
mod license;
mod net;
#[cfg_attr(test, allow(dead_code))] // paired-core tests replace OS injection with a recording desktop
mod platform;
mod proto;
mod report;
mod service;
mod shot;
mod status;
pub mod ui;
mod update;
mod usage;

use std::io::IsTerminal;

use clap::{Parser, Subcommand};

use config::Config;
use proto::Side;

/// Use one keyboard and mouse across your Mac and PC (or two Macs): push the pointer off the edge of one
/// screen and it continues on the other.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the settings window (the default)
    Settings {
        /// Only show the menu bar / tray icon (used at login when the icon is turned on)
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Run the background service that shares keyboard and mouse (started at login)
    Run,
    /// Pair computers. Without a code, makes a new one. With a code, uses the one shown on the other computer.
    Pair { code: Option<String> },
    /// Where the other computer's screen is: auto (default), left, right, top or bottom
    Side { side: String },
    /// Connect to a fixed address when automatic discovery doesn't work (use "auto" to clear)
    Peer { addr: String },
    /// Show settings and where they are stored
    Config,
    /// Where this computer stands (installed, running, code, connection, computers nearby) and what to do next
    Status {
        /// Machine-readable output, for scripts and AI assistants
        #[arg(long)]
        json: bool,
    },
    /// Start magicinput automatically when you log in (and start it now)
    Install {
        /// A settings window process to leave open (the one asking for the install)
        #[arg(long, hide = true)]
        keep: Option<u32>,
    },
    /// Stop starting magicinput at login
    Uninstall,
    /// Download the newest version, ready to install
    Update {
        /// Install it and restart MagicInput
        #[arg(long)]
        restart: bool,
    },
    /// Send files with AirDrop (from a PC: through the Mac)
    Airdrop {
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
    /// Show the business license, or activate a license key from your download page
    License { key: Option<String> },
}

/// `settings` opens the settings window. Each program passes how: the window itself (Mac, and
/// `magicinput-app.exe` on Windows), or launching it. Keeping the window code out of the Windows
/// background service means it never loads the web engine.
pub fn main_with(settings: fn(bool)) {
    let cli = Cli::parse();
    let mut cfg = Config::load();
    match cli.cmd.unwrap_or(Cmd::Settings { background: false }) {
        Cmd::Settings { background } => settings(background),
        Cmd::Run => run(cfg),
        Cmd::Airdrop { files } => ui::share(&files),
        Cmd::Pair { code } => {
            match code {
                Some(c) => {
                    let normalized = config::normalize_code(&c);
                    if normalized.len() != 8 {
                        exit(&format!("\"{c}\" doesn't look like a pairing code (expected 8 characters, like K7QP-3MZD)"));
                    }
                    cfg.code = format!("{}-{}", &normalized[..4], &normalized[4..]);
                    cfg.save();
                    println!("Paired with code {}.", cfg.code);
                }
                None => {
                    cfg.code = config::new_code();
                    cfg.save();
                    print_pairing(&cfg);
                }
            }
        }
        Cmd::Side { side } => {
            if side.eq_ignore_ascii_case("auto") {
                cfg.peer_side = None;
                cfg.save();
                println!("Saved: auto. Push firmly past the left or right edge to switch computers.");
                    return;
            }
            let Some(s) = Side::parse(&side) else { exit("Side must be auto, left, right, top or bottom") };
            cfg.peer_side = Some(s);
            cfg.save();
            println!(
                "Saved: the other computer is to the {} of this one. The other computer picks this up automatically.",
                format!("{s:?}").to_lowercase()
            );
        }
        Cmd::Peer { addr } => {
            cfg.peer_addr = if addr == "auto" { None } else { Some(addr) };
            cfg.save();
            println!("Saved peer address: {}", cfg.peer_addr.as_deref().unwrap_or("auto-discover"));
        }
        Cmd::Config => {
            println!("{}\n", Config::path().display());
            print!("{}", toml::to_string_pretty(&cfg).unwrap());
        }
        Cmd::Status { json } => status::report(&mut cfg, json),
        Cmd::Install { keep } => match service::install(keep) {
            Ok(m) => println!("{m}"),
            Err(e) => exit(&e),
        },
        Cmd::License { key } => {
            if let Some(key) = key {
                if license::verify(&key).is_none() {
                    exit("That license key isn't valid or has expired. Copy it again from your download page.");
                }
                cfg.license = key.trim().to_string();
                cfg.license_checked = license::now();
                cfg.save();
            }
            println!("{}", license::describe(&cfg));
        }
        Cmd::Update { restart } => match update::run(restart) {
            Ok(m) => println!("{m}"),
            Err(e) => exit(&e),
        },
        Cmd::Uninstall => match service::uninstall() {
            Ok(m) => println!("{m}"),
            Err(e) => exit(&e),
        },
    }
}

/// Run the background service (what `magicinput run` does).
pub fn run_service() {
    run(Config::load());
}

/// Installed from the Microsoft Store.
#[cfg(windows)]
pub fn packaged() -> bool {
    service::packaged()
}

fn run(mut cfg: Config) {
    service::QUIT.reset();
    update::clean_up();
    let mut logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    logger.format_target(false);
    // Started from Finder/Explorer: no terminal to print to, so log next to the config.
    if !std::io::stderr().is_terminal() {
        let path = Config::path().with_file_name("magicinput.log");
        if let Ok(f) = std::fs::File::create(&path) {
            logger.target(env_logger::Target::Pipe(Box::new(f)));
            logger.format(|out, r| {
                use std::io::Write;
                let t = license::now() % 86_400;
                writeln!(out, "[{:02}:{:02}:{:02}Z {:<5}] {}", t / 3600, t / 60 % 60, t % 60, r.level(), r.args())
            });
        }
    } else {
        logger.format_timestamp(None);
    }
    logger.init();

    let id = cfg.id.clone();
    if cfg.claim_machine() {
        if cfg.id != id {
            log::info!("Settings came from another computer: this one gets its own id");
        }
        cfg.save();
    }
    if cfg.code.is_empty() {
        cfg.code = config::new_code();
        cfg.save();
        print_pairing(&cfg);
    }
    // Never leave the cursor hidden or frozen, even if something goes badly wrong.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("crashed: {info}");
        platform::cleanup();
        default_hook(info);
    }));

    if let Err(e) = platform::init() {
        exit(&e);
    }

    // Permission prompts can stay open while the panel pairs the computers. Start the
    // handshake with the latest code, and cover any subsequent edits during startup.
    let mut last = None;
    if let Some(latest) = changed_config(&mut last, config_modified(), Config::read) {
        cfg = latest;
    }
    let core = platform::install_core(core::Core::new(cfg.clone()));
    std::thread::spawn(|| platform::core().replay_loop());
    let net = match net::start(cfg.clone(), core) {
        Ok(n) => n,
        Err(e) => exit(&e.to_string()),
    };
    std::thread::spawn(|| status::publish_loop(platform::core()));
    std::thread::spawn(|| platform::core().follow_clipboard());
    #[cfg(target_os = "macos")]
    {
        let net = net.clone();
        std::thread::spawn(move || airdrop::watch(core, net));
    }
    std::thread::spawn(move || watch_config(core, net, last));
    std::thread::spawn(license_loop);
    if cfg.show_tray {
        ui::launch(true);
    }
    let _ = ctrlc::set_handler(|| shutdown(Some(platform::core())));

    log::info!("magicinput {} running as \"{}\"", env!("CARGO_PKG_VERSION"), cfg.name);
    log::info!("Looking for your other computer… (Ctrl+Alt+Esc / Control+Option+Esc brings the pointer back)");
    platform::note_press(); // the first look takes longest
    if let Err(e) = platform::run_capture() {
        exit(&e);
    }
}

/// Exit successfully so the login job doesn't restart us as if we'd crashed.
fn shutdown(core: Option<&core::Core>) -> ! {
    if let Some(core) = core {
        core.on_disconnect();
    }
    platform::cleanup();
    status::clear();
    std::process::exit(0);
}

fn config_modified() -> Option<std::time::SystemTime> {
    std::fs::metadata(Config::path()).and_then(|m| m.modified()).ok()
}

fn changed_config(
    last: &mut Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
    read: impl FnOnce() -> Option<Config>,
) -> Option<Config> {
    if modified.is_some() && modified == *last {
        return None;
    }
    // A concurrent write may be incomplete. Only remember successful reads.
    let cfg = read()?;
    *last = modified;
    Some(cfg)
}

#[test]
fn pairing_during_permissions_and_network_startup_is_applied() {
    let mut last = None;
    let first = Some(std::time::UNIX_EPOCH);
    let edited = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1));
    let paired = Config { code: config::new_code(), ..Default::default() };
    assert_eq!(changed_config(&mut last, first, || Some(paired.clone())).unwrap().code, paired.code);
    assert!(changed_config(&mut last, first, || unreachable!()).is_none());
    assert!(changed_config(&mut last, edited, || None).is_none());
    let next = Config { code: config::new_code(), ..paired };
    assert_eq!(changed_config(&mut last, edited, || Some(next.clone())).unwrap().code, next.code);
}

/// Apply changes the settings window saves to the config file, without restarting.
fn watch_config(core: &'static core::Core, net: std::sync::Arc<net::Net>, mut last: Option<std::time::SystemTime>) {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if let Some(cfg) = changed_config(&mut last, config_modified(), Config::read) {
            log::info!("Settings changed");
            core.reload(cfg.clone());
            net.reload(cfg);
        }
    }
}

/// Renew monthly and yearly business license keys about once a day.
fn license_loop() {
    loop {
        if let Some(cfg) = Config::read().filter(license::due) {
            let renewal = license::refresh(&cfg);
            // The user may have paired a computer or withdrawn consent during the request.
            if let Some(mut current) = Config::read().filter(|c| c.license == cfg.license) {
                current.license_checked = license::now();
                match renewal {
                    Some(key) => {
                        log::info!("Business license renewed");
                        current.license = key;
                    }
                    None => log::warn!("Couldn't renew the business license (it stays valid until it expires)"),
                }
                current.save();
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

fn print_pairing(cfg: &Config) {
    println!("\n  Pairing code:  {}\n", cfg.code);
    println!("  On your other computer run:   magicinput pair {}\n", cfg.code);
}

fn exit(msg: &str) -> ! {
    log::error!("{msg}");
    eprintln!("{msg}");
    std::process::exit(1);
}
