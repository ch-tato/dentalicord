use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "dentalicord", version, about = "Dentalicord dental records")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the web server.
    Serve {
        /// Runtime database connection (role `dentalicord_app`).
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        /// Address to listen on.
        #[arg(long, env = "DENTALICORD_BIND", default_value = "127.0.0.1:8080")]
        bind: SocketAddr,
    },
    /// Exit 0 if the server answers `GET /healthz` with 200 (container health check).
    Healthcheck {
        #[arg(
            long,
            env = "DENTALICORD_HEALTHCHECK_ADDR",
            default_value = "127.0.0.1:8080"
        )]
        addr: String,
    },
    /// Operator commands, run on the server.
    #[command(subcommand)]
    Ops(OpsCommand),
    /// Developer tools. Never point these at production.
    #[command(subcommand)]
    Dev(DevCommand),
}

#[derive(Subcommand)]
enum OpsCommand {
    /// Apply pending database migrations (role `dentalicord_owner`).
    Migrate {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
    },
}

#[derive(Subcommand)]
enum DevCommand {
    /// Generate a synthetic dataset (fake patients and visits) as JSON.
    Synth {
        #[arg(long, default_value_t = 1000)]
        patients: usize,
        #[arg(long, default_value_t = 3000)]
        visits: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value = "data/synthetic.json")]
        out: PathBuf,
    },
}

fn init_logging() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
}

#[tokio::main]
async fn main() -> ExitCode {
    // A local `.env` is a development convenience; production passes real environment variables.
    let _ = dotenvy::dotenv();
    let cli = Cli::parse();

    match cli.command {
        Command::Healthcheck { addr } => match dentalicord::healthcheck::check(&addr).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("unhealthy: {err}");
                ExitCode::FAILURE
            }
        },
        command => {
            init_logging();
            if let Err(err) = run(command).await {
                tracing::error!(error = %err, "command failed");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

async fn run(command: Command) -> anyhow::Result<()> {
    match command {
        Command::Serve { database_url, bind } => dentalicord::web::serve(&database_url, bind).await,
        Command::Ops(OpsCommand::Migrate { owner_database_url }) => {
            let applied = dentalicord::ops::migrate(&owner_database_url).await?;
            tracing::info!(applied, "migrations complete");
            Ok(())
        }
        Command::Dev(DevCommand::Synth {
            patients,
            visits,
            seed,
            out,
        }) => {
            let dataset = dentalicord::dev::synth::generate(patients, visits, seed)?;
            dentalicord::dev::synth::write(&dataset, &out)?;
            tracing::info!(patients, visits, path = %out.display(), "synthetic dataset written");
            Ok(())
        }
        Command::Healthcheck { .. } => unreachable!("handled before logging is initialised"),
    }
}
