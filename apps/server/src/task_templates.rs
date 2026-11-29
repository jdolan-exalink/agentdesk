//! Plantillas de tareas listas para usar: se completan unos campos en vez de
//! escribir código. Cada una trae la variante de Windows (PowerShell) y la de
//! Linux (bash). Convenciones de salida que entiende el servidor:
//! - `AGENTDESK_RESULT: <texto>`: resumen de una acción.
//! - `AGENTDESK_CHECK: ok|warning|critical <texto>`: resultado de un chequeo.
//! - `AGENTDESK_VALUE: <número>`: valor medido (va a la alerta).
//!
//! Los campos llegan como variables de entorno `AD_<NOMBRE>` (nunca se pegan
//! dentro del código), así la firma del admin cubre todo lo que se ejecuta.

use agentdesk_protocol::{TaskParamDef, TaskTemplateDto, UpsertScriptRequest};

fn p(name: &str, label: &str, kind: &str, required: bool, default: &str, help: &str) -> TaskParamDef {
    TaskParamDef {
        name: name.into(),
        label: label.into(),
        kind: kind.into(),
        required,
        default: default.into(),
        choices: Vec::new(),
        help: help.into(),
    }
}

fn choice(name: &str, label: &str, choices: &[&str], default: &str, help: &str) -> TaskParamDef {
    TaskParamDef {
        name: name.into(),
        label: label.into(),
        kind: "choice".into(),
        required: true,
        default: default.into(),
        choices: choices.iter().map(|c| c.to_string()).collect(),
        help: help.into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn variant(
    name: &str,
    description: &str,
    shell: &str,
    body: &str,
    kind: &str,
    params: Vec<TaskParamDef>,
    timeout: i32,
    dangerous: bool,
    template: &str,
) -> UpsertScriptRequest {
    UpsertScriptRequest {
        name: name.into(),
        description: description.into(),
        shell: shell.into(),
        body: body.trim_start_matches('\n').into(),
        timeout_secs: Some(timeout),
        kind: Some(kind.into()),
        params: Some(params),
        dangerous: Some(dangerous),
        template: Some(template.into()),
    }
}

const WINGET_FIND: &str = r##"
function Get-Winget {
  $w = Get-Command winget.exe -ErrorAction SilentlyContinue
  if ($w) { return $w.Source }
  # Como SYSTEM winget no está en el PATH: buscarlo en la carpeta de App Installer.
  $p = Get-ChildItem "$env:ProgramFiles\WindowsApps\Microsoft.DesktopAppInstaller_*_x64__8wekyb3d8bbwe\winget.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1
  if ($p) { return $p.FullName }
  return $null
}
"##;

fn install_ps() -> String {
    format!(
        "{WINGET_FIND}{}",
        r##"
$id = $env:AD_PROGRAMA
$winget = Get-Winget
if (-not $winget) { Write-Output "AGENTDESK_RESULT: winget no está disponible en este equipo"; exit 2 }
& $winget list --id $id -e --accept-source-agreements --disable-interactivity | Out-Null
if ($LASTEXITCODE -eq 0) {
  & $winget upgrade --id $id -e --silent --accept-source-agreements --accept-package-agreements --disable-interactivity
  $c = $LASTEXITCODE
  # -1978335189: no hay versión más nueva
  if ($c -eq 0 -or $c -eq -1978335189) { Write-Output "AGENTDESK_RESULT: $id ya estaba instalado y está al día"; exit 0 }
  Write-Output "AGENTDESK_RESULT: no se pudo actualizar $id (código $c)"; exit 1
}
& $winget install --id $id -e --silent --accept-source-agreements --accept-package-agreements --disable-interactivity
$c = $LASTEXITCODE
if ($c -eq 0) { Write-Output "AGENTDESK_RESULT: $id instalado"; exit 0 }
Write-Output "AGENTDESK_RESULT: no se pudo instalar $id (código $c)"; exit 1
"##
    )
}

const INSTALL_SH: &str = r##"
pkg="$AD_PROGRAMA"
if command -v apt-get >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq && apt-get install -y -qq "$pkg"
elif command -v dnf >/dev/null 2>&1; then dnf install -y -q "$pkg"
elif command -v yum >/dev/null 2>&1; then yum install -y -q "$pkg"
elif command -v zypper >/dev/null 2>&1; then zypper --non-interactive install "$pkg"
else echo "AGENTDESK_RESULT: no encontré apt, dnf, yum ni zypper"; exit 2; fi
c=$?
if [ $c -eq 0 ]; then echo "AGENTDESK_RESULT: $pkg instalado"; else echo "AGENTDESK_RESULT: no se pudo instalar $pkg (código $c)"; fi
exit $c
"##;

const DOWNLOAD_PS: &str = r##"
$ErrorActionPreference = 'Stop'
$url = $env:AD_URL
$name = [IO.Path]::GetFileName(([Uri]$url).AbsolutePath)
if (-not $name) { $name = 'instalador.exe' }
$dir = Join-Path $env:ProgramData 'AgentDesk\descargas'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$file = Join-Path $dir $name
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'
Invoke-WebRequest -Uri $url -OutFile $file -UseBasicParsing
if ($env:AD_SHA256) {
  $h = (Get-FileHash $file -Algorithm SHA256).Hash
  if ($h -ne $env:AD_SHA256.ToUpper()) { Remove-Item $file -Force; Write-Output "AGENTDESK_RESULT: el archivo descargado no coincide con el hash"; exit 1 }
}
if ($file -like '*.msi') {
  $p = Start-Process msiexec.exe -ArgumentList "/i `"$file`" /qn /norestart $env:AD_ARGUMENTOS" -Wait -PassThru
} else {
  $a = if ($env:AD_ARGUMENTOS) { $env:AD_ARGUMENTOS } else { '/S' }
  $p = Start-Process $file -ArgumentList $a -Wait -PassThru
}
Remove-Item $file -Force -ErrorAction SilentlyContinue
if ($p.ExitCode -eq 0) { Write-Output "AGENTDESK_RESULT: $name instalado"; exit 0 }
if ($p.ExitCode -eq 3010) { Write-Output "AGENTDESK_RESULT: $name instalado (pide reiniciar)"; exit 0 }
Write-Output "AGENTDESK_RESULT: el instalador terminó con código $($p.ExitCode)"; exit 1
"##;

const DOWNLOAD_SH: &str = r##"
set -e
url="$AD_URL"
name=$(basename "${url%%\?*}")
[ -n "$name" ] || name=instalador
dir=/var/cache/agentdesk/descargas
mkdir -p "$dir"
file="$dir/$name"
if command -v curl >/dev/null 2>&1; then curl -fsSL -o "$file" "$url"; else wget -q -O "$file" "$url"; fi
if [ -n "${AD_SHA256:-}" ]; then
  echo "${AD_SHA256}  $file" | sha256sum -c --status || { rm -f "$file"; echo "AGENTDESK_RESULT: el archivo descargado no coincide con el hash"; exit 1; }
fi
set +e
case "$file" in
  *.deb) DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$file" ;;
  *.rpm) (command -v dnf >/dev/null && dnf install -y -q "$file") || yum install -y -q "$file" ;;
  *.sh) bash "$file" ${AD_ARGUMENTOS:-} ;;
  *.tar.gz|*.tgz) tar -xzf "$file" -C /opt ;;
  *) chmod +x "$file" && "$file" ${AD_ARGUMENTOS:-} ;;
esac
c=$?
rm -f "$file"
if [ $c -eq 0 ]; then echo "AGENTDESK_RESULT: $name instalado"; else echo "AGENTDESK_RESULT: la instalación terminó con código $c"; fi
exit $c
"##;

fn uninstall_ps() -> String {
    format!(
        "{WINGET_FIND}{}",
        r##"
$name = $env:AD_PROGRAMA
$keys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
$apps = @(Get-ItemProperty $keys -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -and $_.DisplayName -like "*$name*" })
if ($apps.Count -eq 0) {
  $w = Get-Winget
  if ($w) {
    & $w uninstall --id $name -e --silent --accept-source-agreements --disable-interactivity
    if ($LASTEXITCODE -eq 0) { Write-Output "AGENTDESK_RESULT: $name desinstalado"; exit 0 }
  }
  Write-Output "AGENTDESK_RESULT: $name no está instalado"; exit 0
}
$fail = 0
foreach ($a in $apps) {
  $cmd = if ($a.QuietUninstallString) { $a.QuietUninstallString } else { $a.UninstallString }
  $p = $null
  if ($a.PSChildName -match '^\{.*\}$' -and ($cmd -match 'msiexec' -or -not $cmd)) {
    $p = Start-Process msiexec.exe -ArgumentList "/x $($a.PSChildName) /qn /norestart" -Wait -PassThru
  } elseif ($cmd) {
    if (-not $a.QuietUninstallString) { $cmd = "$cmd /S" }
    $p = Start-Process cmd.exe -ArgumentList "/c `"$cmd`"" -Wait -PassThru
  }
  if ($p -and @(0, 3010, 1605) -contains $p.ExitCode) { Write-Output "Desinstalado: $($a.DisplayName)" }
  else { Write-Output "Falló: $($a.DisplayName) (código $($p.ExitCode))"; $fail++ }
}
if ($fail) { Write-Output "AGENTDESK_RESULT: falló en $fail programa(s)"; exit 1 }
Write-Output "AGENTDESK_RESULT: $name desinstalado"; exit 0
"##
    )
}

