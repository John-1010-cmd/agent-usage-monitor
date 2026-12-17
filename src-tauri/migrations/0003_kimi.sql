CREATE TABLE kimi_checkpoints (
    stream TEXT PRIMARY KEY NOT NULL,
    position TEXT NOT NULL,
    stamp TEXT NOT NULL
);

CREATE TABLE kimi_turns (
    turn_key TEXT PRIMARY KEY NOT NULL,
    session TEXT NOT NULL,
    agent TEXT,
    parent_agent TEXT,
    fallback TEXT,
    booked_seq INTEGER,
    closed INTEGER NOT NULL DEFAULT 0 CHECK (closed IN (0, 1)),
    finalized INTEGER NOT NULL DEFAULT 0 CHECK (finalized IN (0, 1)),
    coverage_conflict INTEGER NOT NULL DEFAULT 0 CHECK (coverage_conflict IN (0, 1)),
    fallback_conflict INTEGER NOT NULL DEFAULT 0 CHECK (fallback_conflict IN (0, 1))
);

-- Rows with NULL session are keys reserved by a turn closure, not measurements.
CREATE TABLE kimi_steps (
    step_key TEXT PRIMARY KEY NOT NULL,
    turn_key TEXT REFERENCES kimi_turns (turn_key),
    session TEXT,
    agent TEXT,
    parent_agent TEXT,
    terminal TEXT,
    model_alias TEXT,
    booked_seq INTEGER,
    covered INTEGER NOT NULL DEFAULT 0 CHECK (covered IN (0, 1)),
    conflicted INTEGER NOT NULL DEFAULT 0 CHECK (conflicted IN (0, 1)),
    CHECK (session IS NOT NULL OR turn_key IS NOT NULL)
);
CREATE INDEX kimi_steps_turn ON kimi_steps (turn_key, step_key) WHERE turn_key IS NOT NULL;

CREATE TABLE kimi_quarantine (
    origin TEXT NOT NULL,
    position TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    reason TEXT NOT NULL,
    measurement TEXT,
    PRIMARY KEY (origin, position, fingerprint)
);
