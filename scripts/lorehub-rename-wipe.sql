-- lore-to-lorehub rename, step 4b: the scoped wipe (plan I7). Run on ONE database:
--   psql -v ON_ERROR_STOP=1 -1 -U <user> -h <host> -d <db> -f scripts/lorehub-rename-wipe.sql
-- It drops the old lore schema and deletes old-name rows without touching accounts.

DROP SCHEMA IF EXISTS lore CASCADE;

DELETE FROM authz.grants WHERE kind = 'lore';
DELETE FROM authz.global_roles WHERE kind = 'lore';
DELETE FROM authz.dropped_resources WHERE kind = 'lore';
DELETE FROM authz.resource_servers WHERE kind = 'lore';
DELETE FROM authz.kinds WHERE kind = 'lore';
DELETE FROM authz.roles WHERE kind = 'lore';

DELETE FROM scheduler.schedules WHERE name = 'lore-events-prune';

DELETE FROM asyncevents.subscriptions
 WHERE topic LIKE 'lore.%'
    OR subscription_id IN ('lore.user-registered.v1', 'lore.user-promoted.v1', 'lore.events-prune-on-scheduler.v1')
    OR subscription_id LIKE 'audit.lore-%';
DELETE FROM asyncevents.history_contracts WHERE topic LIKE 'lore.%';
DELETE FROM asyncevents.events WHERE topic LIKE 'lore.%';

DELETE FROM audit.log WHERE topic LIKE 'lore.%';

DO $$
BEGIN
    IF to_regclass('lorehub.events') IS NOT NULL THEN
        DELETE FROM lorehub.events WHERE topic LIKE 'lore.%';
    END IF;
END
$$;
