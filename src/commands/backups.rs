//! `fdt db backups list|create|restore|delete|policy`, `fdt db trash` and
//! `fdt db undelete`: backups of the managed databases and the 24 h trash
//! (Core's `…/deploy/databases/{dbId}/backups`, `…/undelete` and
//! `/organizations/{id}/trash`). Listing works with any token level; the rest
//! needs `admin`. No backup ever leaves the platform: Core has no download.

use super::databases_path;
use crate::api::{Api, enc};
use crate::config::OrgRef;
use crate::context::{Ctx, dry_run};
use crate::failure::{Failure, Kind, fail};
use crate::output::{fields, s, when};
use crate::{resolve, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn backups_path(org: &str, db: &str) -> String {
    format!("{}/{}/backups", databases_path(org), enc(db))
}

/// `30m`, `6h`, `1d` → minutes.
pub fn minutes(every: Duration) -> Result<u64> {
    let secs = every.as_secs();
    if secs % 60 != 0 {
        return Err(fail(Kind::Usage, "El intervalo de backups va en minutos, horas o días (30m, 6h, 1d)."));
    }
    Ok(secs / 60)
}

/// 1440 → `1d`, 360 → `6h`, 45 → `45m`.
fn every_text(minutes: i64) -> String {
    match minutes {
        m if m > 0 && m % 1440 == 0 => format!("{}d", m / 1440),
        m if m > 0 && m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

fn size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

fn policy_text(view: &Value) -> String {
    if view["available"] == false {
        return "Este entorno no tiene almacenamiento de backups: no hay backups ni papelera.".to_owned();
    }
    let p = &view["policy"];
    let limits = format!(
        "plan: cada {} como mínimo, hasta {} copias",
        every_text(view["limits"]["min_interval_minutes"].as_i64().unwrap_or(0)),
        s(&view["limits"], "max_copies")
    );
    if p["enabled"] == true {
        format!(
            "Backups programados: cada {}, se guardan {} copias; el próximo {} ({limits}).",
            every_text(p["interval_minutes"].as_i64().unwrap_or(0)),
            s(p, "max_copies"),
            when(p, "next_at")
        )
    } else {
        format!("Backups programados: apagados ({limits}). Manual: fdt db backups create <base>.")
    }
}

fn backup_rows(view: &Value) -> Vec<Vec<String>> {
    view["backups"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| {
            vec![
                s(b, "id"),
                s(b, "kind"),
                ui::status(&s(b, "status")),
                b["size_bytes"].as_i64().filter(|n| *n > 0).map_or_else(|| "-".to_owned(), size),
                when(b, "created_at"),
                when(b, "finished_at"),
                s(b, "error_code"),
            ]
        })
        .collect()
}

fn list_text(view: &Value) -> String {
    format!(
        "{}\n\n{}",
        policy_text(view),
        ui::table(&["backup", "tipo", "estado", "tamaño", "creado", "terminado", "error"], &backup_rows(view))
    )
}

async fn base(ctx: &Ctx, api: &Api, org: &OrgRef, query: &str) -> Result<(Value, String)> {
    let db = ctx.database(api, org, query).await?;
    let path = backups_path(&org.id, &resolve::id(&db));
    Ok((db, path))
}

/// `available: false`: the platform has no backup storage. Say it here
/// instead of a 503 later.
fn require_available(view: &Value) -> Result<()> {
    if view["available"] == false {
        let mut f = Failure::new(Kind::Error, "Este entorno de Foundathyon no tiene almacenamiento de backups (Core: available false).")
            .hint("no hay backups ni papelera aquí: avisa a quien opera la plataforma");
        f.scope = Some("deploy.backups_unavailable".to_owned());
        return Err(f.into());
    }
    Ok(())
}

fn pick_backup(view: &Value, query: &str, db: &str) -> Result<Value> {
    let items = view["backups"].as_array().cloned().unwrap_or_default();
    resolve::pick(&items, query, &[], "backup", &format!("fdt db backups list {db}"))
}

pub async fn list(ctx: &Ctx, query: String) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let (_, path) = base(ctx, &api, &org, &query).await?;
    let data = api.get(&path).await?;
    ctx.out.print(&data, || list_text(&data))
}

pub async fn create(ctx: &Ctx, query: String, wait: bool, timeout: Duration, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let (db, path) = base(ctx, &api, &org, &query).await?;
    let name = s(&db, "name");
    if dry {
        return dry_run(ctx, "db backups create", "POST", &path, None);
    }
    let mut data = api.call(reqwest::Method::POST, &path, None).await?;
    let id = resolve::id(&data);
    ui::info(&format!("Backup manual {id} de «{name}» en cola ({}).", s(&data, "status")));
    if wait {
        let deadline = Instant::now() + timeout;
        loop {
            match data["status"].as_str().unwrap_or_default() {
                "succeeded" => break,
                "failed" => {
                    return Err(Failure::new(Kind::Error, format!("El backup {id} de «{name}» falló: {}", s(&data, "error_code")))
                        .hint(format!("fdt db backups list {name}"))
                        .details(json!({"backup": data}))
                        .into());
                }
                _ => {}
            }
            if Instant::now() > deadline {
                return Err(Failure::new(Kind::Timeout, format!("El backup {id} sigue en {} al acabar --timeout: sigue en curso.", s(&data, "status")))
                    .hint(format!("fdt db backups list {name}"))
                    .into());
            }
            tokio::time::sleep(super::poll_unit() * 3).await;
            let view = api.get(&path).await?;
            if let Some(b) = view["backups"].as_array().into_iter().flatten().find(|b| b["id"].as_str() == Some(id.as_str())) {
                data = b.clone();
            }
        }
        ui::success(&format!("Backup {id} de «{name}» listo."));
    }
    ctx.out.print(&data, || {
        fields(&[("backup", s(&data, "id")), ("tipo", s(&data, "kind")), ("estado", ui::status(&s(&data, "status")))])
    })
}

/// Follows a database until it is `ready` again (after a restore or an
/// undelete). A restore that fails leaves it `ready` with `error_message`.
async fn wait_ready(api: &Api, path: &str, name: &str, before_error: &str, timeout: Duration) -> Result<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        tokio::time::sleep(super::poll_unit() * 3).await;
        let db = api.get(path).await?;
        match db["status"].as_str().unwrap_or_default() {
            "ready" => {
                let error = db["error_message"].as_str().unwrap_or_default();
                if !error.is_empty() && error != before_error {
                    return Err(Failure::new(
                        Kind::Error,
                        format!("La restauración de «{name}» falló: {error}. La base sigue con los datos que tenía."),
                    )
                    .hint(format!("fdt db show {name}"))
                    .into());
                }
                return Ok(db);
            }
            "failed" => {
                return Err(Failure::new(Kind::Error, format!("La base «{name}» quedó en failed: {}", s(&db, "error_message")))
                    .hint(format!("fdt db show {name}"))
                    .into());
            }
            _ => {}
        }
        if Instant::now() > deadline {
            return Err(Failure::new(Kind::Timeout, format!("«{name}» sigue en {} al acabar --timeout: la restauración sigue.", s(&db, "status")))
                .hint(format!("fdt db show {name}"))
                .into());
        }
    }
}

