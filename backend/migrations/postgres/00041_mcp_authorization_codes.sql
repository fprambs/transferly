-- +goose Up
-- Only the hash of the one-time code is persisted.
CREATE TABLE mcp_authorization_codes (
    code_hash bytea PRIMARY KEY CHECK (octet_length(code_hash) = 32),
    link_id uuid NOT NULL REFERENCES mcp_links (id) ON DELETE CASCADE,
    resource text NOT NULL CHECK (resource <> ''),
    redirect_uri text NOT NULL CHECK (redirect_uri <> ''),
    challenge text NOT NULL CHECK (challenge ~ '^[A-Za-z0-9_-]{43}$'),
    expires_at timestamptz NOT NULL
);
CREATE INDEX mcp_authorization_codes_link_id_idx ON mcp_authorization_codes (link_id);
CREATE INDEX mcp_authorization_codes_expires_at_idx ON mcp_authorization_codes (expires_at);

-- +goose Down
DROP TABLE mcp_authorization_codes;
