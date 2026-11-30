//! Libreta de direcciones (0.3.0): importar y exportar CSV (desde el menú "+") y notas
//! por equipo (pestaña "Notas" del panel del equipo).

use crate::theme::Palette;
use crate::ui::*;
use crate::Client;
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize)]
pub struct DeviceNote {
    pub id: Uuid,
    #[serde(default)]
    pub author_name: String,
    pub body: String,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub can_edit: bool,
}

pub struct ImportPreview {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub report: Value,
    pub busy: bool,
    pub create_groups: bool,
}

#[derive(Default)]
pub struct AgendaExtra {
    pub import: Option<ImportPreview>,
    /// Resultado de la última importación/exportación (se muestra en Ordenadores y contactos).
    pub csv_msg: String,
    pub notes_for: Option<Uuid>,
    pub notes: Vec<DeviceNote>,
    pub notes_loading: bool,
    pub notes_error: String,
    pub note_in: Option<Entity<InputState>>,
    /// Nota que se está editando (None = nueva).
    pub editing: Option<Uuid>,
}

fn http() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())
}

fn err_text(r: reqwest::blocking::Response) -> String {
    let body = r.text().unwrap_or_default();
    serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_owned))
        .unwrap_or(body)
}

impl Client {
    // ------------------------------------------------------------------
    // CSV
    // ------------------------------------------------------------------

