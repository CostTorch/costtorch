-- SCIM owns provisioning state; resource tombstones retain stable login identity.
ALTER TABLE platform_actors
    ADD COLUMN revocation_version BIGINT NOT NULL DEFAULT 0 CHECK (revocation_version >= 0);

CREATE FUNCTION bump_actor_revocation_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.revocation_version := OLD.revocation_version + 1;
    RETURN NEW;
END;
$$;
CREATE TRIGGER platform_actor_revocation_generation
    BEFORE UPDATE OF revoked_at ON platform_actors
    FOR EACH ROW EXECUTE FUNCTION bump_actor_revocation_version();

CREATE TABLE scim_users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    public_id UUID NOT NULL UNIQUE,
    connection_id TEXT NOT NULL CHECK (connection_id ~ '^[a-z0-9-]{1,64}$'),
    external_id TEXT NOT NULL CHECK (octet_length(external_id) BETWEEN 1 AND 1024),
    user_name TEXT NOT NULL CHECK (octet_length(user_name) BETWEEN 1 AND 255),
    user_name_key TEXT NOT NULL CHECK (octet_length(user_name_key) BETWEEN 1 AND 1024),
    actor_id BIGINT NOT NULL REFERENCES platform_actors(id),
    active BOOLEAN NOT NULL DEFAULT true,
    configuration_suspended BOOLEAN NOT NULL DEFAULT false,
    effective_role TEXT NOT NULL CHECK (effective_role IN ('reader','editor','publisher','administrator')),
    profile JSONB NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(profile) = 'object'),
    revocation_version BIGINT CHECK (revocation_version >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    UNIQUE (id, connection_id),
    CHECK (deleted_at IS NULL OR NOT active)
);
CREATE UNIQUE INDEX scim_users_live_external_id ON scim_users(connection_id, external_id) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX scim_users_live_user_name ON scim_users(connection_id, user_name_key) WHERE deleted_at IS NULL;
-- Distinct provisioning authorities cannot share mutable actor authorization.
CREATE UNIQUE INDEX scim_users_live_actor ON scim_users(actor_id) WHERE deleted_at IS NULL;
CREATE INDEX scim_users_actor_history ON scim_users(actor_id, id DESC);
CREATE INDEX scim_users_subject_history ON scim_users(connection_id, external_id, id DESC);

CREATE TABLE scim_groups (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    public_id UUID NOT NULL UNIQUE,
    connection_id TEXT NOT NULL CHECK (connection_id ~ '^[a-z0-9-]{1,64}$'),
    external_id TEXT CHECK (octet_length(external_id) BETWEEN 1 AND 1024),
    display_name TEXT NOT NULL CHECK (octet_length(display_name) BETWEEN 1 AND 255),
    display_name_key TEXT NOT NULL CHECK (octet_length(display_name_key) BETWEEN 1 AND 1024),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    UNIQUE (id, connection_id)
);
CREATE UNIQUE INDEX scim_groups_live_external_id ON scim_groups(connection_id, external_id) WHERE deleted_at IS NULL AND external_id IS NOT NULL;
CREATE UNIQUE INDEX scim_groups_live_display_name ON scim_groups(connection_id, display_name_key) WHERE deleted_at IS NULL;
CREATE TABLE scim_group_members (
    connection_id TEXT NOT NULL,
    group_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    PRIMARY KEY (group_id, user_id),
    FOREIGN KEY (group_id, connection_id) REFERENCES scim_groups(id, connection_id),
    FOREIGN KEY (user_id, connection_id) REFERENCES scim_users(id, connection_id)
);
CREATE INDEX scim_group_members_user ON scim_group_members(user_id);

-- Old SAML binaries must not replace a provisioned actor's authoritative role.
CREATE FUNCTION protect_scim_actor_role() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE managed_role TEXT;
BEGIN
    SELECT effective_role INTO managed_role FROM scim_users
        WHERE actor_id = NEW.id AND deleted_at IS NULL;
    IF FOUND THEN
        NEW.role := managed_role;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER platform_actor_scim_role
    BEFORE UPDATE OF role ON platform_actors
    FOR EACH ROW EXECUTE FUNCTION protect_scim_actor_role();

-- Retain scope ownership even when provisioning is disabled or removed.
CREATE TABLE scim_bindings (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    connection_id TEXT NOT NULL CHECK (connection_id ~ '^[a-z0-9-]{1,64}$'),
    protocol TEXT NOT NULL CHECK (protocol IN ('saml','oidc')),
    provider_id TEXT NOT NULL CHECK (provider_id ~ '^[a-z0-9-]{1,64}$'),
    issuer TEXT NOT NULL CHECK (octet_length(issuer) BETWEEN 1 AND 1024),
    enabled BOOLEAN NOT NULL,
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    UNIQUE (protocol, provider_id, issuer)
);
CREATE INDEX scim_bindings_connection ON scim_bindings(connection_id);
CREATE TABLE scim_actor_quarantines (
    actor_id BIGINT PRIMARY KEY REFERENCES platform_actors(id),
    revocation_version BIGINT CHECK (revocation_version >= 0),
    reason TEXT NOT NULL CHECK (reason IN ('unassigned','configuration')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Serialize new identities against policy publication, including old binaries.
CREATE FUNCTION guard_scim_identity_insert() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE binding scim_bindings%ROWTYPE; assigned BOOLEAN;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('focura-scim-binding:' || NEW.provider_id || E'\n' || NEW.issuer, 0));
    SELECT * INTO binding FROM scim_bindings
        WHERE protocol = NEW.protocol AND provider_id = NEW.provider_id AND issuer = NEW.issuer;
    IF NOT FOUND THEN RETURN NEW; END IF;
    SELECT EXISTS (
        SELECT 1 FROM scim_users u JOIN platform_actors a ON a.id = u.actor_id
        WHERE u.connection_id = binding.connection_id AND u.external_id = NEW.subject
            AND u.actor_id = NEW.actor_id AND u.deleted_at IS NULL
            -- Linking an already revoked actor is safe for inactive provisioning.
            AND ((u.active AND NOT u.configuration_suspended) OR a.revoked_at IS NOT NULL)
    ) INTO assigned;
    IF NOT binding.enabled OR NOT assigned THEN
        RAISE EXCEPTION 'Provisioned identity required' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER sso_identity_scim_assignment
    BEFORE INSERT ON sso_identities FOR EACH ROW EXECUTE FUNCTION guard_scim_identity_insert();
