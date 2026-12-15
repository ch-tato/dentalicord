//! Attachments: X-rays, photos, lab results and scans (ATT-01–03, D-078).
//!
//! The type is decided by the file's content, never its name or the browser's claim.
//! JPG and PNG get a thumbnail and a web-size preview, re-encoded as JPEG (so they carry
//! no metadata); the original is stored and served unchanged.

use bytes::Bytes;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::files::{Files, Variant};

pub const MAX_BYTES: usize = 20 * 1024 * 1024;
const THUMB_PX: u32 = 320;
const PREVIEW_PX: u32 = 1600;
/// Larger images are refused rather than decoded (decompression bombs).
const MAX_DIMENSION: u32 = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mime {
    Jpeg,
    Png,
    Pdf,
}

impl Mime {
    /// Recognises the accepted types by their first bytes.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Mime::Jpeg)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Mime::Png)
        } else if bytes.starts_with(b"%PDF-") {
            Some(Mime::Pdf)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mime::Jpeg => "image/jpeg",
            Mime::Png => "image/png",
            Mime::Pdf => "application/pdf",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "image/jpeg" => Some(Mime::Jpeg),
            "image/png" => Some(Mime::Png),
            "application/pdf" => Some(Mime::Pdf),
            _ => None,
        }
    }

    pub fn is_image(self) -> bool {
        self != Mime::Pdf
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "attachment_kind", rename_all = "snake_case")]
pub enum Kind {
    XrayPeriapical,
    XrayPanoramic,
    LabResult,
    IntraoralPhoto,
    ExtraoralPhoto,
    SignedDocumentScan,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::XrayPeriapical,
        Kind::XrayPanoramic,
        Kind::LabResult,
        Kind::IntraoralPhoto,
        Kind::ExtraoralPhoto,
        Kind::SignedDocumentScan,
        Kind::Other,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Kind::XrayPeriapical => "xray_periapical",
            Kind::XrayPanoramic => "xray_panoramic",
            Kind::LabResult => "lab_result",
            Kind::IntraoralPhoto => "intraoral_photo",
            Kind::ExtraoralPhoto => "extraoral_photo",
            Kind::SignedDocumentScan => "signed_document_scan",
            Kind::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.code() == s)
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Kind::XrayPeriapical => "att-kind-xray-periapical",
            Kind::XrayPanoramic => "att-kind-xray-panoramic",
            Kind::LabResult => "att-kind-lab-result",
            Kind::IntraoralPhoto => "att-kind-intraoral-photo",
            Kind::ExtraoralPhoto => "att-kind-extraoral-photo",
            Kind::SignedDocumentScan => "att-kind-signed-document-scan",
            Kind::Other => "att-kind-other",
        }
    }
}

/// Why an upload was refused (message ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Empty,
    TooLarge,
    UnknownType,
    Unreadable,
    TooManyPixels,
}

impl Refused {
    pub fn message_id(self) -> &'static str {
        match self {
            Refused::Empty => "att-refused-empty",
            Refused::TooLarge => "att-refused-too-large",
            Refused::UnknownType => "att-refused-type",
            Refused::Unreadable => "att-refused-unreadable",
            Refused::TooManyPixels => "att-refused-pixels",
        }
    }
}

/// A checked upload with its derived images.
pub struct Processed {
    pub mime: Mime,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub thumb: Option<Vec<u8>>,
    pub preview: Option<Vec<u8>>,
}

fn encode_jpeg(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    rgb.write_with_encoder(enc).ok()?;
    Some(out)
}

