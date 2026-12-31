-- Networks of real machines, each reached through one member, its gateway. A row says where
-- the network is. It permits nothing: that is what rules do.
--
-- A block of addresses is stored as its first address and its length, as numbers, because
-- only those can be compared here. The text that people read is made from them.
CREATE TABLE published (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    gateway INTEGER NOT NULL REFERENCES device(id),
    first   INTEGER NOT NULL CHECK (first BETWEEN 0 AND 4294967295),
    length  INTEGER NOT NULL CHECK (length BETWEEN 8 AND 32),
    last    INTEGER NOT NULL AS (first | ((1 << (32 - length)) - 1)),
    prefix  TEXT    NOT NULL AS (format('%d.%d.%d.%d/%d',
                first >> 24, (first >> 16) & 255, (first >> 8) & 255, first & 255, length)),
    CHECK (first & ((1 << (32 - length)) - 1) = 0),
    -- Only private addresses: 10.0.0.0/8, 172.16.0.0/12 and 192.168.0.0/16. Whoever controls
    -- the server could otherwise lead traffic for the internet through a gateway.
    -- The first 8, 12 and 16 bits of all their addresses are the same.
    CHECK ((first >> 24 = 10)
        OR (first >> 20 = (172 << 4) + 1 AND last >> 20 = (172 << 4) + 1)
        OR (first >> 16 = (192 << 8) + 168 AND last >> 16 = (192 << 8) + 168)),
    UNIQUE (id, gateway) -- for the rules
) STRICT;

CREATE INDEX published_by_gateway ON published(gateway);

-- So each address behind a gateway belongs to exactly one.
CREATE TRIGGER published_networks_never_overlap
BEFORE INSERT ON published
WHEN EXISTS (SELECT 1 FROM published WHERE first <= NEW.last AND NEW.first <= last)
BEGIN SELECT RAISE(ABORT, 'this network overlaps a published one'); END;

CREATE TRIGGER a_gateway_is_a_member
BEFORE INSERT ON published
WHEN NOT EXISTS (SELECT 1 FROM device WHERE id = NEW.gateway AND state = 'approved')
BEGIN SELECT RAISE(ABORT, 'only an approved device can be a gateway'); END;

CREATE TRIGGER a_member_with_networks_stays
BEFORE UPDATE OF state ON device
WHEN OLD.state = 'approved' AND NEW.state <> 'approved'
     AND EXISTS (SELECT 1 FROM published WHERE gateway = OLD.id)
BEGIN SELECT RAISE(ABORT, 'this device still publishes networks'); END;

-- The rules about a network were checked against it as it was.
CREATE TRIGGER a_published_network_is_never_changed
BEFORE UPDATE ON published
BEGIN SELECT RAISE(ABORT, 'withdraw this network and publish another one'); END;

-- INSERT OR REPLACE takes the old row away without asking the trigger above.
CREATE TRIGGER a_published_network_is_never_replaced
BEFORE INSERT ON published
WHEN NEW.id IN (SELECT id FROM published)
BEGIN SELECT RAISE(ABORT, 'withdraw this network and publish another one'); END;

-- A rule can now be about machines behind its destination. SQLite cannot change the
-- constraints of a table, so a new one takes its place. This trigger names the old one, and
-- would be in the way.
DROP TRIGGER a_member_with_rules_stays;

-- source may use service on destination. Everything else is forbidden.
-- With a prefix, it is about these machines behind the destination, and not about the
-- destination itself.
CREATE TABLE new_rule (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    source      INTEGER NOT NULL REFERENCES device(id),
    destination INTEGER NOT NULL REFERENCES device(id),
    service     TEXT    NOT NULL,
    published   INTEGER,
    first       INTEGER CHECK (first BETWEEN 0 AND 4294967295),
    length      INTEGER CHECK (length BETWEEN 8 AND 32),
    last        INTEGER AS (first | ((1 << (32 - length)) - 1)),
    prefix      TEXT    AS (iif(first IS NULL, NULL, format('%d.%d.%d.%d/%d',
                    first >> 24, (first >> 16) & 255, (first >> 8) & 255, first & 255, length))),
    CHECK (source <> destination),
    CHECK ((published IS NULL) = (first IS NULL) AND (first IS NULL) = (length IS NULL)),
    CHECK (first IS NULL OR first & ((1 << (32 - length)) - 1) = 0),
    -- Behind this gateway and no other. It also keeps the network while there are rules.
    FOREIGN KEY (published, destination) REFERENCES published(id, gateway)
) STRICT;

INSERT INTO new_rule (id, source, destination, service)
SELECT id, source, destination, service FROM rule;
-- The highest number ever given out, also if that rule is gone. No id is used twice.
DELETE FROM sqlite_sequence WHERE name = 'new_rule';
INSERT INTO sqlite_sequence (name, seq) SELECT 'new_rule', seq FROM sqlite_sequence WHERE name = 'rule';
DROP TABLE rule;
ALTER TABLE new_rule RENAME TO rule;

-- Not UNIQUE in the table: there, two rules without a prefix would count as different.
CREATE UNIQUE INDEX no_rule_twice ON rule(source, destination, service, ifnull(prefix, ''));
CREATE INDEX rule_by_destination ON rule(destination);
CREATE INDEX rule_by_published ON rule(published);

CREATE TRIGGER a_rule_is_between_members
BEFORE INSERT ON rule
WHEN (SELECT count(*) FROM device
      WHERE id IN (NEW.source, NEW.destination) AND state = 'approved') <> 2
BEGIN SELECT RAISE(ABORT, 'a rule is only possible between two approved devices'); END;

CREATE TRIGGER a_rule_stays_inside_the_published_network
BEFORE INSERT ON rule
WHEN NEW.published IS NOT NULL
     AND NOT EXISTS (SELECT 1 FROM published
                     WHERE id = NEW.published AND first <= NEW.first AND NEW.last <= last)
BEGIN SELECT RAISE(ABORT, 'a rule can only name machines in the published network'); END;

CREATE TRIGGER a_rule_is_never_changed
BEFORE UPDATE ON rule
BEGIN SELECT RAISE(ABORT, 'remove this rule and add another one'); END;

CREATE TRIGGER a_rule_is_never_replaced
BEFORE INSERT ON rule
WHEN NEW.id IN (SELECT id FROM rule)
BEGIN SELECT RAISE(ABORT, 'remove this rule and add another one'); END;

-- Nor may a replaced row end or begin a membership past the other triggers.
CREATE TRIGGER a_device_begins_by_waiting
BEFORE INSERT ON device
WHEN NEW.state <> 'pending'
     OR EXISTS (SELECT 1 FROM device WHERE id = NEW.id OR path_id = NEW.path_id)
BEGIN SELECT RAISE(ABORT, 'a device is registered once, and then waits'); END;

-- Rules and networks name a device by its number. Nobody may slip into another one's.
CREATE TRIGGER a_device_stays_who_it_is
BEFORE UPDATE OF id, path_id, tunnel_key ON device
BEGIN SELECT RAISE(ABORT, 'new keys mean a new device'); END;

-- Without this, a device that was removed and comes back would find its old rights.
CREATE TRIGGER a_member_with_rules_stays
BEFORE UPDATE OF state ON device
WHEN OLD.state = 'approved' AND NEW.state <> 'approved'
     AND EXISTS (SELECT 1 FROM rule WHERE OLD.id IN (source, destination))
BEGIN SELECT RAISE(ABORT, 'this device still has rules'); END;
