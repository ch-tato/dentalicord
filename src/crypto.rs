//! Field encryption and blind indexes (D-050).
//!
//! Direct identifiers (NIK, BPJS number, phone numbers) are stored as AES-256-GCM
//! ciphertext plus an HMAC-SHA256 blind index for exact-match lookup. Keys come from a
//! root-only TOML key file. Every key set has an id; the newest set encrypts and indexes,
//! older sets stay in the file so older data and older backups still decrypt.
//!
//! Ciphertext layout: `key id (u32, big-endian) || nonce (12 bytes) || ciphertext+tag`.
//! The associated data names the column (`table.column`), so a ciphertext copied into
//! another column does not decrypt.

use std::fmt;
use std::io::Write as _;
use std::path::Path;

use aes_gcm::aead::{Aead, Generate, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = 4 + NONCE_LEN;

/// One key set: an AES data key and an HMAC index key.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct KeySet {
    #[zeroize(skip)]
    pub id: u32,
    #[zeroize(skip)]
    pub created: String,
    data: [u8; 32],
    index: [u8; 32],
}

impl KeySet {
    fn generate(id: u32) -> Self {
        let created = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let mut rng = rand::rng();
        Self {
            id,
            created,
            data: rng.random(),
            index: rng.random(),
        }
    }

    /// Short hex fingerprint of both keys, to check a hand-typed escrow copy.
    pub fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.data);
        h.update(self.index);
        hex(&h.finalize()[..8])
    }
}

impl fmt::Debug for KeySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeySet {{ id: {}, keys: <redacted> }}", self.id)
    }
}

/// All key sets from the key file, oldest first. Never empty.
#[derive(Clone, Debug)]
pub struct Keyring {
    sets: Vec<KeySet>,
}

#[derive(Debug)]
pub enum CryptoError {
    /// The ciphertext is too short, names an unknown key id, or fails authentication.
    Undecryptable,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately says nothing about the value.
        f.write_str("value could not be decrypted")
    }
}

impl std::error::Error for CryptoError {}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    key: Vec<KeyFileEntry>,
}

#[derive(Serialize, Deserialize)]
struct KeyFileEntry {
    id: u32,
    created: String,
    data: String,
    index: String,
}

impl Drop for KeyFileEntry {
    fn drop(&mut self) {
        self.data.zeroize();
        self.index.zeroize();
    }
}

const FILE_HEADER: &str = "# Dentalicord field keys (D-050). Root-only (0600). Never commit this file,\n\
# never put it in data backups, and keep the escrow copies up to date.\n\n";

impl Keyring {
    /// A new keyring with one freshly generated key set.
    pub fn generate() -> Self {
        Self {
            sets: vec![KeySet::generate(1)],
        }
    }

    /// Adds a new key set, which becomes current. Older sets are kept.
    pub fn rotate(&mut self) -> &KeySet {
        let id = self.current().id + 1;
        self.sets.push(KeySet::generate(id));
        self.current()
    }

    pub fn current(&self) -> &KeySet {
        // `sets` is never empty: every constructor checks or creates one.
        &self.sets[self.sets.len() - 1]
    }

    pub fn sets(&self) -> &[KeySet] {
        &self.sets
    }

    fn get(&self, id: u32) -> Option<&KeySet> {
        self.sets.iter().find(|s| s.id == id)
    }

