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
CREATE TABLE "awaiting_reply" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "message" INTEGER NOT NULL REFERENCES "resource_identity" ("id"),
  "sender" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "recipient" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "subject" INTEGER REFERENCES "strings" ("id"),
  "kind" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "awaited" TEXT NOT NULL,
  "deadline" INTEGER,
  "report" TEXT,
  "stall_reason" TEXT,
  "proposed_disposition" TEXT,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "reason" TEXT,
  CHECK (CASE WHEN "state" = 'op'
      THEN "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'an'
      THEN "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'ex'
      THEN "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'wd'
      THEN "reason" IS NOT NULL
      END)
) STRICT;
CREATE INDEX "awaiting_reply_by_message" ON "awaiting_reply" ("message");
CREATE INDEX "awaiting_reply_deadline" ON "awaiting_reply" ("deadline") WHERE "state" IN ('op') AND "deadline" IS NOT NULL;
CREATE INDEX "awaiting_reply_open_by_sender" ON "awaiting_reply" ("sender") WHERE "state" IN ('op');
CREATE INDEX "awaiting_reply_open_by_subject" ON "awaiting_reply" ("subject") WHERE "state" IN ('op') AND "subject" IS NOT NULL;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('ar', 'awaited', 'ou', 'Outcome'),
  ('ar', 'awaited', 're', 'Reply'),
  ('ar', 'stall_reason', 'ac', 'Access'),
  ('ar', 'stall_reason', 'de', 'Decision'),
  ('ar', 'stall_reason', 'in', 'Infra'),
  ('ar', 'stall_reason', 'ot', 'Other'),
  ('ar', 'stall_reason', 'sc', 'Scope'),
  ('ar', 'proposed_disposition', 'fa', 'Fail'),
  ('ar', 'proposed_disposition', 're', 'ReduceScope'),
  ('ar', 'proposed_disposition', 'rs', 'Resume'),
  ('ar', 'state', 'an', 'Answered'),
  ('ar', 'state', 'ex', 'Expired'),
  ('ar', 'state', 'op', 'Open'),
  ('ar', 'state', 'wd', 'Withdrawn'),
  ('ar', 'log:edge', 'an', 'Answer'),
  ('ar', 'log:edge', 'ex', 'Expire'),
  ('ar', 'log:edge', 'wd', 'Withdraw'),
  ('ar', 'log:label', 'an', 'Answered'),
  ('ar', 'log:label', 'ex', 'Expired'),
  ('ar', 'log:label', 'op', 'Open'),
  ('ar', 'log:label', 'wd', 'Withdrawn');
CREATE VIEW "awaiting_reply_view" AS SELECT
  "awaiting_reply"."id",
  "awaiting_reply"."version",
  "awaiting_reply"."message",
  (SELECT "s" FROM "strings" WHERE "id" = "awaiting_reply"."sender") AS "sender",
  (SELECT "s" FROM "strings" WHERE "id" = "awaiting_reply"."recipient") AS "recipient",
  (SELECT "s" FROM "strings" WHERE "id" = "awaiting_reply"."subject") AS "subject",
  (SELECT "s" FROM "strings" WHERE "id" = "awaiting_reply"."kind") AS "kind",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ar' AND "field" = 'awaited' AND "code" = "awaiting_reply"."awaited") AS "awaited",
  "awaiting_reply"."deadline",
  "awaiting_reply"."report",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ar' AND "field" = 'stall_reason' AND "code" = "awaiting_reply"."stall_reason") AS "stall_reason",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ar' AND "field" = 'proposed_disposition' AND "code" = "awaiting_reply"."proposed_disposition") AS "proposed_disposition",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ar' AND "field" = 'state' AND "code" = "awaiting_reply"."state") AS "state",
  "awaiting_reply"."state_since",
  "awaiting_reply"."reason"
