CREATE TABLE strings (
  id INTEGER PRIMARY KEY,
  domain TEXT NOT NULL CHECK (length(domain) > 0),
  s TEXT NOT NULL,
  UNIQUE (domain, s)
) STRICT;
CREATE TABLE resource_identity (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL,
  name INTEGER NOT NULL REFERENCES strings(id), home INTEGER NOT NULL REFERENCES strings(id),
  seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER,
  UNIQUE (kind, name, home)) STRICT;
CREATE INDEX resource_identity_by_home ON resource_identity (home, kind);
CREATE TABLE objects (hash BLOB PRIMARY KEY, bytes BLOB NOT NULL) STRICT;
CREATE TABLE home_sequence (home INTEGER PRIMARY KEY REFERENCES strings(id), last INTEGER NOT NULL) STRICT;
CREATE TABLE change (
  home INTEGER NOT NULL REFERENCES strings(id), seq INTEGER NOT NULL,
  writer INTEGER NOT NULL REFERENCES strings(id), at INTEGER NOT NULL,
  PRIMARY KEY (home, seq)) STRICT, WITHOUT ROWID;
CREATE TABLE change_items (
  change_home INTEGER NOT NULL, change_seq INTEGER NOT NULL, pos INTEGER NOT NULL CHECK (pos >= 0),
  record INTEGER NOT NULL REFERENCES resource_identity(id) ON DELETE CASCADE,
  revision TEXT,
  PRIMARY KEY (change_home, change_seq, pos),
  FOREIGN KEY (change_home, change_seq) REFERENCES change(home, seq)) STRICT, WITHOUT ROWID;
CREATE INDEX change_items_by_record ON change_items (record);
CREATE TABLE log (
  home INTEGER NOT NULL REFERENCES strings(id), home_seq INTEGER NOT NULL,
  change INTEGER NOT NULL,
  resource INTEGER REFERENCES resource_identity(id), prev_seq INTEGER NOT NULL,
  cause TEXT NOT NULL CHECK (cause IN ('create', 'edit', 'edge', 'delete', 'expunge')),
  edge TEXT, "from" TEXT, "to" TEXT,
  about INTEGER REFERENCES resource_identity(id) ON DELETE SET NULL,
  arguments BLOB, effect BLOB NOT NULL,
  topic TEXT NOT NULL DEFAULT 'all' CHECK (length(topic) BETWEEN 1 AND 8 AND topic NOT GLOB '*[^a-z0-9_]*' AND substr(topic, 1, 1) GLOB '[a-z]'),
  PRIMARY KEY (home, home_seq),
  FOREIGN KEY (home, change) REFERENCES change(home, seq),
  CHECK (change < home_seq),
  CHECK ((resource IS NULL) = (cause = 'expunge')),
  CHECK (CASE WHEN cause = 'edge' THEN edge IS NOT NULL AND "from" IS NOT NULL AND "to" IS NOT NULL AND arguments IS NOT NULL
    ELSE edge IS NULL AND "from" IS NULL AND "to" IS NULL AND about IS NULL AND arguments IS NULL END)) STRICT;
