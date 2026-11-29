# Arma un release de AgentDesk en target\release-X.Y.Z:
#   exes versionados + servidor Linux + manifiesto firmado del actualizador
#   + deploy.ps1 / deploy-remote.sh listos para subir a 192.168.99.8.
#
# Uso (desde la raíz del repo, con la versión ya subida en Cargo.toml y su
# sección en CHANGELOG.md):
#   powershell -ExecutionPolicy Bypass -File installers\release\make-release.ps1
#   powershell -ExecutionPolicy Bypass -File installers\release\make-release.ps1 -SkipLinux
#
# La firma usa la clave de %LOCALAPPDATA%\AgentDesk\release-signing.key (DPAPI de
# este usuario de Windows). Sin esa clave los clientes no aceptan la actualización.
param(
    [switch]$SkipBuild,
    [switch]$SkipLinux,
    [string]$Server = 'root@192.168.99.8'
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path "$PSScriptRoot\..\..").Path
Set-Location $Root

$V = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $V) { throw 'No encontré la versión en Cargo.toml' }
if (-not (Select-String -Path CHANGELOG.md -Pattern "^## $([regex]::Escape($V))\b" -Quiet)) {
    throw "CHANGELOG.md no tiene sección '## $V'. Escribila antes de publicar."
}
$Out = Join-Path $Root "target\release-$V"
New-Item -ItemType Directory -Force $Out | Out-Null
Write-Host "== AgentDesk $V -> $Out"

if (-not $SkipBuild) {
    cargo build --release -p agentdesk-desktop-gpui -p agentdesk-host -p agentdesk-quicksupport -p agentdesk-identity -p agentdesk-server --bin agentdesk-desktop-gpui --bin agentdesk-host --bin agentdesk-quicksupport --bin agentdesk-release-sign --bin agentdesk-server
    if ($LASTEXITCODE -ne 0) { throw 'cargo build falló' }
}
Copy-Item target\release\agentdesk-desktop-gpui.exe "$Out\agentdesk-desktop-v$V-x64.exe" -Force
# Instalador: el mismo exe; con "setup" en el nombre abre el asistente de instalación.
Copy-Item target\release\agentdesk-desktop-gpui.exe "$Out\agentdesk-setup-v$V-x64.exe" -Force
Copy-Item target\release\agentdesk-host.exe "$Out\agentdesk-host-v$V-x64.exe" -Force
Copy-Item target\release\agentdesk-quicksupport.exe "$Out\agentdesk-quicksupport-v$V-x64.exe" -Force

# Instalador del servidor para Windows: zip con el servidor, el instalador y los exes que
# ofrece su centro de descargas (cliente y QuickSupport).
$WinPkg = Join-Path $Out "server-windows"
Remove-Item -Recurse -Force $WinPkg -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $WinPkg | Out-Null
Copy-Item target\release\agentdesk-server.exe "$WinPkg\agentdesk-server.exe" -Force
Copy-Item installers\windows\server-setup\* $WinPkg -Force
Copy-Item "$Out\agentdesk-desktop-v$V-x64.exe", "$Out\agentdesk-quicksupport-v$V-x64.exe" $WinPkg -Force
$WinZip = Join-Path $Out "agentdesk-server-v$V-windows-x64.zip"
Remove-Item -Force $WinZip -ErrorAction SilentlyContinue
Compress-Archive -Path "$WinPkg\*" -DestinationPath $WinZip
Remove-Item -Recurse -Force $WinPkg

