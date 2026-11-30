PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE schema_version (version INTEGER NOT NULL);
INSERT INTO schema_version (version) VALUES (1);

CREATE TABLE images (
    id                 INTEGER PRIMARY KEY,
    slug               TEXT NOT NULL UNIQUE,
    display_name       TEXT NOT NULL,
    firmware           TEXT NOT NULL CHECK (firmware IN ('bios','uefi')),
    active_version_id  INTEGER REFERENCES image_versions(id),
    created_at         TEXT NOT NULL,
    notes              TEXT
);

CREATE TABLE image_versions (
    id                 INTEGER PRIMARY KEY,
    image_id           INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    version            INTEGER NOT NULL,
    file_path          TEXT NOT NULL,
    parent_version_id  INTEGER REFERENCES image_versions(id),
    data_write_guid    TEXT NOT NULL,
    virtual_size       INTEGER NOT NULL,
    logical_sector     INTEGER NOT NULL,
    state              TEXT NOT NULL CHECK (state IN ('sealed','retired')),
    created_at         TEXT NOT NULL,
    comment            TEXT,
    UNIQUE (image_id, version)
);

CREATE TABLE image_sessions (
    id                 INTEGER PRIMARY KEY,
    image_id           INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    kind               TEXT NOT NULL CHECK (kind IN ('install','edit')),
    base_version_id    INTEGER REFERENCES image_versions(id),
    client_id          INTEGER NOT NULL REFERENCES clients(id),
    overlay_path       TEXT NOT NULL,
    virtual_size       INTEGER NOT NULL,
    state              TEXT NOT NULL CHECK (state IN ('open','committing','committed','discarded')),
    created_at         TEXT NOT NULL
);

CREATE TABLE groups (
    id                 INTEGER PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    image_id           INTEGER REFERENCES images(id),
    default_mode       TEXT NOT NULL DEFAULT 'restore'
);

CREATE TABLE clients (
    id                 INTEGER PRIMARY KEY,
    mac                TEXT NOT NULL UNIQUE,
    name               TEXT NOT NULL UNIQUE COLLATE NOCASE,
    group_id           INTEGER REFERENCES groups(id),
    image_id           INTEGER REFERENCES images(id),
    mode               TEXT NOT NULL DEFAULT 'restore' CHECK (mode IN ('restore','persistent')),
    enabled            INTEGER NOT NULL DEFAULT 1,
    fixed_ip           TEXT,
    firmware           TEXT,
    smbios_uuid        TEXT,
    manufacturer       TEXT,
    product            TEXT,
    serial             TEXT,
    layer_version_id   INTEGER REFERENCES image_versions(id),
    layer_path         TEXT,
    layer_name         TEXT,
    agent_token        TEXT NOT NULL,
    created_at         TEXT NOT NULL,
    last_boot_at       TEXT,
    last_seen_at       TEXT,
    last_ip            TEXT,
    notes              TEXT
);

CREATE TABLE dhcp_leases (
    mac                TEXT PRIMARY KEY,
    ip                 TEXT NOT NULL UNIQUE,
    expires_at         TEXT NOT NULL
);

CREATE TABLE events (
    id                 INTEGER PRIMARY KEY,
    ts                 TEXT NOT NULL,
    level              TEXT NOT NULL,
    client_id          INTEGER REFERENCES clients(id) ON DELETE SET NULL,
    kind               TEXT NOT NULL,
    message            TEXT NOT NULL
);
CREATE INDEX idx_events_ts ON events(ts);
