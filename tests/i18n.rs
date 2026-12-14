//! M1 criterion 5: every UI string is translated, no id is missing or unused, templates
//! hold no literal text, and switching language changes every visible string.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use axum::http::StatusCode;
use common::{Client, TestDb, add_user, state};
use dentalicord::auth::Role;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// `id = value` lines of a locale file (all messages are single-line).
fn messages(locale: &str) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(format!("{ROOT}/locales/{locale}/main.ftl")).unwrap();
    text.lines()
        .filter(|l| l.starts_with(|c: char| c.is_ascii_lowercase()))
        .map(|l| {
            let (k, v) = l
                .split_once(" = ")
                .unwrap_or_else(|| panic!("bad line: {l}"));
            (k.trim().to_owned(), v.trim().to_owned())
        })
        .collect()
}

fn files(dir: &str, ext: &str) -> Vec<(String, String)> {
    fn walk(p: &Path, ext: &str, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, ext, out);
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push((
                    p.display().to_string(),
                    std::fs::read_to_string(&p).unwrap(),
                ));
            }
        }
    }
    let mut out = vec![];
    walk(&Path::new(ROOT).join(dir), ext, &mut out);
    out
}

/// Contents of every double-quoted string in `text` (good enough for our sources).
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.split('"').skip(1).step_by(2)
}

#[test]
fn both_locales_have_the_same_ids_and_none_is_missing_or_unused() {
    let id = messages("id");
    let en = messages("en");
    let id_keys: BTreeSet<_> = id.keys().collect();
    let en_keys: BTreeSet<_> = en.keys().collect();
    assert_eq!(id_keys, en_keys, "locales differ");
    for (k, v) in id.iter().chain(en.iter()) {
        assert!(!v.is_empty(), "{k} is empty");
    }

    // Ids used in templates: arguments of t(...) / t1(...).
    let mut used = BTreeSet::new();
    for (path, text) in files("templates", "html") {
        for call in ["t(\"", "t1(\""] {
            for (i, _) in text.match_indices(call) {
                let rest = &text[i + call.len()..];
                let id = &rest[..rest.find('"').unwrap()];
                assert!(
                    id_keys.contains(&id.to_owned()),
                    "{path}: missing message {id:?}"
                );
                used.insert(id.to_owned());
            }
        }
    }
    // Ids used in Rust code: string literals shaped like an id with a known prefix.
    let prefixes: BTreeSet<&str> = id
        .keys()
        .filter_map(|k| k.split_once('-').map(|(p, _)| p))
        .collect();
    for (path, text) in files("src", "rs") {
        for s in quoted(&text) {
            let looks_like_id = s.split_once('-').is_some_and(|(p, _)| prefixes.contains(p))
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if looks_like_id {
                assert!(
                    id_keys.contains(&s.to_owned()),
                    "{path}: missing message {s:?}"
                );
                used.insert(s.to_owned());
            }
        }
    }
    let unused: Vec<_> = id.keys().filter(|k| !used.contains(*k)).collect();
    assert!(unused.is_empty(), "unused messages: {unused:?}");
}

/// Removes `start…end` spans.
fn strip(text: &str, start: &str, end: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(start) {
        out.push_str(&rest[..i]);
        rest = rest[i..]
            .find(end)
            .map_or("", |j| &rest[i + j + end.len()..]);
    }
    out.push_str(rest);
    out
}

#[test]
fn templates_contain_no_literal_text() {
    for (path, text) in files("templates", "html") {
        let mut t = strip(&text, "{{", "}}");
        t = strip(&t, "{%", "%}");
        t = strip(&t, "{#", "#}");
        // Attributes that are shown to people must come from the translations too.
        for attr in ["alt=\"", "title=\"", "aria-label=\"", "placeholder=\""] {
            for (i, _) in t.match_indices(attr) {
                let v = &t[i + attr.len()..];
                let v = &v[..v.find('"').unwrap()];
                assert!(v.trim().is_empty(), "{path}: literal {attr}{v}\"");
            }
        }
        let visible = strip(&t, "<", ">");
        let letters: String = visible.chars().filter(|c| c.is_alphabetic()).collect();
        assert!(
            letters.is_empty(),
            "{path}: literal text {:?}",
            visible.split_whitespace().collect::<Vec<_>>()
        );
    }
}

