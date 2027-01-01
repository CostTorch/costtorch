-- Keep assertion replay protection independent of logout and session lifetime.
CREATE TABLE sso_assertion_replays (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    assertion_id TEXT NOT NULL CHECK (octet_length(assertion_id) BETWEEN 1 AND 256),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (expires_at > created_at),
    UNIQUE (provider_id, assertion_id)
);
CREATE INDEX sso_assertion_replays_expiry ON sso_assertion_replays(expires_at);
