#!/bin/sh
# Agente AgentDesk __AGENTDESK_VERSION__ para servidores Linux (x86_64, systemd).
# Lo sirve el servidor AgentDesk con su URL ya puesta; el token de alta va como argumento:
#   curl -fsSL '<servidor>/dist/install-agent.sh' | sudo sh -s -- '<token>'
# El agente queda como servicio systemd (agentdesk-agent): reporta estado, inventario,
# métricas y logs, ejecuta los comandos que apruebes desde AgentDesk y abre SSH por el
# relay (sin abrir puertos). Volver a correrlo sin token actualiza el binario.
# Desinstalar:  curl -fsSL '<servidor>/dist/install-agent.sh' | sudo sh -s -- --uninstall
set -eu

BASE="__AGENTDESK_BASE__"
FILE="__AGENTDESK_FILE__"
SHA256="__AGENTDESK_SHA256__"
VERSION="__AGENTDESK_VERSION__"
BIN=/usr/local/bin/agentdesk-agent
DIR=/etc/agentdesk
UNIT=/etc/systemd/system/agentdesk-agent.service

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mAviso:\033[0m %s\n' "$*"; }
die() { printf '\033[1;31mError:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "ejecutalo como root (… | sudo sh -s -- TOKEN)"

if [ "${1:-}" = "--uninstall" ]; then
  say "Desinstalando el agente AgentDesk"
  systemctl disable --now agentdesk-agent >/dev/null 2>&1 || true
  rm -f "$UNIT" "$BIN"
  rm -rf "$DIR/agent.json" "$DIR/agent-identity.key" "$DIR/enroll.token"
  systemctl daemon-reload || true
  say "Listo. Borrá el equipo desde AgentDesk si ya no lo vas a usar."
  exit 0
fi

TOKEN="${1:-${AGENTDESK_ENROLL_TOKEN:-}}"
[ "$(uname -m)" = "x86_64" ] || die "por ahora solo hay agente para x86_64"
command -v systemctl >/dev/null 2>&1 || die "se necesita systemd"

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT INT TERM
say "Descargando el agente $VERSION desde $BASE"
if command -v curl >/dev/null 2>&1; then
  curl -fsSL --retry 3 -o "$TMP/agent" "$BASE/dist/agent/$FILE" || die "no pude descargar el agente"
elif command -v wget >/dev/null 2>&1; then
  wget -q -O "$TMP/agent" "$BASE/dist/agent/$FILE" || die "no pude descargar el agente"
else
  die "se necesita curl o wget"
fi
if [ -n "$SHA256" ] && command -v sha256sum >/dev/null 2>&1; then
  echo "$SHA256  $TMP/agent" | sha256sum -c - >/dev/null 2>&1 || die "el binario descargado no coincide con el del servidor"
fi
install -m 0755 "$TMP/agent" "$BIN"

umask 077
mkdir -p "$DIR"
chmod 0700 "$DIR"

if [ -n "$TOKEN" ]; then
  say "Dando de alta este servidor en AgentDesk"
  printf '%s' "$TOKEN" > "$DIR/enroll.token"
  "$BIN" enroll --server "$BASE" --token-file "$DIR/enroll.token" || { rm -f "$DIR/enroll.token"; die "el alta falló (¿venció el comando? generalo de nuevo en AgentDesk)"; }
  rm -f "$DIR/enroll.token"
elif [ ! -f "$DIR/agent.json" ]; then
  die "falta el token de alta: copiá el comando completo desde AgentDesk"
else
  say "Agente ya dado de alta: solo se actualiza el binario"
fi

cat > "$UNIT" <<'EOF'
[Unit]
Description=Agente AgentDesk
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/agentdesk-agent run
Restart=always
RestartSec=5
User=root

[Install]
WantedBy=multi-user.target
EOF
chmod 0644 "$UNIT"
systemctl daemon-reload
systemctl enable agentdesk-agent >/dev/null 2>&1
systemctl restart agentdesk-agent

if ! command -v sshd >/dev/null 2>&1 && [ ! -x /usr/sbin/sshd ]; then
  warn "no hay servidor SSH (openssh-server): instalalo para usar SSH desde AgentDesk"
fi

say "Listo. Este servidor aparece en AgentDesk con un ícono de terminal:"
"$BIN" status || true
