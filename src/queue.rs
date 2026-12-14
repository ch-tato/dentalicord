//! Daily queue (QUE-01–04): numbers start at 1 each practice-local day; statuses
//! waiting → called → in treatment → done, with skipped (absent when called) able to be
//! called again. Starting treatment opens the visit from M3 on.

use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::patients::identity::{Insurance, Pronoun};

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "queue_channel", rename_all = "snake_case")]
pub enum Channel {
    /// Contacted via WhatsApp.
    Online,
    /// Walk-in.
    Offline,
    /// Public self-registration (R2).
    SelfRegistration,
}

impl Channel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "online" => Some(Channel::Online),
            "offline" => Some(Channel::Offline),
            _ => None,
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Channel::Online => "channel-online",
            Channel::Offline => "channel-offline",
            Channel::SelfRegistration => "channel-self-registration",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "queue_status", rename_all = "snake_case")]
pub enum Status {
    Waiting,
    Called,
    InTreatment,
    Done,
    Skipped,
    Cancelled,
}

impl Status {
    pub fn message_id(self) -> &'static str {
        match self {
            Status::Waiting => "queue-status-waiting",
            Status::Called => "queue-status-called",
            Status::InTreatment => "queue-status-in-treatment",
            Status::Done => "queue-status-done",
            Status::Skipped => "queue-status-skipped",
            Status::Cancelled => "queue-status-cancelled",
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            Status::Waiting => "waiting",
            Status::Called => "called",
            Status::InTreatment => "in-treatment",
            Status::Done => "done",
            Status::Skipped => "skipped",
            Status::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Call,
    Skip,
    Start,
    Finish,
    Cancel,
}

impl Action {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "call" => Action::Call,
            "skip" => Action::Skip,
            "start" => Action::Start,
            "finish" => Action::Finish,
            "cancel" => Action::Cancel,
            _ => return None,
        })
    }

    /// `(from, to)`.
    fn transition(self) -> (&'static [Status], Status) {
        match self {
            Action::Call => (&[Status::Waiting, Status::Skipped], Status::Called),
            Action::Skip => (&[Status::Called], Status::Skipped),
            Action::Start => (&[Status::Called], Status::InTreatment),
            Action::Finish => (&[Status::InTreatment], Status::Done),
            Action::Cancel => (
                &[Status::Waiting, Status::Called, Status::Skipped],
                Status::Cancelled,
            ),
        }
    }

    /// Treatment is the dentist's (QUE-04).
    pub fn admin_only(self) -> bool {
        matches!(self, Action::Start | Action::Finish)
    }

    /// Actions offered for an entry in `status`.
    pub fn available(status: Status, is_admin: bool) -> Vec<Action> {
        [
            Action::Call,
            Action::Skip,
            Action::Start,
            Action::Finish,
            Action::Cancel,
        ]
        .into_iter()
        .filter(|a| a.transition().0.contains(&status) && (is_admin || !a.admin_only()))
        .collect()
    }

    pub fn code(self) -> &'static str {
        match self {
            Action::Call => "call",
            Action::Skip => "skip",
            Action::Start => "start",
            Action::Finish => "finish",
            Action::Cancel => "cancel",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Action::Call => "queue-call",
            Action::Skip => "queue-skip",
            Action::Start => "queue-start",
            Action::Finish => "queue-finish",
            Action::Cancel => "queue-cancel",
        }
    }
}

