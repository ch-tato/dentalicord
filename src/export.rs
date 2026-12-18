//! Full export (OPS-03, D-045, D-088): one ZIP with every table as JSON and CSV, every
//! issued PDF, every attachment and a README. Encrypted identifiers are decrypted, so the
//! file is as sensitive as the database itself: it is written with mode 0600, only by
//! `ops export` on the server, and the export is audited.

use std::collections::BTreeMap;
use std::io::{Seek, Write};
use std::path::Path;

use anyhow::Context;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::audit::{self, AuditAction, AuditEntry};
use crate::crypto::{ENCRYPTED_COLUMNS, Keyring};
use crate::files::{Files, Variant};

/// Tables left out: login sessions, the job queue and migration bookkeeping are not
/// practice records.
const SKIPPED_TABLES: &[&str] = &["session", "job", "_sqlx_migrations"];

/// Columns left out: credentials. Blind indexes (`*_bidx`) are dropped as well, and
/// every other `*_enc` column is replaced by its decrypted value.
const SECRET_COLUMNS: &[(&str, &str)] = &[
    ("app_user", "password_hash"),
    ("app_user", "totp_secret_enc"),
    ("app_user", "totp_last_step"),
    ("app_user", "recovery_codes"),
];

#[derive(Debug, Default)]
pub struct Summary {
    pub tables: usize,
    pub rows: u64,
    pub documents: u64,
    pub attachments: u64,
    pub decrypted: u64,
}

fn is_secret(table: &str, column: &str) -> bool {
    SECRET_COLUMNS.contains(&(table, column))
}

/// `\x0a0b…` (how `to_jsonb` prints bytea) to bytes.
fn bytea(v: &Value) -> Option<Vec<u8>> {
    let s = v.as_str()?.strip_prefix("\\x")?;
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A row as exported: secrets and blind indexes removed, identifiers decrypted.
fn clean_row(
    keys: &Keyring,
    table: &str,
    columns: &[String],
    mut row: Map<String, Value>,
    decrypted: &mut u64,
) -> anyhow::Result<Map<String, Value>> {
    let mut out = Map::new();
    for c in columns {
        let v = row.remove(c).unwrap_or(Value::Null);
        if is_secret(table, c) || c.ends_with("_bidx") {
            continue;
        }
        if let Some(base) = c.strip_suffix("_enc") {
            let known = ENCRYPTED_COLUMNS
                .iter()
                .any(|e| e.table == table && e.enc_column == c);
            anyhow::ensure!(
                known,
                "{table}.{c} is encrypted but not in ENCRYPTED_COLUMNS"
            );
            let plain = match bytea(&v) {
                Some(blob) => {
                    *decrypted += 1;
                    let p = keys
                        .decrypt(&format!("{table}.{c}"), &blob)
                        .map_err(|e| anyhow::anyhow!("{table}.{c}: {e}"))?;
                    Value::String(p.to_string())
                }
                None => Value::Null,
            };
            out.insert(base.to_owned(), plain);
            continue;
        }
        out.insert(c.clone(), v);
    }
    Ok(out)
}

fn csv_field(v: &Value) -> String {
    let s = match v {
        Value::Null => return String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn csv(columns: &[String], rows: &[Map<String, Value>]) -> String {
    let mut out = columns.join(",");
    out.push_str("\r\n");
    for r in rows {
        let line: Vec<String> = columns
            .iter()
            .map(|c| csv_field(r.get(c).unwrap_or(&Value::Null)))
            .collect();
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    }
    out
}

async fn tables(conn: &mut PgConnection) -> anyhow::Result<Vec<String>> {
    let all: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(all
        .into_iter()
        .filter(|t| !SKIPPED_TABLES.contains(&t.as_str()))
        .collect())
}

async fn columns(conn: &mut PgConnection, table: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
    )
    .bind(table)
    .fetch_all(conn)
    .await?)
}

fn opts(compress: bool) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(if compress {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        })
        .unix_permissions(0o600)
        .large_file(true)
}

fn ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "application/pdf" => "pdf",
        _ => "bin",
    }
}

const README: &str = include_str!("../assets/export-README.md");

/// A document's id, type, number, PDF key and "BATAL" copy key.
type DocFiles = (i64, String, Option<String>, String, Option<String>);

