CREATE TABLE codex_checkpoints (
    stream TEXT PRIMARY KEY NOT NULL,
    position TEXT NOT NULL,
    stamp TEXT NOT NULL,
    thread TEXT NOT NULL,
    segment TEXT
);

CREATE TABLE codex_gaps (
    stream TEXT NOT NULL,
    position TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (stream, position)
);

CREATE TABLE codex_facts (
    fact_key TEXT PRIMARY KEY NOT NULL,
    state TEXT NOT NULL
);

CREATE TABLE codex_dependencies (
    prerequisite TEXT NOT NULL,
    dependent TEXT NOT NULL,
    PRIMARY KEY (prerequisite, dependent)
);
