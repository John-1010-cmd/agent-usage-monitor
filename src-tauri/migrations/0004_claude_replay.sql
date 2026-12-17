CREATE TABLE claude_checkpoints (
    stream TEXT PRIMARY KEY NOT NULL,
    position TEXT NOT NULL,
    stamp TEXT NOT NULL
);

CREATE TABLE claude_messages (
    message_id TEXT PRIMARY KEY NOT NULL,
    state TEXT NOT NULL,
    booked_seq INTEGER
);

-- Only a caller-attested association may connect an unkeyed fragment to a message.
CREATE TABLE claude_links (
    association TEXT PRIMARY KEY NOT NULL,
    request_id TEXT NOT NULL,
    message_id TEXT,
    pending_state TEXT
);