/// Writes the export into `zip`. The caller audits it (see [`export_to_file`]).
pub async fn write<W: Write + Seek>(
    conn: &mut PgConnection,
    keys: &Keyring,
    files: &Files,
    zip: &mut zip::ZipWriter<W>,
) -> anyhow::Result<Summary> {
    let mut s = Summary::default();
    // One consistent view of the database for the whole export.
    sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *conn)
        .await?;
    let result = async {
        let mut counts = BTreeMap::new();
        for table in tables(conn).await? {
            let cols = columns(conn, &table).await?;
            // Table names come from the catalogue, never from input.
            let raw: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT to_jsonb(t) FROM "{table}" t ORDER BY 1"#
            )))
            .fetch_all(&mut *conn)
            .await
            .with_context(|| format!("reading {table}"))?;
            let mut rows = Vec::with_capacity(raw.len());
            for v in raw {
                let Value::Object(m) = v else { continue };
                rows.push(clean_row(keys, &table, &cols, m, &mut s.decrypted)?);
            }
            let kept: Vec<String> = cols
                .iter()
                .filter(|c| !is_secret(&table, c) && !c.ends_with("_bidx"))
                .map(|c| c.strip_suffix("_enc").unwrap_or(c).to_owned())
                .collect();
            zip.start_file(format!("data/{table}.json"), opts(true))?;
            serde_json::to_writer_pretty(&mut *zip, &rows)?;
            zip.start_file(format!("data/{table}.csv"), opts(true))?;
            zip.write_all(csv(&kept, &rows).as_bytes())?;
            s.tables += 1;
            s.rows += rows.len() as u64;
            counts.insert(table, rows.len());
        }

        // Issued PDFs, with the "BATAL" copy when one was made.
        let docs: Vec<DocFiles> = sqlx::query_as(
            "SELECT id, type::text, number, pdf_storage_key, void_pdf_storage_key
             FROM document ORDER BY id",
        )
        .fetch_all(&mut *conn)
        .await?;
        for (id, ty, number, key, void_key) in docs {
            let base = match number {
                Some(n) => format!("documents/{id:06}-{}", n.replace('/', "-")),
                None => format!("documents/{id:06}-{ty}"),
            };
            let pdf = files.get(&key, Variant::Original).await?;
            zip.start_file(format!("{base}.pdf"), opts(false))?;
            zip.write_all(&pdf)?;
            s.documents += 1;
            if let Some(k) = void_key {
                let pdf = files.get(&k, Variant::Original).await?;
                zip.start_file(format!("{base}-BATAL.pdf"), opts(false))?;
                zip.write_all(&pdf)?;
            }
        }

        // Attachments, by patient number.
        let atts: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT a.id, p.patient_no, a.storage_key, a.mime
             FROM attachment a JOIN patient p ON p.id = a.patient_id ORDER BY a.id",
        )
        .fetch_all(&mut *conn)
        .await?;
        for (id, patient_no, key, mime) in atts {
            let b = files.get(&key, Variant::Original).await?;
            zip.start_file(
                format!("attachments/{patient_no}/{id:06}.{}", ext(&mime)),
                opts(false),
            )?;
            zip.write_all(&b)?;
            s.attachments += 1;
        }

        // The clinic logo, if set.
        if let Some((key, mime)) = crate::settings::logo(conn).await? {
            let b = files.get(&key, Variant::Original).await?;
            zip.start_file(format!("settings/logo.{}", ext(&mime)), opts(false))?;
            zip.write_all(&b)?;
        }

        let manifest = serde_json::json!({
            "format": 1,
            "app_version": env!("CARGO_PKG_VERSION"),
            "exported_at": time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            "rows": counts,
            "documents": s.documents,
            "attachments": s.attachments,
        });
        zip.start_file("manifest.json", opts(true))?;
        serde_json::to_writer_pretty(&mut *zip, &manifest)?;
        zip.start_file("README.md", opts(true))?;
        zip.write_all(README.as_bytes())?;
        anyhow::Ok(())
    }
    .await;
    sqlx::query("COMMIT").execute(&mut *conn).await?;
    result?;
    Ok(s)
}

/// `ops export`: writes the ZIP to `out` (new file, mode 0600, never overwritten) and
/// records an `export` audit entry. On error the partial file is removed.
pub async fn export_to_file(
    conn: &mut PgConnection,
    keys: &Keyring,
    files: &Files,
    out: &Path,
) -> anyhow::Result<Summary> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts
        .open(out)
        .with_context(|| format!("creating {} (it must not exist yet)", out.display()))?;
    let result = async {
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let s = write(conn, keys, files, &mut zip).await?;
        zip.finish()?.flush()?;
        let mut e = AuditEntry::new(AuditAction::Export).entity("full_export", None);
        e.reason = Some(format!(
            "tables {}, rows {}, documents {}, attachments {}",
            s.tables, s.rows, s.documents, s.attachments
        ));
        audit::record(conn, &e).await?;
        anyhow::Ok(s)
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_only_when_needed() {
        let cols = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        let mut r = Map::new();
        r.insert("a".into(), Value::String("plain".into()));
        r.insert("b".into(), Value::String("x, \"y\"\nz".into()));
        r.insert("c".into(), serde_json::json!({"k": 1}));
        assert_eq!(
            csv(&cols, &[r]),
            "a,b,c\r\nplain,\"x, \"\"y\"\"\nz\",\"{\"\"k\"\":1}\"\r\n"
        );
    }

    #[test]
    fn bytea_from_jsonb_text() {
        assert_eq!(
            bytea(&Value::String("\\x00ff10".into())),
            Some(vec![0, 255, 16])
        );
        assert_eq!(bytea(&Value::String("00ff".into())), None);
        assert_eq!(bytea(&Value::Null), None);
    }
}