    pub fn export_agenda_csv(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let dir = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|h| PathBuf::from(h).join("Downloads"))
            .filter(|d| d.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let name = format!("agentdesk-libreta-{}.csv", chrono::Local::now().format("%Y-%m-%d"));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = http()?.get(format!("{base}/api/v1/address-book/export.csv")).bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(err_text(r));
                    }
                    let bytes = r.bytes().map_err(|e| e.to_string())?;
                    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                    Ok(path)
                })
                .await;
            this.update(cx, |this, cx| {
                this.agenda_x.csv_msg = match res {
                    Ok(p) => format!("Libreta exportada a {}", p.display()),
                    Err(e) => format!("No se pudo exportar: {e}"),
                };
                this.server_status = this.agenda_x.csv_msg.clone();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Elige el archivo y muestra la vista previa (simulación en el servidor).
    pub fn pick_agenda_csv(&mut self, cx: &mut Context<Self>) {
        if self.auth.is_none() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Importar".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.server_status = format!("No se pudo leer el archivo: {e}");
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                this.agenda_x.import = Some(ImportPreview {
                    path,
                    bytes,
                    report: Value::Null,
                    busy: true,
                    create_groups: true,
                });
                this.run_agenda_import(true, cx);
            })
            .ok();
        })
        .detach();
    }

    fn run_agenda_import(&mut self, dry_run: bool, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let tok = auth.token.clone();
        let base = self.base_url(cx);
        let Some(imp) = self.agenda_x.import.as_mut() else { return };
        imp.busy = true;
        let bytes = imp.bytes.clone();
        let groups = imp.create_groups;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = http()?
                        .post(format!("{base}/api/v1/address-book/import?dry_run={dry_run}&create_groups={groups}"))
                        .bearer_auth(tok)
                        .header("content-type", "text/csv")
                        .body(bytes)
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(err_text(r));
                    }
                    r.json::<Value>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(rep) if dry_run => {
                        if let Some(imp) = this.agenda_x.import.as_mut() {
                            imp.report = rep;
                            imp.busy = false;
                        }
                    }
                    Ok(rep) => {
                        let n = |k: &str| rep.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                        this.agenda_x.import = None;
                        this.agenda_x.csv_msg = format!(
                            "Importación lista: {} nuevos, {} actualizados, {} omitidos.",
                            n("created"),
                            n("updated"),
                            n("skipped")
                        );
                        this.server_status = this.agenda_x.csv_msg.clone();
                        this.refresh_all(cx);
                    }
                    Err(e) => {
                        if let Some(imp) = this.agenda_x.import.as_mut() {
                            imp.busy = false;
                            imp.report = serde_json::json!({ "error": e });
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn render_agenda_import_dialog(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let imp = self.agenda_x.import.as_ref()?;
        let rep = &imp.report;
        let n = |k: &str| rep.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        let error = rep.get("error").and_then(|v| v.as_str()).map(str::to_string);
        let fname = imp.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let busy = imp.busy;
        let create_groups = imp.create_groups;
        let strs = |k: &str| -> Vec<String> {
            rep.get(k)
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let groups = strs("groups_created");
        let unknown = strs("unknown_columns");
        let warnings: Vec<String> = rep
            .get("warnings")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .map(|w| {
                        format!(
                            "Línea {}: {}",
                            w.get("line").and_then(|l| l.as_u64()).unwrap_or(0),
                            w.get("message").and_then(|m| m.as_str()).unwrap_or("")
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let stat = |icon: IconName, label: &'static str, v: u64| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .flex_1()
                .py_2()
                .rounded(px(10.))
                .bg(rgb(p.raised))
                .child(Icon::new(icon).size(px(16.)).text_color(rgb(p.accent)))
                .child(div().text_lg().font_semibold().child(v.to_string()))
                .child(div().text_xs().text_color(rgb(p.muted)).child(label))
        };
        let ready = !busy && error.is_none() && !rep.is_null();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000088))
                .child(
                    floating(p)
                        .id("agenda-import")
                        .w(px(480.))
                        .max_h(px(560.))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(section_head(IconName::Upload, "Importar libreta (CSV)", p))
                        .child(label_row(IconName::FileText, fname, p))
                        .when(busy, |d| d.child(div().text_sm().text_color(rgb(p.muted)).child("Revisando el archivo…")))
                        .when_some(error, |d, e| d.child(div().text_sm().text_color(rgb(p.warning)).child(e)))
                        .when(ready, |d| {
                            d.child(div().text_xs().text_color(rgb(p.muted)).child("Esto es lo que va a pasar. Todavía no se cambió nada."))
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(stat(IconName::Plus, "Nuevos", n("created")))
                                        .child(stat(IconName::Pencil, "Actualizados", n("updated")))
                                        .child(stat(IconName::FolderInput, "Cambian de grupo", n("moved")))
                                        .child(stat(IconName::X, "Omitidos", n("skipped"))),
                                )
                                .when(!groups.is_empty(), |d| {
                                    d.child(label_row(IconName::FolderPlus, format!("Grupos nuevos: {}", groups.join(", ")), p))
                                })
                                .when(!unknown.is_empty(), |d| {
                                    d.child(label_row(IconName::CircleAlert, format!("Columnas que se ignoran: {}", unknown.join(", ")), p))
                                })
                                .when(!warnings.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .id("agenda-import-warn")
                                            .max_h(px(150.))
                                            .overflow_y_scrollbar()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .p_2()
                                            .rounded(px(8.))
                                            .bg(rgb(p.raised))
                                            .text_xs()
                                            .text_color(rgb(p.warning))
                                            .children(warnings.into_iter().map(|w| div().child(w))),
                                    )
                                })
                        })
                        .child(
                            check_row("agenda-import-groups", "Crear los grupos que no existan", create_groups, p).on_click(cx.listener(
                                |this, _, _, cx| {
                                    if let Some(imp) = this.agenda_x.import.as_mut() {
                                        imp.create_groups = !imp.create_groups;
                                    }
                                    this.run_agenda_import(true, cx);
                                },
                            )),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(ghost_btn("agenda-import-cancel", None, "Cancelar", p).on_click(cx.listener(|this, _, _, cx| {
                                    this.agenda_x.import = None;
                                    cx.notify();
                                })))
                                .when(ready, |d| {
                                    d.child(primary_btn("agenda-import-go", Some(IconName::Check), "Importar", p).on_click(cx.listener(
                                        |this, _, _, cx| this.run_agenda_import(false, cx),
                                    )))
                                }),
                        ),
                ),
        )
    }

    // ------------------------------------------------------------------
    // Notas por equipo
    // ------------------------------------------------------------------

    pub fn load_device_notes(&mut self, device_id: Uuid, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        if auth.token == "demo" {
            return;
        }
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        if self.agenda_x.notes_for != Some(device_id) {
            self.agenda_x.notes.clear();
            self.agenda_x.editing = None;
        }
        self.agenda_x.notes_for = Some(device_id);
        self.agenda_x.notes_loading = true;
        self.agenda_x.notes_error.clear();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = http()?.get(format!("{base}/api/v1/devices/{device_id}/notes")).bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(err_text(r));
                    }
                    r.json::<Vec<DeviceNote>>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                if this.agenda_x.notes_for == Some(device_id) {
                    this.agenda_x.notes_loading = false;
                    match res {
                        Ok(n) => this.agenda_x.notes = n,
                        Err(e) => this.agenda_x.notes_error = e,
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Crea, edita, fija o borra una nota y vuelve a cargar la lista.
    fn note_request(&mut self, device_id: Uuid, method: &'static str, path: String, body: Value, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = http()?;
                    let url = format!("{base}{path}");
                    let req = match method {
                        "POST" => c.post(url).json(&body),
                        "PATCH" => c.patch(url).json(&body),
                        _ => c.delete(url),
                    };
                    let r = req.bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if r.status().is_success() {
                        Ok(())
                    } else {
                        Err(err_text(r))
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if let Err(e) = res {
                    this.agenda_x.notes_error = e;
                }
                this.load_device_notes(device_id, cx);
            })
            .ok();
        })
        .detach();
    }

    fn save_note(&mut self, device_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inp) = self.agenda_x.note_in.clone() else { return };
        let text = inp.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        inp.update(cx, |st, cx| st.set_value("", window, cx));
        match self.agenda_x.editing.take() {
            Some(nid) => self.note_request(device_id, "PATCH", format!("/api/v1/device-notes/{nid}"), serde_json::json!({ "body": text }), cx),
            None => self.note_request(device_id, "POST", format!("/api/v1/devices/{device_id}/notes"), serde_json::json!({ "body": text }), cx),
        }
    }

    /// Contenido de la pestaña "Notas" del panel del equipo.
    pub fn render_device_notes(&mut self, device_id: Uuid, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        if self.auth.is_none() {
            return div().text_xs().text_color(rgb(p.muted)).child("Iniciá sesión para ver las notas del equipo.");
        }
        if self.agenda_x.notes_for != Some(device_id) && !self.agenda_x.notes_loading {
            self.load_device_notes(device_id, cx);
        }
        let Some(inp) = self.agenda_x.note_in.clone() else {
            // El campo se crea al tocar el botón (el panel no recibe la ventana).
            return div().flex().flex_col().gap_2().child(
                ghost_btn("note-new", Some(IconName::StickyNotePlus), "Nueva nota", p).on_click(cx.listener(|this, _, window, cx| {
                    this.agenda_x.note_in = Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("Escribí una nota (contraseña del router, a quién llamar, etc.)")
                    }));
                    cx.notify();
                })),
            ).children(self.render_note_list(device_id, p, cx));
        };
        let editing = self.agenda_x.editing;
        let col = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(Input::new(&inp).flex_1().min_w_0())
                .child(
                    icon_btn_sm(
                        "note-save",
                        if editing.is_some() { IconName::Check } else { IconName::Plus },
                        if editing.is_some() { "Guardar cambios" } else { "Agregar nota" },
                        false,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.save_note(device_id, window, cx))),
                )
                .when(editing.is_some(), |d| {
                    d.child(icon_btn_sm("note-cancel", IconName::X, "Cancelar edición", false, p).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.agenda_x.editing = None;
                            if let Some(inp) = this.agenda_x.note_in.clone() {
                                inp.update(cx, |st, cx| st.set_value("", window, cx));
                            }
                            cx.notify();
                        },
                    )))
                }),
        );
        col.children(self.render_note_list(device_id, p, cx))
    }

    fn render_note_list(&mut self, device_id: Uuid, p: Palette, cx: &mut Context<Self>) -> Vec<Div> {
        let mut col: Vec<Div> = Vec::new();
        if !self.agenda_x.notes_error.is_empty() {
            col.push(div().text_xs().text_color(rgb(p.warning)).child(self.agenda_x.notes_error.clone()));
        }
        if self.agenda_x.notes.is_empty() && !self.agenda_x.notes_loading {
            col.push(div().text_xs().text_color(rgb(p.muted)).child("Todavía no hay notas para este equipo."));
        }
        for n in self.agenda_x.notes.clone() {
            let nid = n.id;
            let pinned = n.pinned;
            let body = n.body.clone();
            let when = n.created_at.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string();
            col.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(if pinned { p.accent } else { p.border }))
                    .bg(rgb(p.raised))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(p.faint))
                            .when(pinned, |d| d.child(Icon::new(IconName::Pin).size(px(12.)).text_color(rgb(p.accent))))
                            .child(div().flex_1().child(format!("{} · {when}", if n.author_name.is_empty() { "—" } else { &n.author_name })))
                            .when(n.can_edit, |d| {
                                d.child(
                                    icon_btn_sm(
                                        SharedString::from(format!("note-pin-{nid}")),
                                        if pinned { IconName::PinOff } else { IconName::Pin },
                                        if pinned { "Desfijar" } else { "Fijar arriba" },
                                        false,
                                        p,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.note_request(device_id, "PATCH", format!("/api/v1/device-notes/{nid}"), serde_json::json!({ "pinned": !pinned }), cx)
                                    })),
                                )
                                .child(
                                    icon_btn_sm(SharedString::from(format!("note-edit-{nid}")), IconName::Pencil, "Editar", false, p).on_click(
                                        cx.listener({
                                            let body = body.clone();
                                            move |this, _, window, cx| {
                                                this.agenda_x.editing = Some(nid);
                                                if let Some(inp) = this.agenda_x.note_in.clone() {
                                                    let b = body.clone();
                                                    inp.update(cx, |st, cx| st.set_value(b, window, cx));
                                                }
                                                cx.notify();
                                            }
                                        }),
                                    ),
                                )
                                .child(
                                    icon_btn_sm(SharedString::from(format!("note-del-{nid}")), IconName::Trash, "Borrar", false, p).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.note_request(device_id, "DELETE", format!("/api/v1/device-notes/{nid}"), Value::Null, cx)
                                        }),
                                    ),
                                )
                            }),
                    )
                    .child(div().text_sm().text_color(rgb(p.text)).child(body)),
            );
        }
        col
    }
}
