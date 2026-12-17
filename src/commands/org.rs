//! `fdt org list|show|usage|members`.

use crate::api::{Api, enc};
use crate::config::OrgRef;
use crate::context::{Ctx, org_ref};
use crate::output::{fields, s, when};
use crate::{resolve, ui};
use anyhow::Result;
use serde_json::Value;

async fn target(ctx: &Ctx, api: &Api, query: Option<String>) -> Result<OrgRef> {
    match query {
        Some(q) => Ok(org_ref(&resolve::org(api, &q).await?)),
        None => ctx.org(api).await,
    }
}

pub async fn list(ctx: &Ctx) -> Result<()> {
    let api = ctx.api()?;
    let orgs = Value::Array(resolve::orgs(&api).await?);
    let active = ctx.config.org.as_ref().map(|o| o.id.clone());
    ctx.out.print(&orgs, || {
        let rows: Vec<Vec<String>> = orgs
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| {
                let mark = if active.as_deref() == o["id"].as_str() { "*" } else { " " };
                let roles = o["roles"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")).unwrap_or_default();
                vec![format!("{mark} {}", s(o, "name")), roles, s(o, "id")]
            })
            .collect();
        ui::table(&["organización", "rol", "id"], &rows)
    })
}

pub async fn show(ctx: &Ctx, query: Option<String>) -> Result<()> {
    let api = ctx.api()?;
    let org = target(ctx, &api, query).await?;
    let data = api.get(&format!("/organizations/{}", enc(&org.id))).await?;
    ctx.out.print(&data, || {
        fields(&[
            ("nombre", s(&data, "name")),
            ("id", s(&data, "id")),
            ("descripción", s(&data, "description")),
            ("tu rol", s(&data, "my_role")),
            ("estado", s(&data, "status")),
            ("creada", when(&data, "created_at")),
        ])
    })
}

/// `{limit_key, used, limit}` objects anywhere in the usage, as rows.
fn limit_rows(prefix: &str, value: &Value, rows: &mut Vec<Vec<String>>) {
    match value {
        Value::Object(map) if map.contains_key("used") && map.contains_key("limit") => {
            let limit = match map["limit"].as_i64() {
                Some(-1) => "sin límite".to_owned(),
                _ => s(value, "limit"),
            };
            rows.push(vec![prefix.to_owned(), s(value, "used"), limit]);
        }
        Value::Object(map) => {
            for (k, v) in map {
                // The plan/extras split has its own rows (see `addon_rows`).
                if k == "deploy_addons" {
                    continue;
                }
                let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                limit_rows(&name, v, rows);
            }
        }
        _ => {}
    }
}

/// Friendlier names for some usage rows.
fn label(key: &str) -> String {
    match key {
        "deploy.concurrent_deploys" => "Deploys simultáneos".to_owned(),
        _ => key.to_owned(),
    }
}

/// Plan alone against paid extras (`deploy_addons`, Core 1.92.0): the plan's own
/// cupo with what the included resources use, and the extra units in use out
/// of those bought. Nothing when Core does not report add-ons.
fn addon_rows(addons: &Value) -> Vec<Vec<String>> {
    if !addons.is_object() {
        return Vec::new();
    }
    let plan_row = |label: &str, item: &Value| {
        let limit = match item["limit"].as_i64() {
            Some(-1) => "sin límite".to_owned(),
            _ => s(item, "limit"),
        };
        vec![label.to_owned(), s(item, "used"), limit]
    };
    let mut rows = vec![
        plan_row("Servicios del plan", &addons["plan"]["services"]),
        plan_row("Bases del plan", &addons["plan"]["databases"]),
    ];
    for (key, label) in [("services", "Servicios extra"), ("databases", "Bases extra")] {
        let kind = &addons[key];
        let total = kind["total"].as_i64().unwrap_or(0);
        if total == 0 {
            continue;
        }
        let unpaid = kind["unpaid"].as_i64().unwrap_or(0);
        let limit = if unpaid > 0 { format!("{total} ({unpaid} sin pagar)") } else { total.to_string() };
        rows.push(vec![label.to_owned(), s(kind, "used"), limit]);
    }
    rows
}

/// The rows of `fdt org usage`: every `{used, limit}` of the usage and, from
/// `GET …/deploy/limits` (Null if it could not be read), the deploys waiting
/// in the queue and how many images per repository the plan keeps. A row
/// only appears when Core sends its value.
pub fn usage_rows(data: &Value, limits: &Value) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    limit_rows("", data, &mut rows);
    let queued = limits["queued_deploys"].as_i64().filter(|n| *n > 0);
    for row in &mut rows {
        if row[0] == "deploy.concurrent_deploys"
            && let Some(n) = queued
        {
            row[1] = format!("{} (+{n} en cola)", row[1]);
        }
        row[0] = label(&row[0]);
    }
    rows.extend(addon_rows(&data["deploy_addons"]));
    if let Some(n) = limits["image_retention"].as_i64() {
        let limit = if n < 0 { "todas".to_owned() } else { n.to_string() };
        rows.push(vec!["Imágenes por repositorio".to_owned(), "-".to_owned(), limit]);
    }
    rows
}

