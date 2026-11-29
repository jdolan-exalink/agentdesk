-- 0.2.1: actualizaciones de seguridad que le faltan a cada equipo (chequeo diario) y
-- políticas para todos los equipos de la organización.

CREATE TABLE IF NOT EXISTS device_security (
    device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    checked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    critical INT NOT NULL DEFAULT 0,
    important INT NOT NULL DEFAULT 0,
    other INT NOT NULL DEFAULT 0,
    -- CVE que figuran en el catálogo de vulnerabilidades explotadas (CISA KEV).
    kev JSONB NOT NULL DEFAULT '[]'::jsonb,
    updates JSONB NOT NULL DEFAULT '[]'::jsonb
);
CREATE INDEX IF NOT EXISTS device_security_org_idx ON device_security (organization_id);

ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS all_devices BOOLEAN NOT NULL DEFAULT false;