if (-not $SkipLinux) {
    $env:MSYS_NO_PATHCONV = '1'
    docker run --rm -v "${Root}:/src" -v agentdesk-cargo-cache:/usr/local/cargo/registry -v agentdesk-linux-target:/target -e CARGO_TARGET_DIR=/target -w /src rust:1-bookworm sh -c "cargo build --release -p agentdesk-server && cp /target/release/agentdesk-server /src/target/release-$V/agentdesk-server"
    if ($LASTEXITCODE -ne 0) { throw 'build Linux del servidor falló' }
    # Agente para servidores Linux: binario estático (musl) para cualquier distro x86_64.
    docker run --rm -v "${Root}:/src" -v agentdesk-cargo-cache:/usr/local/cargo/registry -v agentdesk-linux-target:/target -e CARGO_TARGET_DIR=/target -w /src rust:1-bookworm sh -c "apt-get update -qq >/dev/null && apt-get install -y -qq musl-tools >/dev/null && rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1 && cargo build --release --target x86_64-unknown-linux-musl -p agentdesk-agent && cp /target/x86_64-unknown-linux-musl/release/agentdesk-agent /src/target/release-$V/agentdesk-agent-v$V-linux-x64"
    if ($LASTEXITCODE -ne 0) { throw 'build del agente Linux falló' }
}

# Manifiesto firmado del actualizador del cliente.
& target\release\agentdesk-release-sign.exe sign --exe "$Out\agentdesk-desktop-v$V-x64.exe" --version $V --changelog CHANGELOG.md --out "$Out\agentdesk-desktop-update.json"
if ($LASTEXITCODE -ne 0) { throw 'firma del manifiesto falló' }

$deploy = @"
# AgentDesk ${V}: sube servidor + exes + manifiesto a $Server y los instala (con respaldo).
`$ErrorActionPreference = 'Stop'
`$R = '$Server'
`$D = '$Out'
ssh `$R 'mkdir -p /root/agentdesk-$V-staging'
scp "`$D\agentdesk-server" "`$D\agentdesk-server-v$V-windows-x64.zip" "`$D\agentdesk-desktop-v$V-x64.exe" "`$D\agentdesk-host-v$V-x64.exe" "`$D\agentdesk-quicksupport-v$V-x64.exe" "`$D\agentdesk-setup-v$V-x64.exe" "`$D\agentdesk-desktop-update.json" "`$D\agentdesk-agent-v$V-linux-x64" "`$D\deploy-remote.sh" "`${R}:/root/agentdesk-$V-staging/"
ssh `$R "sed -i 's/\r`$//' /root/agentdesk-$V-staging/deploy-remote.sh && bash /root/agentdesk-$V-staging/deploy-remote.sh"
"@
Set-Content -Path "$Out\deploy.ps1" -Value $deploy -Encoding UTF8

$remote = @'
#!/usr/bin/env bash
# AgentDesk __V__ deploy (corre en el servidor). Staging: /root/agentdesk-__V__-staging
set -euo pipefail
V=__V__
STG=/root/agentdesk-$V-staging
ART=/opt/agentdesk/artifacts
BK=/root/agentdesk-backups/$(date +%Y%m%d-%H%M%S)-pre-$V

echo "== Respaldo en $BK"
mkdir -p "$BK"
cp -a /usr/local/bin/agentdesk-server "$BK/"
# Clave que cifra las contraseñas SSH guardadas (no está en la base): se respalda aparte.
KEYF=/etc/agentdesk-secrets.key
[ -f "$KEYF" ] && cp -a "$KEYF" "$BK/"
cp -a /etc/systemd/system/agentdesk-server.service "$BK/" 2>/dev/null || true
for f in agentdesk-desktop.exe agentdesk-host.exe agentdesk-quicksupport.exe agentdesk-desktop-update.json; do
  [ -f "$ART/$f" ] && cp -a "$ART/$f" "$BK/" || true
done
# Base de datos (las versiones nuevas pueden traer migraciones).
if command -v pg_dump >/dev/null && su - postgres -c "psql -Atqc \"select 1 from pg_database where datname='agentdesk'\"" 2>/dev/null | grep -q 1; then
  su - postgres -c "pg_dump -Fc agentdesk" > "$BK/agentdesk.dump" && echo "base respaldada: $BK/agentdesk.dump ($(du -h "$BK/agentdesk.dump" | cut -f1))"
