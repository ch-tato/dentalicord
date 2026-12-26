//! M1 acceptance criteria 1–4, 6 and 7 through the HTTP router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Client, TestDb, add_user, state};
use dentalicord::auth::{Role, totp, users};
use dentalicord::web::{Access, AppState, routes};

const PW: &str = "kopi susu di teras";
const PW2: &str = "teh manis di dapur";

async fn code(st: &AppState, user_id: i64, offset: u64) -> String {
    let secret = users::totp_secret(&st.db, &st.keys, user_id)
        .await
        .unwrap()
        .unwrap();
    totp::current_code(&secret, users::unix_now() + offset).unwrap()
}

async fn audit_reasons(db: &TestDb, action: &str) -> Vec<(Option<i64>, Option<String>)> {
    sqlx::query_as("SELECT user_id, reason FROM audit_log WHERE action::text = $1 ORDER BY id")
        .bind(action)
        .fetch_all(&db.app)
        .await
        .unwrap()
}

/// Criterion 1: Admin without 2FA must enrol before any page; then 2FA is asked at login.
#[tokio::test]
async fn admin_must_enrol_2fa_and_then_use_it() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    let admin = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let mut c = Client::new(st.clone());

    assert!(c.login("drg.ayu", PW).await.redirects_to("/"));
    for path in ["/", "/account", "/users", "/users/new", "/account/password"] {
        assert!(
            c.get(path).await.redirects_to("/account/2fa"),
            "{path} reachable before enrolment"
        );
    }
    // A POST to a normal route is also turned away.
    assert!(
        c.post("/account/locale", &[("locale", "en")])
            .await
            .redirects_to("/account/2fa")
    );
    let setup = c.get("/account/2fa").await;
    assert_eq!(setup.status, StatusCode::OK);
    assert!(setup.body.contains("data:image/png;base64,"));
    // Reloading keeps the same secret, so a code already scanned still works.
    let s1 = users::totp_secret(&st.db, &st.keys, admin).await.unwrap();
    c.get("/account/2fa").await;
    assert_eq!(
        s1,
        users::totp_secret(&st.db, &st.keys, admin).await.unwrap()
    );

    let wrong = c.post("/account/2fa", &[("code", "000000")]).await;
    assert!(wrong.body.contains(r#"class="error""#));
    let ok = c
        .post("/account/2fa", &[("code", &code(&st, admin, 0).await)])
        .await;
    assert_eq!(ok.status, StatusCode::OK);
    let codes: Vec<String> = ok
        .body
        .match_indices("<li><code>")
        .map(|(i, _)| ok.body[i + 10..i + 21].to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    assert_eq!(c.get("/").await.status, StatusCode::OK);
    assert_eq!(c.get("/users").await.status, StatusCode::OK);

    // Next login: password, then the second factor before anything else.
    c.post("/logout", &[]).await;
    assert!(c.login("drg.ayu", PW).await.redirects_to("/login/2fa"));
    assert!(c.get("/").await.redirects_to("/login/2fa"));
    let bad = c.post("/login/2fa", &[("code", "123456")]).await;
    assert!(bad.body.contains(r#"class="error""#));
    assert!(
        c.post("/login/2fa", &[("code", &code(&st, admin, 30).await)])
            .await
            .redirects_to("/")
    );
    assert_eq!(c.get("/").await.status, StatusCode::OK);

    // A recovery code works once.
    c.post("/logout", &[]).await;
    c.login("drg.ayu", PW).await;
    assert!(
        c.post("/login/2fa", &[("code", &codes[0].to_uppercase())])
            .await
            .redirects_to("/")
    );
    c.post("/logout", &[]).await;
    c.login("drg.ayu", PW).await;
    let reused = c.post("/login/2fa", &[("code", &codes[0])]).await;
    assert_eq!(reused.status, StatusCode::OK);
    assert!(reused.body.contains(r#"class="error""#));

    let logins = audit_reasons(&db, "login").await;
    assert_eq!(logins.len(), 3, "{logins:?}");
    assert_eq!(logins[2].1.as_deref(), Some("recovery_code"));
    db.drop().await;
}

/// Criterion 1: an Assistant logs in without 2FA.
#[tokio::test]
async fn assistant_logs_in_without_2fa() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    assert!(c.login("Sari ", PW).await.redirects_to("/"));
    let home = c.get("/").await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.contains("Test sari"));
    db.drop().await;
}

/// Criterion 2: 5 wrong passwords lock the account for 15 minutes; the right password is
/// refused during the lock; everything is audited.
#[tokio::test]
async fn five_failures_lock_the_account() {
    let db = TestDb::migrated().await;
    let id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    for i in 1..=5 {
        let r = c.login("sari", "wrong password!!").await;
        assert_eq!(r.status, StatusCode::OK);
        let locked_msg = r.body.contains("dikunci");
        assert_eq!(locked_msg, i == 5, "attempt {i}");
    }
    let r = c.login("sari", PW).await;
    assert!(
        r.body.contains("dikunci"),
        "right password accepted while locked"
    );
    assert!(!c.has_cookie("dc_session"));

    let failed = audit_reasons(&db, "login_failed").await;
    let reasons: Vec<&str> = failed.iter().map(|(_, r)| r.as_deref().unwrap()).collect();
    assert_eq!(
        reasons,
        [
            "wrong_password",
            "wrong_password",
            "wrong_password",
            "wrong_password",
            "wrong_password,locked",
            "locked"
        ]
    );
    assert!(failed.iter().all(|(u, _)| *u == Some(id)));
    let until: time::OffsetDateTime =
        sqlx::query_scalar("SELECT locked_until FROM app_user WHERE id = $1")
            .bind(id)
            .fetch_one(&db.app)
            .await
            .unwrap();
    let left = until - time::OffsetDateTime::now_utc();
    assert!(left > time::Duration::minutes(14) && left <= time::Duration::minutes(15));

    // After the 15 minutes the right password works again.
    sqlx::query("UPDATE app_user SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&db.app)
        .await
        .unwrap();
    assert!(c.login("sari", PW).await.redirects_to("/"));

    // Unknown usernames are audited without a user and without the typed name.
    c.post("/logout", &[]).await;
    c.login("nobody", PW).await;
    let failed = audit_reasons(&db, "login_failed").await;
    assert_eq!(failed.last().unwrap(), &(None, Some("unknown_user".into())));
    db.drop().await;
}

/// D-036 + the shared-lockout decision: wrong 2FA codes count toward the same lock.
#[tokio::test]
async fn wrong_2fa_codes_lock_the_account() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    let id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    c.get("/account/2fa").await;
    c.post("/account/2fa", &[("code", &code(&st, id, 0).await)])
        .await;
    c.post("/logout", &[]).await;

    c.login("sari", "wrong password!!").await; // 1
    assert!(c.login("sari", PW).await.redirects_to("/login/2fa"));
    for _ in 0..3 {
        c.post("/login/2fa", &[("code", "000000")]).await; // 2, 3, 4
    }
    let r = c.post("/login/2fa", &[("code", "000000")]).await; // 5
    assert!(r.redirects_to("/login?locked=1"));
    assert!(
        !c.has_cookie("dc_session"),
        "pending session survives the lock"
    );
    assert!(c.login("sari", PW).await.body.contains("dikunci"));
    db.drop().await;
}

/// Criterion 3: idle 15 minutes or older than 12 hours: rejected.
#[tokio::test]
async fn idle_and_absolute_session_limits() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    let age = |sql: &'static str| {
        let pool = db.app.clone();
        async move { sqlx::query(sql).execute(&pool).await.unwrap() }
    };

    c.login("sari", PW).await;
    age("UPDATE session SET last_seen_at = now() - interval '14 minutes'").await;
    assert_eq!(
        c.get("/").await.status,
        StatusCode::OK,
        "14 min idle is fine"
    );
    age("UPDATE session SET last_seen_at = now() - interval '15 minutes 1 second'").await;
    assert!(c.get("/").await.redirects_to("/login"));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM session")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(left, 0, "expired session not deleted");

    // Active all along, but started more than 12 hours ago.
    c.login("sari", PW).await;
    age("UPDATE session SET created_at = now() - interval '12 hours', expires_at = now() - interval '1 second'").await;
    assert!(c.get("/").await.redirects_to("/login"));

    // The expiry is set to exactly 12 hours at login.
    c.login("sari", PW).await;
    let span: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::float8 FROM session",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert_eq!(span, 12.0 * 3600.0);
    db.drop().await;
}

/// Criterion 4: Assistant gets 403 on every Admin-only route; every non-public route
/// needs a session.
#[tokio::test]
async fn assistant_is_refused_every_admin_route() {
    let db = TestDb::migrated().await;
    let admin = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let all = routes();
    let admin_routes: Vec<_> = all.iter().filter(|r| r.access == Access::Admin).collect();
    assert!(admin_routes.len() >= 6, "route table lost its Admin routes");

    let mut anon = Client::new(state(&db));
    let mut c = Client::new(state(&db));
    c.login("sari", PW).await;
    c.get("/account").await; // picks up the session's CSRF token
    for r in &all {
        let path = r.path.replace("{id}", &admin.to_string());
        let method = r.method.as_str();
        let form = (r.method == Method::POST).then(String::new);
        if r.access == Access::Admin {
            let res = if r.method == Method::POST {
                c.post(&path, &[]).await
            } else {
                c.request(method, &path, None).await
            };
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{method} {path}");
        }
        if r.access != Access::Public {
            let res = anon.request(method, &path, form).await;
            assert!(
                res.redirects_to("/login"),
                "{method} {path} without session"
            );
        }
    }
    db.drop().await;
}

/// Criterion 6: logins, failed logins and logouts are audited and chained.
#[tokio::test]
async fn login_events_are_audited_and_chained() {
    let db = TestDb::migrated().await;
    let id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    c.login("sari", "wrong password!!").await;
    c.login("sari", PW).await;
    c.post("/logout", &[]).await;
    assert!(c.get("/").await.redirects_to("/login"));

    let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT action::text, user_id FROM audit_log WHERE action IN ('login', 'login_failed', 'logout') ORDER BY id",
    )
    .fetch_all(&db.app)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            ("login_failed".into(), Some(id)),
            ("login".into(), Some(id)),
            ("logout".into(), Some(id))
        ]
    );
    let mut conn = db.app.acquire().await.unwrap();
    let n = dentalicord::audit::verify(&mut conn)
        .await
        .unwrap()
        .unwrap();
    assert!(n >= 4); // + the user's `create`
    sqlx::raw_sql(
        "ALTER TABLE audit_log DISABLE TRIGGER audit_log_no_update_delete;
         UPDATE audit_log SET reason = 'edited' WHERE action = 'login';",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    assert!(
        dentalicord::audit::verify(&mut conn)
            .await
            .unwrap()
            .is_err()
    );
    drop(conn);
    db.drop().await;
}

