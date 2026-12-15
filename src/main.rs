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
        /// Directory for attachments and the clinic logo (D-053).
        #[arg(long, env = "DENTALICORD_FILES_DIR", default_value = "data/files")]
        files_dir: PathBuf,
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
    /// Legacy workbook import (read-only on the source; never runs macros).
    #[command(subcommand)]
    Import(ImportCommand),
    /// Developer tools. Never point these at production.
    #[command(subcommand)]
    Dev(DevCommand),
}

#[derive(Subcommand)]
enum ImportCommand {
    /// Patient register (`DATA PASIEN`): counts and an issue report without patient values.
    Workbook {
        /// The `.xlsm`/`.xlsx` file.
        file: PathBuf,
        /// Only analyse; write nothing to the database (the apply step comes in M6).
        #[arg(long)]
        dry_run: bool,
        /// Where to write the issue report (CSV).
        #[arg(long, default_value = "data/import/register-dry-run.csv")]
        report: PathBuf,
    },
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
    /// Load a reference code set from its official file; the same file twice changes nothing.
    LoadRef {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// `icd10` (WHO ClaML XML or zip), `icd9cm` (CMS v32 zip or CMS32_DESC_LONG_SG.txt),
        /// `regions` (cahyadsn/wilayah db/wilayah.sql), `odontogram` (built in),
        /// `icd-labels` (Indonesian labels CSV: code_set,code,label_id; load after the codes).
        kind: String,
        /// Source file (not for `odontogram`).
        #[arg(long)]
        file: Option<PathBuf>,
        /// Dataset version to record; for `regions` give the dataset commit.
        #[arg(long)]
        version: Option<String>,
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
            files_dir,
        } => dentalicord::web::serve(&database_url, bind, &key_file, &files_dir).await,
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
        Command::Ops(OpsCommand::LoadRef {
            owner_database_url,
            kind,
            file,
            version,
        }) => {
            use dentalicord::refdata::Kind;
            let kind = Kind::parse(&kind).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown kind {kind:?}: icd10, icd9cm, regions, odontogram, icd-labels"
                )
            })?;
            let version = match (version, kind) {
                (Some(v), _) => v,
                (None, Kind::Icd10) => "WHO ICD-10 2019".to_owned(),
                (None, Kind::Icd9cm) => "CMS ICD-9-CM v32 (FY2015)".to_owned(),
                (None, Kind::Odontogram) => dentalicord::refdata::ODONTOGRAM_VERSION.to_owned(),
                (None, Kind::IcdLabels) => "draft-1".to_owned(),
                (None, Kind::Regions) => {
                    anyhow::bail!("--version is required for regions (the dataset commit)")
                }
            };
            let r =
                dentalicord::ops::load_ref(&owner_database_url, kind, file.as_deref(), &version)
                    .await?;
            tracing::info!(
                kind = r.kind.name(),
                version = %r.version,
                rows = r.rows,
                unchanged = r.unchanged,
                "reference data loaded"
            );
            Ok(())
        }
        Command::Import(ImportCommand::Workbook {
            file,
            dry_run,
            report,
        }) => {
            use dentalicord::import::register;
            anyhow::ensure!(
                dry_run,
                "only --dry-run exists yet; the apply step comes in M6"
            );
            let today = dentalicord::patients::identity::today_wib();
            let r = register::dry_run(&file, today)?;
            register::write_report(&r, &report)?;
            let c = &r.counts;
            println!(
                "register dry run ({}): nothing was written to the database",
                register::SHEET
            );
            println!("  source rows            {}", c.source_rows);
            println!("  blank rows             {}", c.blank_rows);
            println!("  importable             {}", c.importable);
            println!("    needs completion     {}", c.needs_completion);
            println!("    needs review         {}", c.needs_review);
            println!("  rejected               {}", c.rejected);
            println!("  merged duplicates      {}", c.merged_duplicates);
            println!("  renumbered duplicates  {}", c.renumbered_duplicates);
            println!("  with NIK               {}", c.with_nik);
            println!("  with BPJS number       {}", c.with_bpjs);
            println!("  estimated DOB          {}", c.with_estimated_dob);
            println!("  highest valid number   P_{}", c.highest_valid_legacy_no);
            println!(
                "  next patient number    P_{}",
                c.highest_valid_legacy_no + 1
            );
            println!(
                "  check: importable + rejected + merged = {} (source rows {})",
                c.importable + c.rejected + c.merged_duplicates,
                c.source_rows
            );
            println!("issues by rule:");
            for ((rule, severity, code), n) in r.summary() {
                println!("  {rule:5} {severity:16} {code:36} {n}");
            }
            println!("issue report: {}", report.display());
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
