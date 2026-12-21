-- Shared helper: every table with an `updated_at` column attaches this trigger
-- so the timestamp is maintained by the database, not by application code.
CREATE OR REPLACE FUNCTION set_updated_at() RETURNS trigger AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