FROM "awaiting_reply";
CREATE TABLE "agent_session" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "convoy" INTEGER REFERENCES "resource_identity" ("id"),
  "vessel" INTEGER REFERENCES "resource_identity" ("id"),
  "role" INTEGER REFERENCES "strings" ("id"),
  "started_by_harness" INTEGER REFERENCES "strings" ("id"),
  "started_by_thread" TEXT,
  "started_by_call" TEXT,
  "started_by_session" INTEGER REFERENCES "strings" ("id"),
  "on_behalf_of" INTEGER REFERENCES "strings" ("id"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "channel" TEXT,
  "activity" TEXT,
  "activity_since" INTEGER,
  "activity_cause" TEXT,
  "stop_notice" TEXT,
  "stop_resets_at" INTEGER,
  "harness" TEXT,
  "thread_id" TEXT,
  "reason" TEXT,
  CHECK (CASE WHEN "started_by_harness" IS NOT NULL
      THEN "started_by_thread" IS NOT NULL
      AND "started_by_session" IS NOT NULL
      ELSE "started_by_thread" IS NULL
      AND "started_by_call" IS NULL
      AND "started_by_session" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'li'
      THEN "channel" IS NOT NULL
      AND "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'en'
      THEN "reason" IS NOT NULL
      AND "channel" IS NULL
      END),
  CHECK (CASE WHEN "state" = 're'
      THEN "reason" IS NOT NULL
      AND "channel" IS NULL
      END)
) STRICT;
CREATE INDEX "agent_session_by_convoy" ON "agent_session" ("convoy") WHERE "convoy" IS NOT NULL;
CREATE INDEX "agent_session_by_vessel" ON "agent_session" ("vessel") WHERE "vessel" IS NOT NULL;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('as', 'state', 'en', 'Ended'),
  ('as', 'state', 'li', 'Live'),
  ('as', 'state', 're', 'Retired'),
  ('as', 'channel', 'at', 'Attached'),
  ('as', 'channel', 'de', 'Detached'),
  ('as', 'activity', 'id', 'Idle'),
  ('as', 'activity', 'in', 'Interrupted'),
  ('as', 'activity', 'ni', 'NeedsInput'),
  ('as', 'activity', 'wo', 'Working'),
  ('as', 'reason', 'co', 'Completed'),
  ('as', 'reason', 'lo', 'Lost'),
  ('as', 'log:edge', 'at', 'Attach'),
  ('as', 'log:edge', 'de', 'Detach'),
  ('as', 'log:edge', 'en', 'End'),
  ('as', 'log:edge', 'id', 'Identify'),
  ('as', 'log:edge', 'ob', 'Observe'),
  ('as', 'log:edge', 're', 'Retire'),
  ('as', 'log:edge', 'rv', 'Receive'),
  ('as', 'log:label', 'en', 'Ended'),
  ('as', 'log:label', 'li', 'Live'),
  ('as', 'log:label', 're', 'Retired');
CREATE VIEW "agent_session_view" AS SELECT
  "agent_session"."id",
  "agent_session"."version",
  "agent_session"."convoy",
  "agent_session"."vessel",
  (SELECT "s" FROM "strings" WHERE "id" = "agent_session"."role") AS "role",
  (SELECT "s" FROM "strings" WHERE "id" = "agent_session"."started_by_harness") AS "started_by_harness",
  "agent_session"."started_by_thread",
  "agent_session"."started_by_call",
  (SELECT "s" FROM "strings" WHERE "id" = "agent_session"."started_by_session") AS "started_by_session",
  (SELECT "s" FROM "strings" WHERE "id" = "agent_session"."on_behalf_of") AS "on_behalf_of",
  (SELECT "name" FROM "codes" WHERE "kind" = 'as' AND "field" = 'state' AND "code" = "agent_session"."state") AS "state",
  "agent_session"."state_since",
  (SELECT "name" FROM "codes" WHERE "kind" = 'as' AND "field" = 'channel' AND "code" = "agent_session"."channel") AS "channel",
  (SELECT "name" FROM "codes" WHERE "kind" = 'as' AND "field" = 'activity' AND "code" = "agent_session"."activity") AS "activity",
  "agent_session"."activity_since",
  "agent_session"."activity_cause",
  "agent_session"."stop_notice",
  "agent_session"."stop_resets_at",
  "agent_session"."harness",
  "agent_session"."thread_id",
  (SELECT "name" FROM "codes" WHERE "kind" = 'as' AND "field" = 'reason' AND "code" = "agent_session"."reason") AS "reason"
