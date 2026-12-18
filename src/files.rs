//! Content-addressed file store for attachments, the clinic logo and document PDFs
//! (D-053, D-078, D-087).
//!
//! An original is stored once under `<aa>/<bb>/<sha256>`; its derived images (thumbnail,
//! preview) sit next to it as `<sha256>.thumb.jpg` and `<sha256>.preview.jpg`. Files are
//! written before the database row that refers to them; files that no row refers to are
//! removed by the weekly sweep.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt;
use object_store::local::LocalFileSystem;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::crypto::hex;

/// Which form of a stored file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Original,
    Thumb,
    Preview,
}

impl Variant {
    fn suffix(self) -> &'static str {
        match self {
            Variant::Original => "",
            Variant::Thumb => ".thumb.jpg",
            Variant::Preview => ".preview.jpg",
        }
    }
}

#[derive(Clone)]
pub struct Files {
    store: Arc<dyn ObjectStore>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Files {
    pub fn new(store: Arc<dyn ObjectStore>) -> Self {
        Self { store }
    }

    /// The local directory backend; the directory is created if missing.
    pub fn local(dir: &std::path::Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)?;
        Ok(Self::new(Arc::new(LocalFileSystem::new_with_prefix(dir)?)))
    }

    pub fn path(hash: &str, variant: Variant) -> Path {
        Path::from(format!(
            "{}/{}/{}{}",
            &hash[..2],
            &hash[2..4],
            hash,
            variant.suffix()
        ))
    }

    /// Stores bytes under their hash (once) and returns the hash.
    pub async fn put_original(&self, bytes: Bytes) -> anyhow::Result<String> {
        let hash = sha256_hex(&bytes);
        let path = Self::path(&hash, Variant::Original);
        if self.store.head(&path).await.is_err() {
            self.store.put(&path, PutPayload::from(bytes)).await?;
        }
        Ok(hash)
    }

    pub async fn put_derived(
        &self,
        hash: &str,
        variant: Variant,
        bytes: Vec<u8>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            is_hash(hash) && variant != Variant::Original,
            "bad derived key"
        );
        self.store
            .put(&Self::path(hash, variant), PutPayload::from(bytes))
            .await?;
        Ok(())
    }

    pub async fn get(&self, hash: &str, variant: Variant) -> anyhow::Result<Bytes> {
        anyhow::ensure!(is_hash(hash), "bad key");
        Ok(self
            .store
            .get(&Self::path(hash, variant))
            .await?
            .bytes()
            .await?)
    }

    /// Removes stored files older than `min_age` that no database row refers to.
    /// Returns the number of files removed.
    pub async fn sweep_orphans(&self, db: &PgPool, min_age: time::Duration) -> anyhow::Result<u64> {
        let cutoff = OffsetDateTime::now_utc() - min_age;
        let mut candidates = Vec::new();
        let mut listing = self.store.list(None);
        while let Some(meta) = listing.next().await {
            let meta = meta?;
            let modified = OffsetDateTime::from_unix_timestamp(meta.last_modified.timestamp())?;
            if modified > cutoff {
                continue;
            }
            let name = meta.location.filename().unwrap_or_default();
            let hash = name.split('.').next().unwrap_or_default();
            if is_hash(hash) {
                candidates.push((hash.to_owned(), meta.location.clone()));
            }
        }
        let mut removed = 0;
        for (hash, location) in candidates {
            let used = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT FROM attachment WHERE storage_key = $1)
                       OR EXISTS (SELECT FROM practice_settings WHERE logo_storage_key = $1)
                       OR EXISTS (SELECT FROM document
                                  WHERE pdf_storage_key = $1 OR void_pdf_storage_key = $1
                                     OR snapshot->>'logo_key' = $1)
                       AS "used!""#,
                hash
            )
            .fetch_one(db)
            .await?;
            if !used {
                self.store.delete(&location).await?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_sharded_by_hash() {
        let h = sha256_hex(b"x");
        assert_eq!(
            Files::path(&h, Variant::Thumb).to_string(),
            format!("{}/{}/{h}.thumb.jpg", &h[..2], &h[2..4])
        );
    }
}
