-- Agentes de servidor Linux: los equipos pueden ser kind 'server'.
ALTER TABLE devices DROP CONSTRAINT IF EXISTS devices_kind_check;
ALTER TABLE devices ADD CONSTRAINT devices_kind_check CHECK (kind IN ('host', 'quicksupport', 'desktop', 'server'));
