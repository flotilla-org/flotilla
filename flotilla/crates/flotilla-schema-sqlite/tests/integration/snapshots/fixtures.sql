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
CREATE TABLE "dossier" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "workflow" BLOB NOT NULL REFERENCES "objects" ("hash"),
  "placement" BLOB REFERENCES "objects" ("hash"),
  "instruction" TEXT,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL
) STRICT;
CREATE TABLE "dossier_inputs" (
  "dossier" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "tag" TEXT NOT NULL,
  "value" TEXT,
  "number" INTEGER,
  PRIMARY KEY ("dossier", "key"),
  FOREIGN KEY ("dossier") REFERENCES "dossier" ("id") ON DELETE CASCADE,
  CHECK (CASE WHEN "tag" = 'c1'
      THEN "value" IS NOT NULL
      AND "number" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c2'
      THEN "number" IS NOT NULL
      AND "value" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c3'
      THEN "value" IS NULL
      AND "number" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c4'
      THEN "value" IS NULL
      AND "number" IS NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE TABLE "dossier_inputs_items" (
  "dossier" INTEGER NOT NULL,
  "inputs_key" TEXT NOT NULL,
  "pos" INTEGER NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("dossier", "inputs_key", "pos"),
  FOREIGN KEY ("dossier", "inputs_key") REFERENCES "dossier_inputs" ("dossier", "key") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "dossier_deliverables" (
  "dossier" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "label" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "kind" TEXT NOT NULL,
  "source" TEXT NOT NULL,
  "source_step" INTEGER REFERENCES "strings" ("id"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  PRIMARY KEY ("dossier", "pos"),
  FOREIGN KEY ("dossier") REFERENCES "dossier" ("id") ON DELETE CASCADE,
  CHECK (CASE WHEN "source" = 'c1'
      THEN "source_step" IS NOT NULL
      END),
  CHECK (CASE WHEN "source" = 'c2'
      THEN "source_step" IS NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE TABLE "dossier_deliverables_evidence" (
  "dossier" INTEGER NOT NULL,
  "deliverables_pos" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  "reference" TEXT NOT NULL,
  "submitted_at" INTEGER NOT NULL,
  "verdict_accepted" INTEGER CHECK ("verdict_accepted" IN (0, 1)),
  "verdict_by" INTEGER REFERENCES "strings" ("id"),
  "verdict_at" INTEGER,
  PRIMARY KEY ("dossier", "deliverables_pos", "pos"),
  FOREIGN KEY ("dossier", "deliverables_pos") REFERENCES "dossier_deliverables" ("dossier", "pos") ON DELETE CASCADE,
  CHECK (CASE WHEN "verdict_accepted" IS NOT NULL
      THEN "verdict_by" IS NOT NULL
      AND "verdict_at" IS NOT NULL
      ELSE "verdict_by" IS NULL
      AND "verdict_at" IS NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE TABLE "dossier_deliverables_evidence_metadata" (
  "dossier" INTEGER NOT NULL,
  "deliverables_pos" INTEGER NOT NULL,
  "evidence_pos" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("dossier", "deliverables_pos", "evidence_pos", "key"),
  FOREIGN KEY ("dossier", "deliverables_pos", "evidence_pos") REFERENCES "dossier_deliverables_evidence" ("dossier", "deliverables_pos", "pos") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('do', 'state', 'c1', 'Open'),
  ('do', 'state', 'c2', 'Delivered'),
  ('do', 'state', 'c3', 'Abandoned'),
  ('do', 'inputs.tag', 'c1', 'Text'),
  ('do', 'inputs.tag', 'c2', 'Number'),
  ('do', 'inputs.tag', 'c3', 'List'),
  ('do', 'inputs.tag', 'c4', 'Unset'),
  ('do', 'deliverables.kind', 'c1', 'ChangeRequest'),
  ('do', 'deliverables.kind', 'c2', 'Artifact'),
  ('do', 'deliverables.source', 'c1', 'Workflow'),
  ('do', 'deliverables.source', 'c2', 'Dispatcher'),
  ('do', 'deliverables.state', 'c1', 'Open'),
  ('do', 'deliverables.state', 'c2', 'Retracted'),
  ('do', 'log:edge', 'c1', 'Deliver'),
  ('do', 'log:edge', 'c2', 'Abandon'),
  ('do', 'log:edge', 'c3', 'Promise'),
  ('do', 'log:edge', 'c4', 'Submit'),
  ('do', 'log:edge', 'c5', 'Retract'),
  ('do', 'log:label', 'c1', 'Open'),
  ('do', 'log:label', 'c2', 'Delivered'),
  ('do', 'log:label', 'c3', 'Abandoned');
CREATE VIEW "dossier_view" AS SELECT
  "dossier"."id",
  "dossier"."version",
  "dossier"."workflow",
  "dossier"."placement",
  "dossier"."instruction",
  (SELECT "name" FROM "codes" WHERE "kind" = 'do' AND "field" = 'state' AND "code" = "dossier"."state") AS "state",
  "dossier"."state_since"
FROM "dossier";
CREATE VIEW "dossier_inputs_view" AS SELECT
  "dossier_inputs"."dossier",
  "dossier_inputs"."key",
  (SELECT "name" FROM "codes" WHERE "kind" = 'do' AND "field" = 'inputs.tag' AND "code" = "dossier_inputs"."tag") AS "tag",
  "dossier_inputs"."value",
  "dossier_inputs"."number"
FROM "dossier_inputs";
CREATE VIEW "dossier_inputs_items_view" AS SELECT
  "dossier_inputs_items"."dossier",
  "dossier_inputs_items"."inputs_key",
  "dossier_inputs_items"."pos",
  "dossier_inputs_items"."value"
FROM "dossier_inputs_items";
CREATE VIEW "dossier_deliverables_view" AS SELECT
  "dossier_deliverables"."dossier",
  "dossier_deliverables"."pos",
  "dossier_deliverables"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "dossier_deliverables"."label") AS "label",
  (SELECT "name" FROM "codes" WHERE "kind" = 'do' AND "field" = 'deliverables.kind' AND "code" = "dossier_deliverables"."kind") AS "kind",
  (SELECT "name" FROM "codes" WHERE "kind" = 'do' AND "field" = 'deliverables.source' AND "code" = "dossier_deliverables"."source") AS "source",
  (SELECT "s" FROM "strings" WHERE "id" = "dossier_deliverables"."source_step") AS "source_step",
  (SELECT "name" FROM "codes" WHERE "kind" = 'do' AND "field" = 'deliverables.state' AND "code" = "dossier_deliverables"."state") AS "state",
  "dossier_deliverables"."state_since"
FROM "dossier_deliverables";
CREATE VIEW "dossier_deliverables_evidence_view" AS SELECT
  "dossier_deliverables_evidence"."dossier",
  "dossier_deliverables_evidence"."deliverables_pos",
  "dossier_deliverables_evidence"."pos",
  "dossier_deliverables_evidence"."version",
  "dossier_deliverables_evidence"."reference",
  "dossier_deliverables_evidence"."submitted_at",
  "dossier_deliverables_evidence"."verdict_accepted",
  (SELECT "s" FROM "strings" WHERE "id" = "dossier_deliverables_evidence"."verdict_by") AS "verdict_by",
  "dossier_deliverables_evidence"."verdict_at"
FROM "dossier_deliverables_evidence";
CREATE VIEW "dossier_deliverables_evidence_metadata_view" AS SELECT
  "dossier_deliverables_evidence_metadata"."dossier",
  "dossier_deliverables_evidence_metadata"."deliverables_pos",
  "dossier_deliverables_evidence_metadata"."evidence_pos",
  "dossier_deliverables_evidence_metadata"."key",
  "dossier_deliverables_evidence_metadata"."value"
FROM "dossier_deliverables_evidence_metadata";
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
CREATE TABLE "referral" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "sender" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "session" INTEGER NOT NULL REFERENCES "resource_identity" ("id"),
  "in_reply_to" INTEGER REFERENCES "resource_identity" ("id"),
  "subject" TEXT,
  "subject_name" TEXT,
  "subject_service" INTEGER REFERENCES "strings" ("id"),
  "subject_number" INTEGER,
  "subject_provider" TEXT,
  "subject_account" TEXT,
  "condition_address" TEXT,
  "condition_address_name" TEXT,
  "condition_address_service" INTEGER REFERENCES "strings" ("id"),
  "condition_address_number" INTEGER,
  "condition_address_provider" TEXT,
  "condition_address_account" TEXT,
  "condition_operator" TEXT,
  "condition_literal" TEXT,
  "sent_at" INTEGER,
  "seq" INTEGER NOT NULL,
  "ordinal" INTEGER NOT NULL,
  "phase" TEXT NOT NULL,
  "phase_since" INTEGER NOT NULL,
  CHECK (CASE WHEN "subject" = 'c1'
      THEN "subject_name" IS NOT NULL
      AND "subject_service" IS NULL
      AND "subject_number" IS NULL
      AND "subject_provider" IS NULL
      AND "subject_account" IS NULL
      END),
  CHECK (CASE WHEN "subject" = 'c2'
      THEN "subject_service" IS NOT NULL
      AND "subject_number" IS NOT NULL
      AND "subject_name" IS NULL
      AND "subject_provider" IS NULL
      AND "subject_account" IS NULL
      END),
  CHECK (CASE WHEN "subject" = 'c3'
      THEN "subject_provider" IS NOT NULL
      AND "subject_account" IS NOT NULL
      AND "subject_name" IS NULL
      AND "subject_service" IS NULL
      AND "subject_number" IS NULL
      END),
  CHECK (CASE WHEN "subject" IS NOT NULL
      THEN 1
      ELSE "subject_name" IS NULL
      AND "subject_service" IS NULL
      AND "subject_number" IS NULL
      AND "subject_provider" IS NULL
      AND "subject_account" IS NULL
      END),
  CHECK (CASE WHEN "condition_address" = 'c1'
      THEN "condition_address_name" IS NOT NULL
      AND "condition_address_service" IS NULL
      AND "condition_address_number" IS NULL
      AND "condition_address_provider" IS NULL
      AND "condition_address_account" IS NULL
      END),
  CHECK (CASE WHEN "condition_address" = 'c2'
      THEN "condition_address_service" IS NOT NULL
      AND "condition_address_number" IS NOT NULL
      AND "condition_address_name" IS NULL
      AND "condition_address_provider" IS NULL
      AND "condition_address_account" IS NULL
      END),
  CHECK (CASE WHEN "condition_address" = 'c3'
      THEN "condition_address_provider" IS NOT NULL
      AND "condition_address_account" IS NOT NULL
      AND "condition_address_name" IS NULL
      AND "condition_address_service" IS NULL
      AND "condition_address_number" IS NULL
      END),
  CHECK (CASE WHEN "condition_address" IS NOT NULL
      THEN "condition_operator" IS NOT NULL
      AND "condition_literal" IS NOT NULL
      ELSE "condition_address_name" IS NULL
      AND "condition_address_service" IS NULL
      AND "condition_address_number" IS NULL
      AND "condition_address_provider" IS NULL
      AND "condition_address_account" IS NULL
      AND "condition_operator" IS NULL
      AND "condition_literal" IS NULL
      END)
) STRICT;
CREATE TABLE "referral_references" (
  "referral" INTEGER NOT NULL,
  "pos" INTEGER NOT NULL,
  "tag" TEXT NOT NULL,
  "service" INTEGER REFERENCES "strings" ("id"),
  "scope" TEXT,
  "number" INTEGER,
  "revision" TEXT,
  "repository" INTEGER REFERENCES "resource_identity" ("id"),
  "name" TEXT,
  "resource" INTEGER REFERENCES "resource_identity" ("id"),
  "id" TEXT,
  PRIMARY KEY ("referral", "pos"),
  FOREIGN KEY ("referral") REFERENCES "referral" ("id") ON DELETE CASCADE,
  CHECK (CASE WHEN "tag" = 'c1'
      THEN "service" IS NOT NULL
      AND "scope" IS NOT NULL
      AND "number" IS NOT NULL
      AND "revision" IS NOT NULL
      AND "repository" IS NULL
      AND "name" IS NULL
      AND "resource" IS NULL
      AND "id" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c2'
      THEN "revision" IS NOT NULL
      AND "repository" IS NOT NULL
      AND "service" IS NULL
      AND "scope" IS NULL
      AND "number" IS NULL
      AND "name" IS NULL
      AND "resource" IS NULL
      AND "id" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c3'
      THEN "revision" IS NOT NULL
      AND "repository" IS NOT NULL
      AND "name" IS NOT NULL
      AND "service" IS NULL
      AND "scope" IS NULL
      AND "number" IS NULL
      AND "resource" IS NULL
      AND "id" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c4'
      THEN "revision" IS NOT NULL
      AND "resource" IS NOT NULL
      AND "service" IS NULL
      AND "scope" IS NULL
      AND "number" IS NULL
      AND "repository" IS NULL
      AND "name" IS NULL
      AND "id" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c5'
      THEN "service" IS NOT NULL
      AND "scope" IS NOT NULL
      AND "number" IS NOT NULL
      AND "revision" IS NOT NULL
      AND "repository" IS NULL
      AND "name" IS NULL
      AND "resource" IS NULL
      AND "id" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c6'
      THEN "service" IS NOT NULL
      AND "scope" IS NOT NULL
      AND "revision" IS NOT NULL
      AND "id" IS NOT NULL
      AND "number" IS NULL
      AND "repository" IS NULL
      AND "name" IS NULL
      AND "resource" IS NULL
      END),
  CHECK (CASE WHEN "tag" = 'c7'
      THEN "revision" IS NOT NULL
      AND "resource" IS NOT NULL
      AND "service" IS NULL
      AND "scope" IS NULL
      AND "number" IS NULL
      AND "repository" IS NULL
      AND "name" IS NULL
      AND "id" IS NULL
      END)
) STRICT, WITHOUT ROWID;
CREATE INDEX "referral_by_reply" ON "referral" ("in_reply_to") WHERE "in_reply_to" IS NOT NULL;
CREATE INDEX "referral_by_session" ON "referral" ("session", "seq");
CREATE INDEX "referral_references_repository_ref" ON "referral_references" ("repository") WHERE "repository" IS NOT NULL;
CREATE INDEX "referral_references_resource_ref" ON "referral_references" ("resource") WHERE "resource" IS NOT NULL;
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('rf', 'subject', 'c1', 'Convoy'),
  ('rf', 'subject', 'c2', 'ChangeRequest'),
  ('rf', 'subject', 'c3', 'Usage'),
  ('rf', 'condition_address', 'c1', 'Convoy'),
  ('rf', 'condition_address', 'c2', 'ChangeRequest'),
  ('rf', 'condition_address', 'c3', 'Usage'),
  ('rf', 'condition_operator', 'c1', 'Equal'),
  ('rf', 'condition_operator', 'c2', 'LessThan'),
  ('rf', 'condition_operator', 'c3', 'GreaterThan'),
  ('rf', 'phase', 'c1', 'Draft'),
  ('rf', 'phase', 'c2', 'Sent'),
  ('rf', 'phase', 'c3', 'Read'),
  ('rf', 'references.tag', 'c1', 'ChangeRequest'),
  ('rf', 'references.tag', 'c2', 'Commit'),
  ('rf', 'references.tag', 'c3', 'Ref'),
  ('rf', 'references.tag', 'c4', 'Artifact'),
  ('rf', 'references.tag', 'c5', 'Issue'),
  ('rf', 'references.tag', 'c6', 'Comment'),
  ('rf', 'references.tag', 'c7', 'ControlRecord'),
  ('rf', 'log:edge', 'c1', 'Send'),
  ('rf', 'log:edge', 'c2', 'Read'),
  ('rf', 'log:edge', 'c3', 'Amend'),
  ('rf', 'log:label', 'c1', 'Draft'),
  ('rf', 'log:label', 'c2', 'Sent'),
  ('rf', 'log:label', 'c3', 'Read');
CREATE VIEW "referral_view" AS SELECT
  "referral"."id",
  "referral"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "referral"."sender") AS "sender",
  "referral"."session",
  "referral"."in_reply_to",
  (SELECT "name" FROM "codes" WHERE "kind" = 'rf' AND "field" = 'subject' AND "code" = "referral"."subject") AS "subject",
  "referral"."subject_name",
  (SELECT "s" FROM "strings" WHERE "id" = "referral"."subject_service") AS "subject_service",
  "referral"."subject_number",
  "referral"."subject_provider",
  "referral"."subject_account",
  (SELECT "name" FROM "codes" WHERE "kind" = 'rf' AND "field" = 'condition_address' AND "code" = "referral"."condition_address") AS "condition_address",
  "referral"."condition_address_name",
  (SELECT "s" FROM "strings" WHERE "id" = "referral"."condition_address_service") AS "condition_address_service",
  "referral"."condition_address_number",
  "referral"."condition_address_provider",
  "referral"."condition_address_account",
  (SELECT "name" FROM "codes" WHERE "kind" = 'rf' AND "field" = 'condition_operator' AND "code" = "referral"."condition_operator") AS "condition_operator",
  "referral"."condition_literal",
  "referral"."sent_at",
  "referral"."seq",
  "referral"."ordinal",
  (SELECT "name" FROM "codes" WHERE "kind" = 'rf' AND "field" = 'phase' AND "code" = "referral"."phase") AS "phase",
  "referral"."phase_since"
FROM "referral";
CREATE VIEW "referral_references_view" AS SELECT
  "referral_references"."referral",
  "referral_references"."pos",
  (SELECT "name" FROM "codes" WHERE "kind" = 'rf' AND "field" = 'references.tag' AND "code" = "referral_references"."tag") AS "tag",
  (SELECT "s" FROM "strings" WHERE "id" = "referral_references"."service") AS "service",
  "referral_references"."scope",
  "referral_references"."number",
  "referral_references"."revision",
  "referral_references"."repository",
  "referral_references"."name",
  "referral_references"."resource",
  "referral_references"."id"
FROM "referral_references";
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
CREATE TABLE "ticket" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "queue" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "title" TEXT NOT NULL,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "priority" INTEGER,
  "owner" INTEGER REFERENCES "strings" ("id"),
  "hold_by" TEXT,
  "hold_until" INTEGER,
  "reason" TEXT,
  "closed_by" INTEGER REFERENCES "strings" ("id"),
  "signature_who" INTEGER REFERENCES "strings" ("id"),
  "signature_at" INTEGER,
  CHECK (CASE WHEN "hold_by" IS NOT NULL
      THEN "hold_until" IS NOT NULL
      ELSE "hold_until" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'c1'
      THEN "priority" IS NULL
      AND "owner" IS NULL
      AND "hold_by" IS NULL
      AND "hold_until" IS NULL
      AND "reason" IS NULL
      AND "closed_by" IS NULL
      AND "signature_who" IS NULL
      AND "signature_at" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'c2'
      THEN "priority" IS NOT NULL
      AND "reason" IS NULL
      AND "closed_by" IS NULL
      AND "signature_who" IS NULL
      AND "signature_at" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'c3'
      THEN "priority" IS NOT NULL
      AND "reason" IS NOT NULL
      AND "closed_by" IS NOT NULL
      AND "signature_who" IS NOT NULL
      AND "signature_at" IS NOT NULL
      AND "owner" IS NULL
      AND "hold_by" IS NULL
      AND "hold_until" IS NULL
      END)
) STRICT;
CREATE TABLE "ticket_assignees" (
  "ticket" INTEGER NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("ticket", "value"),
  FOREIGN KEY ("ticket") REFERENCES "ticket" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "ticket_notes" (
  "ticket" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("ticket", "key"),
  FOREIGN KEY ("ticket") REFERENCES "ticket" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX "ticket_open_by_queue" ON "ticket" ("queue") WHERE "state" IN ('c2');
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('tk', 'state', 'c1', 'Draft'),
  ('tk', 'state', 'c2', 'Open'),
  ('tk', 'state', 'c3', 'Closed'),
  ('tk', 'log:edge', 'c1', 'Edit'),
  ('tk', 'log:edge', 'c2', 'Move'),
  ('tk', 'log:label', 'c1', 'Draft'),
  ('tk', 'log:label', 'c2', 'Open'),
  ('tk', 'log:label', 'c3', 'Closed');
CREATE VIEW "ticket_view" AS SELECT
  "ticket"."id",
  "ticket"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "ticket"."queue") AS "queue",
  "ticket"."title",
  (SELECT "name" FROM "codes" WHERE "kind" = 'tk' AND "field" = 'state' AND "code" = "ticket"."state") AS "state",
  "ticket"."state_since",
  "ticket"."priority",
  (SELECT "s" FROM "strings" WHERE "id" = "ticket"."owner") AS "owner",
  "ticket"."hold_by",
  "ticket"."hold_until",
  "ticket"."reason",
  (SELECT "s" FROM "strings" WHERE "id" = "ticket"."closed_by") AS "closed_by",
  (SELECT "s" FROM "strings" WHERE "id" = "ticket"."signature_who") AS "signature_who",
  "ticket"."signature_at"
FROM "ticket";
CREATE VIEW "ticket_assignees_view" AS SELECT
  "ticket_assignees"."ticket",
  "ticket_assignees"."value"
FROM "ticket_assignees";
CREATE VIEW "ticket_notes_view" AS SELECT
  "ticket_notes"."ticket",
  "ticket_notes"."key",
  "ticket_notes"."value"
FROM "ticket_notes";
CREATE TABLE "terminal_session" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "vessel" INTEGER NOT NULL REFERENCES "resource_identity" ("id"),
  "role" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "ordinal" INTEGER NOT NULL,
  "pool" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "cwd" TEXT NOT NULL,
  "source" TEXT NOT NULL,
  "source_command" TEXT,
  "source_selector" INTEGER REFERENCES "strings" ("id"),
  "source_brief" BLOB REFERENCES "objects" ("hash"),
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "failures" INTEGER,
  "last_failure_at" INTEGER,
  "last_failure_cause_category" TEXT,
  "last_failure_cause_detail" TEXT,
  "last_failure_retryable" INTEGER CHECK ("last_failure_retryable" IN (0, 1)),
  "identity" TEXT,
  "ending" TEXT,
  "ending_reason" TEXT,
  "cause_category" TEXT,
  "cause_detail" TEXT,
  CHECK (CASE WHEN "source" = 'c1'
      THEN "source_command" IS NOT NULL
      AND "source_selector" IS NULL
      AND "source_brief" IS NULL
      END),
  CHECK (CASE WHEN "source" = 'c2'
      THEN "source_selector" IS NOT NULL
      AND "source_brief" IS NOT NULL
      AND "source_command" IS NULL
      END),
  CHECK (CASE WHEN "last_failure_at" IS NOT NULL
      THEN "last_failure_cause_category" IS NOT NULL
      AND "last_failure_cause_detail" IS NOT NULL
      AND "last_failure_retryable" IS NOT NULL
      ELSE "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'rl'
      THEN "ending_reason" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'lo'
      THEN "ending_reason" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'fa'
      THEN "ending_reason" IS NOT NULL
      END),
  CHECK (CASE WHEN "state" = 'rq'
      THEN "failures" IS NOT NULL
      AND "identity" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'rl'
      THEN "identity" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'rg'
      THEN "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'go'
      THEN "ending" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "identity" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'gu'
      THEN "cause_category" IS NOT NULL
      AND "cause_detail" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "identity" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      END)
) STRICT;
CREATE TABLE "terminal_session_env" (
  "terminal_session" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("terminal_session", "key"),
  FOREIGN KEY ("terminal_session") REFERENCES "terminal_session" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE "terminal_session_labels" (
  "terminal_session" INTEGER NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("terminal_session", "value"),
  FOREIGN KEY ("terminal_session") REFERENCES "terminal_session" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX "terminal_session_by_vessel" ON "terminal_session" ("vessel", "ordinal");
CREATE INDEX "terminal_session_live_by_pool" ON "terminal_session" ("pool") WHERE "state" IN ('rq', 'rl');
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('ts', 'source', 'c1', 'Tool'),
  ('ts', 'source', 'c2', 'Agent'),
  ('ts', 'state', 'go', 'Gone'),
  ('ts', 'state', 'gu', 'GaveUp'),
  ('ts', 'state', 'rg', 'Releasing'),
  ('ts', 'state', 'rl', 'Realised'),
  ('ts', 'state', 'rq', 'Requested'),
  ('ts', 'last_failure_cause_category', 'ex', 'External'),
  ('ts', 'last_failure_cause_category', 'mc', 'Misconfigured'),
  ('ts', 'last_failure_cause_category', 'mx', 'MissingCapability'),
  ('ts', 'last_failure_cause_category', 'rf', 'Refused'),
  ('ts', 'last_failure_cause_category', 'tr', 'Transient'),
  ('ts', 'ending', 'fa', 'Failed'),
  ('ts', 'ending', 'lo', 'Lost'),
  ('ts', 'ending', 'rl', 'Released'),
  ('ts', 'cause_category', 'ex', 'External'),
  ('ts', 'cause_category', 'mc', 'Misconfigured'),
  ('ts', 'cause_category', 'mx', 'MissingCapability'),
  ('ts', 'cause_category', 'rf', 'Refused'),
  ('ts', 'cause_category', 'tr', 'Transient'),
  ('ts', 'log:edge', 'at', 'Attempted'),
  ('ts', 'log:edge', 'br', 'BeginRelease'),
  ('ts', 'log:edge', 'fe', 'FailedEarly'),
  ('ts', 'log:edge', 'gu', 'GiveUp'),
  ('ts', 'log:edge', 'rl', 'Realise'),
  ('ts', 'log:edge', 'rs', 'Release'),
  ('ts', 'log:edge', 'va', 'Vanish'),
  ('ts', 'log:label', 'go', 'Gone'),
  ('ts', 'log:label', 'gu', 'GaveUp'),
  ('ts', 'log:label', 'rg', 'Releasing'),
  ('ts', 'log:label', 'rl', 'Realised'),
  ('ts', 'log:label', 'rq', 'Requested');
CREATE VIEW "terminal_session_view" AS SELECT
  "terminal_session"."id",
  "terminal_session"."version",
  "terminal_session"."vessel",
  (SELECT "s" FROM "strings" WHERE "id" = "terminal_session"."role") AS "role",
  "terminal_session"."ordinal",
  (SELECT "s" FROM "strings" WHERE "id" = "terminal_session"."pool") AS "pool",
  "terminal_session"."cwd",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ts' AND "field" = 'source' AND "code" = "terminal_session"."source") AS "source",
  "terminal_session"."source_command",
  (SELECT "s" FROM "strings" WHERE "id" = "terminal_session"."source_selector") AS "source_selector",
  "terminal_session"."source_brief",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ts' AND "field" = 'state' AND "code" = "terminal_session"."state") AS "state",
  "terminal_session"."state_since",
  "terminal_session"."failures",
  "terminal_session"."last_failure_at",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ts' AND "field" = 'last_failure_cause_category' AND "code" = "terminal_session"."last_failure_cause_category") AS "last_failure_cause_category",
  "terminal_session"."last_failure_cause_detail",
  "terminal_session"."last_failure_retryable",
  "terminal_session"."identity",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ts' AND "field" = 'ending' AND "code" = "terminal_session"."ending") AS "ending",
  "terminal_session"."ending_reason",
  (SELECT "name" FROM "codes" WHERE "kind" = 'ts' AND "field" = 'cause_category' AND "code" = "terminal_session"."cause_category") AS "cause_category",
  "terminal_session"."cause_detail"
FROM "terminal_session";
CREATE VIEW "terminal_session_env_view" AS SELECT
  "terminal_session_env"."terminal_session",
  "terminal_session_env"."key",
  "terminal_session_env"."value"
FROM "terminal_session_env";
CREATE VIEW "terminal_session_labels_view" AS SELECT
  "terminal_session_labels"."terminal_session",
  "terminal_session_labels"."value"
FROM "terminal_session_labels";
CREATE TABLE "vessel" (
  "id" INTEGER PRIMARY KEY REFERENCES "resource_identity" ("id"),
  "version" INTEGER NOT NULL,
  "launch_of" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "launch" INTEGER NOT NULL,
  "convoy" INTEGER NOT NULL REFERENCES "resource_identity" ("id"),
  "class" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "priority" INTEGER NOT NULL,
  "host" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "realisation" TEXT,
  "state" TEXT NOT NULL,
  "state_since" INTEGER NOT NULL,
  "failures" INTEGER,
  "last_failure_at" INTEGER,
  "last_failure_cause_category" TEXT,
  "last_failure_cause_detail" TEXT,
  "last_failure_retryable" INTEGER CHECK ("last_failure_retryable" IN (0, 1)),
  "identity" TEXT,
  "ending" TEXT,
  "ending_reason" TEXT,
  "cause_category" TEXT,
  "cause_detail" TEXT,
  CHECK (CASE WHEN "last_failure_at" IS NOT NULL
      THEN "last_failure_cause_category" IS NOT NULL
      AND "last_failure_cause_detail" IS NOT NULL
      AND "last_failure_retryable" IS NOT NULL
      ELSE "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'rl'
      THEN "ending_reason" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'lo'
      THEN "ending_reason" IS NULL
      END),
  CHECK (CASE WHEN "ending" = 'fa'
      THEN "ending_reason" IS NOT NULL
      END),
  CHECK (CASE WHEN "state" = 'rq'
      THEN "failures" IS NOT NULL
      AND "identity" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'rl'
      THEN "identity" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'rg'
      THEN "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'go'
      THEN "ending" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "identity" IS NULL
      AND "cause_category" IS NULL
      AND "cause_detail" IS NULL
      END),
  CHECK (CASE WHEN "state" = 'gu'
      THEN "cause_category" IS NOT NULL
      AND "cause_detail" IS NOT NULL
      AND "failures" IS NULL
      AND "last_failure_at" IS NULL
      AND "last_failure_cause_category" IS NULL
      AND "last_failure_cause_detail" IS NULL
      AND "last_failure_retryable" IS NULL
      AND "identity" IS NULL
      AND "ending" IS NULL
      AND "ending_reason" IS NULL
      END)
) STRICT;
CREATE TABLE "vessel_units" (
  "vessel" INTEGER NOT NULL,
  "key" TEXT NOT NULL,
  "value" INTEGER NOT NULL,
  PRIMARY KEY ("vessel", "key"),
  FOREIGN KEY ("vessel") REFERENCES "vessel" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX "vessel_by_launch" ON "vessel" ("convoy", "launch_of", "launch");
CREATE INDEX "vessel_live" ON "vessel" ("state_since") WHERE "state" IN ('rq', 'rl', 'rg');
CREATE INDEX "vessel_live_by_host_realisation" ON "vessel" ("host", "realisation") WHERE "state" IN ('rq', 'rl', 'rg');
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES
  ('ve', 'realisation', 'dd', 'Drydock'),
  ('ve', 'realisation', 'dv', 'DockerPerVessel'),
  ('ve', 'realisation', 'hd', 'HostDirect'),
  ('ve', 'state', 'go', 'Gone'),
  ('ve', 'state', 'gu', 'GaveUp'),
  ('ve', 'state', 'rg', 'Releasing'),
  ('ve', 'state', 'rl', 'Realised'),
  ('ve', 'state', 'rq', 'Requested'),
  ('ve', 'last_failure_cause_category', 'ex', 'External'),
  ('ve', 'last_failure_cause_category', 'mc', 'Misconfigured'),
  ('ve', 'last_failure_cause_category', 'mx', 'MissingCapability'),
  ('ve', 'last_failure_cause_category', 'rf', 'Refused'),
  ('ve', 'last_failure_cause_category', 'tr', 'Transient'),
  ('ve', 'ending', 'fa', 'Failed'),
  ('ve', 'ending', 'lo', 'Lost'),
  ('ve', 'ending', 'rl', 'Released'),
  ('ve', 'cause_category', 'ex', 'External'),
  ('ve', 'cause_category', 'mc', 'Misconfigured'),
  ('ve', 'cause_category', 'mx', 'MissingCapability'),
  ('ve', 'cause_category', 'rf', 'Refused'),
  ('ve', 'cause_category', 'tr', 'Transient'),
  ('ve', 'log:edge', 'at', 'Attempted'),
  ('ve', 'log:edge', 'br', 'BeginRelease'),
  ('ve', 'log:edge', 'fe', 'FailedEarly'),
  ('ve', 'log:edge', 'gu', 'GiveUp'),
  ('ve', 'log:edge', 'rl', 'Realise'),
  ('ve', 'log:edge', 'rs', 'Release'),
  ('ve', 'log:edge', 'va', 'Vanish'),
  ('ve', 'log:label', 'go', 'Gone'),
  ('ve', 'log:label', 'gu', 'GaveUp'),
  ('ve', 'log:label', 'rg', 'Releasing'),
  ('ve', 'log:label', 'rl', 'Realised'),
  ('ve', 'log:label', 'rq', 'Requested');
CREATE VIEW "vessel_view" AS SELECT
  "vessel"."id",
  "vessel"."version",
  (SELECT "s" FROM "strings" WHERE "id" = "vessel"."launch_of") AS "launch_of",
  "vessel"."launch",
  "vessel"."convoy",
  (SELECT "s" FROM "strings" WHERE "id" = "vessel"."class") AS "class",
  "vessel"."priority",
  (SELECT "s" FROM "strings" WHERE "id" = "vessel"."host") AS "host",
  (SELECT "name" FROM "codes" WHERE "kind" = 've' AND "field" = 'realisation' AND "code" = "vessel"."realisation") AS "realisation",
  (SELECT "name" FROM "codes" WHERE "kind" = 've' AND "field" = 'state' AND "code" = "vessel"."state") AS "state",
  "vessel"."state_since",
  "vessel"."failures",
  "vessel"."last_failure_at",
  (SELECT "name" FROM "codes" WHERE "kind" = 've' AND "field" = 'last_failure_cause_category' AND "code" = "vessel"."last_failure_cause_category") AS "last_failure_cause_category",
  "vessel"."last_failure_cause_detail",
  "vessel"."last_failure_retryable",
  "vessel"."identity",
  (SELECT "name" FROM "codes" WHERE "kind" = 've' AND "field" = 'ending' AND "code" = "vessel"."ending") AS "ending",
  "vessel"."ending_reason",
  (SELECT "name" FROM "codes" WHERE "kind" = 've' AND "field" = 'cause_category' AND "code" = "vessel"."cause_category") AS "cause_category",
  "vessel"."cause_detail"
FROM "vessel";
CREATE VIEW "vessel_units_view" AS SELECT
  "vessel_units"."vessel",
  "vessel_units"."key",
  "vessel_units"."value"
FROM "vessel_units";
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
