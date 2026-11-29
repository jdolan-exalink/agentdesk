-- Alertas preventivas: muestras de 1 minuto (24 h), alertas borradas de la
-- bandeja y alertas ignoradas por equipo.

CREATE TABLE IF NOT EXISTS device_metric_samples (
    id BIGSERIAL PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    sampled_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    cpu_pct DOUBLE PRECISION NULL,
    ram_pct DOUBLE PRECISION NULL,
    gpu_pct DOUBLE PRECISION NULL,
    disk_min_free_pct DOUBLE PRECISION NULL,
    disks JSONB NOT NULL DEFAULT '[]'::jsonb
);
CREATE INDEX IF NOT EXISTS idx_device_metric_samples_device_time
    ON device_metric_samples (device_id, sampled_at DESC);
CREATE INDEX IF NOT EXISTS idx_device_metric_samples_time
    ON device_metric_samples (sampled_at);

-- Borrar una alerta activa la oculta hasta que se resuelva y vuelva a pasar.
ALTER TABLE device_alerts ADD COLUMN IF NOT EXISTS dismissed_at TIMESTAMPTZ NULL;
-- Regla que la generó (cpu_sustained, smart, crash, ...); la huella sigue siendo la clave.
ALTER TABLE device_alerts ADD COLUMN IF NOT EXISTS rule TEXT NULL;
CREATE INDEX IF NOT EXISTS idx_device_alerts_org_seen
    ON device_alerts (organization_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS device_alert_ignores (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    until_at TIMESTAMPTZ NULL,
    created_by UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (device_id, fingerprint)
);

-- Las alertas de una sola muestra pasan a ser reglas sostenidas / por volumen.
UPDATE device_alerts SET status = 'resolved', resolved_at = now(), updated_at = now()
WHERE fingerprint IN ('cpu_high', 'ram_high', 'disk_c_low') AND status IN ('open', 'acknowledged');
