CREATE TABLE IF NOT EXISTS daily (
  day TEXT NOT NULL,
  platform TEXT NOT NULL CHECK (platform IN ('mac', 'windows')),
  connected INTEGER NOT NULL,
  PRIMARY KEY (day, platform)
) WITHOUT ROWID;
