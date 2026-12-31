-- People call a network a space. It has a key now, one word that leads a device there. This is
-- the secret in it, which the server must know to compare.
--
-- It is NULL only in a database from before, and only until the program has filled it in, in the
-- same transaction. SQLite could do that, but its random numbers are not meant for secrets.
ALTER TABLE network ADD COLUMN join_secret BLOB CHECK (length(join_secret) = 16);

CREATE TRIGGER a_space_always_has_a_secret
BEFORE INSERT ON network WHEN NEW.join_secret IS NULL
BEGIN SELECT RAISE(ABORT, 'a space needs a secret'); END;

CREATE TRIGGER a_space_keeps_a_secret
BEFORE UPDATE ON network WHEN NEW.join_secret IS NULL
BEGIN SELECT RAISE(ABORT, 'a space needs a secret'); END;

-- 'key': whoever has the key is in. 'approval': the admin decides about each device.
ALTER TABLE network ADD COLUMN admission TEXT NOT NULL DEFAULT 'approval'
    CHECK (admission IN ('key', 'approval'));

-- What every member may do with every other one, without a row in "rule". The services are
-- those of a rule, always written in this order.
ALTER TABLE network ADD COLUMN members_may TEXT NOT NULL DEFAULT ''
    CHECK (members_may IN ('', 'ping', 'ping,tcp,udp'));

-- When this device was let in because it had the key, if it was. Only so many may in an hour.
ALTER TABLE device ADD COLUMN entered_by_key_at INTEGER;

-- Whoever was turned away or sent away needs the admin, whatever they show.
CREATE TRIGGER a_key_only_lets_in_who_waits
BEFORE UPDATE OF entered_by_key_at ON device
WHEN OLD.state <> 'pending' OR (SELECT admission FROM network) <> 'key'
BEGIN SELECT RAISE(ABORT, 'the key does not let this device in'); END;
