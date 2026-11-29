-- Automatización 0.2.0: tareas con campos y firma, firmantes de la organización,
-- política de tareas de cada equipo, ejecuciones por etapas con cola para equipos
-- apagados y aprobación, políticas por grupo con ventana y arreglo asociado.

ALTER TABLE scripts ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'action';
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS params JSONB NOT NULL DEFAULT '[]'::jsonb;
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS dangerous BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS template TEXT NOT NULL DEFAULT '';
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS version INT NOT NULL DEFAULT 1;
-- Firma {signer, signature} de la versión `signed_version` (si no coincide con `version`, está sin firmar).
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS signature JSONB NULL;
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS signed_version INT NULL;
ALTER TABLE scripts ADD COLUMN IF NOT EXISTS signed_by UUID NULL REFERENCES users(id) ON DELETE SET NULL;

CREATE TABLE IF NOT EXISTS task_signers (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    user_id UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    pubkey TEXT NOT NULL,
    endorsed_by TEXT NULL,
    endorsement TEXT NULL,
    active BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (organization_id, pubkey)
);

-- NULL = agente anterior a 0.2.0 (recibe RunCommand como siempre).
ALTER TABLE devices ADD COLUMN IF NOT EXISTS task_policy TEXT NULL;
ALTER TABLE devices ADD COLUMN IF NOT EXISTS task_signers TEXT[] NOT NULL DEFAULT '{}';

ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'running';
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'action';
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS timeout_secs INT NOT NULL DEFAULT 600;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS params JSONB NOT NULL DEFAULT '{}'::jsonb;
-- Copia de lo que se firmó (TaskPayload) y su firma, al momento de lanzar.
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS payload JSONB NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS signature JSONB NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS rollout JSONB NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS approved_by UUID NULL REFERENCES users(id) ON DELETE SET NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS stop_reason TEXT NOT NULL DEFAULT '';
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS remediation_script_id UUID NULL REFERENCES scripts(id) ON DELETE SET NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS auto_remediate BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS pilot_done_at TIMESTAMPTZ NULL;
ALTER TABLE script_runs ADD COLUMN IF NOT EXISTS queue_hours INT NOT NULL DEFAULT 48;
UPDATE script_runs SET status = 'done' WHERE finished_at IS NOT NULL AND status = 'running';

ALTER TABLE script_run_results ADD COLUMN IF NOT EXISTS stage INT NOT NULL DEFAULT 2;
ALTER TABLE script_run_results ADD COLUMN IF NOT EXISTS summary TEXT NOT NULL DEFAULT '';
ALTER TABLE script_run_results ADD COLUMN IF NOT EXISTS queued_until TIMESTAMPTZ NULL;
CREATE INDEX IF NOT EXISTS script_run_results_queued_idx ON script_run_results (device_id) WHERE status = 'queued';

ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS params JSONB NOT NULL DEFAULT '{}'::jsonb;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS maint_window JSONB NULL;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS rollout JSONB NULL;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS remediation_script_id UUID NULL REFERENCES scripts(id) ON DELETE SET NULL;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS auto_remediate BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS queue_hours INT NOT NULL DEFAULT 48;
ALTER TABLE script_schedules ADD COLUMN IF NOT EXISTS last_run_id UUID NULL;

-- Alertas que salen de un chequeo: la tarea que lo arregla (botón "Arreglar").
ALTER TABLE device_alerts ADD COLUMN IF NOT EXISTS remediation_script_id UUID NULL REFERENCES scripts(id) ON DELETE SET NULL;
