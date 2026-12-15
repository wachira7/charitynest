-- Password reset tokens and rate-limit counters. Both are used only in system
-- context, so the tenant role gets no access (RLS on, no policies, no grants).

-- One-time reset links. Only the token's SHA-256 hash is stored.
CREATE TABLE password_resets (
    token_hash  bytea PRIMARY KEY,
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at  timestamptz NOT NULL,
    used_at     timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX password_resets_user_id_idx ON password_resets (user_id);

-- One row per counted attempt (failed login, registration, reset request).
-- `subject` is what is being limited, e.g. an IP or "email|ip".
CREATE TABLE rate_limit_events (
    kind        text NOT NULL,
    subject     text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX rate_limit_events_lookup_idx ON rate_limit_events (kind, subject, created_at);
CREATE INDEX rate_limit_events_created_at_idx ON rate_limit_events (created_at);

REVOKE ALL ON password_resets, rate_limit_events FROM charitynest_app;
ALTER TABLE password_resets   ENABLE ROW LEVEL SECURITY;
ALTER TABLE rate_limit_events ENABLE ROW LEVEL SECURITY;
