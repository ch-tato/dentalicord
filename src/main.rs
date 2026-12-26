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
        /// Address ranges of the reverse proxy in front of the app, comma-separated
        /// (e.g. the container network). Only requests from these may set the client
        /// address with `X-Forwarded-For`. Empty: none.
        #[arg(long, env = "DENTALICORD_TRUSTED_PROXIES", value_delimiter = ',')]
        trusted_proxies: Vec<dentalicord::web::proxy::Cidr>,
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
        /// Only analyse; write nothing to the database.
        #[arg(long, conflicts_with = "apply", required_unless_present = "apply")]
        dry_run: bool,
        /// Create the patients (idempotent: rows imported earlier are skipped).
        #[arg(long)]
        apply: bool,
        /// Where to write the issue report (CSV).
        #[arg(long, default_value = "data/import/register-dry-run.csv")]
        report: PathBuf,
        /// Owner role (only for --apply).
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: Option<String>,
        /// Field key file (only for --apply).
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: Option<PathBuf>,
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
    /// End login sessions: one user's (lost phone) or, with --all, everyone's (incident).
    RevokeSessions {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// The user whose sessions end.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        username: Option<String>,
        /// End every session of every user.
        #[arg(long)]
        all: bool,
    },
    /// Record a backup or restore-test result (called by the backup scripts).
    RecordBackup {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        /// `backup` or `restore-test`.
        #[arg(long, default_value = "backup")]
        kind: String,
        /// `local` or `offsite`.
        #[arg(long)]
        target: String,
        /// `ok` or `failed`.
        #[arg(long)]
        status: String,
        /// Start time, RFC 3339 (`date -u +%Y-%m-%dT%H:%M:%SZ`).
        #[arg(long)]
        started: String,
        /// End time, RFC 3339; default now.
        #[arg(long)]
        finished: Option<String>,
        /// restic snapshot id.
        #[arg(long)]
        snapshot: Option<String>,
        /// Bytes added to the repository.
        #[arg(long)]
        bytes: Option<i64>,
        /// For a failed run: a fixed code such as `restic_backup` (a-z, 0-9, _).
        #[arg(long)]
        error_kind: Option<String>,
    },
    /// Print the backup manifest (row counts) as JSON; stored next to every dump.
    BackupManifest {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
    },
    /// Check a restored copy: row counts, audit chain, identifiers, PDFs, attachments.
    /// Prints a JSON report; exits non-zero when a check fails.
    VerifyRestore {
        /// The scratch database holding the restored dump.
        #[arg(long, env = "RESTORE_DATABASE_URL", hide_env_values = true)]
        database_url: String,
        /// Field key file: the server's, or one retyped from the escrow sheet.
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
        /// The restored file store.
        #[arg(long)]
        files_dir: PathBuf,
        /// The restored `manifest.json`.
        #[arg(long)]
        manifest: PathBuf,
        /// How many identifiers, PDFs and attachments to check.
        #[arg(long, default_value_t = 50)]
        samples: i64,
    },
    /// Full export: ZIP with every table (JSON and CSV, identifiers decrypted), every
    /// issued PDF and every attachment. Mode 0600; never overwrites. Audited.
    Export {
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
        #[arg(long, env = "DENTALICORD_FILES_DIR", default_value = "data/files")]
        files_dir: PathBuf,
        /// The ZIP to create.
        #[arg(long)]
        out: PathBuf,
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
    /// Load a synthetic dataset into a development or staging database: patients,
    /// finalized visits, invoices, recent documents, fictional letterhead and catalogue.
    /// Refuses a database that holds an applied register import.
    Seed {
        #[arg(long, default_value_t = 10_000)]
        patients: usize,
        #[arg(long, default_value_t = 30_000)]
        visits: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Visits of the last this many days get their nota and summary printed.
        #[arg(long, default_value_t = 14)]
        document_days: i64,
        /// Waiting patients to put in today's queue.
        #[arg(long, default_value_t = 4)]
        queue_today: usize,
        #[arg(long, env = "DATABASE_OWNER_URL", hide_env_values = true)]
        owner_database_url: String,
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
        #[arg(long, env = "DENTALICORD_FILES_DIR", default_value = "data/files")]
        files_dir: PathBuf,
    },
    /// Print a user's current 2FA code, to sign in without an authenticator app.
    /// Debug builds only.
    #[cfg(debug_assertions)]
    Totp {
        username: String,
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long, env = "DENTALICORD_KEY_FILE")]
        key_file: PathBuf,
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
            trusted_proxies,
        } => {
            dentalicord::web::proxy::set_trusted(trusted_proxies);
            dentalicord::web::serve(&database_url, bind, &key_file, &files_dir).await
        }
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
        Command::Ops(OpsCommand::RevokeSessions {
            owner_database_url,
            username,
            all,
        }) => {
            let user = if all { None } else { username.as_deref() };
            let n = dentalicord::ops::revoke_sessions(&owner_database_url, user).await?;
            tracing::info!(sessions = n, "sessions ended");
            Ok(())
        }
        Command::Ops(OpsCommand::RecordBackup {
            owner_database_url,
            kind,
            target,
            status,
            started,
            finished,
            snapshot,
            bytes,
            error_kind,
        }) => {
            use dentalicord::backup::{Kind, NewRun, Status, Target};
            use time::format_description::well_known::Rfc3339;
            let parse = |s: &str| {
                time::OffsetDateTime::parse(s, &Rfc3339)
                    .map_err(|_| anyhow::anyhow!("{s:?} is not an RFC 3339 time"))
            };
            let run = NewRun {
                kind: Kind::parse(&kind)
                    .ok_or_else(|| anyhow::anyhow!("--kind is backup or restore-test"))?,
                target: Target::parse(&target)
                    .ok_or_else(|| anyhow::anyhow!("--target is local or offsite"))?,
                status: Status::parse(&status)
                    .ok_or_else(|| anyhow::anyhow!("--status is ok or failed"))?,
                started_at: parse(&started)?,
                finished_at: match finished {
                    Some(f) => parse(&f)?,
                    None => time::OffsetDateTime::now_utc(),
                },
                snapshot_id: snapshot,
                bytes,
                error_kind,
            };
            let id = dentalicord::ops::record_backup(&owner_database_url, &run).await?;
            tracing::info!(backup_run_id = id, "backup result recorded");
            Ok(())
        }
        Command::Ops(OpsCommand::BackupManifest { owner_database_url }) => {
            let m = dentalicord::ops::backup_manifest(&owner_database_url).await?;
            println!("{}", serde_json::to_string_pretty(&m)?);
            Ok(())
        }
        Command::Ops(OpsCommand::VerifyRestore {
            database_url,
            key_file,
            files_dir,
            manifest,
            samples,
        }) => {
            let r = dentalicord::ops::verify_restore(
                &database_url,
                &key_file,
                &files_dir,
                &manifest,
                samples,
            )
            .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&dentalicord::backup::report_json(&r))?
            );
            match r.error_kind() {
                None => Ok(()),
                Some(k) => Err(anyhow::anyhow!("restore check failed: {k}")),
            }
        }
        Command::Ops(OpsCommand::Export {
            owner_database_url,
            key_file,
            files_dir,
            out,
        }) => {
            let s =
                dentalicord::ops::export(&owner_database_url, &key_file, &files_dir, &out).await?;
            tracing::info!(
                tables = s.tables,
                rows = s.rows,
                documents = s.documents,
                attachments = s.attachments,
                path = %out.display(),
                "export written"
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
            apply,
            report,
            owner_database_url,
            key_file,
        }) => {
            use dentalicord::import::register;
            let today = dentalicord::patients::identity::today_wib();
            let r = register::dry_run(&file, today)?;
            register::write_report(&r, &report)?;
            if apply {
                anyhow::ensure!(!dry_run, "--dry-run and --apply exclude each other");
                let url = owner_database_url
                    .ok_or_else(|| anyhow::anyhow!("--apply needs DATABASE_OWNER_URL"))?;
                let key_file = key_file
                    .ok_or_else(|| anyhow::anyhow!("--apply needs DENTALICORD_KEY_FILE"))?;
                let keys = dentalicord::crypto::Keyring::load(&key_file)?;
                let name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let hash = register::file_hash(&file)?;
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&url)
                    .await?;
                let mut conn = pool.acquire().await?;
                let a = register::apply(&mut conn, &keys, &r, &name, &hash).await?;
                drop(conn);
                pool.close().await;
                let c = &a.counts;
                println!("register import ({}), run {}", register::SHEET, a.run_id);
                println!("  source rows            {}", c.source_rows);
                println!("  imported               {}", c.imported);
                println!("    own number           {}", c.kept_number);
                println!("    new number           {}", c.new_number);
                println!("  already imported       {}", c.already_imported);
                println!("  changed since import   {}", c.changed);
                println!("  rejected               {}", c.rejected);
                println!("  merged duplicates      {}", c.merged_duplicates);
                println!("  next patient number    P_{}", c.patient_no_next);
                println!(
                    "  check: imported + already + changed + rejected + merged = {} (source rows {})",
                    c.imported + c.already_imported + c.changed + c.rejected + c.merged_duplicates,
                    c.source_rows
                );
                println!("issue report: {}", report.display());
                return Ok(());
            }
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
        Command::Dev(DevCommand::Seed {
            patients,
            visits,
            seed,
            document_days,
            queue_today,
            owner_database_url,
            key_file,
            files_dir,
        }) => {
            use dentalicord::dev::seed;
            let o = seed::Options {
                patients,
                visits,
                seed,
                document_days,
                queue_today,
            };
            seed::check(&o)?;
            let keys = dentalicord::crypto::Keyring::load(&key_file)?;
            let files = dentalicord::files::Files::local(&files_dir)?;
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect(&owner_database_url)
                .await?;
            let started = std::time::Instant::now();
            let r = seed::run(&pool, &keys, &files, &o).await?;
            pool.close().await;
            println!("synthetic seed ({:.0?})", started.elapsed());
            println!("  letterhead filled      {}", r.settings_filled);
            println!("  catalogue items added  {}", r.catalogue_items);
            println!(
                "  patients               {} ({} with an allergy)",
                r.patients, r.allergic
            );
            println!("  visits (finalized)     {}", r.visits);
            println!(
                "  invoices paid / unpaid {} / {}",
                r.invoices_paid, r.invoices_unpaid
            );
            println!("  prescriptions          {}", r.prescriptions);
            println!("  consents               {}", r.consents);
            println!("  documents printed      {}", r.documents);
            println!("  queued today           {}", r.queued);
            Ok(())
        }
        #[cfg(debug_assertions)]
        Command::Dev(DevCommand::Totp {
            username,
            database_url,
            key_file,
        }) => {
            let keys = dentalicord::crypto::Keyring::load(&key_file)?;
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .connect(&database_url)
                .await?;
            println!(
                "{}",
                dentalicord::dev::totp::code(&pool, &keys, &username).await?
            );
            pool.close().await;
            Ok(())
        }
        Command::Healthcheck { .. } => unreachable!("handled before logging is initialised"),
    }
}
