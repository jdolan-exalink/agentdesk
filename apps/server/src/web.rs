use crate::web_icons::svg;
use axum::response::Html;

/// Tokens de la maqueta del cliente (docs/ui-mockup/agentdesk-maqueta.html): oscuro por
/// defecto, claro con `data-theme="light"`. Los nombres de variables se mantienen porque
/// la consola (/app) también los usa.
const BASE_CSS: &str = r#"
:root {
  --bg: #07080B;
  --win: #0D0F14;
  --surface: #13161D;
  --surface-2: #1A1E27;
  --border: #222733;
  --line-2: #2C3241;
  --text: #E9ECF2;
  --muted: #8C95A8;
  --faint: #5D6577;
  --primary: #3B7BFF;
  --primary-hover: #2F6AE6;
  --accent-soft: #16233F;
  --link: #6E9BFF;
  --focus: #3B7BFF;
  --ok: #2BC46A;
  --ok-soft: #10261A;
  --warn: #F0A12B;
  --err: #F05252;
  --danger-bg: #2D1214;
  --danger-border: rgba(240,82,82,.42);
  --shadow: 0 1px 2px rgba(0,0,0,.4), 0 8px 24px rgba(0,0,0,.3);
  --shadow-lg: 0 12px 40px rgba(0,0,0,.55);
  --radius: 12px;
  --font: Inter, 'Segoe UI', system-ui, -apple-system, sans-serif;
  --mono: 'Cascadia Mono', Consolas, ui-monospace, monospace;
}
[data-theme="light"] {
  --bg: #F3F5F8;
  --win: #FBFCFD;
  --surface: #FFFFFF;
  --surface-2: #F1F3F7;
  --border: #E5E8EE;
  --line-2: #D9DEE6;
  --text: #0E1117;
  --muted: #667085;
  --faint: #98A2B3;
  --primary: #2563EB;
  --primary-hover: #1D4ED8;
  --accent-soft: #E8EFFE;
  --link: #2563EB;
  --focus: #2563EB;
  --ok: #16A34A;
  --ok-soft: #E3F5E9;
  --warn: #C97A06;
  --err: #DC2626;
  --danger-bg: #FDE8E8;
  --danger-border: rgba(220,38,38,.35);
  --shadow: 0 1px 2px rgba(16,24,40,.05), 0 8px 24px rgba(16,24,40,.06);
  --shadow-lg: 0 12px 40px rgba(16,24,40,.18);
}
* { box-sizing: border-box; }
html { color-scheme: dark; }
html[data-theme="light"] { color-scheme: light; }
body { margin: 0; font-family: var(--font); background: var(--bg); color: var(--text); font-size: 14px; line-height: 1.55; text-rendering: optimizeLegibility; -webkit-font-smoothing: antialiased; }
a { color: var(--link); text-decoration: none; }
a:hover { text-decoration: underline; }
svg.ic { width: 18px; height: 18px; flex: none; }
.nav { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 24px; border-bottom: 1px solid var(--border); background: color-mix(in srgb, var(--win) 86%, transparent); position: sticky; top: 0; z-index: 20; backdrop-filter: blur(12px); }
.brand { font-weight: 700; font-size: 15px; display: flex; align-items: center; gap: 9px; color: var(--text); letter-spacing: -.01em; }
.brand:hover { text-decoration: none; }
.badge { display: inline-flex; align-items: center; gap: 5px; padding: 2px 9px; border-radius: 999px; font-size: 12px; font-weight: 600; background: var(--surface-2); border: 1px solid var(--border); }
.badge.ok { color: var(--ok); background: var(--ok-soft); border-color: transparent; }
.badge.off { color: var(--muted); }
.badge.warn { color: var(--warn); }
.btn { display: inline-flex; align-items: center; justify-content: center; gap: 7px; min-height: 36px; padding: 7px 14px; border-radius: 9px; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font: inherit; font-size: 13px; font-weight: 600; transition: background .15s ease, border-color .15s ease; }
.btn:hover { background: var(--surface-2); text-decoration: none; }
.btn.primary { background: var(--primary); border-color: var(--primary); color: #fff; }
.btn.primary:hover { background: var(--primary-hover); }
.btn.lg { min-height: 44px; padding: 10px 18px; font-size: 14px; border-radius: 10px; }
.btn:disabled { opacity: .55; cursor: not-allowed; }
.btn.danger { background: var(--danger-bg); border-color: var(--danger-border); color: var(--err); }
.ibtn { width: 34px; height: 34px; border-radius: 9px; display: inline-grid; place-items: center; color: var(--muted); border: 0; background: none; cursor: pointer; }
.ibtn:hover { background: var(--surface-2); color: var(--text); text-decoration: none; }
.container { max-width: 1180px; margin: 0 auto; padding: 32px 24px; }
.card { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 20px; box-shadow: var(--shadow); }
.grid { display: grid; gap: 14px; }
.grid-3 { grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); }
.grid-4 { grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); }
input, select, textarea { width: 100%; min-height: 38px; padding: 8px 11px; border-radius: 9px; border: 1px solid var(--line-2); background: var(--win); color: var(--text); font-family: inherit; font-size: 13px; }
input::placeholder, textarea::placeholder { color: var(--faint); opacity: 1; }
input:disabled, select:disabled, textarea:disabled { opacity: .6; cursor: not-allowed; }
.device-group-select { width: auto; min-width: 140px; }
label { display: block; font-size: 12px; color: var(--muted); margin-bottom: 4px; font-weight: 600; }
.field { margin-bottom: 12px; }
input:focus-visible, select:focus-visible, textarea:focus-visible, button:focus-visible, a:focus-visible { outline: 2px solid var(--focus); outline-offset: 2px; }
section.card { overflow-x: auto; }
table { width: 100%; min-width: 680px; border-collapse: collapse; font-size: 13px; }
th, td { text-align: left; padding: 11px 12px; border-bottom: 1px solid var(--border); }
th { color: var(--faint); font-weight: 600; font-size: 12px; text-transform: uppercase; letter-spacing: .03em; }
tr:hover td { background: var(--surface-2); }
.mono { font-family: var(--mono); font-size: 12px; }
.muted { color: var(--muted); }
.row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.user-menu { position: relative; }
.user-pill { display: inline-flex; align-items: center; gap: 8px; padding: 5px 10px; border-radius: 999px; border: 1px solid var(--border); background: var(--surface-2); color: var(--text); cursor: pointer; font-size: 13px; font-weight: 600; }
.user-avatar { width: 24px; height: 24px; border-radius: 999px; background: linear-gradient(135deg,#5B8CFF,#2563EB); color: #fff; display: inline-flex; align-items: center; justify-content: center; font-size: 11px; font-weight: 700; }
.user-dropdown { display: none; position: absolute; right: 0; top: calc(100% + 6px); min-width: 240px; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 8px; box-shadow: var(--shadow-lg); z-index: 40; }
.user-dropdown.open { display: block; }
.dd-item { width: 100%; text-align: left; padding: 8px 10px; border: none; background: transparent; color: var(--text); border-radius: 6px; cursor: pointer; font-size: 13px; display: flex; justify-content: space-between; align-items: center; }
.dd-item:hover { background: var(--surface-2); }
.dd-sep { height: 1px; background: var(--border); margin: 6px 0; }
.modal-backdrop { display: none; position: fixed; inset: 0; background: rgba(0,0,0,.55); align-items: center; justify-content: center; z-index: 60; }
.modal-backdrop.open { display: flex; }
@media(max-width:640px){ .nav { padding:10px 14px; } .container { padding:20px 14px; } .card { padding:16px; } }
"#;

/// Estilos del sitio de producto (inicio, descargas y páginas públicas).
const SITE_CSS: &str = r#"
.logo { width: 28px; height: 28px; border-radius: 8px; background: linear-gradient(135deg,#5B8CFF,#2563EB); display: grid; place-items: center; color: #fff; }
.logo svg.ic { width: 16px; height: 16px; }
.navlinks { display: flex; align-items: center; gap: 2px; }
.navlinks a { display: inline-flex; align-items: center; gap: 7px; height: 34px; padding: 0 10px; border-radius: 9px; color: var(--muted); font-weight: 500; font-size: 13px; }
.navlinks a:hover, .navlinks a.on { background: var(--surface-2); color: var(--text); text-decoration: none; }
.navlinks a.on { color: var(--primary); background: var(--accent-soft); }
.navright { display: flex; align-items: center; gap: 6px; }
.hero { padding: 72px 0 40px; display: grid; grid-template-columns: 1.05fr 1fr; gap: 48px; align-items: center; }
.hero h1 { font-size: 46px; line-height: 1.08; letter-spacing: -.03em; margin: 14px 0 14px; font-weight: 700; }
.hero h1 em { font-style: normal; color: var(--primary); }
.hero p.lead { font-size: 16.5px; color: var(--muted); max-width: 520px; margin: 0 0 26px; }
.eyebrow { display: inline-flex; align-items: center; gap: 7px; font-size: 12.5px; font-weight: 600; color: var(--primary); background: var(--accent-soft); padding: 4px 10px; border-radius: 999px; }
.eyebrow svg.ic { width: 14px; height: 14px; }
.cta { display: flex; gap: 10px; flex-wrap: wrap; }
.trust { display: flex; gap: 18px; flex-wrap: wrap; margin-top: 26px; color: var(--muted); font-size: 12.5px; }
.trust span { display: inline-flex; align-items: center; gap: 6px; }
.trust svg.ic { width: 15px; height: 15px; color: var(--ok); }
/* maqueta de la ventana del cliente */
.mock { background: var(--win); border: 1px solid var(--line-2); border-radius: 14px; box-shadow: var(--shadow-lg); overflow: hidden; }
.mock .tb { height: 34px; display: flex; align-items: center; gap: 6px; padding: 0 12px; border-bottom: 1px solid var(--border); color: var(--faint); font-size: 11.5px; }
.mock .tb i { width: 9px; height: 9px; border-radius: 50%; background: var(--line-2); display: inline-block; }
.mock .tb b { margin-left: 8px; font-weight: 500; }
.mock .bd { display: grid; grid-template-columns: 1fr 34px 1fr; gap: 10px; padding: 14px; }
.pane { background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 10px; min-width: 0; }
.pane h4 { margin: 0 0 8px; font-size: 12px; display: flex; align-items: center; gap: 6px; }
.pane h4 svg.ic { width: 14px; height: 14px; color: var(--primary); }
.chipsrow { display: flex; gap: 4px; margin-bottom: 8px; }
.chipsrow span { font-size: 10.5px; padding: 2px 6px; border-radius: 6px; border: 1px solid var(--border); color: var(--muted); }
.chipsrow span.on { border-color: var(--primary); color: var(--primary); background: var(--accent-soft); }
.f { display: flex; align-items: center; gap: 7px; font-size: 11.5px; padding: 4px 6px; border-radius: 6px; white-space: nowrap; overflow: hidden; }
.f svg.ic { width: 13px; height: 13px; color: var(--primary); }
.f.file svg.ic { color: var(--muted); }
.f.sel { background: var(--accent-soft); color: var(--primary); font-weight: 600; }
.f small { margin-left: auto; color: var(--faint); }
.mid { display: flex; flex-direction: column; justify-content: center; gap: 8px; }
.mid span { width: 30px; height: 30px; border-radius: 8px; border: 1px solid var(--border); display: grid; place-items: center; color: var(--primary); background: var(--surface); }
.mid svg.ic { width: 15px; height: 15px; }
.toast { margin: 0 14px 14px auto; width: 250px; background: var(--surface); border: 1px solid var(--border); border-radius: 11px; padding: 10px 12px; display: flex; gap: 10px; align-items: center; box-shadow: var(--shadow); }
.toast svg.ic { color: var(--primary); }
.toast .t { font-size: 11.5px; font-weight: 600; }
.toast .s { font-size: 10.5px; color: var(--muted); }
.bar { height: 4px; border-radius: 2px; background: var(--surface-2); margin: 5px 0 4px; }
.bar i { display: block; height: 100%; width: 58%; border-radius: 2px; background: var(--primary); }
/* secciones */
.sect { padding: 44px 0; }
.sect h2 { font-size: 28px; letter-spacing: -.02em; margin: 0 0 8px; }
.sect p.sub { color: var(--muted); margin: 0 0 26px; max-width: 640px; font-size: 15px; }
.feat { display: grid; grid-template-columns: repeat(auto-fit, minmax(250px, 1fr)); gap: 14px; }
.feat .card { padding: 18px; box-shadow: none; }
.feat .card:hover { border-color: var(--line-2); }
.fi { width: 38px; height: 38px; border-radius: 10px; background: var(--accent-soft); color: var(--primary); display: grid; place-items: center; margin-bottom: 12px; }
.feat h3 { margin: 0 0 6px; font-size: 15px; }
.feat p { margin: 0; color: var(--muted); font-size: 13.5px; }
.steps { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 14px; counter-reset: s; }
.step { position: relative; padding: 18px 18px 18px 58px; }
.step::before { counter-increment: s; content: counter(s); position: absolute; left: 18px; top: 18px; width: 28px; height: 28px; border-radius: 8px; background: var(--primary); color: #fff; display: grid; place-items: center; font-weight: 700; font-size: 13px; }
.step h3 { margin: 0 0 4px; font-size: 15px; }
.step p { margin: 0; color: var(--muted); font-size: 13.5px; }
.band { display: flex; align-items: center; justify-content: space-between; gap: 20px; flex-wrap: wrap; padding: 26px 28px; border-radius: 16px; background: linear-gradient(135deg, var(--accent-soft), var(--surface)); border: 1px solid var(--border); }
.band h2 { margin: 0 0 4px; font-size: 22px; }
.band p { margin: 0; color: var(--muted); }
footer.site { border-top: 1px solid var(--border); margin-top: 32px; }
footer.site .container { display: flex; justify-content: space-between; gap: 12px; flex-wrap: wrap; color: var(--faint); font-size: 12.5px; padding-top: 22px; padding-bottom: 28px; }
footer.site a { color: var(--muted); }
/* descargas */
.dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(320px, 1fr)); gap: 16px; }
.dlc { display: flex; flex-direction: column; gap: 14px; padding: 24px; }
.dlc .top { display: flex; gap: 14px; align-items: flex-start; }
.dlc .big { width: 52px; height: 52px; border-radius: 14px; background: var(--accent-soft); color: var(--primary); display: grid; place-items: center; flex: none; }
.dlc .big svg.ic { width: 26px; height: 26px; }
.dlc h3 { margin: 0 0 3px; font-size: 18px; }
.dlc p { margin: 0; color: var(--muted); }
.meta { display: flex; gap: 8px; flex-wrap: wrap; color: var(--faint); font-size: 12px; }
.meta span { display: inline-flex; align-items: center; gap: 5px; }
details.sha summary { cursor: pointer; color: var(--faint); font-size: 12px; }
details.sha code { display: block; word-break: break-all; margin-top: 6px; color: var(--muted); }
.admin { margin-top: 28px; border-color: var(--line-2); }
.admin .hd { display: flex; align-items: center; gap: 10px; margin-bottom: 4px; }
.cmd { display: flex; align-items: center; gap: 8px; background: var(--win); border: 1px solid var(--line-2); border-radius: 10px; padding: 8px 8px 8px 12px; }
.cmd code { flex: 1; min-width: 0; overflow-x: auto; white-space: nowrap; font-family: var(--mono); font-size: 12px; color: var(--text); }
.osrow { display: grid; grid-template-columns: repeat(auto-fit, minmax(300px, 1fr)); gap: 14px; margin-top: 14px; }
.os { padding: 16px; border: 1px solid var(--border); border-radius: 12px; background: var(--surface); display: flex; flex-direction: column; gap: 10px; }
.os h4 { margin: 0; display: flex; align-items: center; gap: 8px; font-size: 14px; }
.narrow { max-width: 460px; margin: 0 auto; }
@media(max-width:900px){ .hero { grid-template-columns: 1fr; padding-top: 40px; } .hero h1 { font-size: 36px; } .navlinks a span { display: none; } }
"#;

const THEME_JS: &str = r#"<script>(function(){try{if(localStorage.getItem('agentdesk-theme')==='light')document.documentElement.dataset.theme='light';}catch(e){}})();</script>"#;

fn shell(title: &str, active: &str, body: &str) -> Html<String> {
    let link = |href: &str, key: &str, icon: &str, text: &str| {
        format!(
            r#"<a href="{href}" class="{cls}" title="{text}">{ic}<span>{text}</span></a>"#,
            cls = if key == active { "on" } else { "" },
            ic = svg(icon)
        )
    };
    let nav = [
        link("/", "home", "layers", "Producto"),
        link("/downloads", "downloads", "download", "Descargas"),
        link("/support", "support", "life-buoy", "Asistencia"),
        link("/docs", "docs", "book-open", "Docs"),
    ]
    .join("");
    Html(format!(
        r#"<!doctype html>
<html lang="es">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>{title} — AgentDesk</title>
  {THEME_JS}
  <style>{BASE_CSS}{SITE_CSS}</style>
</head>
<body>
  <header class="nav">
    <a class="brand" href="/"><span class="logo">{logo}</span>AgentDesk</a>
    <nav class="navlinks">{nav}</nav>
    <div class="navright">
      <button class="ibtn" id="theme-toggle" title="Tema claro / oscuro" aria-label="Cambiar tema">{sun}</button>
      <a class="btn" id="nav-login" href="/login">{login}<span>Entrar</span></a>
    </div>
  </header>
  {body}
  <footer class="site"><div class="container">
    <span>AgentDesk · soporte remoto en tu propio servidor</span>
    <span class="row"><a href="/support/status">{act} Estado</a> · <a href="/setup">Primer inicio</a></span>
  </div></footer>
  <script>
  document.getElementById('theme-toggle').onclick=()=>{{const l=document.documentElement.dataset.theme==='light';document.documentElement.dataset.theme=l?'':'light';try{{localStorage.setItem('agentdesk-theme',l?'dark':'light');}}catch(e){{}}}};
  fetch('/api/v1/auth/me').then(r=>r.ok?r.json():null).then(me=>{{if(!me)return;const b=document.getElementById('nav-login');b.href='/app';b.classList.add('primary');b.querySelector('span').textContent='Consola';}}).catch(()=>{{}});
  </script>
</body>
</html>"#,
        logo = svg("monitor"),
        sun = svg("sun-moon"),
        login = svg("log-in"),
        act = svg("activity"),
    ))
}

pub async fn landing_page() -> Html<String> {
    let feat = |icon: &str, title: &str, text: &str| {
        format!(r#"<div class="card"><div class="fi">{}</div><h3>{title}</h3><p>{text}</p></div>"#, svg(icon))
    };
    let features = [
        feat("zap", "Imagen sin demora", "Video H.264 por hardware y conexión directa P2P cuando la red lo permite; si no, relay propio."),
        feat("shield-check", "Cifrado de punta a punta", "Cada sesión va cifrada con Noise_XX. Tu servidor reenvía paquetes que no puede leer."),
        feat("folder-up", "Explorador de archivos", "Dos paneles, tu PC y la remota: unidades, carpetas, arrastrar y soltar, sin límite de tamaño."),
        feat("clipboard-copy", "Portapapeles compartido", "Copiá texto o archivos con Ctrl+C de un lado y pegalos del otro, con progreso a la vista."),
        feat("pen-line", "Pizarra y chat", "Marcá sobre la pantalla del usuario y hablá con él sin salir de la sesión."),
        feat("monitor-smartphone", "Varios monitores", "Elegí qué pantalla ver y controlá cada una con el mouse en el lugar correcto."),
        feat("activity", "Monitoreo y alertas", "Estado, recursos y alertas de cada equipo, con diagnóstico y comandos remotos."),
        feat("bot", "Copiloto IA", "Resume la sesión y propone acciones; vos aprobás cada una antes de que se ejecute."),
    ]
    .join("");
    let body = format!(
        r#"<main class="container">
  <section class="hero">
    <div>
      <span class="eyebrow">{shield} Self-hosted · cifrado de punta a punta</span>
      <h1>Soporte remoto <em>rápido</em>, privado y en tu servidor</h1>
      <p class="lead">Conectate a cualquier equipo con un ID y una contraseña, pasá archivos de un lado al otro y resolvé el problema sin que tus datos pasen por la nube de nadie.</p>
      <div class="cta">
        <a class="btn primary lg" href="/downloads">{dl} Descargar AgentDesk</a>
        <a class="btn lg" href="/support">{help} Necesito asistencia</a>
      </div>
      <div class="trust">
        <span>{check} Sin cuenta en la nube</span>
        <span>{check} Windows 10 y 11</span>
        <span>{check} Actualizaciones firmadas</span>
      </div>
    </div>
    <div class="mock" aria-hidden="true">
      <div class="tb"><i></i><i></i><i></i><b>Archivos · Oficina-PC-07</b></div>
      <div class="bd">
        <div class="pane"><h4>{laptop} Este equipo</h4>
          <div class="chipsrow"><span class="on">C:</span><span>D:</span><span>USB</span></div>
          <div class="f">{folder} Documentos</div><div class="f sel">{folder} Instaladores</div>
          <div class="f file">{file} informe-octubre.pdf <small>1,2 MB</small></div>
          <div class="f file">{file} driver-impresora.zip <small>48 MB</small></div>
        </div>
        <div class="mid"><span>{arrow}</span><span style="transform:scaleX(-1)">{arrow}</span></div>
        <div class="pane"><h4>{monitor} Oficina-PC-07</h4>
          <div class="chipsrow"><span class="on">C:</span><span>E:</span></div>
          <div class="f">{folder} Escritorio</div><div class="f">{folder} Descargas</div>
          <div class="f file">{file} config.ini <small>4 KB</small></div>
          <div class="f file">{file} log-errores.txt <small>210 KB</small></div>
        </div>
      </div>
      <div class="toast">{clip}<div style="flex:1"><div class="t">Recibiendo portapapeles · 58%</div><div class="bar"><i></i></div><div class="s">driver-impresora.zip · 6,1 MB/s</div></div></div>
    </div>
  </section>

  <section class="sect">
    <h2>Todo lo que necesitás en una sesión</h2>
    <p class="sub">Una barra de íconos arriba de la pantalla remota y nada más en el medio.</p>
    <div class="feat">{features}</div>
  </section>

  <section class="sect">
    <h2>Así de simple</h2>
    <p class="sub">El usuario no instala nada y vos no configurás puertos.</p>
    <div class="steps">
      <div class="card step"><h3>El usuario abre QuickSupport</h3><p>Lo descarga de este sitio y ve un ID y una contraseña de un solo uso.</p></div>
      <div class="card step"><h3>Vos te conectás</h3><p>Desde el cliente AgentDesk ponés el ID. Él acepta y ves su pantalla.</p></div>
      <div class="card step"><h3>Resolvés y te vas</h3><p>Al cortar, la contraseña cambia y la sesión queda registrada en la auditoría.</p></div>
    </div>
  </section>

  <section class="sect">
    <div class="band">
      <div><h2>Tu servidor, tus reglas</h2><p>Portal, API y relay corren en tu infraestructura, con PostgreSQL y un único binario.</p></div>
      <div class="cta"><a class="btn primary" href="/downloads">{dl} Descargas</a><a class="btn" href="/login">{login} Entrar a la consola</a></div>
    </div>
  </section>
</main>"#,
        shield = svg("shield-check"),
        dl = svg("download"),
        help = svg("life-buoy"),
        check = svg("check"),
        laptop = svg("laptop"),
        monitor = svg("monitor"),
        folder = svg("folder-up"),
        file = svg("copy"),
        arrow = svg("arrow-right"),
        clip = svg("clipboard-copy"),
        login = svg("log-in"),
    );
    shell("Soporte remoto", "home", &body)
}

pub async fn downloads_page() -> Html<String> {
    let body = format!(
        r#"<main class="container">
  <section class="sect" style="padding-bottom:20px;">
    <h2>Descargas</h2>
    <p class="sub">Para Windows 10 y 11 (64 bits). Cada archivo está firmado por AgentDesk y muestra su SHA-256.</p>
    <div id="list" class="dl"><div class="card muted">Cargando…</div></div>
    <div id="admin"></div>
  </section>
</main>
<script>
const ICONS={{setup:`{dl}`,desktop:`{laptop}`,quicksupport:`{headset}`}};
const mb=b=>(b/1048576).toFixed(1).replace('.',',')+' MB';
const esc=s=>String(s).replace(/[&<>"']/g,c=>({{'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}}[c]));
fetch('/api/v1/downloads').then(r=>r.json()).then(items=>{{
  document.getElementById('list').innerHTML=items.map(i=>`
    <div class="card dlc">
      <div class="top"><div class="big">${{ICONS[i.id]||''}}</div>
        <div><h3>${{esc(i.name)}}</h3><p>${{esc(i.notes)}}</p></div></div>
      <div class="meta"><span>{win} ${{esc(i.platform)}} ${{esc(i.architecture)}}</span><span>v${{esc(i.version)}}</span>${{i.available?`<span>${{mb(i.size_bytes)}}</span>`:''}}</div>
      ${{i.available
        ?`<a class="btn primary lg" href="${{esc(i.download_url)}}">{dl} Descargar</a><details class="sha"><summary>SHA-256</summary><code class="mono">${{esc(i.sha256)}}</code></details>`
        :`<span class="badge warn">Todavía no publicado</span>`}}
    </div>`).join('');
}}).catch(()=>{{document.getElementById('list').innerHTML='<div class="card muted">No se pudo cargar la lista.</div>';}});

// Servidor: solo el administrador de la instancia lo ve (el servidor también lo exige).
fetch('/api/v1/auth/me').then(r=>r.ok?r.json():null).then(me=>{{
  if(!me||me.role!=='instance_admin')return;
  return fetch('/api/v1/server-dist').then(r=>r.ok?r.json():null).then(d=>{{
    if(!d)return;
    const w=d.windows,l=d.linux;
    document.getElementById('admin').innerHTML=`
    <div class="card admin">
      <div class="hd"><div class="fi" style="margin:0">{server}</div><div><h3 style="margin:0">AgentDesk Server v${{esc(d.version)}}</h3>
      <div class="muted" style="font-size:12.5px">Solo lo ve el administrador. Los enlaces vencen en ${{d.expires_hours}} h.</div></div></div>
      <div class="osrow">
        <div class="os"><h4>{win} Windows</h4>
          <p class="muted" style="margin:0;font-size:13px">Descomprimí y ejecutá <b>Instalar AgentDesk Server.cmd</b>. Instala PostgreSQL si falta, el servicio y el firewall.</p>
          ${{w.available?`<a class="btn primary" href="${{esc(w.url)}}">{dl} Descargar zip · ${{mb(w.size_bytes)}}</a>`:`<span class="badge warn">Todavía no publicado</span>`}}
        </div>
        <div class="os"><h4>{term} Linux</h4>
          <p class="muted" style="margin:0;font-size:13px">Debian, Ubuntu, RHEL o Rocky (x86_64). Pegalo en la consola del servidor:</p>
          ${{l.available?`<div class="cmd"><code id="curl">${{esc(l.curl)}}</code><button class="ibtn" id="copy-curl" title="Copiar">{copy}</button></div>`:`<span class="badge warn">Todavía no publicado</span>`}}
        </div>
      </div>
    </div>`;
    const c=document.getElementById('copy-curl');
    if(c)c.onclick=()=>{{navigator.clipboard.writeText(l.curl);c.innerHTML=`{check}`;setTimeout(()=>c.innerHTML=`{copy}`,1500);}};
  }});
}}).catch(()=>{{}});
</script>"#,
        laptop = svg("laptop"),
        headset = svg("headset"),
        win = svg("monitor"),
        dl = svg("arrow-down-to-line"),
        server = svg("server"),
        term = svg("terminal"),
        copy = svg("copy"),
        check = svg("check"),
    );
    shell("Descargas", "downloads", &body)
}

pub async fn support_page() -> Html<String> {
    shell(
        "Solicitar asistencia",
        "support",
        r#"<main class="container">
  <div class="grid grid-3" style="grid-template-columns:1.2fr .8fr;">
    <section class="card">
      <h2 style="margin-top:0;">Solicitar asistencia remota</h2>
      <form id="sup-form">
        <div class="field"><label for="name">Nombre</label><input id="name" required placeholder="Juan Pérez"/></div>
        <div class="field"><label for="contact">Contacto (email o teléfono)</label><input id="contact" required placeholder="juan@empresa.com"/></div>
        <div class="field"><label for="company">Empresa (opcional)</label><input id="company" placeholder="Acme S.A."/></div>
        <div class="field"><label for="category">Categoría</label>
          <select id="category"><option>Soporte General</option><option>Acceso / Red</option><option>Urgente</option></select>
        </div>
        <div class="field"><label for="desc">Descripción del problema</label><textarea id="desc" rows="3" required placeholder="Describe qué ocurre..."></textarea></div>
        <div class="field row">
          <input id="consent" type="checkbox" style="width:auto;" required />
          <label for="consent" style="margin:0;">Acepto el tratamiento de datos y el inicio consentido de la sesión de soporte.</label>
        </div>
        <button class="btn primary" type="submit">Crear solicitud</button>
      </form>
    </section>
    <section class="card" id="status-box">
      <h3 style="margin-top:0;">Estado de solicitud</h3>
      <p class="muted">Completa el formulario para recibir tu código público y token de seguimiento.</p>
      <div id="status-detail"></div>
    </section>
  </div>
  <script>
  let pollTimer=null;
  document.getElementById('sup-form').addEventListener('submit', async (e)=>{
    e.preventDefault();
    const res = await fetch('/api/v1/support/requests',{
      method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({
        requester_name: document.getElementById('name').value,
        requester_contact: document.getElementById('contact').value,
        company_name: document.getElementById('company').value,
        category: document.getElementById('category').value,
        description: document.getElementById('desc').value,
        consent_accepted: document.getElementById('consent').checked
      })
    });
    const d = await res.json();
    const box = document.getElementById('status-detail');
    if(!res.ok){ box.innerHTML = `<span class="badge warn">${d.error}</span>`; return; }
    const render=(st)=>`
      <div class="badge ok">${st}</div>
      <p><strong>Código:</strong> <span class="mono">${d.public_code}</span></p>
      <p><strong>Deep link:</strong> <a class="mono" href="${d.deep_link}">${d.deep_link}</a></p>
      <p class="muted">Si no tenés AgentDesk instalado, descargá <a href="/downloads">QuickSupport</a>, abrilo y pasale al técnico el ID y la contraseña que muestra.</p>
      <button class="btn danger" id="cancel-btn">Cancelar solicitud</button>`;
    box.innerHTML = render(d.status);
    document.getElementById('cancel-btn').onclick = async ()=>{
      await fetch(`/api/v1/support/requests/${d.public_code}/cancel?token=${encodeURIComponent(d.tracking_token)}`,{method:'POST'});
      box.innerHTML = `<span class="badge warn">cancelled</span>`;
      if(pollTimer) clearInterval(pollTimer);
    };
    if(pollTimer) clearInterval(pollTimer);
    pollTimer = setInterval(async ()=>{
      const r = await fetch(`/api/v1/support/requests/${d.public_code}/status?token=${encodeURIComponent(d.tracking_token)}`);
      if(r.ok){ const t = await r.json(); const b=box.querySelector('.badge'); if(b) b.textContent=t.status; }
    }, 2500);
  });
  </script>
</main>"#,
    )
}

pub async fn setup_page() -> Html<String> {
    shell(
        "Primer inicio",
        "",
        r#"<main class="container" style="max-width:520px;">
  <div class="card">
    <h2 style="margin-top:0;">Asistente de primer inicio</h2>
    <p class="muted">Crea la organización principal y el primer administrador usando el token de bootstrap impreso en la consola del servidor.</p>
    <form id="setup-form">
      <div class="field"><label for="org_name">Organización</label><input id="org_name" required placeholder="Mi empresa"/></div>
      <div class="field"><label for="org_slug">Slug</label><input id="org_slug" required placeholder="mi-empresa"/></div>
      <div class="field"><label for="admin_name">Nombre Administrador</label><input id="admin_name" required placeholder="Tu nombre"/></div>
      <div class="field"><label for="admin_email">Email</label><input id="admin_email" type="email" required placeholder="vos@empresa.com"/></div>
      <div class="field"><label for="admin_pw">Contraseña (mín. 8 caracteres)</label><input id="admin_pw" type="password" required/></div>
      <div class="field"><label for="boot_tok">Bootstrap Token</label><input id="boot_tok" required placeholder="Token de un solo uso"/></div>
      <div id="err" class="muted" style="color:var(--err);margin-bottom:8px;"></div>
      <button class="btn primary" type="submit">Inicializar servidor</button>
    </form>
  </div>
  <script>
  document.getElementById('setup-form').onsubmit=async(e)=>{
    e.preventDefault();
    const res=await fetch('/api/v1/setup/bootstrap',{
      method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({
        organization_name: org_name.value,
        organization_slug: org_slug.value,
        admin_name: admin_name.value,
        admin_email: admin_email.value,
        admin_password: admin_pw.value,
        bootstrap_token: boot_tok.value
      })
    });
    const d=await res.json();
    if(!res.ok){ err.textContent=d.error||'Error'; return; }
    location.href='/app';
  };
  </script>
</main>"#,
    )
}

pub async fn login_page() -> Html<String> {
    shell(
        "Iniciar sesión",
        "",
        r#"<main class="container" style="max-width:440px;">
  <div class="card">
    <h2 style="margin-top:0;">Iniciar sesión en AgentDesk</h2>
    <form id="login-form">
      <div class="field"><label for="email">Email</label><input id="email" type="email" required/></div>
      <div class="field"><label for="pw">Contraseña</label><input id="pw" type="password" required/></div>
      <div class="field"><label for="totp">Código MFA (si está activado)</label><input id="totp" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" placeholder="000000"/></div>
      <div id="err" style="color:var(--err);margin-bottom:8px;"></div>
      <div class="row" style="justify-content:space-between;">
        <button class="btn primary" type="submit">Entrar</button>
        <a href="/setup">¿Primera vez? Ir a Setup</a>
      </div>
    </form>
  </div>
  <script>
  login_form = document.getElementById('login-form');
  login_form.onsubmit=async(e)=>{
    e.preventDefault();
    const res=await fetch('/api/v1/auth/login',{
      method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({email:email.value,password:pw.value,totp_code:totp.value||null})
    });
    const d=await res.json();
    if(!res.ok){
      err.textContent=d.error==='mfa_code_required'?'Esta cuenta requiere el código MFA de 6 dígitos.':
        d.error==='invalid_mfa_code'?'El código MFA no es válido.':(d.error||'Credenciales inválidas');
      return;
    }
    location.href='/app';
  };
  </script>
</main>"#,
    )
}

pub async fn app_dashboard_page() -> Html<String> {
    let tpl = r#"<!doctype html>
<html lang="es">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>Consola — AgentDesk</title>
  <style>__BASE_CSS__
  .layout { display:grid; grid-template-columns:230px 1fr; min-height:100vh; }
  .sidebar { background:var(--surface); border-right:1px solid var(--border); padding:16px; display:flex; flex-direction:column; gap:6px; }
  .nav-item { padding:8px 10px; border-radius:6px; cursor:pointer; color:var(--muted); font-weight:500; }
  .nav-item.active, .nav-item:hover { background:var(--surface-2); color:var(--text); }
  .topbar { display:flex; align-items:center; justify-content:space-between; padding:12px 22px; border-bottom:1px solid var(--border); background:var(--surface); gap:12px; }
  .content { padding:22px; }
  .kpi { font-size:24px; font-weight:700; margin-top:4px; }
  @media(max-width:860px){ .layout { grid-template-columns:1fr; } .sidebar { flex-direction:row; overflow:auto; } }
  </style>
</head>
<body>
<div class="layout">
  <aside class="sidebar">
    <div class="brand" style="margin-bottom:12px;">AgentDesk</div>
    <div class="nav-item active" data-tab="agenda">Clientes Agendados</div>
    <div class="nav-item" data-tab="groups">Grupos y Compartición</div>
    <div class="nav-item" data-tab="devices">Equipos con Agente</div>
    <div class="nav-item" data-tab="tickets">Cola de Soporte</div>
    <div class="nav-item" data-tab="audit">Auditoría</div>
    <div style="margin-top:auto;padding-top:16px;border-top:1px solid var(--border);">
      <a class="nav-item" href="/" style="display:block;">Portal público</a>
      <a class="nav-item" href="/downloads" style="display:block;">Descargas</a>
    </div>
  </aside>
  <div>
    <header class="topbar">
      <div class="row" style="flex:1;max-width:420px;">
        <input id="global-search" placeholder="Buscar equipo, ID, grupo o ticket (Ctrl+K)..." />
      </div>
      <div class="row">
        <span id="org-badge" class="badge">...</span>
        <span id="sse-badge" class="badge ok">En vivo</span>
        <div class="user-menu">
          <button class="user-pill" id="user-menu-btn" type="button">
            <span class="user-avatar" id="user-avatar">U</span>
            <span id="user-label">Usuario</span>
            <span class="muted">▾</span>
          </button>
          <div class="user-dropdown" id="user-dropdown">
            <div style="padding:6px 10px;">
              <div id="dd-name" style="font-weight:700;font-size:13px;">-</div>
              <div id="dd-email" class="muted" style="font-size:12px;">-</div>
            </div>
            <div class="dd-sep"></div>
            <button class="dd-item" id="theme-btn" type="button"><span>Tema</span><span id="theme-label" class="badge">Oscuro</span></button>
            <button class="dd-item" id="open-pw-btn" type="button"><span>Cambiar contraseña</span><span>🔑</span></button>
            <div class="dd-sep"></div>
            <button class="dd-item" id="logout-btn" type="button" style="color:var(--err);"><span>Cerrar sesión</span><span>⎋</span></button>
          </div>
        </div>
      </div>
    </header>
    <main class="content">
      <section class="grid grid-4" style="margin-bottom:18px;">
        <div class="card"><div class="muted">Equipos Online</div><div class="kpi" id="k-online">0</div></div>
        <div class="card"><div class="muted">Clientes Agendados</div><div class="kpi" id="k-agenda">0</div></div>
        <div class="card"><div class="muted">Tickets en Cola</div><div class="kpi" id="k-tickets">0</div></div>
        <div class="card"><div class="muted">Sesiones Activas</div><div class="kpi" id="k-sessions">0</div></div>
      </section>

      <section id="tab-agenda" class="card">
        <div class="row" style="justify-content:space-between;margin-bottom:12px;">
          <h2 style="margin:0;">Clientes Agendados</h2>
          <button class="btn primary" id="toggle-add-agenda">+ Agendar cliente</button>
        </div>
        <form id="agenda-form" class="card" style="display:none;margin-bottom:14px;background:var(--surface-2);">
          <div class="grid grid-3">
            <div class="field"><label for="ag-alias">Alias / Equipo</label><input id="ag-alias" required placeholder="PC Caja 01"/></div>
            <div class="field"><label for="ag-company">Empresa cliente</label><input id="ag-company" placeholder="Cliente Norte S.A."/></div>
            <div class="field"><label for="ag-contact">Contacto</label><input id="ag-contact" placeholder="María Gómez"/></div>
            <div class="field"><label for="ag-group-id">Grupo compartido</label><select id="ag-group-id"><option value="">General (sin grupo)</option></select></div>
            <div class="field"><label for="ag-device">Vincular equipo (opcional)</label><select id="ag-device"><option value="">Sin vincular</option></select></div>
            <div class="field"><label for="ag-sched">Próxima cita (opcional)</label><input id="ag-sched" type="datetime-local"/></div>
          </div>
          <div class="field"><label for="ag-notes">Notas</label><input id="ag-notes" placeholder="Horario mantenimiento, detalles"/></div>
          <button class="btn primary" type="submit">Guardar cliente</button>
        </form>
        <table><thead><tr><th>Fav</th><th>Alias</th><th>Empresa / Contacto</th><th>Grupo</th><th>Equipo vinculado</th><th>Estado</th><th>Acciones</th></tr></thead><tbody id="agenda-body"></tbody></table>
      </section>

      <section id="tab-groups" class="card" style="display:none;">
        <div class="row" style="justify-content:space-between;margin-bottom:12px;">
          <h2 style="margin:0;">Grupos de Equipos y Compartición</h2>
        </div>
        <form id="group-form" class="card" style="margin-bottom:14px;background:var(--surface-2);">
          <div class="grid grid-3">
            <div class="field"><label for="grp-name">Nombre del grupo</label><input id="grp-name" required placeholder="Sucursal Centro / VIP"/></div>
            <div class="field"><label for="grp-desc">Descripción</label><input id="grp-desc" placeholder="Servidores y cajas"/></div>
            <div class="field" style="display:flex;align-items:flex-end;"><button class="btn primary" type="submit">+ Crear grupo</button></div>
          </div>
        </form>
        <table><thead><tr><th>Grupo</th><th>Propietario</th><th>Tu permiso</th><th>Equipos</th><th>Compartido con</th><th>Compartir / Acciones</th></tr></thead><tbody id="groups-body"></tbody></table>
      </section>

      <section id="tab-devices" class="card" style="display:none;">
        <div class="row" style="justify-content:space-between;margin-bottom:12px;">
          <h2 style="margin:0;">Equipos con Agente (Host / Desktop / QuickSupport)</h2>
          <button class="btn primary" id="new-enroll-btn">+ Generar token de enrolamiento</button>
        </div>
        <form id="assign-form" class="card" style="margin-bottom:12px;background:var(--surface-2);">
          <div class="grid grid-4">
            <div class="field"><label for="as-code">ID de Conexión (9 dígitos)</label><input id="as-code" required placeholder="123 456 789"/></div>
            <div class="field"><label for="as-email">Email usuario registrado (opcional)</label><input id="as-email" type="email" placeholder="tecnico@empresa.com"/></div>
            <div class="field"><label for="as-group">Grupo (opcional)</label><select id="as-group"><option value="">Sin grupo</option></select></div>
            <div class="field"><label for="as-alias">Alias agenda (opcional)</label><input id="as-alias" placeholder="PC Recepción"/></div>
          </div>
          <div class="row">
            <button class="btn primary" type="submit">Registrar / Asignar equipo</button>
            <span id="as-msg" class="muted"></span>
          </div>
        </form>
        <div id="enroll-out" class="mono card" style="display:none;margin-bottom:12px;background:var(--surface-2);"></div>
        <table><thead><tr><th>Código</th><th>Hostname</th><th>Tipo</th><th>Grupo</th><th>Propietario</th><th>SO / Res</th><th>Estado</th><th>Acciones</th></tr></thead><tbody id="devices-body"></tbody></table>
      </section>

      <section id="tab-tickets" class="card" style="display:none;">
        <h2 style="margin-top:0;">Cola de Asistencia Web</h2>
        <table><thead><tr><th>Ticket</th><th>Solicitante</th><th>Empresa</th><th>Descripción</th><th>Estado</th><th>Acciones</th></tr></thead><tbody id="tickets-body"></tbody></table>
      </section>

      <section id="tab-audit" class="card" style="display:none;">
        <h2 style="margin-top:0;">Auditoría Append-Only</h2>
        <table><thead><tr><th>Hora UTC</th><th>Actor</th><th>Acción</th><th>Recurso</th><th>Resultado</th></tr></thead><tbody id="audit-body"></tbody></table>
      </section>
    </main>
  </div>
</div>
<div id="pw-modal" class="modal-backdrop">
  <div class="card" style="width:100%;max-width:400px;">
    <h3 style="margin-top:0;">Cambiar contraseña</h3>
    <form id="pw-form">
      <div class="field"><label for="pw-cur">Contraseña actual</label><input id="pw-cur" type="password" required/></div>
      <div class="field"><label for="pw-new">Nueva contraseña (mín. 6)</label><input id="pw-new" type="password" required minlength="6"/></div>
      <div id="pw-err" style="color:var(--err);margin-bottom:8px;"></div>
      <div class="row" style="justify-content:flex-end;">
        <button class="btn" type="button" id="close-pw-btn">Cancelar</button>
        <button class="btn primary" type="submit">Guardar</button>
      </div>
    </form>
  </div>
</div>
<div id="ticket-resolve-modal" class="modal-backdrop">
  <form class="card" id="ticket-resolve-form" style="width:100%;max-width:560px;">
    <h3 style="margin-top:0;">Resolver solicitud</h3>
    <div id="ticket-resolve-code" class="muted" style="margin-bottom:12px;"></div>
    <div class="field"><label for="ticket-outcome">Resultado</label><select id="ticket-outcome"><option value="resolved">Resuelto</option><option value="partial">Resolución parcial</option><option value="unresolved">Sin solución</option></select></div>
    <div class="field"><label for="ticket-resolution-summary">Resumen de diagnóstico y resolución</label><textarea id="ticket-resolution-summary" required maxlength="4000" rows="5" placeholder="Qué se diagnosticó, qué se hizo y qué queda pendiente"></textarea></div>
    <div id="ticket-resolve-error" role="alert" style="color:var(--err);margin-bottom:10px;"></div>
    <div class="row" style="justify-content:flex-end;"><button class="btn" id="cancel-ticket-resolve" type="button">Cancelar</button><button class="btn primary" type="submit">Guardar resolución y cerrar</button></div>
  </form>
</div>
<div id="ticket-history-modal" class="modal-backdrop">
  <div class="card" style="width:100%;max-width:700px;max-height:80vh;overflow:auto;">
    <div class="row" style="justify-content:space-between;"><h3 style="margin-top:0;">Historial del ticket</h3><button class="btn" id="close-ticket-history" type="button" aria-label="Cerrar historial">×</button></div>
    <div id="ticket-history-body" aria-live="polite"></div>
  </div>
</div>
<script>
let state={devices:[],agenda:[],groups:[],tickets:[],sessions:[],audit:[]};
let resolvingTicketId=null;
document.addEventListener('keydown',(e)=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();document.getElementById('global-search').focus();}});
const dd=document.getElementById('user-dropdown');
document.getElementById('user-menu-btn').onclick=(e)=>{e.stopPropagation();dd.classList.toggle('open');};
document.addEventListener('click',()=>dd.classList.remove('open'));
const savedTheme=localStorage.getItem('agentdesk-theme');
if(savedTheme==='light')document.documentElement.dataset.theme='light';
document.getElementById('theme-label').textContent=savedTheme==='light'?'Claro':'Oscuro';
document.getElementById('theme-btn').onclick=()=>{
  const isLight=document.documentElement.dataset.theme==='light';
  document.documentElement.dataset.theme=isLight?'':'light';
  localStorage.setItem('agentdesk-theme',isLight?'dark':'light');
  document.getElementById('theme-label').textContent=isLight?'Oscuro':'Claro';
};
document.getElementById('logout-btn').onclick=async()=>{await fetch('/api/v1/auth/logout',{method:'POST'});location.href='/login';};
document.getElementById('open-pw-btn').onclick=()=>{dd.classList.remove('open');document.getElementById('pw-modal').classList.add('open');};
document.getElementById('close-pw-btn').onclick=()=>{document.getElementById('pw-modal').classList.remove('open');};
document.getElementById('pw-form').onsubmit=async(e)=>{
  e.preventDefault();
  const res=await fetch('/api/v1/auth/change-password',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({current_password:document.getElementById('pw-cur').value,new_password:document.getElementById('pw-new').value})});
  const d=await res.json();
  if(!res.ok){document.getElementById('pw-err').textContent=d.error||'Error';return;}
  document.getElementById('pw-modal').classList.remove('open');e.target.reset();
};
document.querySelectorAll('.nav-item[data-tab]').forEach(el=>el.onclick=()=>{
  document.querySelectorAll('.nav-item[data-tab]').forEach(n=>n.classList.remove('active'));
  el.classList.add('active');
  ['agenda','groups','devices','tickets','audit'].forEach(t=>document.getElementById('tab-'+t).style.display=(t===el.dataset.tab?'block':'none'));
});
document.getElementById('toggle-add-agenda').onclick=()=>{const f=document.getElementById('agenda-form');f.style.display=f.style.display==='none'?'block':'none';};

async function api(url,opts){const r=await fetch(url,opts);if(r.status===401){location.href='/login';throw new Error('401');}return r.json();}

async function updateDeviceGroup(select){
  const deviceId=select.dataset.deviceId;
  const device=state.devices.find(d=>d.id===deviceId);
  if(!device)return;
  const status=select.nextElementSibling;
  const previous=device.group_id||'';
  const groupId=select.value||null;
  select.disabled=true;status.textContent='Guardando…';
  try{
    const response=await fetch(`/api/v1/devices/${deviceId}/group`,{method:'PATCH',headers:{'Content-Type':'application/json'},body:JSON.stringify({group_id:groupId})});
    const body=await response.json().catch(()=>({}));
    if(!response.ok)throw new Error(body.error||`HTTP ${response.status}`);
    device.group_id=groupId;status.textContent='Guardado';
    await loadAll();
  }catch(error){
    device.group_id=previous||null;select.value=previous;status.textContent=`No se pudo guardar: ${error.message}`;select.disabled=false;
  }
}

async function loadAll(){
  const me=await api('/api/v1/auth/me');
  document.getElementById('org-badge').textContent=me.organization_name;
  document.getElementById('user-label').textContent=me.display_name;
  document.getElementById('dd-name').textContent=me.display_name+' ('+me.role+')';
  document.getElementById('dd-email').textContent=me.email;
  document.getElementById('user-avatar').textContent=(me.display_name||'U').slice(0,2).toUpperCase();
  const [devices,agenda,groups,tickets,sessions,audit]=await Promise.all([
    api('/api/v1/devices'),api('/api/v1/address-book'),api('/api/v1/groups'),api('/api/v1/tickets'),api('/api/v1/sessions'),api('/api/v1/audit')
  ]);
  state={devices,agenda,groups,tickets,sessions,audit};
  render();
}

function render(){
  const q=(document.getElementById('global-search').value||'').toLowerCase();
  document.getElementById('k-online').textContent=state.devices.filter(d=>d.status==='online').length;
  document.getElementById('k-agenda').textContent=state.agenda.length;
  document.getElementById('k-tickets').textContent=state.tickets.filter(t=>t.status==='queued'||t.status==='assigned').length;
  document.getElementById('k-sessions').textContent=state.sessions.filter(s=>s.status==='active'||s.status==='pending').length;

  const sel=document.getElementById('ag-device');
  sel.innerHTML='<option value="">Sin vincular</option>'+state.devices.map(d=>`<option value="${d.id}">${d.hostname} (${d.public_code})</option>`).join('');
  const gOpts='<option value="">General (sin grupo)</option>'+state.groups.map(g=>`<option value="${g.id}">${g.name}</option>`).join('');
  document.getElementById('ag-group-id').innerHTML=gOpts;
  document.getElementById('as-group').innerHTML=gOpts;

  document.getElementById('agenda-body').innerHTML=state.agenda.filter(a=>!q||JSON.stringify(a).toLowerCase().includes(q)).map(a=>`
    <tr>
      <td>${a.is_favorite?'★':'☆'}</td>
      <td><strong>${a.alias}</strong><div class="muted">${a.notes||''}</div></td>
      <td>${a.client_company||'-'}<div class="muted">${a.contact_name||''}</div></td>
      <td><span class="badge">${a.group_name}</span></td>
      <td class="mono">${a.device_hostname?`${a.device_hostname} (${a.device_public_code})`:'-'}</td>
      <td>${a.device_status?`<span class="badge ${a.device_status==='online'?'ok':'off'}">${a.device_status}</span>`:'<span class="muted">Sin equipo</span>'}</td>
      <td class="row">
        ${a.device_id?`<a class="btn primary" href="agentdesk://connect/${a.device_id}">Conectar</a>`:''}
        <button class="btn danger" onclick="delAgenda('${a.id}')">Eliminar</button>
      </td>
    </tr>`).join('');

  document.getElementById('groups-body').innerHTML=state.groups.filter(g=>!q||JSON.stringify(g).toLowerCase().includes(q)).map(g=>`
    <tr>
      <td><strong>${g.name}</strong><div class="muted">${g.description||''}</div></td>
      <td class="mono">${g.owner_email}</td>
      <td><span class="badge">${g.my_permission}</span></td>
      <td>${g.device_count}</td>
      <td>${(g.shares||[]).map(s=>`<div class="badge" style="margin:2px;">${s.user_email} · ${s.permission} <a href="javascript:void(0)" onclick="unshareGroup('${g.id}','${s.user_id}');return false;">×</a></div>`).join('')||'<span class="muted">Privado</span>'}</td>
      <td>
        <div class="row">
          <input id="sh-em-${g.id}" placeholder="email@empresa.com" style="width:150px;"/>
          <select id="sh-perm-${g.id}" style="width:120px;"><option value="read_only">read_only</option><option value="read_write">read_write</option><option value="full_control">full_control</option></select>
          <button class="btn primary" onclick="shareGroup('${g.id}')">Compartir</button>
          <button class="btn danger" onclick="delGroup('${g.id}')">Eliminar</button>
        </div>
      </td>
    </tr>`).join('');

  document.getElementById('devices-body').innerHTML=state.devices.filter(d=>!q||JSON.stringify(d).toLowerCase().includes(q)).map(d=>{
    const assignedGroup=state.groups.find(g=>g.id===d.group_id);
    const writableGroups=state.groups.filter(g=>g.my_permission==='full_control'||g.my_permission==='read_write');
    const canChangeGroup=(!d.group_id&&writableGroups.length>0)||(assignedGroup&&(assignedGroup.my_permission==='full_control'||assignedGroup.my_permission==='read_write'));
    const groupOptions=`<option value="" ${!d.group_id?'selected':''}>Sin grupo</option>`+
      (d.group_id&&!assignedGroup?'<option value="" selected disabled>Grupo restringido</option>':'')+
      writableGroups.map(g=>`<option value="${g.id}" ${d.group_id===g.id?'selected':''}>${g.name}</option>`).join('');
    return `
    <tr>
      <td class="mono">${d.public_code}</td>
      <td><strong>${d.hostname}</strong></td>
      <td><span class="badge">${d.kind}</span>${d.has_personal_password?' <span class="badge ok">Pass fija</span>':''}</td>
      <td><select class="device-group-select" data-device-id="${d.id}" onchange="updateDeviceGroup(this)" ${canChangeGroup?'':'disabled'}>${groupOptions}</select><span class="muted" aria-live="polite"></span></td>
      <td class="mono">${d.owner_email||'<span class="muted">Sin asignar</span>'}</td>
      <td>${d.os_name} (${d.screen_width}x${d.screen_height})</td>
      <td><span class="badge ${d.status==='online'?'ok':'off'}">${d.status}</span></td>
      <td><a class="btn primary" href="agentdesk://connect/${d.id}">Conectar</a></td>
    </tr>`;
  }).join('');

  document.getElementById('tickets-body').innerHTML=state.tickets.filter(t=>!q||JSON.stringify(t).toLowerCase().includes(q)).map(t=>`
    <tr>
      <td class="mono">${t.public_code}</td>
      <td>${t.requester_name}<div class="muted">${t.requester_contact}</div></td>
      <td>${t.company_name||'-'}</td>
      <td>${t.description}</td>
      <td><span class="badge ${t.status==='queued'?'warn':'ok'}">${t.status}</span></td>
      <td class="row">
        ${t.status==='queued'?`<button class="btn primary" onclick="claimTicket('${t.id}')">Reclamar</button>`:''}
        ${t.device_id?`<a class="btn primary" href="agentdesk://connect/${t.device_id}">Conectar</a>`:''}
        ${t.status!=='closed'?`<button class="btn" onclick="closeTicket('${t.id}','${t.public_code}')">Resolver y cerrar</button>`:`<button class="btn" onclick="openTicketHistory('${t.id}')">Historial</button>`}
      </td>
    </tr>`).join('');

  document.getElementById('audit-body').innerHTML=state.audit.map(e=>`
    <tr><td class="mono">${e.occurred_at}</td><td>${e.actor_type}</td><td class="mono">${e.action}</td><td class="mono">${e.resource_type}:${e.resource_id}</td><td>${e.outcome}</td></tr>`).join('');
}

document.getElementById('global-search').oninput=render;
document.getElementById('agenda-form').onsubmit=async(e)=>{
  e.preventDefault();
  const sched=document.getElementById('ag-sched').value;
  const gid=document.getElementById('ag-group-id').value||null;
  await api('/api/v1/address-book',{
    method:'POST',headers:{'Content-Type':'application/json'},
    body:JSON.stringify({
      device_id: document.getElementById('ag-device').value||null,
      group_id: gid,
      alias: document.getElementById('ag-alias').value,
      client_company: document.getElementById('ag-company').value,
      contact_name: document.getElementById('ag-contact').value,
      contact_email: '',
      group_name: 'General',
      is_favorite: true,
      notes: document.getElementById('ag-notes').value,
      scheduled_next_at: sched?new Date(sched).toISOString():null
    })
  });
  e.target.reset(); e.target.style.display='none'; loadAll();
};
document.getElementById('group-form').onsubmit=async(e)=>{
  e.preventDefault();
  await api('/api/v1/groups',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({name:document.getElementById('grp-name').value,description:document.getElementById('grp-desc').value})});
  e.target.reset(); loadAll();
};
document.getElementById('assign-form').onsubmit=async(e)=>{
  e.preventDefault();
  const res=await fetch('/api/v1/devices/assign',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({
    connection_id: document.getElementById('as-code').value,
    owner_email: document.getElementById('as-email').value||null,
    group_id: document.getElementById('as-group').value||null,
    alias: document.getElementById('as-alias').value||null
  })});
  const d=await res.json();
  document.getElementById('as-msg').textContent=res.ok?('Equipo '+d.device.hostname+' actualizado'):(d.error||'Error');
  if(res.ok){e.target.reset();loadAll();}
};
async function shareGroup(id){
  await api('/api/v1/groups/'+id+'/shares',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({user_email:document.getElementById('sh-em-'+id).value,permission:document.getElementById('sh-perm-'+id).value})});
  loadAll();
}
async function unshareGroup(gid,uid){await api('/api/v1/groups/'+gid+'/shares/'+uid,{method:'DELETE'});loadAll();}
async function delGroup(id){await api('/api/v1/groups/'+id,{method:'DELETE'});loadAll();}
async function delAgenda(id){await api('/api/v1/address-book/'+id,{method:'DELETE'});loadAll();}
async function claimTicket(id){await api('/api/v1/tickets/'+id+'/claim',{method:'POST'});loadAll();}
function closeTicket(id,code){
  resolvingTicketId=id;
  document.getElementById('ticket-resolve-code').textContent=code||'';
  document.getElementById('ticket-resolution-summary').value='';
  document.getElementById('ticket-resolve-error').textContent='';
  document.getElementById('ticket-resolve-modal').classList.add('open');
  document.getElementById('ticket-outcome').focus();
}
document.getElementById('cancel-ticket-resolve').onclick=()=>{resolvingTicketId=null;document.getElementById('ticket-resolve-modal').classList.remove('open');};
document.getElementById('ticket-resolve-form').onsubmit=async(e)=>{
  e.preventDefault();
  if(!resolvingTicketId)return;
  const button=e.target.querySelector('[type="submit"]');button.disabled=true;
  document.getElementById('ticket-resolve-error').textContent='Guardando resolución…';
  try{
    const response=await fetch('/api/v1/tickets/'+resolvingTicketId+'/resolve',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({outcome:document.getElementById('ticket-outcome').value,resolution_summary:document.getElementById('ticket-resolution-summary').value})});
    const result=await response.json().catch(()=>({}));
    if(!response.ok)throw new Error(result.error||`HTTP ${response.status}`);
    document.getElementById('ticket-resolve-modal').classList.remove('open');
    resolvingTicketId=null;e.target.reset();await loadAll();
  }catch(error){document.getElementById('ticket-resolve-error').textContent=`No se pudo cerrar: ${error.message}`;}
  finally{button.disabled=false;}
};
async function openTicketHistory(id){
  const body=document.getElementById('ticket-history-body');body.replaceChildren();
  const modal=document.getElementById('ticket-history-modal');modal.classList.add('open');
  const loading=document.createElement('p');loading.className='muted';loading.textContent='Cargando historial…';body.append(loading);
  try{
    const comments=await api('/api/v1/tickets/'+id+'/comments');body.replaceChildren();
    if(!comments.length){const empty=document.createElement('p');empty.className='muted';empty.textContent='Todavía no hay comentarios registrados.';body.append(empty);return;}
    for(const comment of comments){
      const card=document.createElement('article');card.className='card';card.style.marginBottom='10px';
      const header=document.createElement('div');header.className='row';
      const author=document.createElement('strong');author.textContent=comment.author_name;header.append(author);
      if(comment.is_internal){const badge=document.createElement('span');badge.className='badge warn';badge.textContent='Nota interna';header.append(badge);}
      const date=document.createElement('span');date.className='muted';date.textContent=new Date(comment.created_at).toLocaleString();header.append(date);
      const text=document.createElement('p');text.style.whiteSpace='pre-wrap';text.textContent=comment.body;
      card.append(header,text);body.append(card);
    }
  }catch(error){body.replaceChildren();const message=document.createElement('p');message.setAttribute('role','alert');message.style.color='var(--err)';message.textContent=`No se pudo cargar el historial: ${error.message}`;body.append(message);}
}
document.getElementById('close-ticket-history').onclick=()=>document.getElementById('ticket-history-modal').classList.remove('open');
document.getElementById('new-enroll-btn').onclick=async()=>{
  const r=await api('/api/v1/enrollments',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({label:'Enrolamiento Host',max_uses:25,expires_hours:72})});
  const out=document.getElementById('enroll-out');
  out.style.display='block';
  out.textContent='Ejecuta en el endpoint:\nagentdesk-host.exe --server '+location.origin+' --enroll-token '+r.enrollment_token;
};
loadAll();
const es=new EventSource('/api/v1/events');
['device.online','device.offline','device.enrolled','support.created','ticket.assigned','ticket.closed','session.started'].forEach(ev=>es.addEventListener(ev,()=>loadAll()));
</script>
</body>
</html>"#;
    Html(tpl.replace("__BASE_CSS__", BASE_CSS))
}