const UNINSTALL_SH: &str = r##"
pkg="$AD_PROGRAMA"
if command -v apt-get >/dev/null 2>&1; then
  dpkg -s "$pkg" >/dev/null 2>&1 || { echo "AGENTDESK_RESULT: $pkg no está instalado"; exit 0; }
  DEBIAN_FRONTEND=noninteractive apt-get remove -y -qq "$pkg"
elif command -v dnf >/dev/null 2>&1; then
  rpm -q "$pkg" >/dev/null 2>&1 || { echo "AGENTDESK_RESULT: $pkg no está instalado"; exit 0; }
  dnf remove -y -q "$pkg"
elif command -v yum >/dev/null 2>&1; then yum remove -y -q "$pkg"
elif command -v zypper >/dev/null 2>&1; then zypper --non-interactive remove "$pkg"
else echo "AGENTDESK_RESULT: no encontré apt, dnf, yum ni zypper"; exit 2; fi
c=$?
if [ $c -eq 0 ]; then echo "AGENTDESK_RESULT: $pkg desinstalado"; else echo "AGENTDESK_RESULT: no se pudo desinstalar $pkg (código $c)"; fi
exit $c
"##;

const INSTALLED_PS: &str = r##"
$name = $env:AD_PROGRAMA
$keys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
$a = Get-ItemProperty $keys -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -and $_.DisplayName -like "*$name*" } | Select-Object -First 1
if ($a) { Write-Output "AGENTDESK_CHECK: ok $($a.DisplayName) $($a.DisplayVersion)" }
else { Write-Output "AGENTDESK_CHECK: warning $name no está instalado" }
"##;

