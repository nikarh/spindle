//! spindle: disk health for one host. SMART history, self-tests and btrfs scrubs on a schedule, and a status that
//! reacts to change rather than to old counts.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

mod api;
mod app;
mod btrfs;
mod config;
mod db;
mod health;
mod import;
mod metadata;
mod peer;
mod proxy;
mod rpc;
mod run;
mod smart;
mod ui;
mod web;

pub const VERSION: &str = env!("SPINDLE_VERSION");

const HELP: &str = "\
spindle: disk health for one host (SMART, self-tests, btrfs scrubs)

Usage:
  spindle [--config <path>]                  run the agent
  spindle ui-proxy [--socket <path>] [--listen <address>] [--trusted-proxy <cidr>...] [--user-header <name>]
                                             serve the UI (in a container) for an agent whose UI is on a unix
                                             socket [default: /run/spindle-ui/ui.sock, 0.0.0.0:8080]. Only
                                             requests from the authenticating reverse proxy's addresses
                                             (--trusted-proxy, repeatable, required) and with --user-header
                                             (e.g. Remote-User) only those naming a user
                                             ($SPINDLE_TRUSTED_PROXIES, comma-separated, $SPINDLE_USER_HEADER)
  spindle healthcheck [--address <address>]  exit 0 when the UI proxy answers [default: 127.0.0.1:8080]
  spindle import-scrutiny [--config <path>] <summary.json> <bucket.csv>...
                                             Scrutiny's history: its GET /api/summary answer and InfluxDB's CSV
                                             answers for its buckets (see the README)
  spindle --version

Options:
  -c, --config <path>  The configuration file [default: /etc/spindle/config.toml, or $SPINDLE_CONFIG]
  -h, --help           This help
";

fn main() -> ExitCode {
    let mut args = pico_args::Arguments::from_env();
    if args.contains(["-h", "--help"]) {
        let _ = std::io::stdout().write_all(HELP.as_bytes());
        return ExitCode::SUCCESS;
    }
    if args.contains(["-V", "--version"]) {
        let _ = writeln!(std::io::stdout(), "spindle {VERSION}");
        return ExitCode::SUCCESS;
    }
    match args.subcommand() {
        Ok(Some(command)) if command == "ui-proxy" => proxy_command(args),
        Ok(Some(command)) if command == "import-scrutiny" => import_command(args),
        Ok(Some(command)) if command == "healthcheck" => {
            let address = args
                .opt_value_from_str("--address")
                .ok()
                .flatten()
                .unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], 8080)));
            if proxy::healthcheck(address, "/healthz") {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(Some(other)) => {
            let _ = writeln!(std::io::stderr(), "unknown command {other:?}\n\n{HELP}");
            ExitCode::FAILURE
        }
        Ok(None) => agent(args),
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

fn logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Under systemd the journal adds the time.
    let journal = std::env::var_os("JOURNAL_STREAM").is_some();
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    if journal {
        builder.without_time().init();
    } else {
        builder.init();
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

fn config_path(args: &mut pico_args::Arguments) -> PathBuf {
    args.opt_value_from_str(["-c", "--config"])
        .ok()
        .flatten()
        .or_else(|| std::env::var_os("SPINDLE_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/etc/spindle/config.toml"))
}

fn finish(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn agent(mut args: pico_args::Arguments) -> ExitCode {
    let path = config_path(&mut args);
    let rest = args.finish();
    if !rest.is_empty() {
        let _ = writeln!(
            std::io::stderr(),
            "unexpected arguments: {rest:?}\n\n{HELP}"
        );
        return ExitCode::FAILURE;
    }
    logging();
    let config = match config::Config::load(&path) {
        Ok(config) => config,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    finish(runtime().and_then(|r| r.block_on(run::run(config))))
}

fn import_command(mut args: pico_args::Arguments) -> ExitCode {
    let path = config_path(&mut args);
    let files: Vec<PathBuf> = args.finish().into_iter().map(PathBuf::from).collect();
    let Some((summary, csvs)) = files.split_first().filter(|(_, csvs)| !csvs.is_empty()) else {
        let _ = writeln!(
            std::io::stderr(),
            "expected <summary.json> and at least one <bucket.csv>\n\n{HELP}"
        );
        return ExitCode::FAILURE;
    };
    logging();
    let result = runtime().and_then(|r| {
        r.block_on(async {
            let config = config::Config::load(&path)?;
            let pool = db::open(&config.database()).await?;
            let report = import::run(&pool, summary, csvs).await?;
            let _ = writeln!(std::io::stdout(), "{report}");
            Ok(())
        })
    });
    finish(result)
}

fn proxy_command(mut args: pico_args::Arguments) -> ExitCode {
    let socket: PathBuf = args
        .opt_value_from_str("--socket")
        .ok()
        .flatten()
        .unwrap_or_else(|| "/run/spindle-ui/ui.sock".into());
    let listen: std::net::SocketAddr = args
        .opt_value_from_str("--listen")
        .ok()
        .flatten()
        .unwrap_or_else(|| std::net::SocketAddr::from(([0, 0, 0, 0], 8080)));
    let mut trusted: Vec<String> = args.values_from_str("--trusted-proxy").unwrap_or_default();
    if trusted.is_empty()
        && let Ok(env) = std::env::var("SPINDLE_TRUSTED_PROXIES")
    {
        trusted = env
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let header: Option<String> = args
        .opt_value_from_str("--user-header")
        .ok()
        .flatten()
        .or_else(|| {
            std::env::var("SPINDLE_USER_HEADER")
                .ok()
                .filter(|h| !h.trim().is_empty())
        });
    let parsed = || {
        trusted
            .iter()
            .map(|t| t.parse().map_err(|e| format!("--trusted-proxy {t:?}: {e}")))
            .collect::<Result<Vec<_>, String>>()
            .and_then(|nets| proxy::Gate::new(nets, header.as_deref()))
    };
    // Development builds alone can do without a trusted proxy: release builds don't have this path at all.
    #[cfg(debug_assertions)]
    let gate = if args.contains("--insecure-no-trusted-proxy") {
        Ok(proxy::Gate::insecure_for_development())
    } else {
        parsed()
    };
    #[cfg(not(debug_assertions))]
    let gate = parsed();
    let gate = match gate {
        Ok(gate) => gate,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            return ExitCode::FAILURE;
        }
    };
    logging();
    finish(runtime().and_then(|r| r.block_on(proxy::run(socket, listen, gate))))
}