pub async fn docs_page() -> Html<String> {
    shell(
        "Documentación",
        "docs",
        r#"<main class="container">
  <h1>Documentación y Ayuda — AgentDesk</h1>
  <p class="muted">Guías rápidas de instalación, acceso desatendido, seguridad E2EE y Copiloto IA.</p>
  <article class="card" id="agente-linux" style="margin-top:16px;">
    <h2 style="margin-top:0;">Agente para servidores Linux</h2>
    <p>Sirve para ver estado, métricas y logs (con análisis de IA), ejecutar scripts y abrir <b>SSH</b> desde AgentDesk sin abrir puertos. Funciona en cualquier distro x86_64 con systemd (Debian, Ubuntu, RHEL, Rocky, Fedora…).</p>
    <ol>
      <li>En el cliente AgentDesk: <b>+</b> › <b>Agregar servidor Linux</b>, elegí el grupo y copiá el comando (vale 24 h y sirve para hasta 20 servidores).</li>
      <li>Pegalo en el servidor. Se ve así:<pre class="mono" style="white-space:pre-wrap;">curl -fsSL '<span class="dist-base"></span>/dist/install-agent.sh' | sudo sh -s -- '&lt;token&gt;'</pre>
          Durante la instalación te pide una <b>contraseña de acceso</b> (opcional). Para fijarla sin preguntar, agregá <span class="mono">--password 'tu-clave'</span> al final.</li>
      <li>El servidor aparece en Dispositivos con un ícono de terminal. Doble clic abre SSH en tu terminal (te pide el usuario Linux y, si fijaste una, la contraseña de acceso).</li>
    </ol>
    <h3>Comandos en el servidor</h3>
    <table class="mono" style="font-size:13px;">
      <tr><td style="padding-right:18px;">agentdesk-agent id</td><td>muestra el ID del equipo, el servidor y la versión</td></tr>
      <tr><td>sudo agentdesk-agent password</td><td>cambia la contraseña de acceso (<span class="mono">--clear</span> la quita)</td></tr>
      <tr><td>sudo agentdesk-agent update</td><td>actualiza ya (además se actualiza solo cuando publicamos una versión nueva)</td></tr>
      <tr><td>sudo agentdesk-agent uninstall</td><td>desinstala el agente (después borrá el equipo en AgentDesk)</td></tr>
      <tr><td>journalctl -u agentdesk-agent -n 50</td><td>últimos mensajes del agente</td></tr>
    </table>
  </article>
  <script>document.querySelectorAll('.dist-base').forEach(e=>e.textContent=location.origin);</script>
  <div id="docs-list" class="grid" style="margin-top:16px;">Cargando documentación...</div>
  <script>
  fetch('/api/v1/docs').then(r=>r.json()).then(pages=>{
    document.getElementById('docs-list').innerHTML=pages.map(p=>`
      <article class="card">
        <h2 style="margin-top:0;">${p.title}</h2>
        <pre style="white-space:pre-wrap;font-family:inherit;margin:0;">${p.body_markdown}</pre>
      </article>`).join('');
  });
  </script>
</main>"#,
    )
}

