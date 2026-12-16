PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA secure_delete = ON;

CREATE TABLE IF NOT EXISTS setup (
    id INTEGER PRIMARY KEY CHECK(id=1), digest BLOB NOT NULL, expires TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS account (
    id INTEGER PRIMARY KEY CHECK(id=1), info TEXT NOT NULL, last_sync TEXT
);
CREATE TABLE IF NOT EXISTS devices (
    id BLOB PRIMARY KEY, info TEXT NOT NULL, digest BLOB NOT NULL,
    created TEXT NOT NULL, last_seen TEXT
);
CREATE TABLE IF NOT EXISTS enrollments (
    id BLOB PRIMARY KEY, info TEXT NOT NULL, pairing BLOB NOT NULL, poll BLOB NOT NULL,
    created TEXT NOT NULL, expires TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
    device_id BLOB
);
CREATE UNIQUE INDEX IF NOT EXISTS live_codes ON enrollments(pairing) WHERE status='pending';

CREATE TABLE IF NOT EXISTS requests (subject TEXT NOT NULL, expires TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS request_window ON requests(subject, expires);

-- 版本和彻底删除共用一条序列。删除事件没有 payload，旧版本物理删除。
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, record_id BLOB NOT NULL, payload TEXT,
    version INTEGER, device_id BLOB, created TEXT NOT NULL, trashed_at TEXT,
    UNIQUE(record_id,version)
);
CREATE INDEX IF NOT EXISTS trash ON events(trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS record_history ON events(record_id,seq);
CREATE INDEX IF NOT EXISTS group_history ON events(json_extract(payload,'$.group_id'),seq);
CREATE TABLE IF NOT EXISTS blobs (
    id BLOB PRIMARY KEY, uploaded TEXT NOT NULL, size INTEGER NOT NULL, removed INTEGER NOT NULL DEFAULT 0
);
-- 只会整条记录清除，所以存所有版本引用的并集。
CREATE TABLE IF NOT EXISTS refs (
    record_id BLOB NOT NULL, blob_id BLOB NOT NULL REFERENCES blobs(id),
    PRIMARY KEY(record_id,blob_id)
);
CREATE INDEX IF NOT EXISTS by_blob ON refs(blob_id);

CREATE TABLE IF NOT EXISTS share_groups (
    group_id BLOB PRIMARY KEY NOT NULL, gk_version INTEGER NOT NULL, rotation_id BLOB UNIQUE
);
CREATE TABLE IF NOT EXISTS members (
    member_id BLOB PRIMARY KEY NOT NULL, member_name TEXT NOT NULL,
    member_enc BLOB NOT NULL, member_sign BLOB NOT NULL, mac BLOB NOT NULL,
    signature BLOB NOT NULL, token_hash BLOB UNIQUE,
    state TEXT NOT NULL CHECK(state IN ('pending','active','rejected','cancelled','expired','left','removed')),
    joined_at TEXT, last_sync_at TEXT
);
CREATE TABLE IF NOT EXISTS invites (
    inv BLOB PRIMARY KEY NOT NULL, group_id BLOB NOT NULL REFERENCES share_groups(group_id),
    role TEXT NOT NULL CHECK(role IN ('read','edit')), auth_hash BLOB, owner_card BLOB NOT NULL,
    expires_at TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('preparing','open','pending','approved','rejected','cancelled','expired')),
    member_id BLOB UNIQUE REFERENCES members(member_id), nonce BLOB, owner_signature BLOB,
    failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK(failed_attempts BETWEEN 0 AND 5), status_until TEXT
);
CREATE INDEX IF NOT EXISTS invite_deadlines ON invites(state,expires_at);
CREATE TABLE IF NOT EXISTS memberships (
    member_id BLOB PRIMARY KEY NOT NULL REFERENCES members(member_id),
    group_id BLOB NOT NULL REFERENCES share_groups(group_id), role TEXT NOT NULL CHECK(role IN ('read','edit')),
    joined_seq INTEGER NOT NULL, share_version INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS group_members ON memberships(group_id);
CREATE TABLE IF NOT EXISTS rotation_records (
    rotation_id BLOB NOT NULL REFERENCES share_groups(rotation_id), batch_id BLOB NOT NULL,
    record_id BLOB NOT NULL, payload TEXT NOT NULL, created_at TEXT NOT NULL,
    PRIMARY KEY(rotation_id,batch_id,record_id)
);
CREATE TABLE IF NOT EXISTS shared_uploads (
    blob_id BLOB PRIMARY KEY NOT NULL REFERENCES blobs(id), member_id BLOB NOT NULL REFERENCES members(member_id)
);
-- 设备作废后仍保留编号，历史事件的写入者不能变成成员。
CREATE TABLE IF NOT EXISTS retired_devices (id BLOB PRIMARY KEY NOT NULL);
CREATE TABLE IF NOT EXISTS discarded_batches (
    rotation_id BLOB NOT NULL REFERENCES share_groups(rotation_id), batch_id BLOB NOT NULL,
    PRIMARY KEY(rotation_id,batch_id)
);
