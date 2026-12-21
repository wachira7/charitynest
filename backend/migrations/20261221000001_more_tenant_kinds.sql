-- More organisation kinds. Postgres enums can gain values cheaply but can't lose
-- them easily, so the list stays broad; finer detail belongs in a free-text field.
-- `BEFORE 'other'` keeps "other" last when kinds are sorted.
ALTER TYPE tenant_kind ADD VALUE IF NOT EXISTS 'community' BEFORE 'other';
ALTER TYPE tenant_kind ADD VALUE IF NOT EXISTS 'foundation' BEFORE 'other';
ALTER TYPE tenant_kind ADD VALUE IF NOT EXISTS 'education' BEFORE 'other';
ALTER TYPE tenant_kind ADD VALUE IF NOT EXISTS 'health' BEFORE 'other';
ALTER TYPE tenant_kind ADD VALUE IF NOT EXISTS 'social_enterprise' BEFORE 'other';