/// Criterion 7: short or common passwords are refused everywhere a password is set.
#[tokio::test]
async fn short_and_common_passwords_are_refused() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    c.login("sari", PW).await;
    c.get("/account/password").await;
    for (bad, msg) in [
        ("elevenchars", "minimal 12 karakter"),
        ("unbelievable", "terlalu umum"),
    ] {
        let r = c
            .post(
                "/account/password",
                &[("current", PW), ("new", bad), ("confirm", bad)],
            )
            .await;
        assert!(r.body.contains(msg), "{bad}");
    }
    assert!(
        c.post(
            "/account/password",
            &[("current", PW), ("new", PW2), ("confirm", PW2)]
        )
        .await
        .redirects_to("/account?saved=1")
    );
    c.post("/logout", &[]).await;
    assert!(c.login("sari", PW).await.body.contains("salah"));
    assert!(c.login("sari", PW2).await.redirects_to("/"));

    // The same rule when an Admin creates a user.
    let mut conn = db.app.acquire().await.unwrap();
    let r = users::create(
        &mut conn,
        None,
        &Default::default(),
        &users::NewUser {
            username: "budi",
            display_name: "Budi",
            role: Role::Assistant,
            password: "short",
            must_change_password: true,
        },
    )
    .await
    .unwrap();
    assert!(r.is_err());
    drop(conn);
    db.drop().await;
}

