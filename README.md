# AgentDesk — cliente

Cliente de escritorio de **AgentDesk**, la plataforma de soporte remoto
self-hosted escrita en Rust. Este repositorio tiene todo lo que corre en los
equipos: el cliente para técnicos, QuickSupport, el host de Windows y el agente
para servidores Linux, más los crates que comparten con el servidor.

El servidor de AgentDesk se desarrolla en un repositorio aparte.

## Qué hay acá

| Carpeta | Qué es |
|---|---|
| `apps/desktop-gpui` | Cliente AgentDesk (GPUI): libreta de equipos, sesiones remotas, archivos, chat, pizarra, SSH, RMM e IA. También es el instalador (`agentdesk-setup-*.exe`). |
| `apps/quicksupport` | QuickSupport: para quien recibe ayuda, se abre sin instalar y muestra ID y contraseña. |
| `apps/agent-host` | Host de Windows: servicio que deja el equipo accesible (captura, entrada, archivos). |
| `apps/agent-linux` | Agente para servidores Linux (`agentdesk-agent`, binario estático musl). |
| `apps/desktop` | Cliente anterior (egui); se conserva por sus recursos compartidos (fuentes). |
| `crates/protocol` | Mensajes entre cliente, host, agente y servidor. |
| `crates/identity` | Identidad de equipos (Noise) y firma de releases (`agentdesk-release-sign`). |
| `crates/transport` | Transporte: relay, P2P y Wake-on-LAN. |
| `crates/capture` | Captura de pantalla, códecs y entrada remota. |
| `crates/rmm` | Inventario y monitoreo del equipo. |
| `vendor/` | Parches de `gpui-pre-windows` y `tray-icon`. |

## Compilar

Toolchain `stable-x86_64-pc-windows-gnu`.

```powershell
cargo build --release -p agentdesk-desktop-gpui -p agentdesk-host -p agentdesk-quicksupport
```

Release completo (exes con versión, agente Linux y manifiesto firmado del
actualizador): `installers\release\make-release.ps1`. La versión sale de
`Cargo.toml` y las notas de `CHANGELOG.md`.

Los exes de Windows también se compilan en GitHub Actions
(`.github/workflows/build-windows.yml`) en cada tag `v*`, para firmarlos con
SignPath.

## Versiones

El cliente y el servidor se versionan por separado desde la 0.2.7. Las notas de
cada versión del cliente están en [CHANGELOG.md](CHANGELOG.md) y en las
[releases](https://github.com/jdolan-exalink/agentdesk/releases).

## Licencia

MIT o Apache-2.0, a elección: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
