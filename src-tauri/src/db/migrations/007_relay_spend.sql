-- What went through API Relay, by the hour: counts and cost, never content.
-- Kept when a key goes, so the week's figure doesn't drop.
CREATE TABLE relay_spend (
    hour          TEXT NOT NULL,             -- 2026-12-24T22, UTC
    provider_id   TEXT NOT NULL,
    provider_name TEXT NOT NULL,
    model         TEXT NOT NULL,
    replies       INTEGER NOT NULL DEFAULT 0,
    unpriced      INTEGER NOT NULL DEFAULT 0, -- replies whose cost is unknown
    usd           REAL NOT NULL DEFAULT 0,
    estimated     INTEGER NOT NULL DEFAULT 0, -- 1 = some of usd is from list prices
    PRIMARY KEY (hour, provider_id, provider_name, model)
);
