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
        /// Field key file (D-050).
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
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
    /// Create a new field key file (mode 0600). Refuses to overwrite one.
    GenKeys {
        /// Field key file (D-050).
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
    },
    /// Add a new key set, re-encrypt all encrypted fields and rebuild blind indexes.
    RotateKeys {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// Field key file (D-050).
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
        /// Only redo the database step of a rotation that failed after writing the file.
        #[arg(long)]
        resume: bool,
    },
    /// Print the key escrow sheet to stdout (once per key set; audited).
    EscrowPrint {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// Field key file (D-050).
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
        /// Reprint a sheet that was already printed.
        #[arg(long)]
        again: bool,
    },
    /// Create an Admin account; asks for the password twice (hidden input).
    CreateAdmin {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// Login name: 3–32 of a-z, 0-9, '.', '_', '-'.
        #[arg(long)]
        username: String,
        /// Full name shown in the app and the audit log.
        #[arg(long)]
        display_name: String,
    },
    /// Turn 2FA off for a user and end their sessions (lost phone and recovery codes).
    #[command(name = "reset-2fa")]
    Reset2fa {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        username: String,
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
        Command::Serve {
            database_url,
            bind,
            key_file,
        } => dentalicord::web::serve(&database_url, bind, &key_file).await,
        Command::Ops(OpsCommand::Migrate { owner_database_url }) => {
            let applied = dentalicord::ops::migrate(&owner_database_url).await?;
            tracing::info!(applied, "migrations complete");
            Ok(())
        }
        Command::Ops(OpsCommand::GenKeys { key_file }) => {
            dentalicord::ops::gen_keys(&key_file)?;
            tracing::info!(path = %key_file.display(), "field key file created; print the escrow sheet next");
            Ok(())
        }
        Command::Ops(OpsCommand::RotateKeys {
            owner_database_url,
            key_file,
            resume,
        }) => {
            let (key_id, rewritten) =
                dentalicord::ops::rotate_keys(&owner_database_url, &key_file, resume).await?;
            tracing::info!(key_id, rewritten, "keys rotated; print a new escrow sheet");
            Ok(())
        }
        Command::Ops(OpsCommand::EscrowPrint {
            owner_database_url,
            key_file,
            again,
        }) => {
            let sheet =
                dentalicord::ops::escrow_print(&owner_database_url, &key_file, again).await?;
            print!("{sheet}");
            Ok(())
        }
        Command::Ops(OpsCommand::CreateAdmin {
            owner_database_url,
            username,
            display_name,
        }) => {
            let password = zeroize::Zeroizing::new(rpassword::prompt_password("Password: ")?);
            let again = zeroize::Zeroizing::new(rpassword::prompt_password("Repeat password: ")?);
            anyhow::ensure!(*password == *again, "the passwords do not match");
            let id = dentalicord::ops::create_admin(
                &owner_database_url,
                &username,
                &display_name,
                &password,
            )
            .await?;
            tracing::info!(
                user_id = id,
                "admin created; 2FA enrolment is required at first login"
            );
            Ok(())
        }
        Command::Ops(OpsCommand::Reset2fa {
            owner_database_url,
            username,
        }) => {
            dentalicord::ops::reset_2fa(&owner_database_url, &username).await?;
            tracing::info!("2FA reset; the user's sessions were ended");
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