FROM "agent_session";
CREATE TABLE "convoy" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "launch_of" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "launch" INTEGER NOT NULL,
  "role" INTEGER REFERENCES "strings" ("id"),
  "workflow_ref" INTEGER REFERENCES "strings" ("id"),
  "admission" BLOB REFERENCES "objects" ("hash"),
  "project" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "priority" INTEGER NOT NULL,
  "kinds" BLOB REFERENCES "objects" ("hash"),
  "wanted" BLOB REFERENCES "objects" ("hash"),
  "failures" INTEGER NOT NULL DEFAULT 0,
  "last_failure_at" INTEGER,
  "title" TEXT,
  "started_by_harness" INTEGER REFERENCES "strings" ("id"),
  "started_by_thread" TEXT,
  "started_by_call" TEXT,
  "started_by_session" INTEGER REFERENCES "strings" ("id"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "disposition" TEXT,
  "cause" TEXT,
  "reason" TEXT,
  CHECK (CASE WHEN "started_by_harness" IS NOT NULL
      THEN "started_by_thread" IS NOT NULL
      AND "started_by_session" IS NOT NULL
      ELSE "started_by_thread" IS NULL
      AND "started_by_call" IS NULL
      AND "started_by_session" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'op'
      THEN "disposition" IS NULL
      AND "cause" IS NULL
      AND "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'de'
      THEN "disposition" IS NOT NULL
      AND "cause" IS NULL
      AND "reason" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'ab'
      THEN "cause" IS NOT NULL
      AND "reason" IS NOT NULL
      AND "disposition" IS NULL
      END),
  CHECK (CASE WHEN "state" = 're'
      THEN "disposition" IS NULL
      AND "reason" IS NULL
      END),
  CHECK (("admission" IS NULL) = ("workflow_ref" IS NULL)),
  CHECK ("admission" IS NOT NULL OR "wanted" IS NOT NULL),
  CHECK ("failures" = 0 OR "last_failure_at" IS NOT NULL)
) STRICT;
CREATE TABLE "convoy_subjects" (
  "convoy" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "subject" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "source" TEXT NOT NULL,
  "unlinked" INTEGER NOT NULL CHECK ("unlinked" IN (0, 1)),
  PRIMARY KEY ("convoy", "pos"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_branches" (
  "convoy" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "repository" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "branch" INTEGER NOT NULL REFERENCES "strings" ("id"),
  PRIMARY KEY ("convoy", "pos"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_duties" (
  "convoy" INTEGER NOT NULL,
  "key" INTEGER NOT NULL,
  "owner_role" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "owner_seat" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "scope" TEXT NOT NULL,
  "terms" BLOB NOT NULL,
  PRIMARY KEY ("convoy", "key"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_duties_scope_promises" (
  "convoy" INTEGER NOT NULL,
  "duties_key" INTEGER NOT NULL,
  "value" INTEGER NOT NULL,
  PRIMARY KEY ("convoy", "duties_key", "value"),
  FOREIGN KEY ("convoy", "duties_key") REFERENCES "convoy_duties" ("convoy", "key") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_seats" (
  "convoy" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "role" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "seat" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "parent_role" INTEGER REFERENCES "strings" ("id"),
  "parent_seat" INTEGER REFERENCES "strings" ("id"),
  "supervised_by" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "failed" TEXT,
  "retired" INTEGER NOT NULL CHECK ("retired" IN (0, 1)),
  "replacements" INTEGER NOT NULL,
  PRIMARY KEY ("convoy", "pos"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE,
  CHECK (CASE WHEN "parent_role" IS NOT NULL
      THEN "parent_seat" IS NOT NULL
      ELSE "parent_seat" IS NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_promises" (
  "convoy" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "id" INTEGER NOT NULL,
  "label" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "kind" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "target" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "source" TEXT NOT NULL,
  "owner_role" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "owner_seat" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "progress" TEXT NOT NULL,
  "progress_since" INTEGER NOT NULL,
  PRIMARY KEY ("convoy", "pos"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_promises_submissions" (
  "convoy" INTEGER NOT NULL,
  "promises_pos" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "address" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "revision" TEXT NOT NULL,
  "by_role" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "by_seat" INTEGER NOT NULL REFERENCES "strings" ("id"),
  PRIMARY KEY ("convoy", "promises_pos", "pos"),
  FOREIGN KEY ("convoy", "promises_pos") REFERENCES "convoy_promises" ("convoy", "pos") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_features" (
  "convoy" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("convoy", "key"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "convoy_retired_duties" (
  "convoy" INTEGER NOT NULL,
  "value" INTEGER NOT NULL,
  PRIMARY KEY ("convoy", "value"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX "convoy_branches_by_branch" ON "convoy_branches" ("repository", "branch");
CREATE INDEX "convoy_by_launch" ON "convoy" ("project", "launch_of", "launch");
CREATE INDEX "convoy_open_by_project" ON "convoy" ("project") WHERE "state" IN ('op');
CREATE INDEX "convoy_open_by_role" ON "convoy" ("project", "role") WHERE "state" IN ('op');
CREATE UNIQUE INDEX "convoy_promises_by_label" ON "convoy_promises" ("convoy", "label");
CREATE INDEX "convoy_promises_submissions_by_address" ON "convoy_promises_submissions" ("address");
CREATE INDEX "convoy_subjects_by_subject" ON "convoy_subjects" ("subject");
CREATE INDEX "convoy_unretired" ON "convoy" ("state_since") WHERE "state" IN ('op', 'de', 'ab');
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('cv', 'state', 'ab', 'Abandoned'),
  ('cv', 'state', 'de', 'Delivered'),
  ('cv', 'state', 'op', 'Open'),
  ('cv', 'state', 're', 'Retired'),
  ('cv', 'cause', 'fa', 'Failed'),
  ('cv', 'cause', 'nd', 'NotDeclared'),
  ('cv', 'cause', 'op', 'Operator'),
  ('cv', 'subjects.source', 'br', 'Branch'),
  ('cv', 'subjects.source', 'cl', 'Claim'),
  ('cv', 'subjects.source', 'op', 'Operator'),
  ('cv', 'subjects.source', 'rl', 'Relay'),
  ('cv', 'duties.scope', 'lt', 'Lifetime'),
  ('cv', 'duties.scope', 'wo', 'WhileOpen'),
  ('cv', 'promises.source', 'cr', 'Crew'),
  ('cv', 'promises.source', 'dp', 'Dispatch'),
  ('cv', 'promises.source', 'tp', 'Template'),
  ('cv', 'promises.progress', 'ke', 'Kept'),
  ('cv', 'promises.progress', 'pe', 'Pending'),
  ('cv', 'promises.progress', 'rt', 'Retracted'),
  ('cv', 'promises.progress', 'su', 'Submitted'),
  ('cv', 'features.value', 'dp', 'Dispatcher'),
  ('cv', 'features.value', 'lb', 'Label'),
  ('cv', 'log:edge', 'ab', 'Abandon'),
  ('cv', 'log:edge', 'as', 'AddSeat'),
  ('cv', 'log:edge', 'cf', 'CountFailures'),
  ('cv', 'log:edge', 'dc', 'Declare'),
  ('cv', 'log:edge', 'de', 'Deliver'),
  ('cv', 'log:edge', 'fs', 'FailSeat'),
  ('cv', 'log:edge', 'ke', 'Keep'),
  ('cv', 'log:edge', 'lk', 'Link'),
  ('cv', 'log:edge', 'rd', 'RetireDuty'),
  ('cv', 'log:edge', 're', 'Retire'),
  ('cv', 'log:edge', 'rj', 'Reject'),
  ('cv', 'log:edge', 'rl', 'Relaunch'),
  ('cv', 'log:edge', 'rn', 'Rename'),
  ('cv', 'log:edge', 'rp', 'ReplaceSeat'),
  ('cv', 'log:edge', 'rs', 'Reassign'),
  ('cv', 'log:edge', 'rt', 'Retract'),
  ('cv', 'log:edge', 'sr', 'RetireSeat'),
  ('cv', 'log:edge', 'st', 'Start'),
  ('cv', 'log:edge', 'su', 'Submit'),
  ('cv', 'log:edge', 'sv', 'Resupervise'),
  ('cv', 'log:edge', 'ul', 'Unlink'),
  ('cv', 'log:edge', 'wt', 'Want'),
  ('cv', 'log:label', 'ab', 'Abandoned'),
  ('cv', 'log:label', 'de', 'Delivered'),
  ('cv', 'log:label', 'op', 'Open'),
  ('cv', 'log:label', 're', 'Retired');
CREATE VIEW "convoy_view" AS SELECT
  "convoy"."id",
  "convoy"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."launch_of") AS "launch_of",
  "convoy"."launch",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."role") AS "role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."workflow_ref") AS "workflow_ref",
  "convoy"."admission",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."project") AS "project",
  "convoy"."priority",
  "convoy"."kinds",
  "convoy"."wanted",
  "convoy"."failures",
  "convoy"."last_failure_at",
  "convoy"."title",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."started_by_harness") AS "started_by_harness",
  "convoy"."started_by_thread",
  "convoy"."started_by_call",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy"."started_by_session") AS "started_by_session",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'state' AND "code" = "convoy"."state") AS "state",
  "convoy"."state_since",
  "convoy"."disposition",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'cause' AND "code" = "convoy"."cause") AS "cause",
  "convoy"."reason"
FROM "convoy";
CREATE VIEW "convoy_subjects_view" AS SELECT
  "convoy_subjects"."convoy",
  "convoy_subjects"."pos",
  "convoy_subjects"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_subjects"."subject") AS "subject",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'subjects.source' AND "code" = "convoy_subjects"."source") AS "source",
  "convoy_subjects"."unlinked"
FROM "convoy_subjects";
CREATE VIEW "convoy_branches_view" AS SELECT
  "convoy_branches"."convoy",
  "convoy_branches"."pos",
  "convoy_branches"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_branches"."repository") AS "repository",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_branches"."branch") AS "branch"
FROM "convoy_branches";
CREATE VIEW "convoy_duties_view" AS SELECT
  "convoy_duties"."convoy",
  "convoy_duties"."key",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_duties"."owner_role") AS "owner_role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_duties"."owner_seat") AS "owner_seat",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'duties.scope' AND "code" = "convoy_duties"."scope") AS "scope",
  "convoy_duties"."terms"
FROM "convoy_duties";
CREATE VIEW "convoy_duties_scope_promises_view" AS SELECT
  "convoy_duties_scope_promises"."convoy",
  "convoy_duties_scope_promises"."duties_key",
  "convoy_duties_scope_promises"."value"
FROM "convoy_duties_scope_promises";
CREATE VIEW "convoy_seats_view" AS SELECT
  "convoy_seats"."convoy",
  "convoy_seats"."pos",
  "convoy_seats"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_seats"."role") AS "role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_seats"."seat") AS "seat",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_seats"."parent_role") AS "parent_role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_seats"."parent_seat") AS "parent_seat",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_seats"."supervised_by") AS "supervised_by",
  "convoy_seats"."failed",
  "convoy_seats"."retired",
  "convoy_seats"."replacements"
FROM "convoy_seats";
CREATE VIEW "convoy_promises_view" AS SELECT
  "convoy_promises"."convoy",
  "convoy_promises"."pos",
  "convoy_promises"."version",
  "convoy_promises"."id",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises"."label") AS "label",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises"."kind") AS "kind",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises"."target") AS "target",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'promises.source' AND "code" = "convoy_promises"."source") AS "source",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises"."owner_role") AS "owner_role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises"."owner_seat") AS "owner_seat",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'promises.progress' AND "code" = "convoy_promises"."progress") AS "progress",
  "convoy_promises"."progress_since"
