-- one low-balance toast per crossing. Set when a key drops below its
-- threshold and the toast fires; cleared when it climbs back above.
ALTER TABLE keys ADD COLUMN low_alerted INTEGER NOT NULL DEFAULT 0;