pub async fn status_page() -> Html<String> {
    shell(
        "Estado del servicio",
        "",
        r#"<main class="container" style="max-width:760px;">
  <div class="card">
    <h1 style="margin-top:0;">Estado Operativo de AgentDesk</h1>
    <p class="muted">Estado agregado del plano de control, relay E2EE y base de datos (sin exponer topología interna ni clientes).</p>
    <div id="st-badge" class="badge ok">Verificando...</div>
    <div id="st-meta" class="mono muted" style="margin-top:12px;"></div>
  </div>
  <script>
  fetch('/health/ready').then(r=>r.json()).then(d=>{
    const b=document.getElementById('st-badge');
    b.textContent=d.status==='ready'?'● TODOS LOS SERVICIOS OPERATIVOS':'● DEGRADADO';
    document.getElementById('st-meta').textContent='Servicio: '+d.service+' · Public URL: '+(d.public_url||'local');
  }).catch(()=>{
    const b=document.getElementById('st-badge');
    b.className='badge warn';
    b.textContent='● SIN CONEXIÓN';
  });
  </script>
</main>"#,
    )
}

#[cfg(test)]
mod preview {
    /// Vista previa de las páginas públicas sin base de datos:
    /// `cargo test -p agentdesk-server web::preview -- --ignored` → target/web-preview/*.html
    #[tokio::test]
    #[ignore]
    async fn dump_public_pages() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/web-preview");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, html) in [
            ("index", super::landing_page().await.0),
            ("downloads", super::downloads_page().await.0),
            ("support", super::support_page().await.0),
            ("login", super::login_page().await.0),
        ] {
            std::fs::write(dir.join(format!("{name}.html")), html).unwrap();
        }
    }
}
