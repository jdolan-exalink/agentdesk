#!/usr/bin/env bash
# Instalador de AgentDesk Server __AGENTDESK_VERSION__ para Linux (Debian/Ubuntu y RHEL/Fedora/Rocky).
# Lo sirve un servidor AgentDesk con la URL y un token de un día ya puestos:
#   curl -fsSL '<servidor>/dist/install-server.sh?t=<token>' | sudo bash
# Instala PostgreSQL si falta, crea base y usuario con contraseña aleatoria, el servicio
# systemd y deja el cliente y QuickSupport en el centro de descargas. Si ya estaba
# instalado, solo actualiza el binario y conserva la configuración.
set -euo pipefail

BASE="__AGENTDESK_BASE__"
TOKEN="__AGENTDESK_TOKEN__"
VERSION="__AGENTDESK_VERSION__"
PORT="${AGENTDESK_PORT:-8080}"
ENV_FILE=/etc/agentdesk/server.env
ART=/opt/agentdesk/artifacts
BIN=/usr/local/bin/agentdesk-server

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31mError:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "ejecutalo como root (… | sudo bash)"
[ "$(uname -m)" = "x86_64" ] || die "solo hay binario para x86_64"
command -v systemctl >/dev/null || die "se necesita systemd"

if command -v apt-get >/dev/null; then PM=apt
elif command -v dnf >/dev/null; then PM=dnf
elif command -v yum >/dev/null; then PM=yum
else die "no encontré apt, dnf ni yum"; fi

pkg_install() {
  if [ "$PM" = apt ]; then
    DEBIAN_FRONTEND=noninteractive apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@"
  else
    "$PM" install -y -q "$@"
  fi
}

command -v curl >/dev/null || pkg_install curl
command -v openssl >/dev/null || pkg_install openssl

fetch() { curl -fSL --retry 3 -o "$2" "$1"; }

say "AgentDesk Server $VERSION desde $BASE"
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
fetch "$BASE/dist/server/agentdesk-server-v$VERSION-linux-x64?t=$TOKEN" "$TMP/agentdesk-server" \
  || die "no pude descargar el servidor (¿venció el enlace? generalo de nuevo en Descargas)"
chmod 0755 "$TMP/agentdesk-server"

UPGRADE=0
[ -f "$ENV_FILE" ] && [ -x "$BIN" ] && UPGRADE=1

if [ "$UPGRADE" = 0 ]; then
  # ---------------------------------------------------------------- PostgreSQL
  if ! command -v psql >/dev/null || ! (systemctl list-unit-files | grep -q '^postgresql'); then
    say "Instalando PostgreSQL"
    if [ "$PM" = apt ]; then
      pkg_install postgresql
    else
      pkg_install postgresql-server postgresql
      [ -f /var/lib/pgsql/data/PG_VERSION ] || postgresql-setup --initdb
    fi
  fi
  systemctl enable --now postgresql >/dev/null 2>&1 || systemctl start postgresql
  for _ in $(seq 1 30); do su - postgres -c "psql -Atqc 'select 1'" >/dev/null 2>&1 && break; sleep 1; done

  DBPASS=$(openssl rand -hex 18)
  say "Creando base de datos agentdesk"
  if su - postgres -c "psql -Atqc \"select 1 from pg_roles where rolname='agentdesk'\"" | grep -q 1; then
    su - postgres -c "psql -qc \"alter role agentdesk with login password '$DBPASS'\""
  else
    su - postgres -c "psql -qc \"create role agentdesk with login password '$DBPASS'\""
  fi
  su - postgres -c "psql -Atqc \"select 1 from pg_database where datname='agentdesk'\"" | grep -q 1 \
    || su - postgres -c "psql -qc 'create database agentdesk owner agentdesk'"

  # RHEL usa "ident" para 127.0.0.1: habilitar contraseña solo para esta base y usuario.
  HBA=$(su - postgres -c "psql -Atqc 'show hba_file'")
  if [ -f "$HBA" ] && ! grep -q 'agentdesk-server' "$HBA"; then
    sed -i "1i host agentdesk agentdesk 127.0.0.1/32 scram-sha-256 # agentdesk-server\nhost agentdesk agentdesk ::1/128 scram-sha-256 # agentdesk-server" "$HBA"
    su - postgres -c "psql -qc 'select pg_reload_conf()'" >/dev/null
  fi

  # ---------------------------------------------------------------- configuración
  id agentdesk >/dev/null 2>&1 || useradd --system --home /opt/agentdesk --shell /usr/sbin/nologin agentdesk
  mkdir -p /etc/agentdesk "$ART"
  BOOT=$(openssl rand -hex 16)
  umask 077
  cat > "$ENV_FILE" <<EOF
