CREATE TABLE usage_events (
    first_ingest_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    event_key TEXT NOT NULL,
    revision TEXT NOT NULL,
    occurred_at_ms INTEGER,
    session TEXT,
    response TEXT,
    raw_model TEXT,
    tokens TEXT NOT NULL,
    price TEXT,
    charge TEXT,
    reported_metadata TEXT NOT NULL,
    UNIQUE (source, event_key)
);

CREATE INDEX usage_events_time ON usage_events (occurred_at_ms DESC, source, event_key)
WHERE occurred_at_ms IS NOT NULL;

CREATE TABLE ingest_cursors (
    source TEXT NOT NULL,
    stream TEXT NOT NULL,
    position TEXT NOT NULL,
    PRIMARY KEY (source, stream)
);

CREATE TABLE ingest_source_revisions (
    source TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL CHECK (typeof(revision) = 'integer' AND revision > 0)
);

CREATE TABLE ingest_baselines (
    source TEXT NOT NULL,
    baseline_key TEXT NOT NULL,
    cumulative_output TEXT NOT NULL,
    PRIMARY KEY (source, baseline_key)
);

CREATE TABLE pending_ingest (
    source TEXT NOT NULL,
    pending_key TEXT NOT NULL,
    cumulative_output TEXT NOT NULL,
    dependency_key TEXT NOT NULL,
    PRIMARY KEY (source, pending_key)
);

CREATE TABLE ledger_meta (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    historical_revision INTEGER NOT NULL CHECK (typeof(historical_revision) = 'integer' AND historical_revision >= 0)
);
INSERT INTO ledger_meta (singleton, historical_revision) VALUES (1, 0);
