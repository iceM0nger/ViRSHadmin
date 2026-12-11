mod backend;
mod config;
mod domxml;
mod ui;
mod web;

use adw::prelude::*;

const HELP: &str = "\
ViRSHadmin — libvirt VM manager (desktop app + web UI)

Usage:
  virshadmin              desktop app; the web UI runs alongside it (see Settings)
  virshadmin --no-web     desktop app only, no web UI this time
  virshadmin --web        web UI only, no window (servers, systemd)

Web options (override Settings / ~/.config/virshadmin/connections.json):
  --port N                port to listen on (default 8090)
  --lan                   listen on all interfaces, not just 127.0.0.1
  --uri URI               libvirt connection, e.g. qemu:///system

Password: none on first run. Set or generate one in the desktop app's
Settings → Web UI (stored in ~/.config/virshadmin/connections.json).

  -h, --help              this help
  -V, --version           version
";

struct Cli {
    web_only: bool,
    no_web: bool,
    port: Option<u16>,
    lan: bool,
    uri: Option<String>,
}

fn parse_cli() -> Cli {
    let mut c = Cli { web_only: false, no_web: false, port: None, lan: false, uri: None };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--web" => c.web_only = true,
            "--no-web" => c.no_web = true,
            "--lan" => c.lan = true,
            "--port" => c.port = args.next().and_then(|p| p.parse().ok()),
            "--uri" | "-c" => c.uri = args.next(),
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("virshadmin {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown option: {other}\n\n{HELP}");
                std::process::exit(2);
            }
        }
    }
    c
}

/// `virshadmin --web`: serve the web UI until killed.
fn run_web_only(cli: &Cli) -> ! {
    let cfg = config::Config::load();
    let password = cfg.web.password.clone();
    let uri = cli.uri.clone().or(cfg.last.clone()).unwrap_or_else(|| "qemu:///system".into());
    let mut connections = cfg.connections.clone();
    if !connections.iter().any(|c| c.uri == uri) {
        connections.insert(0, config::Conn { name: uri.clone(), uri: uri.clone() });
    }
    let opts = web::WebOptions {
        port: cli.port.unwrap_or(cfg.web.port),
        lan: cli.lan || cfg.web.lan,
        password: password.clone(),
        connections,
        uri: uri.clone(),
    };
    match web::start(opts) {
        Ok(h) => {
            println!("ViRSHadmin web UI on {}  (libvirt: {uri})", h.base_url());
            if password.is_empty() {
                println!("No password set: anyone who can reach this address controls your VMs.");
                println!("Set one in the desktop app: Settings → Web UI → Password.");
            } else {
                println!("Password protected (Settings → Web UI).");
            }
            if h.lan {
                println!("Listening on the LAN over plain HTTP — prefer an SSH tunnel or a TLS proxy outside your home network.");
            }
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

fn main() -> gtk::glib::ExitCode {
    // libvirt prints every error to stderr by default; we show them as toasts instead
    virt::error::clear_error_callback();
    let cli = parse_cli();
    if cli.web_only {
        run_web_only(&cli);
    }
    ui::NO_WEB.with(|n| n.set(cli.no_web));

    // fixes the X11/XWayland WM_CLASS (Wayland uses the application id)
    gtk::glib::set_prgname(Some(ui::settings::X11_CLASS));
    let app = adw::Application::builder().application_id(ui::settings::APP_ID).build();
    app.set_accels_for_action("win.new-vm", &["<Control>n"]);
    app.set_accels_for_action("win.settings", &["<Control>comma"]);
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    for i in 1..=5 {
        app.set_accels_for_action(&format!("win.tab({i})"), &[&format!("<Alt>{i}")]);
    }
    app.connect_activate(|app| {
        // single window: re-activating just raises it
        if let Some(w) = app.active_window() {
            w.present();
            return;
        }
        ui::build(app);
    });
    // our own flags were handled above; don't let GTK see them
    app.run_with_args(&[std::env::args().next().unwrap_or_default()])
}