pub struct RestoreArgs {
    pub db: String,
    pub backup: String,
    pub confirm: Option<String>,
    pub wait: bool,
    pub timeout: Duration,
    pub dry_run: bool,
}

pub async fn restore(ctx: &Ctx, a: RestoreArgs) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let (db, path) = base(ctx, &api, &org, &a.db).await?;
    let name = s(&db, "name");
    let view = api.get(&path).await?;
    require_available(&view)?;
    let backup = pick_backup(&view, &a.backup, &name)?;
    let id = resolve::id(&backup);
    if backup["status"] != "succeeded" {
        return Err(Failure::new(Kind::Usage, format!("El backup {id} está {}: solo se restaura uno succeeded.", s(&backup, "status")))
            .hint(format!("fdt db backups list {name}"))
            .into());
    }
    let restore_path = format!("{path}/{}/restore", enc(&id));
    ui::warn(&format!(
        "Restaurar reemplaza TODOS los datos actuales de «{name}» por los del backup {id} ({}). Lo escrito después se pierde; las apps conectadas ven la base en restoring hasta que termine.",
        when(&backup, "created_at")
    ));
    // Also in a dry run: it would pass where the real one is refused otherwise.
    ctx.confirm(&name, a.confirm.as_deref(), "restaurar un backup sobre la base")?;
    if a.dry_run {
        return dry_run(ctx, "db backups restore", "POST", &restore_path, None);
    }
    let before = s(&db, "error_message");
    let mut data = api.call(reqwest::Method::POST, &restore_path, None).await?;
    ui::info(&format!("«{name}» en restoring desde el backup {id}."));
    if a.wait {
        let db_path = format!("{}/{}", databases_path(&org.id), enc(&resolve::id(&db)));
        data = wait_ready(&api, &db_path, &name, if before == "-" { "" } else { &before }, a.timeout).await?;
        ui::success(&format!("«{name}» restaurada y ready."));
    }
    ctx.out.print(&data, || fields(&[("base", s(&data, "name")), ("estado", ui::status(&s(&data, "status")))]))
}

