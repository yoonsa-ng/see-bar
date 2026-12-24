-- The local API's order: which key and model answers first, second, …
-- Rows go with their key.
CREATE TABLE api_routes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id     INTEGER NOT NULL REFERENCES keys(id) ON DELETE CASCADE,
    model      TEXT NOT NULL,
    base_url   TEXT,              -- other APIs only
    sort_order INTEGER NOT NULL
);
