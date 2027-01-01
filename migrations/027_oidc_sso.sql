-- Preserve the SAML wire/storage contract while adding explicit OIDC identity scope.
ALTER TABLE sso_identities ADD COLUMN protocol TEXT NOT NULL DEFAULT 'saml'
    CHECK (protocol IN ('saml', 'oidc'));
ALTER TABLE sso_sessions ADD COLUMN protocol TEXT NOT NULL DEFAULT 'saml'
    CHECK (protocol IN ('saml', 'oidc'));
ALTER TABLE sso_sessions ADD COLUMN identity_id BIGINT REFERENCES sso_identities(id);
UPDATE sso_sessions s SET identity_id = i.id FROM sso_identities i
    WHERE i.actor_id = s.actor_id AND i.provider_id = s.provider_id;
-- Explicit provisioning bindings may associate several exact identities with one actor.
-- The provider/issuer/subject uniqueness constraint remains authoritative.
ALTER TABLE sso_identities DROP CONSTRAINT sso_identities_actor_id_key;

CREATE TABLE oidc_login_requests (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    state_hash TEXT NOT NULL UNIQUE CHECK (state_hash ~ '^[0-9a-f]{64}$'),
    browser_hash TEXT NOT NULL CHECK (browser_hash ~ '^[0-9a-f]{64}$'),
    tracker TEXT NOT NULL CHECK (octet_length(tracker) BETWEEN 1 AND 16384),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    consumed_at TIMESTAMPTZ,
    CHECK (expires_at > created_at)
);
CREATE INDEX oidc_login_requests_expiry ON oidc_login_requests(expires_at);
CREATE TABLE oidc_code_replays (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    code_hash TEXT NOT NULL CHECK (code_hash ~ '^[0-9a-f]{64}$'),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (expires_at > created_at),
    UNIQUE (provider_id, code_hash)
);
CREATE INDEX oidc_code_replays_expiry ON oidc_code_replays(expires_at);
