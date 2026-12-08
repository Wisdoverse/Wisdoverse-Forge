-- Migration 009 backfilled a missing license key as 'legacy-' || id, and the
-- license id is visible to organization members, so such a key is derivable.
-- Replace each derived key with a random one (64 hex characters; the old key
-- stops working). gen_random_uuid() is volatile, so every row gets its own value.
UPDATE licenses
SET license_key = 'lic-' || replace(gen_random_uuid()::text, '-', '') || replace(gen_random_uuid()::text, '-', '')
WHERE license_key = 'legacy-' || id::text;
