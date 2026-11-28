-- Biblioteca de scripts, ejecuciones (a uno o varios equipos) y programaciones.
CREATE TABLE IF NOT EXISTS scripts (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    shell TEXT NOT NULL CHECK (shell IN ('powershell', 'cmd', 'bash')),
    body TEXT NOT NULL,
    timeout_secs INT NOT NULL DEFAULT 600,
    created_by UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS scripts_org_idx ON scripts (organization_id, name);

CREATE TABLE IF NOT EXISTS script_runs (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    script_id UUID NULL REFERENCES scripts(id) ON DELETE SET NULL,
    script_name TEXT NOT NULL,
    shell TEXT NOT NULL,
    body TEXT NOT NULL,
    target_label TEXT NOT NULL,
    created_by UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    schedule_id UUID NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ NULL
);
CREATE INDEX IF NOT EXISTS script_runs_org_idx ON script_runs (organization_id, created_at DESC);

CREATE TABLE IF NOT EXISTS script_run_results (
    run_id UUID NOT NULL REFERENCES script_runs(id) ON DELETE CASCADE,
    device_id UUID NOT NULL,
    hostname TEXT NOT NULL,
    status TEXT NOT NULL,
    exit_code INT NULL,
    stdout TEXT NOT NULL DEFAULT '',
    stderr TEXT NOT NULL DEFAULT '',
    duration_ms BIGINT NULL,
    finished_at TIMESTAMPTZ NULL,
    PRIMARY KEY (run_id, device_id)
);

CREATE TABLE IF NOT EXISTS script_schedules (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    script_id UUID NOT NULL REFERENCES scripts(id) ON DELETE CASCADE,
    device_ids UUID[] NOT NULL DEFAULT '{}',
    group_id UUID NULL REFERENCES device_groups(id) ON DELETE CASCADE,
    target_label TEXT NOT NULL,
    next_run_at TIMESTAMPTZ NOT NULL,
    every_minutes INT NOT NULL DEFAULT 0,
    enabled BOOLEAN NOT NULL DEFAULT true,
    created_by UUID NULL REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS script_schedules_due_idx ON script_schedules (enabled, next_run_at);