    /// Encrypts `plaintext` with the current key. `column` is `table.column`.
    pub fn encrypt(&self, column: &str, plaintext: &str) -> Vec<u8> {
        let set = self.current();
        let cipher = Aes256Gcm::new(&set.data.into());
        let nonce = Nonce::generate();
        let payload = Payload {
            msg: plaintext.as_bytes(),
            aad: column.as_bytes(),
        };
        // AES-GCM encryption into a Vec only fails for messages over ~64 GiB.
        let ct = cipher
            .encrypt(&nonce, payload)
            .expect("AES-GCM encryption of a field value");
        let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
        out.extend_from_slice(&set.id.to_be_bytes());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    pub fn decrypt(&self, column: &str, blob: &[u8]) -> Result<Zeroizing<String>, CryptoError> {
        if blob.len() < HEADER_LEN {
            return Err(CryptoError::Undecryptable);
        }
        let (id, rest) = blob.split_at(4);
        let (nonce, ct) = rest.split_at(NONCE_LEN);
        let id = u32::from_be_bytes(id.try_into().map_err(|_| CryptoError::Undecryptable)?);
        let set = self.get(id).ok_or(CryptoError::Undecryptable)?;
        let nonce = Nonce::try_from(nonce).map_err(|_| CryptoError::Undecryptable)?;
        let cipher = Aes256Gcm::new(&set.data.into());
        let pt = cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ct,
                    aad: column.as_bytes(),
                },
            )
            .map_err(|_| CryptoError::Undecryptable)?;
        String::from_utf8(pt)
            .map(Zeroizing::new)
            .map_err(|_| CryptoError::Undecryptable)
    }

    /// The key id a ciphertext was made with.
    pub fn key_id_of(blob: &[u8]) -> Option<u32> {
        Some(u32::from_be_bytes(blob.get(..4)?.try_into().ok()?))
    }

    /// HMAC-SHA256 of an already-normalized value with the current index key.
    /// `domain` separates kinds of value (`nik`, `bpjs`, `phone`), so equal values of
    /// different kinds do not share an index entry.
    pub fn blind_index(&self, domain: &str, normalized: &str) -> Vec<u8> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.current().index)
            .expect("HMAC accepts any key length");
        mac.update(domain.as_bytes());
        mac.update(&[0]);
        mac.update(normalized.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }

    /// Loads the key file. Refuses a missing or empty file, duplicate ids, and (on Unix)
    /// a file that group or others can read.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            Zeroizing::new(std::fs::read_to_string(path).map_err(|e| {
                anyhow::anyhow!("cannot read field key file {}: {e}", path.display())
            })?);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            anyhow::ensure!(
                mode & 0o077 == 0,
                "field key file {} is readable by group or others (mode {:o}); run chmod 600",
                path.display(),
                mode & 0o777
            );
        }
        let file: KeyFile = toml::from_str(&text).map_err(|e| {
            anyhow::anyhow!(
                "field key file {} is malformed: {}",
                path.display(),
                e.message()
            )
        })?;
        let mut sets = Vec::with_capacity(file.key.len());
        for entry in &file.key {
            sets.push(KeySet {
                id: entry.id,
                created: entry.created.clone(),
                data: decode_key(&entry.data, entry.id)?,
                index: decode_key(&entry.index, entry.id)?,
            });
        }
        anyhow::ensure!(
            !sets.is_empty(),
            "field key file {} has no keys",
            path.display()
        );
        sets.sort_by_key(|s| s.id);
        anyhow::ensure!(
            sets.windows(2).all(|w| w[0].id != w[1].id),
            "field key file {} has duplicate key ids",
            path.display()
        );
        Ok(Self { sets })
    }

    /// Writes the key file with mode 0600, replacing it atomically. With `create_new`,
    /// refuses to overwrite an existing file.
    pub fn save(&self, path: &Path, create_new: bool) -> anyhow::Result<()> {
        if create_new && path.exists() {
            anyhow::bail!(
                "{} already exists; refusing to overwrite field keys",
                path.display()
            );
        }
        let file = KeyFile {
            key: self
                .sets
                .iter()
                .map(|s| KeyFileEntry {
                    id: s.id,
                    created: s.created.clone(),
                    data: B64.encode(s.data),
                    index: B64.encode(s.index),
                })
                .collect(),
        };
        let body = Zeroizing::new(toml::to_string(&file)?);
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".{}.tmp",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("keys")
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let _ = std::fs::remove_file(&tmp);
        let mut f = opts.open(&tmp)?;
        f.write_all(FILE_HEADER.as_bytes())?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        // Make the rename durable before anything is encrypted with the new keys.
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// The escrow sheet: every key set in full, for printing on paper.
    pub fn escrow_sheet(&self) -> String {
        let mut s = String::new();
        s.push_str("DENTALICORD - FIELD KEY ESCROW SHEET\n");
        s.push_str(
            "Keep sealed. Whoever holds this sheet can read NIK, BPJS and phone numbers.\n\n",
        );
        s.push_str(&format!(
            "Printed: {}\n\n",
            time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        ));
        for set in &self.sets {
            s.push_str(&format!(
                "Key set {}  (created {}, fingerprint {})\n  data  = {}\n  index = {}\n\n",
                set.id,
                set.created,
                set.fingerprint(),
                B64.encode(set.data),
                B64.encode(set.index)
            ));
        }
        s.push_str("Restore: write these into the key file in this format, chmod 600:\n");
        s.push_str("  [[key]]\n  id = <id>\n  created = \"<created>\"\n  data = \"<data>\"\n  index = \"<index>\"\n\n");
        s.push_str("restic repository password: ______________________________________\n\n");
        s.push_str("LUKS recovery passphrase:   ______________________________________\n");
        s
    }
}

