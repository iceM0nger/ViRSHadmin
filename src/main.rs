mod backend;
mod cli;
mod config;
mod diskio;
mod domxml;
mod partitions;
mod vdisk;
mod hostdev;
mod gpuengines;
mod holders;
mod hooks;
mod hostinfo;
mod hoststats;
mod netdisks;
mod platform;
mod sshkey;
mod pve;
mod pve_guest;
mod pve_disk;
mod pve_info;
mod vminfo;
mod vmstats;
mod ui;
mod update;
mod web;

use std::io::{BufRead, IsTerminal, Write};

use adw::prelude::*;

const HELP: &str = "\
ViRSHadmin — libvirt VM manager (desktop app + web UI)

Usage:
  virshadmin              desktop app, with a tray icon; the web UI runs alongside it
  virshadmin --hidden     start in the tray without opening the window (used at login)
  virshadmin --no-web     desktop app without the web UI this time
  virshadmin --web        web UI only, no window (servers; also used when there's no display)

Web options (override Settings):
  --port N                port to listen on (default 8090)
  --lan                   listen on all interfaces, not just 127.0.0.1
  --uri URI               libvirt connection, e.g. qemu:///system
  --config DIR            keep settings in DIR instead of ~/.config/virshadmin
  --set-password          set the web UI password (asks for it; empty removes it), then exit

  -c, --uri URI           also picks the connection for the VM commands below

  -h, --help              this help
  -V, --version           version
";

struct Cli {
    web_only: bool,
    no_web: bool,
    hidden: bool,
    set_password: bool,
    port: Option<u16>,
    lan: bool,
    uri: Option<String>,
    /// a VM command (list, start …) and its arguments
    cmd: Option<(String, Vec<String>)>,
}

fn die(msg: &str) -> ! {
    eprintln!("virshadmin: {msg}");
    std::process::exit(2);
}

fn parse_cli() -> Cli {
    // the read-only root helper for the Disks view (started by pkexec): no GTK, no config
    if std::env::args().nth(1).as_deref() == Some("--io-helper") {
        diskio::helper_main();
    }
    // the disk tool for VM images only root can open (started by pkexec)
    if std::env::args().nth(1).as_deref() == Some("--disk-tool") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        vdisk::helper_main(&args);
    }
    let mut c = Cli { web_only: false, no_web: false, hidden: false, set_password: false, port: None, lan: false, uri: None, cmd: None };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--web" | "--headless" => c.web_only = true,
            "--no-web" => c.no_web = true,
            "--hidden" => c.hidden = true,
            "--lan" => c.lan = true,
            "--set-password" => c.set_password = true,
            "--port" => {
                c.port = Some(args.next().and_then(|p| p.parse().ok()).unwrap_or_else(|| die("--port needs a number")))
            }
            "--uri" | "-c" => c.uri = Some(args.next().unwrap_or_else(|| die("--uri needs a value"))),
            "--config" => {
                let d = args.next().unwrap_or_else(|| die("--config needs a folder"));
                // read by config::path(); set before any thread starts or the config loads
                unsafe { std::env::set_var("VIRSHADMIN_CONFIG_DIR", d) };
            }
            "-h" | "--help" => {
                print!("{HELP}\n{}", cli::HELP);
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("virshadmin {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            w if c.cmd.is_none() && cli::is_command(w) => c.cmd = Some((w.to_string(), Vec::new())),
            // a command's own options: virshadmin update --check
            w if c.cmd.as_ref().is_some_and(|(cmd, _)| cmd == "update") && w == "--check" => c.cmd.as_mut().unwrap().1.push(w.to_string()),
            w if !w.starts_with('-') && c.cmd.is_some() => c.cmd.as_mut().unwrap().1.push(w.to_string()),
            other => die(&format!("unknown option or command: {other} (virshadmin --help lists them)")),
        }
    }
    c
}

/// Read a line without echoing it when typed at a terminal.
fn read_secret(prompt: &str) -> String {
    let tty = std::io::stdin().is_terminal();
    if tty {
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        platform::set_echo(false);
    }
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    if tty {
        platform::set_echo(true);
        eprintln!();
    }
    s.trim_end_matches(['\n', '\r']).to_string()
}

