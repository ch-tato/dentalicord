//! Global search pages (M5c, D-099): the box in the sidebar with live suggestions, and
//! `/search` with results grouped by source, a filter per source and paging.
//!
//! Queries travel in a `POST` body like the patient search, so an identifier typed into
//! the box (NIK, phone) never lands in a URL, the browser history or a proxy log.

use askama::Template;
use axum::extract::State;
use axum::response::IntoResponse;
use serde::Deserialize;

use super::guard::Ctx;
use super::{AppState, Layout, Result, render};
use crate::search::{self, Found, Group, Item, Query, Window};

/// Lines per group on the overview.
const OVERVIEW: usize = 5;
/// Lines per page when one group is chosen.
const PER_PAGE: usize = 20;
/// Lines per group in the live suggestions.
const SUGGEST: usize = 3;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SearchForm {
    q: String,
    /// `all` or a group code.
    scope: String,
    /// 1-based, for a single group.
    page: String,
}

pub struct GroupView {
    pub code: &'static str,
    pub label_id: &'static str,
    pub items: Vec<Item>,
    pub more: bool,
}

pub struct Chip {
    pub code: &'static str,
    pub label_id: &'static str,
    pub current: bool,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    l: Layout,
    q: String,
    /// Below the minimum length (or empty): show the hint, search nothing.
    too_short: bool,
    /// `None` = overview of every group.
    scope: Option<&'static str>,
    chips: Vec<Chip>,
    groups: Vec<GroupView>,
    page: usize,
    prev: bool,
    next: bool,
}

impl SearchPage {
    fn nothing(&self) -> bool {
        self.groups.iter().all(|g| g.items.is_empty())
    }
}

#[derive(Template)]
#[template(path = "search_suggest.html")]
struct SuggestPartial {
    l: Layout,
    groups: Vec<GroupView>,
}

fn view(g: Group, f: Found) -> GroupView {
    GroupView {
        code: g.code(),
        label_id: g.message_id(),
        items: f.items,
        more: f.more,
    }
}

/// Runs `groups` with `limit`/`offset`, drops empty ones, and audits what was shown.
async fn run(
    state: &AppState,
    ctx: &Ctx,
    q: &Query,
    groups: &[Group],
    limit: usize,
    offset: usize,
    scope: &str,
) -> anyhow::Result<Vec<GroupView>> {
    let tr = ctx.tr();
    let role = ctx.user.role;
    let mut conn = state.db.acquire().await?;
    let mut out = vec![];
    for &g in groups.iter().filter(|g| g.allowed(role)) {
        let f = search::group(
            &mut conn,
            &state.keys,
            &tr,
            role,
            g,
            q,
            Window { limit, offset },
        )
        .await?;
        if !f.items.is_empty() {
            out.push(view(g, f));
        }
    }
    let shown: Vec<&Item> = out.iter().flat_map(|g| g.items.iter()).collect();
    search::record(&mut conn, ctx.user.id, &ctx.client, q, scope, &shown).await?;
    Ok(out)
}

fn chips(ctx: &Ctx, scope: Option<Group>) -> Vec<Chip> {
    let mut v = vec![Chip {
        code: "all",
        label_id: "gs-all",
        current: scope.is_none(),
    }];
    v.extend(Group::for_role(ctx.user.role).into_iter().map(|g| Chip {
        code: g.code(),
        label_id: g.message_id(),
        current: scope == Some(g),
    }));
    v
}

async fn page(state: &AppState, ctx: &Ctx, f: SearchForm) -> Result {
    // A group the user may not search falls back to the overview.
    let scope = Group::parse(&f.scope).filter(|g| g.allowed(ctx.user.role));
    let page_no = f.page.trim().parse::<usize>().unwrap_or(1).clamp(1, 1000);
    let parsed = Query::parse(&f.q);
    let mut p = SearchPage {
        l: Layout::for_ctx(ctx),
        q: f.q.chars().take(search::MAX_CHARS).collect(),
        too_short: parsed.is_none(),
        scope: scope.map(Group::code),
        chips: chips(ctx, scope),
        groups: vec![],
        page: page_no,
        prev: false,
        next: false,
    };
    if let Some(q) = parsed {
        p.groups = match scope {
            None => run(state, ctx, &q, &Group::ALL, OVERVIEW, 0, "all").await?,
            Some(g) => {
                let groups = run(
                    state,
                    ctx,
                    &q,
                    &[g],
                    PER_PAGE,
                    (page_no - 1) * PER_PAGE,
                    g.code(),
                )
                .await?;
                p.prev = page_no > 1;
                p.next = groups.first().is_some_and(|v| v.more);
                groups
            }
        };
    }
    render(&p)
}

/// `GET /search`: the empty search page (the folded sidebar and phones link here).
pub async fn search_page(State(state): State<AppState>, ctx: Ctx) -> Result {
    page(&state, &ctx, SearchForm::default()).await
}

/// `POST /search`: results, overview or one group with paging.
pub async fn results(
    State(state): State<AppState>,
    ctx: Ctx,
    axum::Form(f): axum::Form<SearchForm>,
) -> Result {
    page(&state, &ctx, f).await
}

/// `POST /search/suggest`: the few best lines per group under the sidebar box (htmx).
pub async fn suggest(
    State(state): State<AppState>,
    ctx: Ctx,
    axum::Form(f): axum::Form<SearchForm>,
) -> Result {
    let Some(q) = Query::parse(&f.q) else {
        // Too short: an empty panel, nothing searched or audited.
        return Ok(().into_response());
    };
    let groups = run(&state, &ctx, &q, &Group::ALL, SUGGEST, 0, "suggest").await?;
    render(&SuggestPartial {
        l: Layout::for_ctx(&ctx),
        groups,
    })
}
