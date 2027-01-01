-- Who may use the admin's page, besides whoever has the admin token. As with the token, only the
-- rows in the first network's database count, and in those of the others there are none.

CREATE TABLE account (
    -- Drawn at random and never used again, also after a backup was put back: spaces name their
    -- owner by it. It is no secret, so SQLite's random numbers are good enough.
    id      TEXT    PRIMARY KEY DEFAULT (lower(hex(randomblob(16)))) CHECK (length(id) = 32),
    name    TEXT    NOT NULL UNIQUE,
    -- 'admin': everything. 'user': only the spaces that this account has made.
    role    TEXT    NOT NULL CHECK (role IN ('admin', 'user')),
    -- Made from the password by the browser, which signs with it. Without one nobody can sign in,
    -- until an invitation for a new password was used.
    key     BLOB    CHECK (length(key) = 32),
    made_at INTEGER NOT NULL
) STRICT;

-- The only way to an account. Gone once it was used.
CREATE TABLE invitation (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    key        BLOB    NOT NULL CHECK (length(key) = 32),
    -- For a new account with this role, or for a new password of this account.
    role       TEXT    CHECK (role IN ('admin', 'user')),
    account    TEXT    REFERENCES account(id) ON DELETE CASCADE,
    -- Nobody is the holder of the admin token. If an account goes, so does what it has handed out:
    -- otherwise somebody who had stolen it could come back.
    made_by    TEXT    REFERENCES account(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    CHECK ((role IS NULL) <> (account IS NULL))
) STRICT;

CREATE INDEX invitation_by_account ON invitation(account);
CREATE INDEX invitation_by_maker ON invitation(made_by);

-- The id of the account that has made this space. It is here and not beside the accounts, so that
-- the space and its owner appear in one step. Nobody, or somebody who is gone: only admins may
-- use the space.
ALTER TABLE network ADD COLUMN owner TEXT CHECK (length(owner) = 32);

CREATE TRIGGER a_space_keeps_its_owner
BEFORE UPDATE OF owner ON network
BEGIN SELECT RAISE(ABORT, 'a space never gets another owner'); END;
