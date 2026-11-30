-- +goose Up
-- Each token pair shares a link and a fixed refresh deadline. Only digests are stored.
CREATE TABLE mcp_tokens (
    access_hash bytea PRIMARY KEY CHECK (octet_length(access_hash) = 32),
    refresh_hash bytea NOT NULL UNIQUE CHECK (octet_length(refresh_hash) = 32),
    link_id uuid NOT NULL REFERENCES mcp_links (id) ON DELETE CASCADE,
    resource text NOT NULL CHECK (resource <> ''),
    access_expires_at timestamptz NOT NULL,
    refresh_expires_at timestamptz NOT NULL,
    CHECK (access_expires_at <= refresh_expires_at)
);
CREATE INDEX mcp_tokens_link_id_idx ON mcp_tokens (link_id);
CREATE INDEX mcp_tokens_refresh_expires_at_idx ON mcp_tokens (refresh_expires_at);

-- +goose Down
DROP TABLE mcp_tokens;
