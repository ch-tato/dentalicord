//! Transactional outbox for SATUSEHAT (D-054): the event is written in the same
//! transaction as the change it describes. Rows hold ids only; the sync client (M16)
//! reads them and sends the FHIR resources.

use sqlx::PgConnection;

/// Mirrors the `outbox_event_kind` enum in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "outbox_event_kind", rename_all = "snake_case")]
pub enum OutboxEvent {
    PatientUpserted,
    VisitFinalized,
    VisitAmended,
}

/// Records an event in the caller's transaction. Returns the event id.
pub async fn record(
    conn: &mut PgConnection,
    event: OutboxEvent,
    entity_id: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO outbox_event (event, entity_id) VALUES ($1, $2) RETURNING id",
        event as OutboxEvent,
        entity_id
    )
    .fetch_one(conn)
    .await
}
