//! Spindle: disk health for one host. SMART history, self-tests and btrfs scrubs on a schedule, and a status that
//! reacts to change rather than to old counts. This is the server (the database, the schedule and the UI), which runs
//! unprivileged; what needs root, spindle-agent does on the host.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

mod agent;
mod api;
mod app;
mod config;
mod db;
mod drive_stats;
mod gate;
mod health;
mod import;
mod jobs;
mod metadata;
mod notify;
mod rpc;
mod run;
mod schedule;
mod scrub;
mod smart;
mod ui;
mod web;

pub const VERSION: &str = env!("SPINDLE_VERSION");

const HELP: &str = "\
spindle: disk health for one host (SMART, self-tests, btrfs scrubs)

Usage:
  spindle [--config <path>]                  run the server: the database, the schedule and the UI, for the
                                             spindle-agent on the host
  spindle healthcheck [--address <address>]  exit 0 when the server answers [default: 127.0.0.1:8080]
  spindle import-scrutiny [--config <path>] <summary.json> <bucket.csv>...
                                             Scrutiny's history: its GET /api/summary answer and InfluxDB's CSV
                                             answers for its buckets (see the README)
  spindle notify-test [--config <path>]       send a test notification to the configured ntfy server
  spindle --version

Options:
  -c, --config <path>  The configuration file [default: /etc/spindle/config.toml, or $SPINDLE_CONFIG]
  -h, --help           This help
";

fn main() -> ExitCode {
    #[cfg(target_env = "musl")]
    tune_allocator();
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
        Ok(Some(command)) if command == "import-scrutiny" => import_command(args),
        Ok(Some(command)) if command == "notify-test" => notify_test(args),
        Ok(Some(command)) if command == "healthcheck" => {
            let address = args
                .opt_value_from_str("--address")
                .ok()
                .flatten()
                .unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], 8080)));
            if gate::healthcheck(address, "/healthz") {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(Some(other)) => {
            let _ = writeln!(std::io::stderr(), "unknown command {other:?}\n\n{HELP}");
            ExitCode::FAILURE
        }
        Ok(None) => server(args),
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

fn server(mut args: pico_args::Arguments) -> ExitCode {
    let path = config_path(&mut args);
    // Development builds alone can do without a trusted proxy: release builds don't have this path at all.
    #[cfg(debug_assertions)]
    let insecure = args.contains("--insecure-no-trusted-proxy");
    let rest = args.finish();
    if !rest.is_empty() {
        let _ = writeln!(
            std::io::stderr(),
            "unexpected arguments: {rest:?}\n\n{HELP}"
        );
        return ExitCode::FAILURE;
    }
    logging();
    let mut config = match config::Config::load(&path) {
        Ok(config) => config,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    config.apply_env();
    #[cfg(debug_assertions)]
    let gate = if insecure {
        Ok(gate::Gate::insecure_for_development())
    } else {
        gate::Gate::from_config(&config.http)
    };
    #[cfg(not(debug_assertions))]
    let gate = gate::Gate::from_config(&config.http);
    let gate = match gate {
        Ok(gate) => gate,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let notify = match notify::Settings::from_config(&config.notify) {
        Ok(notify) => notify,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    finish(runtime().and_then(|r| r.block_on(run::run(config, gate, notify))))
}

fn notify_test(mut args: pico_args::Arguments) -> ExitCode {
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
    let result = config::Config::load(&path).and_then(|mut config| {
        config.apply_env();
        let settings = notify::Settings::from_config(&config.notify)?
            .ok_or("Notifications are off: set notify.url (or $SPINDLE_NOTIFY_URL)")?;
        let host = app::hostname();
        let message = settings
            .message(&notify::test_notification(), &host)
            .ok_or("Not sent")?;
        let client = notify::Client::new(&settings, Vec::new());
        runtime()?
            .block_on(client.post(&message))
            .map_err(|e| format!("{}: {e}", settings.url()))?;
        let _ = writeln!(
            std::io::stdout(),
            "Sent to topic {} of {}",
            settings.topic(),
            settings.url()
        );
        Ok(())
    });
    finish(result)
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
            let pool = db::open(&config.database).await?;
            let report = import::run(&pool, summary, csvs).await?;
            let _ = writeln!(std::io::stdout(), "{report}");
            Ok(())
        })
    });
    finish(result)
}

/// The static musl binary has mimalloc in place of musl's malloc (libmimalloc-sys's `override`), for Rust and SQLite
/// alike: musl's own keeps most of what the server frees, so it grew with every call (2 GB after 30,000 overviews).
/// mimalloc's defaults hold 30-40 MB, so it hands freed memory back at once (`purge_delay` 0) and commits its arena only
/// as it's used (`arena_eager_commit` 0): 15-20 MB then, flat. The glibc build keeps glibc's allocator.
#[cfg(target_env = "musl")]
#[expect(
    unsafe_code,
    reason = "mimalloc's options are only set through its C API"
)]
fn tune_allocator() {
    // Their places in mimalloc 3's mi_option_e, which libmimalloc-sys doesn't name.
    const ARENA_EAGER_COMMIT: libmimalloc_sys::mi_option_t = 4;
    const PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
    // SAFETY: plain setters of mimalloc's option table, valid at any time.
    unsafe {
        libmimalloc_sys::mi_option_set(ARENA_EAGER_COMMIT, 0);
        libmimalloc_sys::mi_option_set(PURGE_DELAY, 0);
    }
}
