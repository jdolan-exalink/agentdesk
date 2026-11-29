-- Contexto de IA por tipo de equipo (Windows / Linux), editable por organización.
CREATE TABLE IF NOT EXISTS ai_device_contexts (
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    family TEXT NOT NULL CHECK (family IN ('windows', 'linux')),
    body TEXT NOT NULL DEFAULT '',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id, family)
);
