PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE body (halted INTEGER NOT NULL, resumed INTEGER NOT NULL);
INSERT INTO body VALUES(1,0);
CREATE TABLE spec (
    one INTEGER PRIMARY KEY CHECK (one = 0),
    revision INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    -- How long events are kept, as the spec says it.
    max_bytes INTEGER NOT NULL,
    max_age_ms INTEGER NOT NULL
);
CREATE TABLE event (id INTEGER PRIMARY KEY AUTOINCREMENT, ns INTEGER NOT NULL, data BLOB NOT NULL);
INSERT INTO event VALUES(1,1798899437102349021,x'120361726d1a04756e6974220b08ed8de4d90610ddf1e6309a01300a0361726d10011a27120861726d2e6c6566741a0361726d22160a126e657665722e7365656e2f6c696d622f76311002');
INSERT INTO event VALUES(2,1798899437102764369,x'1204636f72651a05696e707574220b08ed8de4d90610d19e8031521a0a046d696e6412120801100b1a0c0a06706572736f6e10011a00');
INSERT INTO event VALUES(3,1798899437102984299,x'1204636f72651a0468616c74220b08ed8de4d90610ebd48d31a2010408012001');
CREATE TABLE kept (bytes INTEGER NOT NULL);
INSERT INTO kept VALUES(161);
CREATE TABLE unit (name TEXT PRIMARY KEY, mark INTEGER NOT NULL);
INSERT INTO unit VALUES('arm',3);
CREATE TABLE device (
    unit TEXT NOT NULL,
    place INTEGER NOT NULL,
    name TEXT NOT NULL,
    kind BLOB NOT NULL,
    PRIMARY KEY (unit, place)
);
INSERT INTO device VALUES('arm',0,'left',x'0a126e657665722e7365656e2f6c696d622f76311002190700000000000000');
CREATE TABLE action (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    unit TEXT NOT NULL,
    device TEXT NOT NULL,
    retry INTEGER NOT NULL,
    ends_with_device INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    -- The action that it serves. NULL: none.
    under_origin INTEGER,
    under_number INTEGER,
    takes_pieces INTEGER NOT NULL,
    sender TEXT NOT NULL,
    -- The thing keeps something of it for its sender.
    keeps INTEGER NOT NULL,
    -- Its sender was told that nobody can tell, and whether the state of the sender holds that.
    unknown INTEGER NOT NULL,
    settled INTEGER NOT NULL,
    -- SHA-256 of what it asks for.
    digest BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
INSERT INTO "action" VALUES(5,1,'arm','left',0,0,1,NULL,NULL,0,'mind',0,0,0,x'0909090909090909090909090909090909090909090909090909090909090909');
INSERT INTO "action" VALUES(5,2,'arm','left',0,0,1,NULL,NULL,0,'mind',0,0,0,x'0909090909090909090909090909090909090909090909090909090909090909');
CREATE TABLE ending (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    retry INTEGER NOT NULL,
    unit TEXT NOT NULL,
    keeps INTEGER NOT NULL,
    what BLOB NOT NULL,
    -- SHA-256 of what the action asked for.
    digest BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
CREATE TABLE speech (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    brain TEXT NOT NULL,
    say BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
CREATE TABLE memory_unit (part TEXT NOT NULL, unit TEXT NOT NULL, PRIMARY KEY (part, unit));
INSERT INTO memory_unit VALUES('mind','arm');
CREATE TABLE erasure (
    origin INTEGER NOT NULL,
    unit TEXT NOT NULL,
    part TEXT NOT NULL,
    PRIMARY KEY (origin, unit)
);
CREATE TABLE memory (
    part TEXT PRIMARY KEY,
    origin INTEGER NOT NULL,
    last_input INTEGER NOT NULL,
    last_record INTEGER NOT NULL,
    -- The highest number of an action that it has sent: none is started again under it or a lower one.
    last_action INTEGER NOT NULL
);
INSERT INTO memory VALUES('mind',5,1,1,2);
CREATE TABLE key (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,
    digest BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
INSERT INTO "key" VALUES('mind',1,'one',x'5fab12722a8ba5aaef0c2b6e7c041834fdbb22b136ad50913b6a2e6ac3b974aa');
CREATE TABLE input (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,
    ns INTEGER NOT NULL,
    source TEXT NOT NULL,
    trusted INTEGER NOT NULL,
    what INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
INSERT INTO input VALUES('mind',1,'one',11,'person',1,0,x'6869');
CREATE TABLE state (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    snapshot INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
INSERT INTO state VALUES('mind',1,1,x'7374617465');
PRAGMA writable_schema=ON;
CREATE TABLE IF NOT EXISTS sqlite_sequence(name,seq);
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('event',3);
PRAGMA writable_schema=OFF;
COMMIT;
PRAGMA user_version=1;
