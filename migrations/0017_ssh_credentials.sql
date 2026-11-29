-- Usuarios SSH guardados por servidor Linux. La contraseña va cifrada
-- (XChaCha20-Poly1305) con una clave que vive fuera de la base.
CREATE TABLE IF NOT EXISTS ssh_credentials (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    owner_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    username TEXT NOT NULL,
    secret_nonce BYTEA,
    secret_enc BYTEA,
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (device_id, owner_user_id, username)
);
CREATE INDEX IF NOT EXISTS ssh_credentials_owner_idx ON ssh_credentials (owner_user_id, device_id);