fn decode_key(b64: &str, id: u32) -> anyhow::Result<[u8; 32]> {
    let bytes = Zeroizing::new(
        B64.decode(b64.trim())
            .map_err(|_| anyhow::anyhow!("key set {id}: key is not valid base64"))?,
    );
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("key set {id}: key must be 32 bytes"))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// `(index column, domain, normalize)`.
pub type BlindIndexSpec = (&'static str, &'static str, fn(&str) -> String);

/// A column holding encrypted values, with its optional blind-index column.
/// `ops rotate-keys` re-encrypts every column listed in [`ENCRYPTED_COLUMNS`].
pub struct EncryptedColumn {
    pub table: &'static str,
    pub id_column: &'static str,
    pub enc_column: &'static str,
    /// `(column, domain, normalize)`: the index is rebuilt from the decrypted value.
    pub blind_index: Option<BlindIndexSpec>,
}

impl EncryptedColumn {
    /// The associated data used for this column.
    pub fn aad(&self) -> String {
        format!("{}.{}", self.table, self.enc_column)
    }
}

use crate::patients::identity::{
    BPJS_DOMAIN, NIK_DOMAIN, PHONE_DOMAIN, normalize_digits, normalize_phone_index,
};

/// Every encrypted column in the schema. Add each new one here in the same change.
pub const ENCRYPTED_COLUMNS: &[EncryptedColumn] = &[
    EncryptedColumn {
        table: "app_user",
        id_column: "id",
        enc_column: "totp_secret_enc",
        blind_index: None,
    },
    pv("nik_enc", "nik_bidx", NIK_DOMAIN, normalize_digits),
    pv(
        "parent_nik_enc",
        "parent_nik_bidx",
        NIK_DOMAIN,
        normalize_digits,
    ),
    pv("bpjs_no_enc", "bpjs_no_bidx", BPJS_DOMAIN, normalize_digits),
    pv(
        "phone_enc",
        "phone_bidx",
        PHONE_DOMAIN,
        normalize_phone_index,
    ),
    pv(
        "emergency_phone_enc",
        "emergency_phone_bidx",
        PHONE_DOMAIN,
        normalize_phone_index,
    ),
    EncryptedColumn {
        table: "patient_correction_request",
        id_column: "id",
        enc_column: "proposed_enc",
        blind_index: None,
    },
];

const fn pv(
    enc_column: &'static str,
    bidx: &'static str,
    domain: &'static str,
    normalize: fn(&str) -> String,
) -> EncryptedColumn {
    EncryptedColumn {
        table: "patient_version",
        id_column: "id",
        enc_column,
        blind_index: Some((bidx, domain, normalize)),
    }
}

