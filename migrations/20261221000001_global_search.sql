-- M5c: global search (D-099). A search is audited as `search`: one row for the search
-- itself (query kinds and result count, never the query text) and one row per patient
-- whose name appeared in the results.

ALTER TYPE audit_action ADD VALUE IF NOT EXISTS 'search';