FROM "convoy_promises";
CREATE VIEW "convoy_promises_submissions_view" AS SELECT
  "convoy_promises_submissions"."convoy",
  "convoy_promises_submissions"."promises_pos",
  "convoy_promises_submissions"."pos",
  "convoy_promises_submissions"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises_submissions"."address") AS "address",
  "convoy_promises_submissions"."revision",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises_submissions"."by_role") AS "by_role",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_promises_submissions"."by_seat") AS "by_seat"
FROM "convoy_promises_submissions";
CREATE VIEW "convoy_features_view" AS SELECT
  "convoy_features"."convoy",
  "convoy_features"."key",
  (SELECT "name" FROM "codes" WHERE "kind" = 'cv' AND "field" = 'features.value' AND "code" = "convoy_features"."value") AS "value"
FROM "convoy_features";
CREATE VIEW "convoy_retired_duties_view" AS SELECT
  "convoy_retired_duties"."convoy",
  "convoy_retired_duties"."value"
FROM "convoy_retired_duties";
CREATE TABLE "message" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "sender" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "inbox" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "admitted_seq" INTEGER NOT NULL,
  "relation" TEXT NOT NULL,
  "body" BLOB NOT NULL REFERENCES "objects" ("hash"),
  "in_reply_to" INTEGER REFERENCES "resource_identity" ("id"),
  "supersedes" INTEGER REFERENCES "resource_identity" ("id"),
  "expectation" TEXT NOT NULL,
  "expectation_condition" INTEGER REFERENCES "strings" ("id"),
  "deadline" INTEGER,
  "unbound_after" INTEGER NOT NULL,
  "delivery_condition" INTEGER REFERENCES "strings" ("id"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "receiver_kind" TEXT,
  "receiver_id" INTEGER REFERENCES "strings" ("id"),
  "receiver_host" INTEGER REFERENCES "strings" ("id"),
  "delivered_at" INTEGER,
  "reason" TEXT,
  "reason_by" INTEGER REFERENCES "strings" ("id"),
  "reason_authority" INTEGER REFERENCES "strings" ("id"),
  "reason_detail" TEXT,
  "watermark" INTEGER,
  CHECK (CASE WHEN "expectation" = 'no'
      THEN "expectation_condition" IS NULL
      END),
  CHECK (CASE WHEN "expectation" = 're'
      THEN "expectation_condition" IS NULL
      END),
  CHECK (CASE WHEN "expectation" = 'ou'
      THEN "expectation_condition" IS NOT NULL
      END),
  CHECK (CASE WHEN "receiver_kind" IS NOT NULL
      THEN "receiver_id" IS NOT NULL
      AND "receiver_host" IS NOT NULL
      ELSE "receiver_id" IS NULL
      AND "receiver_host" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'un'
      THEN "reason_by" IS NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'ex'
      THEN "reason_by" IS NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'su'
      THEN "reason_by" IS NOT NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'wi'
      THEN "reason_by" IS NOT NULL
      AND "reason_authority" IS NOT NULL
      AND "reason_detail" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'cu'
      THEN "reason_by" IS NOT NULL
      AND "reason_authority" IS NOT NULL
      AND "reason_detail" IS NULL
      END),
  CHECK (CASE WHEN "reason" = 'fa'
      THEN "reason_detail" IS NOT NULL
      AND "reason_by" IS NULL
      AND "reason_authority" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'pe'
      THEN "receiver_kind" IS NULL
      AND "receiver_id" IS NULL
      AND "receiver_host" IS NULL
      AND "delivered_at" IS NULL
      AND "reason" IS NULL
      AND "reason_by" IS NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      AND "watermark" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'aw'
      THEN "receiver_kind" IS NOT NULL
      AND "receiver_id" IS NOT NULL
      AND "receiver_host" IS NOT NULL
      AND "delivered_at" IS NOT NULL
      AND "reason" IS NULL
      AND "reason_by" IS NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      AND "watermark" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'se'
      THEN "reason" IS NULL
      AND "reason_by" IS NULL
      AND "reason_authority" IS NULL
      AND "reason_detail" IS NULL
      AND "watermark" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'dr'
      THEN "reason" IS NOT NULL
      END)
) STRICT;
CREATE TABLE "message_references" (
  "message" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "address" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "revision" TEXT NOT NULL,
  "subject" INTEGER NOT NULL CHECK ("subject" IN (0, 1)),
  PRIMARY KEY ("message", "pos"),
  FOREIGN KEY ("message") REFERENCES "message" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX "message_by_inbox" ON "message" ("inbox", "state", "admitted_seq");
CREATE INDEX "message_by_reply" ON "message" ("in_reply_to") WHERE "in_reply_to" IS NOT NULL;
CREATE INDEX "message_by_supersedes" ON "message" ("supersedes") WHERE "supersedes" IS NOT NULL;
CREATE INDEX "message_deadline" ON "message" ("deadline") WHERE "state" IN ('pe', 'aw') AND "deadline" IS NOT NULL;
CREATE INDEX "message_delivered_by_inbox" ON "message" ("inbox", "delivered_at") WHERE "delivered_at" IS NOT NULL;
CREATE INDEX "message_settled_by_inbox" ON "message" ("inbox", "state_since") WHERE "state" IN ('se');
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('ms', 'relation', 'de', 'Dependee'),
  ('ms', 'relation', 'dy', 'Dependency'),
  ('ms', 'relation', 'pe', 'Peer'),
  ('ms', 'relation', 'su', 'Supervisor'),
  ('ms', 'relation', 'sy', 'System'),
  ('ms', 'expectation', 'no', 'Nothing'),
  ('ms', 'expectation', 'ou', 'Outcome'),
  ('ms', 'expectation', 're', 'Reply'),
  ('ms', 'state', 'aw', 'Awaiting'),
  ('ms', 'state', 'dr', 'Dropped'),
  ('ms', 'state', 'pe', 'Pending'),
  ('ms', 'state', 'se', 'Settled'),
  ('ms', 'receiver_kind', 'as', 'AgentSession'),
  ('ms', 'receiver_kind', 'pe', 'Person'),
  ('ms', 'receiver_kind', 'sv', 'Service'),
  ('ms', 'reason', 'cu', 'ConsumerUnreachable'),
  ('ms', 'reason', 'ex', 'Expired'),
  ('ms', 'reason', 'fa', 'Failed'),
  ('ms', 'reason', 'su', 'Superseded'),
  ('ms', 'reason', 'un', 'Undeliverable'),
  ('ms', 'reason', 'wi', 'Withdrawn'),
  ('ms', 'log:edge', 'de', 'Deliver'),
  ('ms', 'log:edge', 'dr', 'Drop'),
  ('ms', 'log:edge', 'se', 'Settle'),
  ('ms', 'log:label', 'aw', 'Awaiting'),
  ('ms', 'log:label', 'dr', 'Dropped'),
  ('ms', 'log:label', 'pe', 'Pending'),
  ('ms', 'log:label', 'se', 'Settled');
CREATE VIEW "message_view" AS SELECT
  "message"."id",
  "message"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."sender") AS "sender",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."inbox") AS "inbox",
  "message"."admitted_seq",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ms' AND "field" = 'relation' AND "code" = "message"."relation") AS "relation",
  "message"."body",
  "message"."in_reply_to",
  "message"."supersedes",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ms' AND "field" = 'expectation' AND "code" = "message"."expectation") AS "expectation",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."expectation_condition") AS "expectation_condition",
  "message"."deadline",
  "message"."unbound_after",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."delivery_condition") AS "delivery_condition",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ms' AND "field" = 'state' AND "code" = "message"."state") AS "state",
  "message"."state_since",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ms' AND "field" = 'receiver_kind' AND "code" = "message"."receiver_kind") AS "receiver_kind",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."receiver_id") AS "receiver_id",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."receiver_host") AS "receiver_host",
  "message"."delivered_at",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ms' AND "field" = 'reason' AND "code" = "message"."reason") AS "reason",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."reason_by") AS "reason_by",
  (SELECT "s" FROM "strings" WHERE "id" = "message"."reason_authority") AS "reason_authority",
  "message"."reason_detail",
  "message"."watermark"
