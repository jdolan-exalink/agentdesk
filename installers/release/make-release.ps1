# Arma un release del CLIENTE de AgentDesk en target\release-X.Y.Z:
#   exes versionados (cliente, instalador, host, QuickSupport) + agente Linux
#   + manifiesto firmado del actualizador
#   + deploy.ps1 / deploy-remote.sh que los publican en el servidor 192.168.99.8.
#
# El servidor se versiona y se publica aparte (repo privado agentdesk-server,
# carpeta D:\DEVs\AgentDesk-Server). Publicar el cliente no reinicia el servidor.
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
Write-Host "== AgentDesk cliente $V -> $Out"

if (-not $SkipBuild) {
    cargo build --release -p agentdesk-desktop-gpui -p agentdesk-host -p agentdesk-quicksupport -p agentdesk-identity --bin agentdesk-desktop-gpui --bin agentdesk-host --bin agentdesk-quicksupport --bin agentdesk-release-sign
    if ($LASTEXITCODE -ne 0) { throw 'cargo build falló' }
}
Copy-Item target\release\agentdesk-desktop-gpui.exe "$Out\agentdesk-desktop-v$V-x64.exe" -Force
# Instalador: el mismo exe; con "setup" en el nombre abre el asistente de instalación.
Copy-Item target\release\agentdesk-desktop-gpui.exe "$Out\agentdesk-setup-v$V-x64.exe" -Force
Copy-Item target\release\agentdesk-host.exe "$Out\agentdesk-host-v$V-x64.exe" -Force
Copy-Item target\release\agentdesk-quicksupport.exe "$Out\agentdesk-quicksupport-v$V-x64.exe" -Force

if (-not $SkipLinux) {
    $env:MSYS_NO_PATHCONV = '1'
    # Agente para servidores Linux: binario estático (musl) para cualquier distro x86_64.
    docker run --rm -v "${Root}:/src" -v agentdesk-cargo-cache:/usr/local/cargo/registry -v agentdesk-linux-target:/target -e CARGO_TARGET_DIR=/target -w /src rust:1-bookworm sh -c "apt-get update -qq >/dev/null && apt-get install -y -qq musl-tools >/dev/null && rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1 && cargo build --release --target x86_64-unknown-linux-musl -p agentdesk-agent && cp /target/x86_64-unknown-linux-musl/release/agentdesk-agent /src/target/release-$V/agentdesk-agent-v$V-linux-x64"
    if ($LASTEXITCODE -ne 0) { throw 'build del agente Linux falló' }
}

# Manifiesto firmado del actualizador del cliente.
& target\release\agentdesk-release-sign.exe sign --exe "$Out\agentdesk-desktop-v$V-x64.exe" --version $V --changelog CHANGELOG.md --out "$Out\agentdesk-desktop-update.json"
if ($LASTEXITCODE -ne 0) { throw 'firma del manifiesto falló' }

$agent = if (Test-Path "$Out\agentdesk-agent-v$V-linux-x64") { "`"`$D\agentdesk-agent-v$V-linux-x64`" " } else { '' }
$deploy = @"
# AgentDesk cliente ${V}: sube exes + agente + manifiesto a $Server y los publica (con respaldo).
`$ErrorActionPreference = 'Stop'
`$R = '$Server'
`$D = '$Out'
ssh `$R 'mkdir -p /root/agentdesk-client-$V-staging'
scp "`$D\agentdesk-desktop-v$V-x64.exe" "`$D\agentdesk-host-v$V-x64.exe" "`$D\agentdesk-quicksupport-v$V-x64.exe" "`$D\agentdesk-setup-v$V-x64.exe" "`$D\agentdesk-desktop-update.json" $agent"`$D\deploy-remote.sh" "`${R}:/root/agentdesk-client-$V-staging/"
ssh `$R "sed -i 's/\r`$//' /root/agentdesk-client-$V-staging/deploy-remote.sh && bash /root/agentdesk-client-$V-staging/deploy-remote.sh"
"@
Set-Content -Path "$Out\deploy.ps1" -Value $deploy -Encoding UTF8

$remote = @'
#!/usr/bin/env bash
# AgentDesk cliente __V__ deploy (corre en el servidor). Staging: /root/agentdesk-client-__V__-staging
set -euo pipefail
V=__V__
STG=/root/agentdesk-client-$V-staging
ART=/opt/agentdesk/artifacts
BK=/root/agentdesk-backups/$(date +%Y%m%d-%H%M%S)-pre-client-$V

echo "== Respaldo en $BK"
mkdir -p "$BK"
for f in agentdesk-desktop.exe agentdesk-host.exe agentdesk-quicksupport.exe agentdesk-desktop-update.json client-version; do
  [ -f "$ART/$f" ] && cp -a "$ART/$f" "$BK/" || true
done
ls -la "$BK"

echo "== Publicando cliente $V"
for c in desktop host quicksupport setup; do
  install -m 0644 "$STG/agentdesk-$c-v$V-x64.exe" "$ART/agentdesk-$c-v$V-x64.exe"
  install -m 0644 "$STG/agentdesk-$c-v$V-x64.exe" "$ART/agentdesk-$c.exe"
done
# Agente para servidores Linux (lo descarga install-agent.sh).
[ -f "$STG/agentdesk-agent-v$V-linux-x64" ] && install -m 0644 "$STG/agentdesk-agent-v$V-linux-x64" "$ART/agentdesk-agent-v$V-linux-x64"
# El servidor arma los nombres de las descargas con esta versión (no hace falta reiniciarlo).
echo "$V" > "$ART/client-version"
# El manifiesto va al final: los clientes solo ven la versión nueva cuando el
# servidor ya sirve el exe que anuncia.
install -m 0644 "$STG/agentdesk-desktop-update.json" "$ART/agentdesk-desktop-update.json"

echo "== Verificacion"
for c in desktop host quicksupport; do
  echo "$c $(sha256sum "$ART/agentdesk-$c-v$V-x64.exe" | cut -c1-16)"
done
echo "manifiesto $(sha256sum "$ART/agentdesk-desktop-update.json" | cut -c1-16)"

echo "== Borrando versiones viejas del cliente"
find "$ART" -maxdepth 1 -name 'agentdesk-*-v*-x64.exe' ! -name "*-v$V-x64.exe" -print -delete
[ -f "$ART/agentdesk-agent-v$V-linux-x64" ] && find "$ART" -maxdepth 1 -name 'agentdesk-agent-v*' ! -name "agentdesk-agent-v$V-*" -print -delete
find /root -maxdepth 1 -type d -name 'agentdesk-client-*-staging' ! -name "agentdesk-client-$V-staging" -print -exec rm -rf {} +

echo "== Listo. Volver atras: cp -a $BK/* $ART/"
'@
$remote = $remote.Replace('__V__', $V)
[IO.File]::WriteAllText("$Out\deploy-remote.sh", ($remote -replace "`r`n", "`n"))

Get-ChildItem $Out | Format-Table Name, Length
Write-Host "== Para publicar:  powershell -ExecutionPolicy Bypass -File `"$Out\deploy.ps1`""