const INSTALLED_SH: &str = r##"
pkg="$AD_PROGRAMA"
if (command -v dpkg >/dev/null 2>&1 && dpkg -s "$pkg" >/dev/null 2>&1) || (command -v rpm >/dev/null 2>&1 && rpm -q "$pkg" >/dev/null 2>&1) || command -v "$pkg" >/dev/null 2>&1; then
  echo "AGENTDESK_CHECK: ok $pkg instalado"
else
  echo "AGENTDESK_CHECK: warning $pkg no está instalado"
fi
"##;

const DISK_PS: &str = r##"
$warn = [double]($env:AD_AVISO -replace ',', '.')
$crit = [double]($env:AD_CRITICO -replace ',', '.')
$want = ($env:AD_UNIDAD + '').TrimEnd('\').ToUpper()
$disks = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | Where-Object { $_.Size -gt 0 -and (-not $want -or $_.DeviceID -eq $want) }
if (-not $disks) { Write-Output "AGENTDESK_CHECK: warning no encontré la unidad $want"; exit 0 }
$worst = 'ok'; $max = 0; $parts = @()
foreach ($d in $disks) {
  $used = [math]::Round(100 - ($d.FreeSpace / $d.Size * 100), 1)
  $free = [math]::Round($d.FreeSpace / 1GB, 1)
  $parts += "$($d.DeviceID) $($used.ToString([Globalization.CultureInfo]::InvariantCulture))% usado, $($free.ToString([Globalization.CultureInfo]::InvariantCulture)) GB libres"
  if ($used -gt $max) { $max = $used }
  if ($used -ge $crit) { $worst = 'critical' } elseif ($used -ge $warn -and $worst -ne 'critical') { $worst = 'warning' }
}
Write-Output ("AGENTDESK_VALUE: " + $max.ToString([Globalization.CultureInfo]::InvariantCulture))
Write-Output "AGENTDESK_CHECK: $worst $($parts -join ' · ')"
"##;

const DISK_SH: &str = r##"
warn=${AD_AVISO:-85}; crit=${AD_CRITICO:-95}; mnt=${AD_UNIDAD:-/}
line=$(df -P "$mnt" 2>/dev/null | awk 'NR==2')
[ -n "$line" ] || { echo "AGENTDESK_CHECK: warning no encontré $mnt"; exit 0; }
used=$(echo "$line" | awk '{gsub("%","",$5); print $5}')
free=$(echo "$line" | awk '{printf "%.1f", $4/1048576}')
st=ok
awk "BEGIN{exit !($used >= $crit)}" && st=critical || { awk "BEGIN{exit !($used >= $warn)}" && st=warning; }
echo "AGENTDESK_VALUE: $used"
echo "AGENTDESK_CHECK: $st $mnt $used% usado, $free GB libres"
"##;

const CLEANUP_PS: &str = r##"
$before = (Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$env:SystemDrive'").FreeSpace
$cut = (Get-Date).AddDays(-1)
$dirs = @("$env:SystemRoot\Temp", "$env:SystemRoot\SoftwareDistribution\Download") + (Get-ChildItem 'C:\Users' -Directory -ErrorAction SilentlyContinue | ForEach-Object { Join-Path $_.FullName 'AppData\Local\Temp' })
foreach ($d in $dirs) {
  if (Test-Path $d) { Get-ChildItem $d -Recurse -Force -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTime -lt $cut } | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue }
}
try { Clear-RecycleBin -Force -ErrorAction Stop } catch {}
$after = (Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$env:SystemDrive'").FreeSpace
$gb = [math]::Round(($after - $before) / 1GB, 2)
Write-Output "AGENTDESK_RESULT: se liberaron $($gb.ToString([Globalization.CultureInfo]::InvariantCulture)) GB"
exit 0
"##;

const CLEANUP_SH: &str = r##"
before=$(df -P / | awk 'NR==2{print $4}')
command -v journalctl >/dev/null 2>&1 && journalctl --vacuum-time=7d >/dev/null 2>&1
command -v apt-get >/dev/null 2>&1 && apt-get clean
command -v dnf >/dev/null 2>&1 && dnf clean all -q
find /tmp /var/tmp -xdev -type f -mtime +7 -delete 2>/dev/null
after=$(df -P / | awk 'NR==2{print $4}')
echo "AGENTDESK_RESULT: se liberaron $(awk "BEGIN{printf \"%.2f\", ($after-$before)/1048576}") GB"
exit 0
"##;

const SERVICE_PS: &str = r##"
$s = Get-Service -Name $env:AD_SERVICIO -ErrorAction SilentlyContinue
if (-not $s) { Write-Output "AGENTDESK_RESULT: no existe el servicio $env:AD_SERVICIO"; exit 1 }
Restart-Service -Name $s.Name -Force
Start-Sleep -Seconds 2
$s.Refresh()
Write-Output "AGENTDESK_RESULT: $($s.DisplayName) reiniciado ($($s.Status))"
if ($s.Status -eq 'Running') { exit 0 } else { exit 1 }
"##;

const SERVICE_SH: &str = r##"
systemctl restart "$AD_SERVICIO" || { echo "AGENTDESK_RESULT: no se pudo reiniciar $AD_SERVICIO"; exit 1; }
st=$(systemctl is-active "$AD_SERVICIO")
echo "AGENTDESK_RESULT: $AD_SERVICIO reiniciado ($st)"
[ "$st" = active ]
"##;

const SPOOLER_PS: &str = r##"
Stop-Service Spooler -Force
Remove-Item "$env:SystemRoot\System32\spool\PRINTERS\*" -Force -ErrorAction SilentlyContinue
Start-Service Spooler
Write-Output "AGENTDESK_RESULT: cola de impresión vaciada y servicio reiniciado"
exit 0
"##;

const UPDATES_PS: &str = r##"
$session = New-Object -ComObject Microsoft.Update.Session
$found = $session.CreateUpdateSearcher().Search("IsInstalled=0 and Type='Software' and IsHidden=0").Updates
if ($found.Count -eq 0) { Write-Output "AGENTDESK_RESULT: Windows está al día"; exit 0 }
$list = New-Object -ComObject Microsoft.Update.UpdateColl
foreach ($u in $found) { if (-not $u.EulaAccepted) { $u.AcceptEula() }; [void]$list.Add($u); Write-Output "- $($u.Title)" }
$dl = $session.CreateUpdateDownloader(); $dl.Updates = $list; [void]$dl.Download()
$inst = $session.CreateUpdateInstaller(); $inst.Updates = $list
$r = $inst.Install()
$reboot = $r.RebootRequired
if ($reboot -and $env:AD_REINICIAR -eq 'si') { shutdown.exe /r /t 300 /c "AgentDesk: reinicio por actualizaciones de Windows en 5 minutos" }
$msg = "$($found.Count) actualizaciones instaladas" + $(if ($reboot) { ', pide reiniciar' } else { '' })
Write-Output "AGENTDESK_RESULT: $msg"
if ($r.ResultCode -eq 2 -or $r.ResultCode -eq 3) { exit 0 } else { exit 1 }
"##;

const UPDATES_SH: &str = r##"
if command -v apt-get >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq && apt-get -y -qq -o Dpkg::Options::=--force-confold upgrade
elif command -v dnf >/dev/null 2>&1; then dnf upgrade -y -q
elif command -v yum >/dev/null 2>&1; then yum update -y -q
elif command -v zypper >/dev/null 2>&1; then zypper --non-interactive update
else echo "AGENTDESK_RESULT: no encontré apt, dnf, yum ni zypper"; exit 2; fi
c=$?
r=""
[ -f /var/run/reboot-required ] && r=", pide reiniciar"
if [ -n "$r" ] && [ "${AD_REINICIAR:-no}" = si ]; then shutdown -r +5 "AgentDesk: reinicio por actualizaciones en 5 minutos"; fi
if [ $c -eq 0 ]; then echo "AGENTDESK_RESULT: paquetes actualizados$r"; else echo "AGENTDESK_RESULT: la actualización falló (código $c)"; fi
exit $c
"##;

const HEALTH_PS: &str = r##"
$issues = @(); $level = 'ok'
function Bump($l) { if ($l -eq 'critical' -or ($l -eq 'warning' -and $script:level -eq 'ok')) { $script:level = $l } }
$pending = (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending') -or (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired')
if ($pending) { $issues += 'reinicio pendiente'; Bump 'warning' }
$up = (Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
if ($up.TotalDays -gt 30) { $issues += "encendido hace $([int]$up.TotalDays) días"; Bump 'warning' }
try {
  $mp = Get-MpComputerStatus -ErrorAction Stop
  if (-not $mp.RealTimeProtectionEnabled) { $issues += 'antivirus en tiempo real apagado'; Bump 'critical' }
  if ($mp.AntivirusSignatureAge -gt 7) { $issues += "firmas del antivirus de hace $($mp.AntivirusSignatureAge) días"; Bump 'warning' }
} catch {}
$errs = @(Get-WinEvent -FilterHashtable @{ LogName = 'System'; Level = 1, 2; StartTime = (Get-Date).AddDays(-1) } -MaxEvents 200 -ErrorAction SilentlyContinue).Count
if ($errs -ge 20) { $issues += "$errs errores del sistema en 24 h"; Bump 'warning' }
$sd = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$env:SystemDrive'"
$used = [math]::Round(100 - ($sd.FreeSpace / $sd.Size * 100))
if ($used -ge 95) { $issues += "disco $used% usado"; Bump 'critical' } elseif ($used -ge 85) { $issues += "disco $used% usado"; Bump 'warning' }
Write-Output "AGENTDESK_VALUE: $errs"
if ($issues.Count -eq 0) { Write-Output "AGENTDESK_CHECK: ok sin problemas (encendido hace $([int]$up.TotalDays) días)" }
else { Write-Output "AGENTDESK_CHECK: $level $($issues -join ' · ')" }
"##;

const HEALTH_SH: &str = r##"
level=ok; issues=""
bump() { if [ "$1" = critical ] || { [ "$1" = warning ] && [ "$level" = ok ]; }; then level=$1; fi; }
add() { issues="${issues:+$issues · }$1"; }
[ -f /var/run/reboot-required ] && { add "reinicio pendiente"; bump warning; }
days=$(awk '{print int($1/86400)}' /proc/uptime)
[ "$days" -gt 60 ] && { add "encendido hace $days días"; bump warning; }
failed=$(systemctl --failed --no-legend 2>/dev/null | wc -l)
[ "$failed" -gt 0 ] && { add "$failed servicios caídos"; bump warning; }
used=$(df -P / | awk 'NR==2{gsub("%","",$5); print $5}')
if [ "$used" -ge 95 ]; then add "disco $used% usado"; bump critical; elif [ "$used" -ge 85 ]; then add "disco $used% usado"; bump warning; fi
load=$(awk '{print $1}' /proc/loadavg); cpus=$(nproc)
awk "BEGIN{exit !($load > $cpus * 2)}" && { add "carga alta ($load)"; bump warning; }
echo "AGENTDESK_VALUE: $failed"
if [ -z "$issues" ]; then echo "AGENTDESK_CHECK: ok sin problemas (encendido hace $days días)"; else echo "AGENTDESK_CHECK: $level $issues"; fi
"##;

const REBOOT_PS: &str = r##"
$min = [int]([double]($env:AD_DEMORA -replace ',', '.'))
if ($min -lt 0) { $min = 0 }
$msg = if ($env:AD_MENSAJE) { $env:AD_MENSAJE } else { 'Tu equipo se va a reiniciar por mantenimiento.' }
shutdown.exe /r /t ($min * 60) /c $msg
Write-Output "AGENTDESK_RESULT: reinicio en $min minutos"
exit 0
"##;

const REBOOT_SH: &str = r##"
min=$(printf '%.0f' "${AD_DEMORA:-5}")
shutdown -r +"$min" "${AD_MENSAJE:-AgentDesk: reinicio por mantenimiento}"
echo "AGENTDESK_RESULT: reinicio en $min minutos"
"##;

const SECURITY_PS: &str = r##"
$session = New-Object -ComObject Microsoft.Update.Session
$searcher = $session.CreateUpdateSearcher()
$searcher.Online = $true
$found = $searcher.Search("IsInstalled=0 and IsHidden=0 and Type='Software'").Updates
$crit = 0; $imp = 0; $oth = 0
foreach ($u in $found) {
  $sev = "$($u.MsrcSeverity)"
  if (-not $sev) { $sev = 'Unspecified' }
  $kb = (@($u.KBArticleIDs) | ForEach-Object { "KB$_" }) -join ','
  $cves = (@($u.CveIDs) | ForEach-Object { "$_" }) -join ','
  $title = ("$($u.Title)" -replace '\|', '/')
  Write-Output "AGENTDESK_UPDATE: $sev|$kb|$cves|$title"
  switch ($sev) { 'Critical' { $crit++ } 'Important' { $imp++ } default { $oth++ } }
}
Write-Output "AGENTDESK_UPDATES_SCANNED: $($found.Count)"
Write-Output "AGENTDESK_VALUE: $crit"
$lvl = if ($crit -gt 0) { 'critical' } elseif ($imp -gt 0) { 'warning' } else { 'ok' }
Write-Output "AGENTDESK_CHECK: $lvl faltan $crit críticas, $imp importantes y $oth otras actualizaciones"
"##;

const SECURITY_SH: &str = r##"
tmp=$(mktemp)
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq >/dev/null 2>&1
  apt-get -s -o Debug::NoLocking=1 dist-upgrade 2>/dev/null | awk '/^Inst /{
    pkg=$2; sev="Low"; if (tolower($0) ~ /security/) sev="Important";
    print "AGENTDESK_UPDATE: " sev "|" pkg "||" pkg }' > "$tmp"
elif command -v dnf >/dev/null 2>&1; then
  dnf -q updateinfo list --updates 2>/dev/null | awk 'NF>=3{
    split($2,a,"/"); sev=a[1]; if (sev=="" || index($2,"/")==0) sev="Low";
    print "AGENTDESK_UPDATE: " sev "|" $1 "||" $3 }' > "$tmp"
  # CVE de cada aviso de seguridad (para cruzar con el catálogo de vulnerabilidades explotadas).
  dnf -q updateinfo list --security --with-cve 2>/dev/null | awk '$1 ~ /^CVE-/{ print "AGENTDESK_UPDATE: Info||" $1 "|" $3 }' >> "$tmp"
elif command -v zypper >/dev/null 2>&1; then
  zypper -q --non-interactive list-patches --category security 2>/dev/null | awk -F'|' 'NR>2 && NF>4{
    gsub(/ /,"",$4); sev=$4; s="Low"; if (sev=="critical") s="Critical"; else if (sev=="important") s="Important"; else if (sev=="moderate") s="Moderate";
    print "AGENTDESK_UPDATE: " s "|" $2 "||" $2 }' > "$tmp"
