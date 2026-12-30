-- The control server's database. Rules that must never be broken are written here, so that
-- a mistake in the program ends in an error and not in a wrong network.
-- Times are seconds since 1970. Keys and addresses are text, to be readable with any tool.

-- One server serves one network, so this table has one row.
CREATE TABLE network (
    id               INTEGER PRIMARY KEY CHECK (id = 1),
    name             TEXT    NOT NULL,
    prefix           TEXT    NOT NULL,
    server_secret    BLOB    NOT NULL CHECK (length(server_secret) = 32),
    admin_token_hash BLOB    NOT NULL CHECK (length(admin_token_hash) = 32),
    -- Rises by one with every change that a device could notice.
    version          INTEGER NOT NULL CHECK (version > 0),
    -- Drawn anew when a backup was restored, because that turns the version back.
    generation       TEXT    NOT NULL,
    lease_seconds    INTEGER NOT NULL CHECK (lease_seconds > 0),
    -- When the last snapshot with an earlier, perhaps longer, lease has run out.
    older_leases_end INTEGER NOT NULL,
    stun_server      TEXT,
    relay            TEXT -- JSON
) STRICT;

-- Every device that ever asked to join. AUTOINCREMENT: no id is ever used twice, except after
-- a backup was put back. The ids given out since it was made are unknown here.
CREATE TABLE device (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL,
    path_id       TEXT    NOT NULL UNIQUE CHECK (length(path_id) = 64),
    tunnel_key    TEXT    NOT NULL CHECK (length(tunnel_key) = 44),
    state         TEXT    NOT NULL CHECK (state IN ('pending', 'approved', 'rejected', 'removed')),
    address       TEXT,
    registered_at INTEGER NOT NULL,
    CHECK ((state = 'approved') = (address IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX one_device_per_address ON device(address) WHERE address IS NOT NULL;
-- Only members compete for names and tunnel keys. Otherwise a stranger could register
-- somebody's public key first, and keep the owner out.
CREATE UNIQUE INDEX one_member_per_name ON device(name) WHERE state = 'approved';
CREATE UNIQUE INDEX one_member_per_tunnel_key ON device(tunnel_key) WHERE state = 'approved';
CREATE INDEX device_by_state ON device(state);

-- Addresses that were given back. Somebody may still know them as another device's.
CREATE TABLE resting_address (
    address TEXT    PRIMARY KEY,
    free_at INTEGER NOT NULL
) STRICT;

CREATE TRIGGER a_resting_address_is_not_given_out
BEFORE UPDATE OF address ON device
WHEN NEW.address IN (SELECT address FROM resting_address)
BEGIN SELECT RAISE(ABORT, 'this address still rests'); END;

-- source may use service on destination. Everything else is forbidden.
CREATE TABLE rule (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    source      INTEGER NOT NULL REFERENCES device(id),
    destination INTEGER NOT NULL REFERENCES device(id),
    service     TEXT    NOT NULL,
    CHECK (source <> destination),
    UNIQUE (source, destination, service)
) STRICT;

CREATE INDEX rule_by_destination ON rule(destination);

CREATE TRIGGER a_rule_is_between_members
BEFORE INSERT ON rule
WHEN (SELECT count(*) FROM device
      WHERE id IN (NEW.source, NEW.destination) AND state = 'approved') <> 2
BEGIN SELECT RAISE(ABORT, 'a rule is only possible between two approved devices'); END;

-- Without this, a device that was removed and comes back would find its old rights.
CREATE TRIGGER a_member_with_rules_stays
BEFORE UPDATE OF state ON device
WHEN OLD.state = 'approved' AND NEW.state <> 'approved'
     AND EXISTS (SELECT 1 FROM rule WHERE OLD.id IN (source, destination))
BEGIN SELECT RAISE(ABORT, 'this device still has rules'); END;

-- Who did what. A guard against our own mistakes, not against someone who owns the file.
CREATE TABLE audit (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    at      INTEGER NOT NULL,
    actor   TEXT    NOT NULL,
    action  TEXT    NOT NULL,
    detail  TEXT    NOT NULL,
    -- The version of the network after this.
    version INTEGER NOT NULL
) STRICT;

CREATE TRIGGER audit_is_never_changed
BEFORE UPDATE ON audit
BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END;

CREATE TRIGGER audit_is_never_shortened
BEFORE DELETE ON audit
BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END;

-- INSERT OR REPLACE takes the old row away without asking the two triggers above.
CREATE TRIGGER audit_is_never_replaced
BEFORE INSERT ON audit
WHEN NEW.id IN (SELECT id FROM audit)
BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END;
