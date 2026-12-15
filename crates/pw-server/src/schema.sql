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
CREATE TABLE IF NOT EXISTS blobs (
    id BLOB PRIMARY KEY, uploaded TEXT NOT NULL, size INTEGER NOT NULL, removed INTEGER NOT NULL DEFAULT 0
);
-- 只会整条记录清除，所以存所有版本引用的并集。
CREATE TABLE IF NOT EXISTS refs (
    record_id BLOB NOT NULL, blob_id BLOB NOT NULL REFERENCES blobs(id),
    PRIMARY KEY(record_id,blob_id)
);
CREATE INDEX IF NOT EXISTS by_blob ON refs(blob_id);
