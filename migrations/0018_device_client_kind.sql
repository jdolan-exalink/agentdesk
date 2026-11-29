-- Qué aplicación registró el equipo: 'desktop' (cliente AgentDesk) o 'quicksupport'.
-- Los QuickSupport se borran a los 7 días sin conexión; el resto, a los 90.
ALTER TABLE devices ADD COLUMN IF NOT EXISTS client_kind TEXT NOT NULL DEFAULT 'desktop';
CREATE INDEX IF NOT EXISTS idx_devices_last_heartbeat ON devices (last_heartbeat_at);
