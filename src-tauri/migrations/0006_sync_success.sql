CREATE TABLE sync_source_success (
    source TEXT PRIMARY KEY NOT NULL CHECK (source IN ('kimi', 'codex', 'claude')),
    last_success_ms INTEGER NOT NULL CHECK (typeof(last_success_ms) = 'integer' AND last_success_ms >= 0)
);