fi
cat "$tmp"
crit=$(grep -c '^AGENTDESK_UPDATE: Critical' "$tmp")
imp=$(grep -c '^AGENTDESK_UPDATE: Important' "$tmp")
all=$(grep '^AGENTDESK_UPDATE:' "$tmp" | grep -vc '^AGENTDESK_UPDATE: Info')
rm -f "$tmp"
oth=$((all - crit - imp))
echo "AGENTDESK_UPDATES_SCANNED: $all"
echo "AGENTDESK_VALUE: $crit"
lvl=ok; [ "$imp" -gt 0 ] && lvl=warning; [ "$crit" -gt 0 ] && lvl=critical
echo "AGENTDESK_CHECK: $lvl faltan $crit críticas, $imp importantes y $oth otras actualizaciones"
"##;

/// Las plantillas, en el orden en que se muestran.
pub fn templates() -> Vec<TaskTemplateDto> {
    let prog = || p("programa", "Programa", "package", true, "", "ID de winget (ej. 7zip.7zip) o paquete de apt/dnf");
    let prog_name = || p("programa", "Programa", "text", true, "", "Nombre como aparece en Programas instalados, o ID de winget / paquete");
    vec![
        TaskTemplateDto {
            id: "install".into(),
            name: "Instalar programa".into(),
            description: "Instala o actualiza un programa (winget en Windows, apt/dnf en Linux)".into(),
            icon: "package".into(),
            kind: "action".into(),
            variants: vec![
                variant("Instalar programa", "winget install/upgrade", "powershell", &install_ps(), "action", vec![prog()], 1800, false, "install"),
                variant("Instalar programa (Linux)", "apt/dnf/yum/zypper install", "bash", INSTALL_SH, "action", vec![prog()], 1800, false, "install"),
            ],
        },
        TaskTemplateDto {
            id: "download".into(),
            name: "Descargar e instalar".into(),
            description: "Baja un instalador de una dirección, verifica el hash y lo instala sin preguntar".into(),
            icon: "download".into(),
            kind: "action".into(),
            variants: {
                let ps = vec![
                    p("url", "Dirección del instalador", "url", true, "", "https://… (.msi o .exe)"),
                    p("sha256", "SHA-256 (opcional)", "sha256", false, "", "Si lo ponés, se verifica antes de instalar"),
                    p("argumentos", "Argumentos", "text", false, "", "Vacío: /S para .exe, /qn para .msi"),
                ];
                let mut sh = ps.clone();
                sh[0].help = "https://… (.deb, .rpm, .sh o .tar.gz)".into();
                sh[2].help = "Para .sh o binarios".into();
                vec![
                    variant("Descargar e instalar", "", "powershell", DOWNLOAD_PS, "action", ps, 1800, false, "download"),
                    variant("Descargar e instalar (Linux)", "", "bash", DOWNLOAD_SH, "action", sh, 1800, false, "download"),
                ]
            },
        },
        TaskTemplateDto {
            id: "uninstall".into(),
            name: "Desinstalar programa".into(),
            description: "Quita un programa sin preguntarle al usuario".into(),
            icon: "trash".into(),
            kind: "action".into(),
            variants: vec![
                variant("Desinstalar programa", "", "powershell", &uninstall_ps(), "action", vec![prog_name()], 1800, true, "uninstall"),
                variant("Desinstalar programa (Linux)", "", "bash", UNINSTALL_SH, "action", vec![prog()], 1800, true, "uninstall"),
            ],
        },
        TaskTemplateDto {
            id: "installed".into(),
            name: "¿Está instalado?".into(),
            description: "Chequea si un programa está instalado (aviso si falta)".into(),
            icon: "search".into(),
            kind: "check".into(),
            variants: vec![
                variant("¿Está instalado?", "", "powershell", INSTALLED_PS, "check", vec![prog_name()], 120, false, "installed"),
                variant("¿Está instalado? (Linux)", "", "bash", INSTALLED_SH, "check", vec![prog()], 120, false, "installed"),
            ],
        },
        TaskTemplateDto {
            id: "disk".into(),
            name: "Revisar disco".into(),
            description: "Aviso y crítico según el % usado de cada disco".into(),
            icon: "disk".into(),
            kind: "check".into(),
            variants: {
                let mk = |unit_default: &str, help: &str| {
                    vec![
                        p("unidad", "Unidad", "path", false, unit_default, help),
                        p("aviso", "Aviso desde (% usado)", "number", true, "85", ""),
                        p("critico", "Crítico desde (% usado)", "number", true, "95", ""),
                    ]
                };
                vec![
                    variant("Revisar disco", "", "powershell", DISK_PS, "check", mk("", "Vacío = todos los discos (ej. C:)"), 120, false, "disk"),
                    variant("Revisar disco (Linux)", "", "bash", DISK_SH, "check", mk("/", "Punto de montaje"), 120, false, "disk"),
                ]
            },
        },
        TaskTemplateDto {
            id: "cleanup".into(),
            name: "Limpiar temporales".into(),
            description: "Borra temporales viejos, la papelera y la caché de paquetes".into(),
            icon: "broom".into(),
            kind: "action".into(),
            variants: vec![
                variant("Limpiar temporales", "", "powershell", CLEANUP_PS, "action", vec![], 1200, false, "cleanup"),
                variant("Limpiar temporales (Linux)", "", "bash", CLEANUP_SH, "action", vec![], 1200, false, "cleanup"),
            ],
        },
        TaskTemplateDto {
            id: "health".into(),
            name: "Salud del equipo".into(),
            description: "Reinicio pendiente, antivirus, errores del sistema, disco y días encendido".into(),
            icon: "heart".into(),
            kind: "check".into(),
            variants: vec![
                variant("Salud del equipo", "", "powershell", HEALTH_PS, "check", vec![], 180, false, "health"),
                variant("Salud del equipo (Linux)", "", "bash", HEALTH_SH, "check", vec![], 120, false, "health"),
            ],
        },
        TaskTemplateDto {
            id: "security".into(),
            name: "Actualizaciones de seguridad".into(),
            description: "Qué parches críticos le faltan a cada equipo, cruzado con las vulnerabilidades que se están explotando (CISA KEV)".into(),
            icon: "shield".into(),
            kind: "check".into(),
            variants: vec![
                variant("Actualizaciones de seguridad", "", "powershell", SECURITY_PS, "check", vec![], 900, false, "security"),
                variant("Actualizaciones de seguridad (Linux)", "", "bash", SECURITY_SH, "check", vec![], 600, false, "security"),
            ],
        },
        TaskTemplateDto {
            id: "updates".into(),
            name: "Instalar actualizaciones".into(),
            description: "Windows Update o apt/dnf upgrade; reinicia solo si lo pedís".into(),
            icon: "refresh".into(),
            kind: "action".into(),
            variants: {
                let r = vec![choice("reiniciar", "Reiniciar si hace falta", &["no", "si"], "no", "Avisa al usuario y reinicia en 5 minutos")];
                vec![
                    variant("Instalar actualizaciones de Windows", "", "powershell", UPDATES_PS, "action", r.clone(), 3600, false, "updates"),
                    variant("Actualizar paquetes (Linux)", "", "bash", UPDATES_SH, "action", r, 3600, false, "updates"),
                ]
            },
        },
        TaskTemplateDto {
            id: "service".into(),
            name: "Reiniciar servicio".into(),
            description: "Reinicia un servicio de Windows o de systemd".into(),
            icon: "rotate".into(),
            kind: "action".into(),
            variants: {
                let s = vec![p("servicio", "Servicio", "package", true, "", "Nombre del servicio (ej. Spooler, nginx)")];
                vec![
                    variant("Reiniciar servicio", "", "powershell", SERVICE_PS, "action", s.clone(), 300, false, "service"),
                    variant("Reiniciar servicio (Linux)", "", "bash", SERVICE_SH, "action", s, 300, false, "service"),
                ]
            },
        },
        TaskTemplateDto {
            id: "spooler".into(),
            name: "Destrabar impresión".into(),
            description: "Vacía la cola de impresión y reinicia el servicio (Windows)".into(),
            icon: "printer".into(),
            kind: "action".into(),
            variants: vec![variant("Destrabar impresión", "", "powershell", SPOOLER_PS, "action", vec![], 300, false, "spooler")],
        },
        TaskTemplateDto {
            id: "reboot".into(),
            name: "Reiniciar equipo".into(),
            description: "Avisa al usuario y reinicia después de unos minutos".into(),
            icon: "power".into(),
            kind: "action".into(),
            variants: {
                let r = vec![
                    p("demora", "Minutos de aviso", "number", true, "5", ""),
                    p("mensaje", "Mensaje al usuario", "text", false, "", ""),
                ];
                vec![
                    variant("Reiniciar equipo", "", "powershell", REBOOT_PS, "action", r.clone(), 120, true, "reboot"),
                    variant("Reiniciar equipo (Linux)", "", "bash", REBOOT_SH, "action", r, 120, true, "reboot"),
                ]
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn templates_are_well_formed() {
        let t = super::templates();
        assert!(t.len() >= 12);
        for tpl in &t {
            assert!(!tpl.variants.is_empty(), "{}", tpl.id);
            for v in &tpl.variants {
                assert!(matches!(v.shell.as_str(), "powershell" | "bash"));
                for p in v.params.clone().unwrap_or_default() {
                    let var = format!("AD_{}", p.name.to_uppercase());
                    assert!(v.body.contains(&var), "{} usa {var}", v.name);
                }
                if v.kind.as_deref() == Some("check") {
                    assert!(v.body.contains("AGENTDESK_CHECK"), "{}", v.name);
                }
            }
        }
    }
}