/// AUTH-04: Admin creates an Assistant, who must change the temporary password; Admin
/// resets it and deactivates the account, which ends the Assistant's session.
#[tokio::test]
async fn admin_manages_assistants() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    let admin = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let mut a = Client::new(st.clone());
    a.login("drg.ayu", PW).await;
    a.get("/account/2fa").await;
    a.post("/account/2fa", &[("code", &code(&st, admin, 0).await)])
        .await;

    a.get("/users/new").await;
    let taken = a
        .post(
            "/users",
            &[
                ("username", "drg.ayu"),
                ("display_name", "X"),
                ("role", "assistant"),
                ("password", PW),
            ],
        )
        .await;
    assert!(taken.body.contains("sudah dipakai"));
    assert!(
        a.post(
            "/users",
            &[
                ("username", "Budi"),
                ("display_name", "Budi Santoso"),
                ("role", "assistant"),
                ("password", PW),
            ],
        )
        .await
        .redirects_to("/users")
    );
    let budi: i64 = sqlx::query_scalar("SELECT id FROM app_user WHERE username = 'budi'")
        .fetch_one(&db.app)
        .await
        .unwrap();

    let mut b = Client::new(st.clone());
    assert!(b.login("budi", PW).await.redirects_to("/"));
    assert!(b.get("/").await.redirects_to("/account/password"));
    let page = b.get("/account/password").await;
    assert!(page.body.contains("dibuat oleh Admin"));
    let same = b
        .post(
            "/account/password",
            &[("current", PW), ("new", PW), ("confirm", PW)],
        )
        .await;
    assert!(same.body.contains("harus berbeda"));
    b.post(
        "/account/password",
        &[("current", PW), ("new", PW2), ("confirm", PW2)],
    )
    .await;
    assert_eq!(b.get("/").await.status, StatusCode::OK);

    // Reset: Budi's session ends and the temporary password must be changed again.
    a.get(&format!("/users/{budi}/password")).await;
    assert!(
        a.post(
            &format!("/users/{budi}/password"),
            &[("password", "sementara sekali")]
        )
        .await
        .redirects_to("/users")
    );
    assert!(b.get("/").await.redirects_to("/login"));
    b.login("budi", "sementara sekali").await;
    assert!(b.get("/").await.redirects_to("/account/password"));

    // Admin passwords are not reset from the web; an Admin cannot deactivate themselves.
    a.get("/users").await;
    let r = a
        .post(&format!("/users/{admin}/password"), &[("password", PW2)])
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = a
        .post(&format!("/users/{admin}/active"), &[("active", "false")])
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Deactivation ends the session and blocks login.
    assert!(
        a.post(&format!("/users/{budi}/active"), &[("active", "false")])
            .await
            .redirects_to("/users")
    );
    assert!(b.get("/").await.redirects_to("/login"));
    assert!(
        b.login("budi", "sementara sekali")
            .await
            .body
            .contains("salah")
    );
    a.post(&format!("/users/{budi}/active"), &[("active", "true")])
        .await;
    assert!(b.login("budi", "sementara sekali").await.redirects_to("/"));
    db.drop().await;
}