/// Checks the bytes and, for images, decodes them (honouring EXIF orientation) and makes
/// the thumbnail and preview. CPU-heavy: call it from `spawn_blocking`.
pub fn process(bytes: &[u8]) -> Result<Processed, Refused> {
    if bytes.is_empty() {
        return Err(Refused::Empty);
    }
    if bytes.len() > MAX_BYTES {
        return Err(Refused::TooLarge);
    }
    let mime = Mime::sniff(bytes).ok_or(Refused::UnknownType)?;
    if !mime.is_image() {
        return Ok(Processed {
            mime,
            width: None,
            height: None,
            thumb: None,
            preview: None,
        });
    }
    let format = match mime {
        Mime::Jpeg => image::ImageFormat::Jpeg,
        _ => image::ImageFormat::Png,
    };
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| match e {
        image::ImageError::Limits(_) => Refused::TooManyPixels,
        _ => Refused::Unreadable,
    })?;
    let orientation = decoder.orientation().map_err(|_| Refused::Unreadable)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| match e {
        image::ImageError::Limits(_) => Refused::TooManyPixels,
        _ => Refused::Unreadable,
    })?;
    img.apply_orientation(orientation);
    let (w, h) = (img.width(), img.height());
    let thumb = encode_jpeg(&img.thumbnail(THUMB_PX, THUMB_PX)).ok_or(Refused::Unreadable)?;
    let preview_img = if w > PREVIEW_PX || h > PREVIEW_PX {
        img.resize(
            PREVIEW_PX,
            PREVIEW_PX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let preview = encode_jpeg(&preview_img).ok_or(Refused::Unreadable)?;
    Ok(Processed {
        mime,
        width: i32::try_from(w).ok(),
        height: i32::try_from(h).ok(),
        thumb: Some(thumb),
        preview: Some(preview),
    })
}

/// Stores the file and its derived images. Returns the content hash.
pub async fn store(files: &Files, bytes: Bytes, p: &Processed) -> anyhow::Result<String> {
    let hash = files.put_original(bytes).await?;
    if let Some(t) = &p.thumb {
        files.put_derived(&hash, Variant::Thumb, t.clone()).await?;
    }
    if let Some(v) = &p.preview {
        files
            .put_derived(&hash, Variant::Preview, v.clone())
            .await?;
    }
    Ok(hash)
}

pub struct NewAttachment<'a> {
    pub patient_id: i64,
    pub visit_id: Option<i64>,
    pub kind: Kind,
    pub taken_at: Option<Date>,
    pub caption: Option<&'a str>,
    pub storage_key: &'a str,
    pub mime: Mime,
    pub size_bytes: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

fn entry(
    actor: &User,
    client: &ClientInfo,
    action: AuditAction,
    patient_id: i64,
    id: i64,
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity("attachment", Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e
}

pub async fn create(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    a: &NewAttachment<'_>,
) -> anyhow::Result<i64> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO attachment (patient_id, visit_id, kind, taken_at, caption, storage_key,
                                   mime, size_bytes, width, height, created_by)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id"#,
        a.patient_id,
        a.visit_id,
        a.kind as Kind,
        a.taken_at,
        a.caption,
        a.storage_key,
        a.mime.as_str(),
        a.size_bytes,
        a.width,
        a.height,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Create, a.patient_id, id),
    )
    .await?;
    Ok(id)
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub id: i64,
    pub patient_id: i64,
    pub visit_id: Option<i64>,
    pub visit_no: Option<i64>,
    pub kind: Kind,
    pub taken_at: Option<Date>,
    pub caption: Option<String>,
    pub storage_key: String,
    pub mime: String,
    pub size_bytes: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub created_at: OffsetDateTime,
    pub archived_at: Option<OffsetDateTime>,
    pub archive_reason: Option<String>,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        Mime::parse(&self.mime).is_some_and(Mime::is_image)
    }
}

/// A patient's attachments, newest first; `visit` narrows to one visit.
pub async fn list(
    conn: &mut PgConnection,
    patient_id: i64,
    visit_id: Option<i64>,
    include_archived: bool,
) -> anyhow::Result<Vec<Attachment>> {
    Ok(sqlx::query_as!(
        Attachment,
        r#"SELECT a.id, a.patient_id, a.visit_id, v.visit_no AS "visit_no?",
                  a.kind AS "kind: Kind", a.taken_at, a.caption, a.storage_key, a.mime,
                  a.size_bytes, a.width, a.height, a.created_at, a.archived_at, a.archive_reason
           FROM attachment a LEFT JOIN visit v ON v.id = a.visit_id
           WHERE a.patient_id = $1
             AND ($2::bigint IS NULL OR a.visit_id = $2)
             AND ($3 OR a.archived_at IS NULL)
           ORDER BY a.created_at DESC, a.id DESC"#,
        patient_id,
        visit_id,
        include_archived
    )
    .fetch_all(conn)
    .await?)
}