pub async fn delete(ctx: &Ctx, db: String, backup: String, confirm: Option<String>, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let (base_db, path) = base(ctx, &api, &org, &db).await?;
    let name = s(&base_db, "name");
    let view = api.get(&path).await?;
    let found = pick_backup(&view, &backup, &name)?;
    let id = resolve::id(&found);
    let delete_path = format!("{path}/{}", enc(&id));
    // A backup has no name: the confirmation is its full id.
    ctx.confirm(&id, confirm.as_deref(), "borrar el backup")?;
    if dry {
        return dry_run(ctx, "db backups delete", "DELETE", &delete_path, None);
    }
    let data = api.delete(&delete_path).await?;
    ui::success(&format!("Backup {id} de «{name}» borrado."));
    let out = if data.is_null() { json!({"ok": true, "deleted": id}) } else { data };
    ctx.out.print(&out, String::new)
}

pub struct PolicyArgs {
    pub db: String,
    pub enable: bool,
    pub disable: bool,
    pub every: Option<Duration>,
    pub copies: Option<u32>,
    pub dry_run: bool,
}

pub async fn policy(ctx: &Ctx, a: PolicyArgs) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let (db, path) = base(ctx, &api, &org, &a.db).await?;
    let name = s(&db, "name");
    let view = api.get(&path).await?;
    if !a.enable && !a.disable && a.every.is_none() && a.copies.is_none() {
        // Without flags: what it is now.
        return ctx.out.print(&json!({"available": view["available"], "policy": view["policy"], "limits": view["limits"]}), || policy_text(&view));
    }
    require_available(&view)?;
    // Core wants `enabled` every time; the rest keeps its value when absent.
    let enabled = if a.enable || a.disable { a.enable } else { view["policy"]["enabled"] == true };
    let mut body = json!({"enabled": enabled});
    if let Some(every) = a.every {
        body["interval_minutes"] = json!(minutes(every)?);
    }
    if let Some(c) = a.copies {
        body["max_copies"] = json!(c);
    }
    // Turning them on needs both values: the ones sent or the ones it had.
    let has = |key: &str| body.get(key).is_some() || view["policy"][key].as_i64().unwrap_or(0) > 0;
    if enabled && !(has("interval_minutes") && has("max_copies")) {
        return Err(Failure::new(
            Kind::MissingInput,
            "Para encender los backups programados hacen falta cada cuánto (--every 30m|6h|1d) y cuántas copias guardar (--copies N).",
        )
        .hint(format!("fdt db backups policy {name} --enable --every 1d --copies 7 (límites del plan: fdt db backups policy {name})"))
        .into());
    }
    let put = format!("{path}/policy");
    if a.dry_run {
        return dry_run(ctx, "db backups policy", "PUT", &put, Some(body));
    }
    let data = api.put(&put, &body).await?;
    ui::success(&format!("Backups programados de «{name}» {}.", if enabled { "encendidos" } else { "apagados" }));
    ctx.out.print(&data, || list_text(&data))
}