pub async fn usage(ctx: &Ctx, query: Option<String>) -> Result<()> {
    let api = ctx.api()?;
    let org = target(ctx, &api, query).await?;
    let mut data = api.get(&format!("/organizations/{}/usage", enc(&org.id))).await?;
    // Only for the queue and the image retention: without it, the usage as before.
    let limits = api.get(&format!("/organizations/{}/deploy/limits", enc(&org.id))).await.unwrap_or(Value::Null);
    let extra: serde_json::Map<String, Value> =
        ["queued_deploys", "image_retention"].into_iter().filter(|k| limits[*k].is_number()).map(|k| (k.to_owned(), limits[k].clone())).collect();
    if !extra.is_empty() && data.is_object() {
        data["deploy_limits"] = Value::Object(extra);
    }
    ctx.out.print(&data, || {
        let rows = usage_rows(&data, &limits);
        if rows.is_empty() {
            serde_json::to_string_pretty(&data).unwrap_or_default()
        } else {
            ui::table(&["recurso", "usado", "límite"], &rows)
        }
    })
}

pub async fn members(ctx: &Ctx, query: Option<String>) -> Result<()> {
    let api = ctx.api()?;
    let org = target(ctx, &api, query).await?;
    let data = api
        .get(&format!("/organizations/{}/members", enc(&org.id)))
        .await
        .map_err(|e| crate::api::explain_scope(e, "ver los miembros"))?;
    let items = data.as_array().cloned().or_else(|| data["members"].as_array().cloned()).unwrap_or_default();
    ctx.out.print(&data, || {
        let rows: Vec<Vec<String>> = items
            .iter()
            .map(|m| {
                let name = m["name"].as_str().or_else(|| m["user"]["name"].as_str()).unwrap_or("-").to_owned();
                let email = m["email"].as_str().or_else(|| m["user"]["email"].as_str()).unwrap_or("-").to_owned();
                vec![name, email, s(m, "role"), s(m, "user_id")]
            })
            .collect();
        ui::table(&["nombre", "email", "rol", "usuario"], &rows)
    })
}

#[cfg(test)]
mod tests {
    use super::usage_rows;
    use serde_json::json;

    fn usage() -> serde_json::Value {
        json!({"plan_slug": "free", "deploy": {
            "services": {"limit_key": "max_deploy_services", "used": 1, "limit": 1},
            "concurrent_deploys": {"limit_key": "max_concurrent_deploys", "used": 2, "limit": 2},
        }})
    }

    #[test]
    fn usage_shows_concurrent_deploys_and_image_retention_when_core_sends_them() {
        let rows = usage_rows(&usage(), &json!({"queued_deploys": 3, "image_retention": 3}));
        assert!(rows.contains(&vec!["Deploys simultáneos".into(), "2 (+3 en cola)".into(), "2".into()]), "{rows:?}");
        assert!(rows.contains(&vec!["Imágenes por repositorio".into(), "-".into(), "3".into()]), "{rows:?}");
        let unlimited = usage_rows(&usage(), &json!({"queued_deploys": 0, "image_retention": -1}));
        assert!(unlimited.contains(&vec!["Deploys simultáneos".into(), "2".into(), "2".into()]), "{unlimited:?}");
        assert!(unlimited.contains(&vec!["Imágenes por repositorio".into(), "-".into(), "todas".into()]), "{unlimited:?}");
    }

    #[test]
    fn usage_splits_plan_and_paid_extras_when_core_reports_them() {
        let mut data = usage();
        data["deploy_addons"] = json!({
            "covered": true,
            "plan": {"services": {"used": 1, "limit": 1}, "databases": {"used": 0, "limit": -1}},
            "services": {"total": 3, "used": 2, "free": 0, "unpaid": 1, "by_size": []},
            "databases": {"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []},
        });
        let rows = usage_rows(&data, &serde_json::Value::Null);
        assert!(rows.contains(&vec!["Servicios del plan".into(), "1".into(), "1".into()]), "{rows:?}");
        assert!(rows.contains(&vec!["Bases del plan".into(), "0".into(), "sin límite".into()]), "{rows:?}");
        assert!(rows.contains(&vec!["Servicios extra".into(), "2".into(), "3 (1 sin pagar)".into()]), "{rows:?}");
        assert!(!rows.iter().any(|r| r[0] == "Bases extra" || r[0].starts_with("deploy_addons")), "{rows:?}");
    }

    #[test]
    fn an_older_core_shows_neither() {
        let old = json!({"deploy": {"services": {"limit_key": "max_deploy_services", "used": 1, "limit": 1}}});
        let rows = usage_rows(&old, &serde_json::Value::Null);
        assert_eq!(rows, vec![vec!["deploy.services".to_owned(), "1".into(), "1".into()]]);
    }
}