else
  echo "AVISO: no encontré PostgreSQL local con la base agentdesk; respaldala a mano si está en otro lado"
fi
ls -la "$BK"

echo "== Instalando $V"
for c in desktop host quicksupport setup; do
  install -m 0644 "$STG/agentdesk-$c-v$V-x64.exe" "$ART/agentdesk-$c-v$V-x64.exe"
  install -m 0644 "$STG/agentdesk-$c-v$V-x64.exe" "$ART/agentdesk-$c.exe"
done
# Distribución del servidor (solo la ve el administrador de la instancia).
install -m 0644 "$STG/agentdesk-server-v$V-windows-x64.zip" "$ART/agentdesk-server-v$V-windows-x64.zip"
install -m 0644 "$STG/agentdesk-server" "$ART/agentdesk-server-v$V-linux-x64"
# Agente para servidores Linux (lo descarga install-agent.sh).
[ -f "$STG/agentdesk-agent-v$V-linux-x64" ] && install -m 0644 "$STG/agentdesk-agent-v$V-linux-x64" "$ART/agentdesk-agent-v$V-linux-x64"
# El servicio no puede escribir en /etc: la clave se crea acá la primera vez.
if [ ! -f "$KEYF" ]; then
  umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$KEYF"; umask 022
  chown root:agentdesk "$KEYF" 2>/dev/null || true
  chmod 0640 "$KEYF"
  echo "clave de secretos SSH creada en $KEYF (respaldala junto con la base)"
fi
install -m 0755 "$STG/agentdesk-server" /usr/local/bin/agentdesk-server.new
mv -f /usr/local/bin/agentdesk-server.new /usr/local/bin/agentdesk-server
systemctl restart agentdesk-server
sleep 3
# El manifiesto va al final: los clientes solo ven la versión nueva cuando el
# servidor ya sirve el exe que anuncia.
install -m 0644 "$STG/agentdesk-desktop-update.json" "$ART/agentdesk-desktop-update.json"

echo "== Verificacion"
systemctl is-active agentdesk-server
for c in desktop host quicksupport; do
  echo "$c $(sha256sum "$ART/agentdesk-$c-v$V-x64.exe" | cut -c1-16)"
done
echo "manifiesto $(sha256sum "$ART/agentdesk-desktop-update.json" | cut -c1-16)"

echo "== Borrando versiones viejas"
find "$ART" -maxdepth 1 -name 'agentdesk-*-v*-x64.exe' ! -name "*-v$V-x64.exe" -print -delete
find "$ART" -maxdepth 1 -name 'agentdesk-server-v*' ! -name "agentdesk-server-v$V-*" -print -delete
find "$ART" -maxdepth 1 -name 'agentdesk-agent-v*' ! -name "agentdesk-agent-v$V-*" -print -delete
find /root -maxdepth 1 -type d -name 'agentdesk-*-staging' ! -name "agentdesk-$V-staging" -print -exec rm -rf {} +
ls -1dt /root/agentdesk-backups/*/ 2>/dev/null | tail -n +4 | while read -r d; do echo "$d"; rm -rf "$d"; done

echo "== Listo. Volver atras: cp -a $BK/agentdesk-server /usr/local/bin/ && cp -a $BK/*.exe $BK/*.json $ART/ && systemctl restart agentdesk-server"
echo "   base: su - postgres -c 'pg_restore --clean -d agentdesk' < $BK/agentdesk.dump"
'@
$remote = $remote.Replace('__V__', $V)
[IO.File]::WriteAllText("$Out\deploy-remote.sh", ($remote -replace "`r`n", "`n"))

Get-ChildItem $Out | Format-Table Name, Length
Write-Host "== Para publicar:  powershell -ExecutionPolicy Bypass -File `"$Out\deploy.ps1`""