fn trash_path(org: &str) -> String {
    format!("/organizations/{}/trash", enc(org))
}

pub async fn trash(ctx: &Ctx) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let data = api.get(&trash_path(&org.id)).await.map_err(|e| crate::api::explain_scope(e, "ver la papelera"))?;
    ctx.out.print(&data, || {
        let rows: Vec<Vec<String>> = data
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                vec![
                    s(t, "name"),
                    s(t, "engine"),
                    when(t, "trashed_at"),
                    when(t, "purge_at"),
                    if t["restorable"] == true { "sí".into() } else { "no".into() },
                    s(t, "id"),
                ]
            })
            .collect();
        ui::table(&["base", "motor", "borrada", "se purga", "recuperable", "id"], &rows)
    })
}

pub async fn undelete(ctx: &Ctx, query: String, new_name: Option<String>, wait: bool, timeout: Duration, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let items = api.get(&trash_path(&org.id)).await.map_err(|e| crate::api::explain_scope(e, "ver la papelera"))?;
    let items: Vec<Value> = items.as_array().cloned().unwrap_or_default().into_iter().filter(|t| t["kind"] != "service").collect();
    let item = resolve::pick(&items, &query, &["name"], "base en la papelera", "fdt db trash")?;
    if item["restorable"] == false {
        return Err(Failure::new(Kind::Error, format!("«{}» no se puede recuperar (no tiene backup final).", s(&item, "name"))).into());
    }
    let id = resolve::id(&item);
    let path = format!("{}/{}/undelete", databases_path(&org.id), enc(&id));
    let body = match &new_name {
        Some(n) => json!({"name": n.trim().to_lowercase()}),
        None => json!({}),
    };
    if dry {
        return dry_run(ctx, "db undelete", "POST", &path, Some(body));
    }
    let mut data = api.post(&path, &body).await?;
    let name = s(&data, "name");
    ui::info(&format!("«{name}» vuelve de la papelera (restoring): mismo host, usuario y contraseña."));
    if wait {
        let db_path = format!("{}/{}", databases_path(&org.id), enc(&id));
        data = wait_ready(&api, &db_path, &name, "", timeout).await?;
        ui::success(&format!("«{name}» recuperada y ready."));
    }
    ctx.out.print(&data, || fields(&[("base", s(&data, "name")), ("estado", ui::status(&s(&data, "status"))), ("id", s(&data, "id"))]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_go_to_minutes_and_back() {
        assert_eq!(minutes(Duration::from_secs(86400)).unwrap(), 1440);
        assert_eq!(minutes(Duration::from_secs(1800)).unwrap(), 30);
        assert!(minutes(Duration::from_secs(90)).is_err());
        assert_eq!(every_text(1440), "1d");
        assert_eq!(every_text(360), "6h");
        assert_eq!(every_text(45), "45m");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "1.5 KB");
    }

    #[test]
    fn a_platform_without_storage_says_so() {
        let err = require_available(&json!({"available": false})).unwrap_err();
        let f = crate::failure::failure_of(&err).unwrap();
        assert_eq!(f.scope.as_deref(), Some("deploy.backups_unavailable"));
        assert!(require_available(&json!({"available": true})).is_ok());
    }
}