/// Visible text of a page: text nodes plus alt/aria-label values, entities decoded enough
/// for comparison.
fn visible_text(html: &str) -> Vec<String> {
    let mut out: Vec<String> = strip(&strip(html, "<script", "</script>"), "<", ">")
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    for attr in ["alt=\"", "aria-label=\""] {
        for (i, _) in html.match_indices(attr) {
            let v = &html[i + attr.len()..];
            out.push(v[..v.find('"').unwrap()].to_owned());
        }
    }
    out.into_iter()
        .map(|s| {
            s.replace("&#39;", "'")
                .replace("&quot;", "\"")
                .replace("&amp;", "&")
        })
        .collect()
}

/// Every Indonesian string on the page is gone after switching to English, and back.
fn assert_fully_translated(page: &str, id_html: &str, en_html: &str) {
    let id = messages("id");
    let en = messages("en");
    let id_only: Vec<&String> = id
        .iter()
        .filter(|(k, v)| en[*k] != **v && !v.contains('{'))
        .map(|(_, v)| v)
        .collect();
    let en_only: Vec<&String> = en
        .iter()
        .filter(|(k, v)| id[*k] != **v && !v.contains('{'))
        .map(|(_, v)| v)
        .collect();
    let id_text = visible_text(id_html);
    let en_text = visible_text(en_html);
    assert!(
        id_text.iter().any(|t| id_only.contains(&t)),
        "{page}: no Indonesian text found"
    );
    for t in &en_text {
        assert!(
            !id_only.contains(&t),
            "{page}: Indonesian {t:?} on the English page"
        );
    }
    for t in &id_text {
        assert!(
            !en_only.contains(&t),
            "{page}: English {t:?} on the Indonesian page"
        );
    }
    // Same number of text pieces: nothing appears in only one language.
    assert_eq!(
        id_text.len(),
        en_text.len(),
        "{page}: {id_text:?} vs {en_text:?}"
    );
}

#[tokio::test]
async fn switching_language_changes_every_visible_string() {
    let db = TestDb::migrated().await;
    add_user(&db, "sari", Role::Assistant, "kopi susu di teras", false).await;
    add_user(&db, "budi", Role::Assistant, "kopi susu di teras", false).await;
    let mut c = Client::new(state(&db));
    c.login("sari", "kopi susu di teras").await;
    let pages = [
        "/",
        "/account",
        "/account/password",
        "/account/2fa",
        "/nope",
    ];
    let mut id_pages = vec![];
    for p in pages {
        id_pages.push(c.get(p).await.body);
    }
    assert!(id_pages[0].contains(r#"<html lang="id">"#));

    c.get("/account").await;
    let r = c.post("/account/locale", &[("locale", "en")]).await;
    assert!(r.redirects_to("/account?saved=1"));
    for (p, id_html) in pages.iter().zip(&id_pages) {
        let en_html = c.get(p).await.body;
        if *p == "/nope" {
            // Unknown URLs get the bilingual error page (no session lookup there).
            assert!(
                en_html.contains("Page not found.") && en_html.contains("Halaman tidak ditemukan.")
            );
            continue;
        }
        assert!(en_html.contains(r#"<html lang="en">"#), "{p}");
        assert_fully_translated(p, id_html, &en_html);
    }
    db.drop().await;
}

#[tokio::test]
async fn login_page_follows_accept_language() {
    let db = TestDb::migrated().await;
    let app = dentalicord::web::router(state(&db));
    let get = |lang: &'static str| {
        let app = app.clone();
        async move {
            use tower::ServiceExt;
            let res = app
                .oneshot(
                    axum::http::Request::get("/login")
                        .header("accept-language", lang)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let b = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            String::from_utf8(b.to_vec()).unwrap()
        }
    };
    let en = get("en-US,en;q=0.9").await;
    let id = get("id-ID,id;q=0.9,en;q=0.5").await;
    let other = get("fr").await;
    assert!(en.contains("Log in") && en.contains(r#"lang="en""#));
    assert!(id.contains("Masuk") && id.contains(r#"lang="id""#));
    assert!(other.contains(r#"lang="id""#), "default is Indonesian");
    assert_fully_translated("/login", &id, &en);
    db.drop().await;
}
