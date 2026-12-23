-- Windows Hello binding. The vault master key, encrypted to the TPM-backed
-- Hello key; keys.wrap_version = 2 marks keys sealed under it.
CREATE TABLE vault_meta (
    name  TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
