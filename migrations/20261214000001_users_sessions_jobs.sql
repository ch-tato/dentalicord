-- Users, sessions, background jobs and the SATUSEHAT outbox (M1).

CREATE TYPE user_role AS ENUM ('admin', 'assistant');
CREATE TYPE ui_locale AS ENUM ('id', 'en');

CREATE TABLE app_user (
    id                   bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username             text NOT NULL UNIQUE CHECK (username ~ '^[a-z0-9._-]{3,32}$'),
    display_name         text NOT NULL CHECK (length(display_name) BETWEEN 1 AND 100),
    role                 user_role NOT NULL,
    password_hash        text NOT NULL,
    -- Set by an Admin (new user, reset); cleared when the user picks their own.
    must_change_password bool NOT NULL DEFAULT false,
    -- Field-encrypted with the key file (AAD `app_user.totp_secret_enc`).
    totp_secret_enc      bytea,
    totp_enabled         bool NOT NULL DEFAULT false,
    -- Last accepted TOTP time step, so a code cannot be used twice.
    totp_last_step       bigint,
    -- JSON array of Argon2id hashes of unused one-time recovery codes.
    recovery_codes       jsonb CHECK (recovery_codes IS NULL OR jsonb_typeof(recovery_codes) = 'array'),
    locale               ui_locale NOT NULL DEFAULT 'id',
    failed_logins        int NOT NULL DEFAULT 0,
    locked_until         timestamptz,
    is_active            bool NOT NULL DEFAULT true,
    last_login_at        timestamptz,
    created_at           timestamptz NOT NULL DEFAULT now(),
    created_by           bigint REFERENCES app_user (id),
    CHECK (NOT totp_enabled OR totp_secret_enc IS NOT NULL)
);

-- Users are deactivated, never deleted.
GRANT SELECT, INSERT, UPDATE ON app_user TO dentalicord_app;

ALTER TABLE audit_log ADD CONSTRAINT audit_log_user_fk FOREIGN KEY (user_id) REFERENCES app_user (id);
CREATE INDEX audit_log_user_idx ON audit_log (user_id, at) WHERE user_id IS NOT NULL;

CREATE TABLE session (
    -- SHA-256 of the cookie token; the token itself is never stored.
    token_hash   bytea PRIMARY KEY,
    user_id      bigint NOT NULL REFERENCES app_user (id),
    -- False until the second factor is checked (only for users with 2FA enabled).
    mfa_passed   bool NOT NULL,
    csrf_token   text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    user_agent   text,
    ip           text
);
CREATE INDEX session_user_idx ON session (user_id);

GRANT SELECT, INSERT, UPDATE, DELETE ON session TO dentalicord_app;

CREATE TYPE job_status AS ENUM ('pending', 'running', 'done', 'dead');

CREATE TABLE job (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind            text NOT NULL,
    -- Ids only, never patient values.
    payload         jsonb NOT NULL DEFAULT '{}',
    run_at          timestamptz NOT NULL DEFAULT now(),
    attempts        int NOT NULL DEFAULT 0,
    status          job_status NOT NULL DEFAULT 'pending',
    -- A running job whose lease ran out (crashed worker) is claimed again.
    locked_until    timestamptz,
    last_error_kind text,
    -- Scheduled runs use `kind@time` so each occurrence is enqueued once.
    dedupe_key      text UNIQUE,
    created_at      timestamptz NOT NULL DEFAULT now(),
    finished_at     timestamptz
);
CREATE INDEX job_due_idx ON job (run_at) WHERE status IN ('pending', 'running');

GRANT SELECT, INSERT, UPDATE ON job TO dentalicord_app;

CREATE TYPE outbox_event_kind AS ENUM ('patient_upserted', 'visit_finalized', 'visit_amended');

CREATE TABLE outbox_event (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    event           outbox_event_kind NOT NULL,
    entity_id       bigint NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    sent_at         timestamptz,
    attempts        int NOT NULL DEFAULT 0,
    last_error_kind text
);
CREATE INDEX outbox_unsent_idx ON outbox_event (id) WHERE sent_at IS NULL;

-- The event itself is insert-only; the sync worker only updates its delivery state.
GRANT SELECT, INSERT ON outbox_event TO dentalicord_app;
GRANT UPDATE (sent_at, attempts, last_error_kind) ON outbox_event TO dentalicord_app;