/// Re-encrypts every value in `columns` with the keyring's current key and rebuilds
/// the blind indexes, in the caller's transaction. Returns the number of values rewritten.
pub async fn reencrypt(
    conn: &mut sqlx::PgConnection,
    keyring: &Keyring,
    columns: &[EncryptedColumn],
) -> anyhow::Result<u64> {
    use sqlx::Row as _;
    let mut n = 0;
    for col in columns {
        let aad = col.aad();
        // Identifiers come from the const list above, never from input.
        let select = format!(
            r#"SELECT "{id}" AS id, "{enc}" AS enc FROM "{t}" WHERE "{enc}" IS NOT NULL FOR UPDATE"#,
            id = col.id_column,
            enc = col.enc_column,
            t = col.table
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(select))
            .fetch_all(&mut *conn)
            .await?;
        for row in rows {
            let id: i64 = row.try_get("id")?;
            let enc: Vec<u8> = row.try_get("enc")?;
            let plain = keyring
                .decrypt(&aad, &enc)
                .map_err(|e| anyhow::anyhow!("{} row {id}: {e}", aad))?;
            let new_enc = keyring.encrypt(&aad, &plain);
            match &col.blind_index {
                Some((bidx_col, domain, normalize)) => {
                    let bidx = keyring.blind_index(domain, &normalize(&plain));
                    let update = format!(
                        r#"UPDATE "{t}" SET "{enc}" = $1, "{b}" = $2 WHERE "{id}" = $3"#,
                        t = col.table,
                        enc = col.enc_column,
                        b = bidx_col,
                        id = col.id_column
                    );
                    sqlx::query(sqlx::AssertSqlSafe(update))
                        .bind(new_enc)
                        .bind(bidx)
                        .bind(id)
                        .execute(&mut *conn)
                        .await?;
                }
                None => {
                    let update = format!(
                        r#"UPDATE "{t}" SET "{enc}" = $1 WHERE "{id}" = $2"#,
                        t = col.table,
                        enc = col.enc_column,
                        id = col.id_column
                    );
                    sqlx::query(sqlx::AssertSqlSafe(update))
                        .bind(new_enc)
                        .bind(id)
                        .execute(&mut *conn)
                        .await?;
                }
            }
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const COL: &str = "patient_version.nik_enc";

    #[test]
    fn round_trip_and_fresh_nonce() {
        let k = Keyring::generate();
        let a = k.encrypt(COL, "3201010101010001");
        let b = k.encrypt(COL, "3201010101010001");
        assert_ne!(a, b, "same value encrypts differently each time");
        assert_eq!(&*k.decrypt(COL, &a).unwrap(), "3201010101010001");
    }

    #[test]
    fn tampering_wrong_column_and_garbage_are_rejected() {
        let k = Keyring::generate();
        let mut a = k.encrypt(COL, "x");
        assert!(k.decrypt("patient_version.phone_enc", &a).is_err());
        let last = a.len() - 1;
        a[last] ^= 1;
        assert!(k.decrypt(COL, &a).is_err());
        assert!(k.decrypt(COL, b"short").is_err());
        assert!(
            Keyring::generate()
                .decrypt(COL, &k.encrypt(COL, "x"))
                .is_err()
        );
    }

    #[test]
    fn rotated_keyring_decrypts_old_values_and_reindexes() {
        let mut k = Keyring::generate();
        let old = k.encrypt(COL, "0812345678");
        let old_bidx = k.blind_index("phone", "0812345678");
        assert_eq!(
            k.blind_index("phone", "0812345678"),
            old_bidx,
            "deterministic"
        );
        assert_ne!(
            k.blind_index("nik", "0812345678"),
            old_bidx,
            "domain-separated"
        );

        k.rotate();
        assert_eq!(k.current().id, 2);
        assert_eq!(Keyring::key_id_of(&old), Some(1));
        assert_eq!(&*k.decrypt(COL, &old).unwrap(), "0812345678");
        let new = k.encrypt(COL, "0812345678");
        assert_eq!(Keyring::key_id_of(&new), Some(2));
        let new_bidx = k.blind_index("phone", "0812345678");
        assert_ne!(new_bidx, old_bidx, "index key rotates too");
        assert_eq!(k.blind_index("phone", "0812345678"), new_bidx);
    }

    #[test]
    fn save_load_round_trip_and_file_rules() {
        let dir = std::env::temp_dir().join(format!("dc-keys-{}", rand::rng().random::<u64>()));
        let path = dir.join("field.keys");
        let mut k = Keyring::generate();
        k.save(&path, true).unwrap();
        assert!(
            k.save(&path, true).is_err(),
            "create_new refuses to overwrite"
        );
        k.rotate();
        k.save(&path, false).unwrap();

        let loaded = Keyring::load(&path).unwrap();
        assert_eq!(loaded.sets().len(), 2);
        let ct = k.encrypt(COL, "v");
        assert_eq!(&*loaded.decrypt(COL, &ct).unwrap(), "v");
        assert_eq!(loaded.blind_index("d", "v"), k.blind_index("d", "v"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                Keyring::load(&path).is_err(),
                "world-readable file is refused"
            );
        }
        assert!(Keyring::load(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn debug_and_errors_never_show_keys_or_values() {
        let k = Keyring::generate();
        let dbg = format!("{k:?}");
        assert!(dbg.contains("redacted"));
        assert!(!dbg.contains(&B64.encode(k.current().data)));
        assert_eq!(
            CryptoError::Undecryptable.to_string(),
            "value could not be decrypted"
        );
    }

    #[test]
    fn escrow_sheet_lists_every_key_set() {
        let mut k = Keyring::generate();
        k.rotate();
        let sheet = k.escrow_sheet();
        for set in k.sets() {
            assert!(sheet.contains(&B64.encode(set.data)));
            assert!(sheet.contains(&set.fingerprint()));
        }
    }
}