FROM "message";
CREATE VIEW "message_references_view" AS SELECT
  "message_references"."message",
  "message_references"."pos",
  (SELECT "s" FROM "strings" WHERE "id" = "message_references"."address") AS "address",
  "message_references"."revision",
  "message_references"."subject"
FROM "message_references";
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
  ('pm', 'log:edge', 'de', 'Decide'),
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
CREATE TABLE "person" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL
) STRICT;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('pn', 'state', 'ac', 'Active'),
  ('pn', 'log:edge', 'rv', 'Receive'),
  ('pn', 'log:label', 'ac', 'Active');
CREATE VIEW "person_view" AS SELECT
  "person"."id",
  "person"."version",
  (SELECT "name" FROM "codes" WHERE "kind" = 'pn' AND "field" = 'state' AND "code" = "person"."state") AS "state",
  "person"."state_since"
FROM "person";
CREATE TABLE "service" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL
) STRICT;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('sv', 'state', 're', 'Retired'),
  ('sv', 'state', 'ru', 'Running'),
  ('sv', 'log:edge', 'rt', 'Retire'),
  ('sv', 'log:edge', 'rv', 'Receive'),
  ('sv', 'log:label', 're', 'Retired'),
  ('sv', 'log:label', 'ru', 'Running');
CREATE VIEW "service_view" AS SELECT
  "service"."id",
  "service"."version",
  (SELECT "name" FROM "codes" WHERE "kind" = 'sv' AND "field" = 'state' AND "code" = "service"."state") AS "state",
  "service"."state_since"
FROM "service";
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
