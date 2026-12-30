-- Whether someone who reads mail at an account's address has shown that it is theirs. Only then does a password reset
-- that anyone can ask for go there.
ALTER TABLE users ADD COLUMN email_confirmed_at timestamptz;

-- The link went out by email and was not shown to the admin, so whoever uses it reads mail at the address.
ALTER TABLE invites ADD COLUMN by_email boolean NOT NULL DEFAULT false;

-- A link that confirms an address: the account's own, or the one that is to replace it.
CREATE TABLE email_confirmations (
    user_id    uuid PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    email      text NOT NULL CHECK (length(email) <= 254 AND position('@' IN email) > 1),
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

CREATE UNIQUE INDEX email_confirmations_token_hash_key ON email_confirmations (token_hash);
