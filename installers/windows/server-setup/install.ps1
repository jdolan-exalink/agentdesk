# Instalador de AgentDesk Server para Windows (se ejecuta desde "Instalar AgentDesk Server.cmd").
# Instala PostgreSQL si falta (winget), crea base y usuario, registra el servicio de Windows,
# abre el puerto en el firewall y deja el cliente y QuickSupport en el centro de descargas.
# Si el servidor ya estaba instalado, solo actualiza el ejecutable y conserva la configuración.
param(
    [int]$Port = 8080,
    [string]$ServiceName = "AgentDeskServer"
)
$ErrorActionPreference = "Stop"
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path

function Say($t) { Write-Host "==> $t" -ForegroundColor Cyan }
function Fail($t) { Write-Host "Error: $t" -ForegroundColor Red; Read-Host "Enter para salir"; exit 1 }
function New-Secret([int]$Bytes = 18) {
    $b = New-Object byte[] $Bytes
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
    -join ($b | ForEach-Object { $_.ToString("x2") })
}

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Fail "hace falta ejecutarlo como administrador (usá 'Instalar AgentDesk Server.cmd')."
}
$ServerExe = Join-Path $Here "agentdesk-server.exe"
if (-not (Test-Path $ServerExe)) { Fail "no encuentro agentdesk-server.exe junto a este script." }

$InstallDir = Join-Path $env:ProgramFiles "AgentDesk\Server"
$DataDir = Join-Path $env:ProgramData "AgentDesk"
$ArtDir = Join-Path $DataDir "artifacts"
$Config = Join-Path $DataDir "server_config.json"
New-Item -ItemType Directory -Force -Path $InstallDir, $DataDir, $ArtDir, (Join-Path $DataDir "logs") | Out-Null

$existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
$upgrade = $existing -and (Test-Path $Config)

if (-not $upgrade) {
    # ------------------------------------------------------------ PostgreSQL
    $pgSvc = Get-Service -Name "postgresql*" -ErrorAction SilentlyContinue | Select-Object -First 1
    $superPass = $null
    if (-not $pgSvc) {
        if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
            Fail "no hay PostgreSQL ni winget. Instalá PostgreSQL 16 o 17 y volvé a ejecutar este instalador."
        }
        $superPass = New-Secret 16
        Say "Instalando PostgreSQL 17 (puede tardar unos minutos)"
        winget install -e --id PostgreSQL.PostgreSQL.17 --silent --accept-package-agreements --accept-source-agreements `
            --override "--mode unattended --unattendedmodeui none --superpassword $superPass --serverport 5432 --disable-components stackbuilder"
        Start-Sleep -Seconds 5
        $pgSvc = Get-Service -Name "postgresql*" -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $pgSvc) { Fail "PostgreSQL no quedó instalado." }
    } else {
        Say "Usando PostgreSQL existente ($($pgSvc.Name))"
        $sec = Read-Host "Contraseña del usuario 'postgres'" -AsSecureString
        $superPass = [Runtime.InteropServices.Marshal]::PtrToStringAuto([Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec))
    }
    if ($pgSvc.Status -ne "Running") { Start-Service $pgSvc.Name }
    $psql = Get-ChildItem "$env:ProgramFiles\PostgreSQL\*\bin\psql.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $psql) { Fail "no encuentro psql.exe en $env:ProgramFiles\PostgreSQL." }

    $env:PGPASSWORD = $superPass
    function Pg($sql) { & $psql.FullName -h 127.0.0.1 -U postgres -d postgres -Atqc $sql; if ($LASTEXITCODE -ne 0) { Fail "PostgreSQL rechazó: $sql" } }
    $dbPass = New-Secret 18
    Say "Creando base de datos agentdesk"
    if ((Pg "select 1 from pg_roles where rolname='agentdesk'") -eq "1") {
        Pg "alter role agentdesk with login password '$dbPass'" | Out-Null
    } else {
        Pg "create role agentdesk with login password '$dbPass'" | Out-Null
    }
    if ((Pg "select 1 from pg_database where datname='agentdesk'") -ne "1") {
        Pg "create database agentdesk owner agentdesk" | Out-Null
    }
    Remove-Item Env:\PGPASSWORD

    $boot = New-Secret 16
    $cfg = [ordered]@{
        bind_addr = "0.0.0.0:$Port"
        database_url = "postgres://agentdesk:$dbPass@127.0.0.1:5432/agentdesk"
        artifacts_dir = $ArtDir
        bootstrap_token = $boot
        auto_seed_admin = $false
    }
    [IO.File]::WriteAllText($Config, ($cfg | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
    # Solo administradores y SYSTEM leen la configuración (tiene la clave de la base).
    icacls $Config /inheritance:r /grant:r "*S-1-5-32-544:F" "*S-1-5-18:F" | Out-Null
} else {
    Say "Actualizando instalación existente"
    if ($existing.Status -ne "Stopped") { Stop-Service $ServiceName -Force; $existing.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(20)) }
}

Say "Copiando archivos"
Copy-Item -Force $ServerExe (Join-Path $InstallDir "agentdesk-server.exe")
Get-ChildItem $Here -Filter "agentdesk-*-v*-x64.exe" | ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $ArtDir $_.Name) }
$TargetExe = Join-Path $InstallDir "agentdesk-server.exe"

if (-not $existing) {
    Say "Registrando el servicio $ServiceName"
    & sc.exe create $ServiceName "binPath=" "`"$TargetExe`" --service --config `"$Config`"" "start=" auto "DisplayName=" "AgentDesk Server" | Out-Null
    if ($LASTEXITCODE -ne 0) { Fail "sc.exe create falló ($LASTEXITCODE)" }
    & sc.exe description $ServiceName "AgentDesk: portal web, API y relay cifrado de extremo a extremo." | Out-Null
    & sc.exe failure $ServiceName "reset=" 86400 "actions=" "restart/5000/restart/10000/restart/30000" | Out-Null
    $rule = "AgentDesk Server TCP $Port"
    Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    New-NetFirewallRule -DisplayName $rule -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -Profile Any | Out-Null
    $ruleUdp = "AgentDesk Server UDP 3478 (STUN)"
    Get-NetFirewallRule -DisplayName $ruleUdp -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    New-NetFirewallRule -DisplayName $ruleUdp -Direction Inbound -Protocol UDP -LocalPort 3478 -Action Allow -Profile Any | Out-Null
}

Start-Service $ServiceName
Say "Esperando al servicio"
$ok = $false
for ($i = 0; $i -lt 30; $i++) {
    try { Invoke-RestMethod "http://127.0.0.1:$Port/health/ready" -TimeoutSec 3 | Out-Null; $ok = $true; break } catch { Start-Sleep 1 }
}
if (-not $ok) { Fail "el servicio no respondió. Revisá el Visor de eventos o $DataDir\logs." }

Write-Host ""
Write-Host "AgentDesk Server listo." -ForegroundColor Green
if (-not $upgrade) {
    $tok = (Get-Content $Config -Raw | ConvertFrom-Json).bootstrap_token
    Write-Host "  1. Se abre http://localhost:$Port/setup"
    Write-Host "  2. Creá la organización y tu cuenta de administrador con este token:"
    Write-Host "       $tok" -ForegroundColor Yellow
    Write-Host "  Configuración: $Config"
    Start-Process "http://localhost:$Port/setup"
} else {
    Write-Host "  Actualizado. Configuración conservada en $Config"
}
Read-Host "Enter para cerrar"
