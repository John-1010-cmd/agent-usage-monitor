CREATE TABLE price_catalog_versions (
    version TEXT PRIMARY KEY NOT NULL,
    catalog_json TEXT NOT NULL
);

CREATE TABLE price_catalog_active (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version TEXT NOT NULL REFERENCES price_catalog_versions (version)
);

ALTER TABLE usage_events ADD COLUMN pricing_audit TEXT;