pub struct Entry {
    pub id: i64,
    pub queue_no: i32,
    pub patient_id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub pronoun: Option<Pronoun>,
    pub channel: Channel,
    pub status: Status,
    pub visit_insurance: Insurance,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    Added {
        id: i64,
        queue_no: i32,
    },
    /// Already waiting or being served today.
    AlreadyQueued,
    Archived,
    NotFound,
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
        .entity("queue_entry", Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e
}

/// QUE-01, QUE-03: adds a patient to `date`'s queue with the next number.
pub async fn add(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    date: Date,
    patient_id: i64,
    channel: Channel,
    insurance: Insurance,
) -> anyhow::Result<AddOutcome> {
    let Some(archived) = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "a!" FROM patient WHERE id = $1"#,
        patient_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(AddOutcome::NotFound);
    };
    if archived {
        return Ok(AddOutcome::Archived);
    }
    // One numbering per day: serialise adders on the date.
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(0x0d0e0e, ($1::date - DATE '2000-01-01'))",
        date
    )
    .execute(&mut *conn)
    .await?;
    let open = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM queue_entry WHERE queue_date = $1 AND patient_id = $2
             AND status NOT IN ('done', 'cancelled')) AS "e!""#,
        date,
        patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if open {
        return Ok(AddOutcome::AlreadyQueued);
    }
    let r = sqlx::query!(
        r#"INSERT INTO queue_entry (queue_date, queue_no, patient_id, channel,
                                    visit_insurance_status, arrived_at, created_by)
           VALUES ($1, (SELECT COALESCE(max(queue_no), 0) + 1 FROM queue_entry WHERE queue_date = $1),
                   $2, $3, $4, CASE WHEN $3 = 'offline'::queue_channel THEN now() END, $5)
           RETURNING id, queue_no"#,
        date,
        patient_id,
        channel as Channel,
        insurance as Insurance,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Create, patient_id, r.id),
    )
    .await?;
    Ok(AddOutcome::Added {
        id: r.id,
        queue_no: r.queue_no,
    })
}

pub async fn list(conn: &mut PgConnection, date: Date) -> anyhow::Result<Vec<Entry>> {
    Ok(sqlx::query!(
        r#"SELECT q.id, q.queue_no, q.patient_id, p.patient_no, v.full_name,
                  v.pronoun AS "pronoun: Pronoun", q.channel AS "channel: Channel",
                  q.status AS "status: Status", q.visit_insurance_status AS "ins: Insurance",
                  q.created_at
           FROM queue_entry q
           JOIN patient p ON p.id = q.patient_id
           JOIN patient_version v ON v.id = p.current_version_id
           WHERE q.queue_date = $1 ORDER BY q.queue_no"#,
        date
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| Entry {
        id: r.id,
        queue_no: r.queue_no,
        patient_id: r.patient_id,
        patient_no: r.patient_no,
        full_name: r.full_name,
        pronoun: r.pronoun,
        channel: r.channel,
        status: r.status,
        visit_insurance: r.ins,
        created_at: r.created_at,
    })
    .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActOutcome {
    Done(Status),
    /// Not allowed from the entry's current status (or a newer click won).
    WrongStatus,
    Forbidden,
    NotFound,
}

/// QUE-02/QUE-04: moves an entry along its status flow.
pub async fn act(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    entry_id: i64,
    action: Action,
) -> anyhow::Result<ActOutcome> {
    if action.admin_only() && !actor.is_admin() {
        return Ok(ActOutcome::Forbidden);
    }
    let (from, to) = action.transition();
    let r = sqlx::query!(
        r#"UPDATE queue_entry SET status = $2,
               called_at = CASE WHEN $2 = 'called'::queue_status THEN now() ELSE called_at END,
               arrived_at = CASE WHEN $2 = 'called'::queue_status THEN COALESCE(arrived_at, now())
                                 ELSE arrived_at END,
               started_at = CASE WHEN $2 = 'in_treatment'::queue_status THEN now() ELSE started_at END,
               finished_at = CASE WHEN $2 IN ('done'::queue_status, 'cancelled'::queue_status)
                                  THEN now() ELSE finished_at END
           WHERE id = $1 AND status = ANY($3)
           RETURNING patient_id"#,
        entry_id,
        to as Status,
        from as &[Status]
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(r) = r else {
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT FROM queue_entry WHERE id = $1) AS "e!""#,
            entry_id
        )
        .fetch_one(&mut *conn)
        .await?;
        return Ok(if exists {
            ActOutcome::WrongStatus
        } else {
            ActOutcome::NotFound
        });
    };
    let mut e = entry(actor, client, AuditAction::Update, r.patient_id, entry_id);
    e.changed_fields = Some(vec!["status".to_owned()]);
    audit::record(conn, &e).await?;
    Ok(ActOutcome::Done(to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_actions() {
        assert_eq!(
            Action::available(Status::Waiting, false),
            vec![Action::Call, Action::Cancel]
        );
        assert_eq!(
            Action::available(Status::Called, true),
            vec![Action::Skip, Action::Start, Action::Cancel]
        );
        assert_eq!(
            Action::available(Status::Called, false),
            vec![Action::Skip, Action::Cancel]
        );
        assert_eq!(
            Action::available(Status::Skipped, false),
            vec![Action::Call, Action::Cancel]
        );
        assert!(Action::available(Status::Done, true).is_empty());
    }
}