CREATE INDEX log_by_resource ON log (resource, home_seq);
CREATE INDEX log_about ON log (about) WHERE about IS NOT NULL;
CREATE INDEX log_expunges ON log (home, home_seq) WHERE cause = 'expunge';
CREATE TABLE stream_watermark (
  home INTEGER PRIMARY KEY REFERENCES strings(id), home_seq INTEGER NOT NULL CHECK (home_seq >= 0), applied_through INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE stream_history (
  home INTEGER PRIMARY KEY REFERENCES strings(id), home_seq INTEGER NOT NULL CHECK (home_seq >= 0)
) STRICT, WITHOUT ROWID;
CREATE TABLE snapshot_cause (
  resource INTEGER PRIMARY KEY REFERENCES resource_identity(id) ON DELETE CASCADE,
  home INTEGER NOT NULL REFERENCES strings(id),
  change_seq INTEGER NOT NULL,
  FOREIGN KEY (home, change_seq) REFERENCES change(home, seq)) STRICT, WITHOUT ROWID;
CREATE TABLE codes (
  kind TEXT NOT NULL, field TEXT NOT NULL, code TEXT NOT NULL, name TEXT NOT NULL,
  PRIMARY KEY (kind, field, code)) STRICT, WITHOUT ROWID;
CREATE TABLE "promise" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "convoy" INTEGER NOT NULL REFERENCES "resource_identity" ("id"),
  "label" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "owner" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "asked_by" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL
) STRICT;
CREATE TABLE "promise_conditions" (
  "promise" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "name" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "waits_on" INTEGER REFERENCES "strings" ("id"),
  "table" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "where" TEXT NOT NULL,
  "met_since" INTEGER,
  PRIMARY KEY ("promise", "pos"),
  FOREIGN KEY ("promise") REFERENCES "promise" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "promise_tries" (
  "promise" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "address" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "revision" TEXT NOT NULL,
  "by" INTEGER NOT NULL REFERENCES "strings" ("id"),
  PRIMARY KEY ("promise", "pos"),
  FOREIGN KEY ("promise") REFERENCES "promise" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "promise_tries_answers" (
  "promise" INTEGER NOT NULL,
  "tries_pos" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "by" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "answer" TEXT NOT NULL,
  "answer_note" TEXT,
  PRIMARY KEY ("promise", "tries_pos", "pos"),
  FOREIGN KEY ("promise", "tries_pos") REFERENCES "promise_tries" ("promise", "pos") ON DELETE CASCADE,
  CHECK (CASE WHEN "answer" = 'sb'
      THEN "answer_note" IS NOT NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE INDEX "promise_by_label" ON "promise" ("convoy", "label");
CREATE INDEX "promise_by_owner" ON "promise" ("owner") WHERE "state" IN ('pe', 'su');
CREATE INDEX "promise_tries_by_address" ON "promise_tries" ("address");
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('pm', 'state', 'dr', 'Dropped'),
  ('pm', 'state', 'ke', 'Kept'),
  ('pm', 'state', 'pe', 'Pending'),
  ('pm', 'state', 'su', 'Submitted'),
  ('pm', 'tries_answers.answer', 'ac', 'Accepted'),
  ('pm', 'tries_answers.answer', 'sb', 'SentBack'),
  ('pm', 'log:edge', 'ac', 'Accept'),
  ('pm', 'log:edge', 'dr', 'Drop'),
  ('pm', 'log:edge', 'gi', 'Give'),
  ('pm', 'log:edge', 'ke', 'Keep'),
  ('pm', 'log:edge', 'lo', 'Look'),
  ('pm', 'log:edge', 'sb', 'SendBack'),
  ('pm', 'log:edge', 'su', 'Submit'),
  ('pm', 'log:label', 'dr', 'Dropped'),
  ('pm', 'log:label', 'ke', 'Kept'),
  ('pm', 'log:label', 'pe', 'Pending'),
  ('pm', 'log:label', 'su', 'Submitted');
CREATE VIEW "promise_view" AS SELECT
  "promise"."id",
  "promise"."version",
  "promise"."convoy",
  (SELECT "s" FROM "strings" WHERE "id" = "promise"."label") AS "label",
  (SELECT "s" FROM "strings" WHERE "id" = "promise"."owner") AS "owner",
  (SELECT "s" FROM "strings" WHERE "id" = "promise"."asked_by") AS "asked_by",
  (SELECT "name" FROM "codes" WHERE "kind" = 'pm' AND "field" = 'state' AND "code" = "promise"."state") AS "state",
  "promise"."state_since"
FROM "promise";
CREATE VIEW "promise_conditions_view" AS SELECT
  "promise_conditions"."promise",
  "promise_conditions"."pos",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_conditions"."name") AS "name",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_conditions"."waits_on") AS "waits_on",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_conditions"."table") AS "table",
  "promise_conditions"."where",
  "promise_conditions"."met_since"
FROM "promise_conditions";
CREATE VIEW "promise_tries_view" AS SELECT
  "promise_tries"."promise",
  "promise_tries"."pos",
  "promise_tries"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_tries"."address") AS "address",
  "promise_tries"."revision",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_tries"."by") AS "by"
FROM "promise_tries";
CREATE VIEW "promise_tries_answers_view" AS SELECT
  "promise_tries_answers"."promise",
  "promise_tries_answers"."tries_pos",
  "promise_tries_answers"."pos",
  "promise_tries_answers"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "promise_tries_answers"."by") AS "by",
  (SELECT "name" FROM "codes" WHERE "kind" = 'pm' AND "field" = 'tries_answers.answer' AND "code" = "promise_tries_answers"."answer") AS "answer",
  "promise_tries_answers"."answer_note"
FROM "promise_tries_answers";
CREATE VIEW "log_view" AS SELECT
  (SELECT "s" FROM "strings" WHERE "id" = "l"."home") AS "home",
  "l"."home_seq",
  "i"."kind",
  (SELECT "s" FROM "strings" WHERE "id" = "i"."name") AS "name",
  "l"."prev_seq",
  "l"."cause",
  (SELECT "name" FROM "codes" WHERE "kind" = "i"."kind" AND "field" = 'log:edge' AND "code" = "l"."edge") AS "edge",
  (SELECT "name" FROM "codes" WHERE "kind" = "i"."kind" AND "field" = 'log:label' AND "code" = "l"."from") AS "from",
  (SELECT "name" FROM "codes" WHERE "kind" = "i"."kind" AND "field" = 'log:label' AND "code" = "l"."to") AS "to",
  (SELECT "a"."kind" || ':' || (SELECT "s" FROM "strings" WHERE "id" = "a"."name") || '@' || (SELECT "s" FROM "strings" WHERE "id" = "a"."home") FROM "resource_identity" AS "a" WHERE "a"."id" = "l"."about") AS "about",
  "l"."change",
  (SELECT "s" FROM "strings" WHERE "id" = "c"."writer") AS "writer",
  "c"."at",
  "l"."arguments",
  "l"."effect",
  "l"."topic"
FROM "log" AS "l" JOIN "change" AS "c" ON "c"."home" = "l"."home" AND "c"."seq" = "l"."change"
LEFT JOIN "resource_identity" AS "i" ON "i"."id" = "l"."resource";
CREATE VIEW stream_watermark_view AS SELECT (SELECT s FROM strings WHERE id = home) AS home, home_seq, applied_through FROM stream_watermark;
CREATE VIEW stream_history_view AS SELECT (SELECT s FROM strings WHERE id = home) AS home, home_seq FROM stream_history;