/// CSRF: unsafe requests without the token are refused, with and without a session.
#[tokio::test]
async fn forms_need_their_csrf_token() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    // Login form without the double-submit cookie.
    let r = c
        .request(
            "POST",
            "/login",
            Some(format!("username=sari&password={PW}")),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    c.login("sari", PW).await;
    let r = c
        .request("POST", "/account/locale", Some("locale=en".into()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    c.csrf = Some("forged".into());
    assert_eq!(
        c.post("/account/locale", &[("locale", "en")]).await.status,
        StatusCode::FORBIDDEN
    );
    db.drop().await;
}

/// `ops create-admin` and `ops reset-2fa`.
#[tokio::test]
async fn ops_create_admin_and_reset_2fa() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    let url = db.owner_url();
    let id = dentalicord::ops::create_admin(&url, "drg.ayu", "drg. Ayu", PW)
        .await
        .unwrap();
    assert!(
        dentalicord::ops::create_admin(&url, "drg.ayu", "again", PW)
            .await
            .is_err()
    );
    assert!(
        dentalicord::ops::create_admin(&url, "drg.two", "x", "short")
            .await
            .is_err()
    );
    let mut c = Client::new(st.clone());
    c.login("drg.ayu", PW).await;
    c.get("/account/2fa").await;
    c.post("/account/2fa", &[("code", &code(&st, id, 0).await)])
        .await;
    assert_eq!(c.get("/").await.status, StatusCode::OK);

    dentalicord::ops::reset_2fa(&url, "drg.ayu").await.unwrap();
    assert!(
        c.get("/").await.redirects_to("/login"),
        "session survived reset"
    );
    assert!(c.login("drg.ayu", PW).await.redirects_to("/"));
    assert!(c.get("/").await.redirects_to("/account/2fa"));
    assert!(dentalicord::ops::reset_2fa(&url, "nobody").await.is_err());
    let reasons = audit_reasons(&db, "update").await;
    assert!(
        reasons
            .iter()
            .any(|(_, r)| r.as_deref() == Some("ops reset-2fa"))
    );
    db.drop().await;
}

/// `dev totp` prints codes that work for enrolment and for a login right after it.
#[cfg(debug_assertions)]
#[tokio::test]
async fn dev_totp_code_signs_in() {
    use dentalicord::dev::totp::code as dev_code;
    let db = TestDb::migrated().await;
    let st = state(&db);
    add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    assert!(dev_code(&st.db, &st.keys, "nobody").await.is_err());
    // No secret before the setup page was opened.
    assert!(dev_code(&st.db, &st.keys, "drg.ayu").await.is_err());

    let mut c = Client::new(st.clone());
    c.login("drg.ayu", PW).await;
    c.get("/account/2fa").await;
    let first = dev_code(&st.db, &st.keys, "DRG.ayu").await.unwrap();
    c.post("/account/2fa", &[("code", &first)]).await;
    assert_eq!(c.get("/").await.status, StatusCode::OK);

    // The first code is used up; the command gives another that works at once.
    let mut c = Client::new(st.clone());
    assert!(c.login("drg.ayu", PW).await.redirects_to("/login/2fa"));
    let second = dev_code(&st.db, &st.keys, "drg.ayu").await.unwrap();
    assert_ne!(first, second);
    assert!(
        c.post("/login/2fa", &[("code", &second)])
            .await
            .redirects_to("/")
    );
    assert_eq!(c.get("/").await.status, StatusCode::OK);
    db.drop().await;
}

fn shown_codes(body: &str) -> Vec<String> {
    body.match_indices("<li><code>")
        .map(|(i, _)| body[i + 10..i + 21].to_owned())
        .collect()
}

/// D-098: a current authenticator code replaces every recovery code; the old set stops
/// working, the code cannot be reused, and the account page shows how many are left.
#[tokio::test]
async fn recovery_codes_can_be_replaced() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    let admin = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let mut c = Client::new(st.clone());
    c.login("drg.ayu", PW).await;
    c.get("/account/2fa").await;
    let enrol_code = code(&st, admin, 0).await;
    let old = shown_codes(&c.post("/account/2fa", &[("code", &enrol_code)]).await.body);
    assert_eq!(old.len(), 10);

    let page = c.get("/account").await;
    assert!(page.body.contains("Tersisa 10 dari 10 kode pemulihan."));
    assert!(page.body.contains(r#"action="/account/recovery-codes""#));

    // Wrong code, the code already used at enrolment, and a recovery code are refused.
    for bad in ["000000", enrol_code.as_str(), old[1].as_str()] {
        let r = c.post("/account/recovery-codes", &[("code", bad)]).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(r.body.contains(r#"class="error""#), "{bad} accepted");
        assert!(shown_codes(&r.body).is_empty());
    }
    let unchanged: Option<i32> =
        sqlx::query_scalar("SELECT jsonb_array_length(recovery_codes) FROM app_user WHERE id = $1")
            .bind(admin)
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(unchanged, Some(10));

    // The next code makes a new set, shown once, with a way back to the account page.
    let ok = c
        .post(
            "/account/recovery-codes",
            &[("code", &code(&st, admin, 30).await)],
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK);
    let new = shown_codes(&ok.body);
    assert_eq!(new.len(), 10);
    assert!(new.iter().all(|n| !old.contains(n)));
    assert!(ok.body.contains(r#"href="/account""#));
    let regen: Vec<_> = audit_reasons(&db, "update")
        .await
        .into_iter()
        .filter(|(_, r)| r.as_deref() == Some("recovery_codes_regenerated"))
        .collect();
    assert_eq!(
        regen,
        vec![(Some(admin), Some("recovery_codes_regenerated".into()))]
    );

    // Old codes no longer log in; new ones do.
    c.post("/logout", &[]).await;
    c.login("drg.ayu", PW).await;
    let stale = c.post("/login/2fa", &[("code", &old[0])]).await;
    assert!(stale.body.contains(r#"class="error""#));
    assert!(
        c.post("/login/2fa", &[("code", &new[0])])
            .await
            .redirects_to("/")
    );
    assert!(
        c.get("/account")
            .await
            .body
            .contains("Tersisa 9 dari 10 kode pemulihan.")
    );

    // Three or fewer left: the page suggests making new ones.
    sqlx::query(
        "UPDATE app_user SET recovery_codes = jsonb_path_query_array(recovery_codes, '$[0 to 2]')
         WHERE id = $1",
    )
    .bind(admin)
    .execute(&db.owner)
    .await
    .unwrap();
    let low = c.get("/account").await;
    assert!(
        low.body
            .contains(r#"<p class="notice">Tersisa 3 dari 10 kode pemulihan."#)
    );
    db.drop().await;
}

/// D-098: without 2FA there are no recovery codes to replace.
#[tokio::test]
async fn recovery_codes_need_2fa() {
    let db = TestDb::migrated().await;
    let st = state(&db);
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(st);
    c.login("sari", PW).await;
    let page = c.get("/account").await;
    assert!(!page.body.contains("/account/recovery-codes"));
    let r = c
        .post("/account/recovery-codes", &[("code", "123456")])
        .await;
    assert!(r.body.contains(r#"class="error""#));
    assert!(shown_codes(&r.body).is_empty());
    db.drop().await;
}

/// The language switch in the account menu returns to the page it was made from, and
/// only to a local path.
#[tokio::test]
async fn language_switch_returns_to_the_page() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(state(&db));
    c.login("sari", PW).await;
    c.get("/").await;
    let r = c
        .post(
            "/account/locale",
            &[("locale", "en"), ("back", "/patients")],
        )
        .await;
    assert!(r.redirects_to("/patients"));
    for evil in ["//evil.example", "https://evil.example", "/\\evil.example"] {
        let r = c
            .post("/account/locale", &[("locale", "id"), ("back", evil)])
            .await;
        assert!(r.redirects_to("/account?saved=1"), "{evil}");
    }
    db.drop().await;
}
