-- Additive SAML identity, request correlation, and browser session storage.
CREATE TABLE sso_identities (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    issuer TEXT NOT NULL CHECK (octet_length(issuer) BETWEEN 1 AND 1024),
    subject TEXT NOT NULL CHECK (octet_length(subject) BETWEEN 1 AND 1024),
    actor_id BIGINT NOT NULL UNIQUE REFERENCES platform_actors(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider_id, issuer, subject)
);
CREATE TABLE sso_login_requests (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id TEXT NOT NULL UNIQUE CHECK (octet_length(request_id) BETWEEN 1 AND 256),
    relay_hash TEXT NOT NULL UNIQUE CHECK (relay_hash ~ '^[0-9a-f]{64}$'),
    browser_hash TEXT NOT NULL CHECK (browser_hash ~ '^[0-9a-f]{64}$'),
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    tracker TEXT NOT NULL CHECK (octet_length(tracker) BETWEEN 1 AND 16384),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (expires_at > created_at)
);
CREATE INDEX sso_login_requests_expiry ON sso_login_requests(expires_at);
CREATE TABLE sso_sessions (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    actor_id BIGINT NOT NULL REFERENCES platform_actors(id),
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    assertion_id TEXT NOT NULL CHECK (octet_length(assertion_id) BETWEEN 1 AND 256),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (expires_at > created_at),
    UNIQUE (provider_id, assertion_id)
);
CREATE INDEX sso_sessions_expiry ON sso_sessions(expires_at);
CREATE INDEX sso_sessions_actor ON sso_sessions(actor_id);