pub async fn get(conn: &mut PgConnection, id: i64) -> anyhow::Result<Option<Attachment>> {
    Ok(sqlx::query_as!(
        Attachment,
        r#"SELECT a.id, a.patient_id, a.visit_id, v.visit_no AS "visit_no?",
                  a.kind AS "kind: Kind", a.taken_at, a.caption, a.storage_key, a.mime,
                  a.size_bytes, a.width, a.height, a.created_at, a.archived_at, a.archive_reason
           FROM attachment a LEFT JOIN visit v ON v.id = a.visit_id
           WHERE a.id = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?)
}

/// Records that Admin opened an attachment (viewer or original file).
pub async fn record_view(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    a: &Attachment,
) -> anyhow::Result<()> {
    audit::record(
        conn,
        &entry(actor, client, AuditAction::View, a.patient_id, a.id),
    )
    .await?;
    Ok(())
}

/// Archives (`reason` given) or restores an attachment. False when nothing changed.
pub async fn set_archived(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    id: i64,
    reason: Option<&str>,
) -> anyhow::Result<bool> {
    let patient = match reason {
        Some(r) => {
            sqlx::query_scalar!(
                r#"UPDATE attachment SET archived_at = now(), archived_by = $2, archive_reason = $3
                   WHERE id = $1 AND archived_at IS NULL RETURNING patient_id"#,
                id,
                actor.id,
                r
            )
            .fetch_optional(&mut *conn)
            .await?
        }
        None => sqlx::query_scalar!(
            r#"UPDATE attachment SET archived_at = NULL, archived_by = NULL, archive_reason = NULL
                   WHERE id = $1 AND archived_at IS NOT NULL RETURNING patient_id"#,
            id
        )
        .fetch_optional(&mut *conn)
        .await?,
    };
    let Some(patient_id) = patient else {
        return Ok(false);
    };
    let action = if reason.is_some() {
        AuditAction::Archive
    } else {
        AuditAction::Restore
    };
    let mut e = entry(actor, client, action, patient_id, id);
    if let Some(r) = reason {
        // The reason is typed by Admin about a file, not patient data; keep it short.
        e.reason = Some(r.chars().take(200).collect());
    }
    audit::record(conn, &e).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = DynamicImage::new_rgb8(w, h);
        encode_jpeg(&img).unwrap_or_default()
    }

    #[test]
    fn type_comes_from_content() {
        assert_eq!(Mime::sniff(&jpeg(4, 4)), Some(Mime::Jpeg));
        assert_eq!(Mime::sniff(b"%PDF-1.7\n"), Some(Mime::Pdf));
        assert_eq!(Mime::sniff(b"MZ\x90\x00 this is an exe"), None);
        assert_eq!(process(b"MZ\x90\x00").err(), Some(Refused::UnknownType));
        assert_eq!(process(b"").err(), Some(Refused::Empty));
        // A JPEG header followed by junk does not decode.
        let mut fake = vec![0xFF, 0xD8, 0xFF, 0xE0];
        fake.extend_from_slice(&[0u8; 64]);
        assert_eq!(process(&fake).err(), Some(Refused::Unreadable));
    }

    #[test]
    fn images_get_thumbnail_and_preview() {
        let p = process(&jpeg(2000, 1000)).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((p.width, p.height), (Some(2000), Some(1000)));
        let thumb = image::load_from_memory(&p.thumb.unwrap_or_default()).unwrap_or_default();
        assert_eq!((thumb.width(), thumb.height()), (320, 160));
        let prev = image::load_from_memory(&p.preview.unwrap_or_default()).unwrap_or_default();
        assert_eq!((prev.width(), prev.height()), (1600, 800));
    }
}