fn run_set_password() -> ! {
    let mut cfg = config::Config::load();
    let pw = read_secret("New web UI password (empty = no password): ");
    if !pw.is_empty() && pw.chars().count() < 6 {
        die("use at least 6 characters");
    }
    if !pw.is_empty() && std::io::stdin().is_terminal() && read_secret("Again: ") != pw {
        die("the two passwords differ; nothing changed");
    }
    let removed = pw.is_empty();
    cfg.web.password = pw;
    cfg.save();
    println!(
        "{} ({}). Restart the web UI for it to take effect.",
        if removed { "Password removed" } else { "Password saved" },
        config::path_display()
    );
    std::process::exit(0);
}

/// Web UI only: serve until killed.
fn run_web_only(cli: &Cli) -> ! {
    let mut cfg = config::Config::load();
    let lan = cli.lan || cfg.web.lan;
    // On the network with no password (e.g. first start of the server service):
    // make one rather than hand VM control to the whole LAN. The desktop app
    // starts open instead, because it only listens on this PC by default.
    let mut generated = false;
    if lan && cfg.web.password.is_empty() {
        cfg.web.password = config::new_token();
        cfg.save();
        generated = true;
    }
    let password = cfg.web.password.clone();
    let uri = cli.uri.clone().or(cfg.last.clone()).unwrap_or_else(|| "qemu:///system".into());
    let mut connections = cfg.connections.clone();
    if !connections.iter().any(|c| c.uri == uri) {
        connections.insert(0, config::Conn { name: uri.clone(), uri: uri.clone() });
    }
    let opts = web::WebOptions { port: cli.port.unwrap_or(cfg.web.port), lan, password: password.clone(), connections, uri: uri.clone() };
    match web::start(opts) {
        Ok(h) => {
            println!("ViRSHadmin {} web UI on {}  (libvirt: {uri})", env!("CARGO_PKG_VERSION"), h.base_url());
            if generated {
                println!("Generated a password because the web UI is on the network: {password}");
                println!("Change it with: virshadmin --set-password{}", config_flag());
            } else if password.is_empty() {
                println!("No password set: anyone using this machine can control your VMs.");
                println!("Set one with: virshadmin --set-password{}", config_flag());
            } else {
                println!("Password protected.");
            }
            if h.lan {
                println!("Plain HTTP: fine at home; use an SSH tunnel or a TLS proxy beyond that.");
            }
            let _ = std::io::stdout().flush();
            loop {
                std::thread::park();
            }
        }
        Err(e) => {
            eprintln!("virshadmin: {e:#}");
            std::process::exit(1);
        }
    }
}

fn config_flag() -> String {
    std::env::var("VIRSHADMIN_CONFIG_DIR").map(|d| format!(" --config {d}")).unwrap_or_default()
}

fn main() -> gtk::glib::ExitCode {
    // ssh-add asking for a passphrase typed in our window: nothing else to do
    if sshkey::askpass() {
        std::process::exit(0);
    }
    platform::ssh_env();
    // libvirt prints every error to stderr by default; we show them as toasts instead
    virt::error::clear_error_callback();
    let mut cli = parse_cli();
    if let Some((cmd, args)) = cli.cmd.take() {
        std::process::exit(cli::run(&cmd, &args, cli.uri.clone()));
    }
    if cli.set_password {
        run_set_password();
    }
    // nothing to draw on (SSH, container, service): be the web UI instead
    if !cli.web_only && !platform::has_display() {
        eprintln!("virshadmin: no graphical display found, starting the web UI only (--web)");
        cli.web_only = true;
    }
    if cli.web_only {
        run_web_only(&cli);
    }
    ui::NO_WEB.with(|n| n.set(cli.no_web));
    ui::HIDDEN.with(|n| n.set(cli.hidden));

    // fixes the X11/XWayland WM_CLASS (Wayland uses the application id)
    gtk::glib::set_prgname(Some(ui::settings::X11_CLASS));
    let app = adw::Application::builder().application_id(ui::settings::APP_ID).build();
    app.set_accels_for_action("win.new-vm", &["<Control>n"]);
    app.set_accels_for_action("win.settings", &["<Control>comma"]);
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    app.set_accels_for_action("win.quit", &["<Control>q"]);
    for i in 1..=7 {
        app.set_accels_for_action(&format!("win.tab({i})"), &[&format!("<Alt>{i}")]);
    }
    app.connect_activate(|app| {
        // single instance: starting it again (or from the launcher) shows the
        // existing window, also when it's hidden in the tray
        if let Some(w) = app.windows().first() {
            w.set_visible(true);
            w.present();
            return;
        }
        ui::build(app);
    });
    // our own flags were handled above; don't let GTK see them
    app.run_with_args(&[std::env::args().next().unwrap_or_default()])
}
