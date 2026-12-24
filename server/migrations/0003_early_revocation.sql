-- Ending early what used to last until it expired on its own.

-- Access tokens name the epoch they were issued in and are refused once it has
-- moved on, so a password reset ends every session at once. Before, one that
-- had been stolen kept working for up to an hour. Tokens issued before this
-- migration name none, which counts as 0.
ALTER TABLE users ADD COLUMN session_epoch INTEGER NOT NULL DEFAULT 0;

-- Set when a newer invitation replaces this one, when either person on it is
-- removed, or when a rotation retires the key that was sealed with it.
ALTER TABLE project_invitations ADD COLUMN revoked_at TIMESTAMPTZ;
