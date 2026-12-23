-- See Bar schema v1.
-- No plaintext key is stored in any table, ever.

CREATE TABLE providers (
    id               TEXT PRIMARY KEY,
    display_name     TEXT NOT NULL,
    class            TEXT NOT NULL,           -- A, A*, B, C, B/C, C*
    base_url         TEXT,
    needs_admin_key  INTEGER NOT NULL DEFAULT 0,
    catalog_order    INTEGER NOT NULL
);

CREATE TABLE keys (
    id                    INTEGER PRIMARY KEY,
    provider_id           TEXT NOT NULL REFERENCES providers(id),
    label                 TEXT NOT NULL,
    ciphertext            BLOB NOT NULL,
    wrap_version          INTEGER NOT NULL DEFAULT 1,   -- 1 = DPAPI current-user
    last4                 TEXT NOT NULL,
    kind                  TEXT NOT NULL DEFAULT 'inference' CHECK (kind IN ('inference', 'admin')),
    parent_key_id         INTEGER REFERENCES keys(id) ON DELETE CASCADE,
    validated             INTEGER NOT NULL DEFAULT 0,
    custom_name           TEXT,                          -- Custom provider only
    custom_base_url       TEXT,                          -- Custom provider only
    low_balance_threshold REAL,
    budget                REAL,                          -- postpaid providers
    last_status           TEXT,
    sort_order            INTEGER NOT NULL,
    created_at            TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE snapshots (
    id                 INTEGER PRIMARY KEY,
    key_id             INTEGER NOT NULL REFERENCES keys(id) ON DELETE CASCADE,
    ts                 TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    balance            REAL,
    currency           TEXT,
    usage_window_json  TEXT,
    source             TEXT NOT NULL CHECK (source IN ('api', 'manual'))
);
CREATE INDEX snapshots_key_ts ON snapshots (key_id, ts);

CREATE TABLE settings (
    key    TEXT PRIMARY KEY,
    value  TEXT NOT NULL
);
