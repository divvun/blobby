-- blobby's PostgreSQL schema: the tables trapezia's stores use for users, their GitHub identities,
-- GitHub login flows, and sessions, and blobby's audit record.
CREATE EXTENSION IF NOT EXISTS citext;

CREATE TABLE users (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    username CITEXT UNIQUE NOT NULL,
    meta JSONB NOT NULL DEFAULT '{}'
);

CREATE TABLE github_identities (
    github_user_id BIGINT PRIMARY KEY CHECK (github_user_id > 0),
    user_id UUID UNIQUE NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    login TEXT NOT NULL CHECK (octet_length(login) BETWEEN 1 AND 100),
    linked_at TIMESTAMPTZ NOT NULL,
    last_login_at TIMESTAMPTZ NOT NULL,
    CHECK (last_login_at >= linked_at)
);

CREATE TABLE github_login_flows (
    state_hash BYTEA PRIMARY KEY CHECK (octet_length(state_hash) = 32),
    binding_hash BYTEA NOT NULL CHECK (octet_length(binding_hash) = 32),
    pkce_verifier TEXT NOT NULL CHECK (octet_length(pkce_verifier) BETWEEN 43 AND 128),
    context TEXT CHECK (octet_length(context) <= 2048),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    CHECK (expires_at > created_at)
);

CREATE INDEX idx_github_login_flows__expires_at ON github_login_flows (expires_at);

CREATE TABLE sessions (
    id_digest BYTEA PRIMARY KEY CHECK (octet_length(id_digest) = 32),
    data JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    CHECK (expires_at > created_at),
    CHECK (octet_length(data::text) <= 65536)
);

CREATE INDEX idx_sessions__expires_at ON sessions (expires_at);

-- One row per login, issued link, deletion, and store created or removed. Rows outlive their users, so who did what stays known.
CREATE TABLE audit_events (
    id BIGSERIAL PRIMARY KEY,
    at TIMESTAMPTZ NOT NULL DEFAULT now(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    github_login TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('login', 'read_link', 'upload_link', 'delete', 'create_store', 'remove_store')),
    store TEXT,
    path TEXT
);

CREATE INDEX idx_audit_events__at ON audit_events (at);