AGENTDESK_BIND=0.0.0.0:$PORT
DATABASE_URL=postgres://agentdesk:$DBPASS@127.0.0.1:5432/agentdesk
AGENTDESK_ARTIFACTS_DIR=$ART
AGENTDESK_BOOTSTRAP_TOKEN=$BOOT
AGENTDESK_AUTO_SEED_ADMIN=0
EOF
  umask 022
  chown root:agentdesk "$ENV_FILE"; chmod 0640 "$ENV_FILE"
  chown -R agentdesk:agentdesk /opt/agentdesk

  cat > /etc/systemd/system/agentdesk-server.service <<EOF
[Unit]
Description=AgentDesk Server (portal, API y relay E2EE)
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=simple
User=agentdesk
Group=agentdesk
EnvironmentFile=$ENV_FILE
ExecStart=$BIN
Restart=always
RestartSec=3
NoNewPrivileges=true
AmbientCapabilities=CAP_NET_BIND_SERVICE

[Install]
WantedBy=multi-user.target
EOF
fi

say "Instalando el binario"
install -m 0755 "$TMP/agentdesk-server" "$BIN.new"
mv -f "$BIN.new" "$BIN"

# Cliente y QuickSupport para el centro de descargas de este servidor (son públicos).
say "Descargando cliente y QuickSupport"
for c in desktop quicksupport; do
  if fetch "$BASE/downloads/file/agentdesk-$c-v$VERSION-x64.exe" "$TMP/agentdesk-$c-v$VERSION-x64.exe"; then
    install -m 0644 -o agentdesk -g agentdesk "$TMP/agentdesk-$c-v$VERSION-x64.exe" "$ART/agentdesk-$c-v$VERSION-x64.exe"
  else
    echo "  (no pude bajar $c; podés copiarlo a $ART más tarde)"
  fi
done

systemctl daemon-reload
systemctl enable agentdesk-server >/dev/null 2>&1
systemctl restart agentdesk-server

# Firewall si hay uno activo.
if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q active; then
  ufw allow "$PORT/tcp" >/dev/null || true; ufw allow 3478/udp >/dev/null || true
fi
if command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd -q --permanent --add-port="$PORT/tcp" --add-port=3478/udp && firewall-cmd -q --reload || true
fi

say "Esperando al servicio"
ok=0
for _ in $(seq 1 30); do
  if curl -fsS "http://127.0.0.1:$PORT/health/ready" >/dev/null 2>&1; then ok=1; break; fi
  sleep 1
done
[ "$ok" = 1 ] || die "el servicio no respondió; revisá: journalctl -u agentdesk-server -n 50"

IP=$(hostname -I 2>/dev/null | awk '{print $1}')
echo
printf '\033[1;32mAgentDesk Server %s listo.\033[0m\n' "$VERSION"
if [ "$UPGRADE" = 0 ]; then
  BOOT=$(grep '^AGENTDESK_BOOTSTRAP_TOKEN=' "$ENV_FILE" | cut -d= -f2)
  echo "  1. Abrí  http://${IP:-<ip-del-servidor>}:$PORT/setup"
  echo "  2. Creá la organización y tu cuenta de administrador con este token:"
  echo "       $BOOT"
  echo "  Configuración: $ENV_FILE · Logs: journalctl -u agentdesk-server -f"
else
  echo "  Actualizado. Configuración conservada en $ENV_FILE"
fi
