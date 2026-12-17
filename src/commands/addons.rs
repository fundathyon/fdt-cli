//! `fdt addons list`: the paid extras ("Servicios extra", add-ons) of an
//! organization, read from Core's `GET …/usage` (`deploy_addons`, Core 1.94.0).
//!
//! It also lists the sizes a new service or database can have and what each
//! one would cost now (included, a paid extra already free, or its price),
//! from `GET …/deploy/limits` and the catalog (`GET …/addons/catalog`).
//!
//! Only the read side is here. Buying, cancelling and resizing extras live in
//! payments, which the public gateway does not expose to `fdt_` tokens (it
//! needs the owner's Accounts JWT), so they are done in the panel.

use crate::api::enc;
use crate::context::Ctx;
use crate::output::{fields, s, when};
use crate::sizes::{self, Estimate};
use crate::ui;
use anyhow::Result;
use serde_json::{Value, json};

/// `-1` is "no ceiling" in the plan's limits.
fn limit(n: &Value) -> String {
    match n.as_i64() {
        Some(-1) => "sin límite".to_owned(),
        Some(n) => n.to_string(),
        None => "-".to_owned(),
    }
}

fn int(value: &Value, key: &str) -> i64 {
    value[key].as_i64().unwrap_or(0)
}

/// `512` → `512 MB`, `5120` → `5 GB`.
fn size_mb(mb: i64) -> String {
    if mb >= 1024 && mb % 1024 == 0 { format!("{} GB", mb / 1024) } else { format!("{mb} MB") }
}

/// `svc_s · 512 MB · 0.5 CPU`; a database shows its disk instead of the CPU.
fn size_label(kind: &str, size: &Value) -> String {
    let code = s(size, "code");
    let mut parts = vec![code, size_mb(int(size, "memory_mb"))];
    if kind == "databases" && int(size, "storage_mb") > 0 {
        parts.push(format!("disco {}", size_mb(int(size, "storage_mb"))));
    } else if int(size, "cpu_millis") > 0 {
        parts.push(format!("{} CPU", int(size, "cpu_millis") as f64 / 1000.0));
    }
    parts.join(" · ")
}

/// Every unit of `deploy_addons`, flat: the kind, the size and what the unit
/// holds. This is what `--json` adds as `units`.
pub fn flat_units(addons: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for (key, kind) in [("services", "service"), ("databases", "database")] {
        for size in addons[key]["by_size"].as_array().into_iter().flatten() {
            for unit in size["units"].as_array().into_iter().flatten() {
                out.push(json!({
                    "id": unit["id"],
                    "kind": kind,
                    "code": size["code"],
                    "memory_mb": size["memory_mb"],
                    "cpu_millis": size["cpu_millis"],
                    "storage_mb": size["storage_mb"],
                    "status": unit["status"],
                    "usable": unit["usable"],
                    "purchased_at": unit["purchased_at"],
                    "ends_at": unit["ends_at"],
                    "held_by": unit["held_by"],
                }));
            }
        }
    }
    out
}

fn kind_summary(kind: &Value) -> String {
    let total = int(kind, "total");
    if total == 0 {
        return "ninguno".to_owned();
    }
    let mut text = format!("{total} (usados {}, libres {}", int(kind, "used"), int(kind, "free"));
    if int(kind, "unpaid") > 0 {
        text.push_str(&format!(", sin pagar {}", int(kind, "unpaid")));
    }
    text.push(')');
    text
}

fn plan_summary(item: &Value) -> String {
    match item["limit"].as_i64() {
        Some(-1) => format!("{} (sin límite)", s(item, "used")),
        _ => format!("{} de {}", s(item, "used"), limit(&item["limit"])),
    }
}

/// The summary block and the table of units, for a person.
pub fn render(addons: &Value) -> String {
    let covered = addons["covered"].as_bool().unwrap_or(true);
    let plan = &addons["plan"];
    let summary = fields(&[
        ("extras pagados", if covered { "sí".to_owned() } else { "no: un cobro falló y terminó la gracia; no suman a los límites".to_owned() }),
        ("servicios del plan", plan_summary(&plan["services"])),
        ("servicios extra", kind_summary(&addons["services"])),
        ("bases del plan", plan_summary(&plan["databases"])),
        ("bases extra", kind_summary(&addons["databases"])),
    ]);
    let mut rows = Vec::new();
    for (key, kind_label) in [("services", "servicio"), ("databases", "base")] {
        for size in addons[key]["by_size"].as_array().into_iter().flatten() {
            for unit in size["units"].as_array().into_iter().flatten() {
                let status = match (unit["status"].as_str(), unit["usable"].as_bool()) {
                    (_, Some(false)) => "sin pagar".to_owned(),
                    (Some("canceling"), _) => "cancelada".to_owned(),
                    (Some("active"), _) => "activa".to_owned(),
                    _ => s(unit, "status"),
                };
                let ends = if unit["ends_at"].is_null() { "-".to_owned() } else { when(unit, "ends_at") };
                let held = &unit["held_by"];
                let holder = if held.is_object() { format!("{} ({})", s(held, "name"), s(held, "kind")) } else { "libre".to_owned() };
                rows.push(vec![s(unit, "id"), kind_label.to_owned(), size_label(key, size), status, ends, holder]);
            }
        }
    }
    if rows.is_empty() {
        return format!("{summary}\n\nLa organización no tiene extras de pago.");
    }
    format!("{summary}\n\n{}", ui::table(&["unidad", "tipo", "tamaño", "estado", "termina", "recurso"], &rows))
}

/// The sizes of a new service or database and what each would cost now.
pub fn render_sizes(sizes: &[Estimate]) -> String {
    let rows: Vec<Vec<String>> = sizes
        .iter()
        .map(|e| {
            let kind = if e.kind == "database" { "base" } else { "servicio" };
            vec![kind.to_owned(), e.label(), e.summary()]
        })
        .collect();
    format!("Para un servicio o una base nuevos (--size):\n{}", ui::table(&["tipo", "tamaño", "ahora"], &rows))
}

pub async fn list(ctx: &Ctx) -> Result<()> {
    let api = ctx.api()?;
    let org = ctx.org(&api).await?;
    let usage = api.get(&format!("/organizations/{}/usage", enc(&org.id))).await?;
    let addons = &usage["deploy_addons"];
    if !addons.is_object() {
        // An older Core, or payments reports no add-ons: say so instead of "none".
        let data = json!({"reported": false, "units": []});
        return ctx.out.print(&data, || {
            "Core no informa de extras de pago (necesita Core 1.94.0 o posterior y un payments con extras).".to_owned()
        });
    }
    let limits = sizes::read_limits(&api, &org.id).await;
    let estimates = if limits["addons"].is_object() { sizes::all(&limits, &sizes::read_catalog(&api, &org.id).await) } else { Vec::new() };
    let mut data = addons.clone();
    data["reported"] = json!(true);
    data["units"] = Value::Array(flat_units(addons));
    data["sizes"] = Value::Array(estimates.iter().map(Estimate::json).collect());
    ctx.out.print(&data, || {
        let text = render(addons);
        if estimates.is_empty() { text } else { format!("{text}\n\n{}", render_sizes(&estimates)) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "covered": true,
            "plan": {
                "services": {"limit_key": "max_deploy_services", "used": 1, "limit": 1},
                "services_memory_mb": {"limit_key": "deploy_services_memory_mb", "used": 256, "limit": 512},
                "service_memory_mb_max": 512,
                "databases": {"limit_key": "max_deploy_databases", "used": 1, "limit": 1},
            },
            "services": {"total": 2, "used": 1, "free": 0, "unpaid": 1, "by_size": [{
                "code": "svc_s", "memory_mb": 512, "cpu_millis": 500, "storage_mb": 0,
                "total": 2, "used": 1, "free": 0, "unpaid": 1,
                "units": [
                    {"id": "adu_a", "status": "active", "purchased_at": "2026-12-01T10:00:00Z", "ends_at": null, "usable": true,
                     "held_by": {"kind": "service", "id": "s1", "name": "api"}},
                    {"id": "adu_b", "status": "canceling", "purchased_at": "2026-12-02T10:00:00Z", "ends_at": "2027-12-01T10:00:00Z", "usable": false,
                     "held_by": null},
                ]}]},
            "databases": {"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []},
        })
    }

    #[test]
    fn flattens_units_with_their_size_and_holder() {
        let units = flat_units(&sample());
        assert_eq!(units.len(), 2);
        assert_eq!(units[0]["id"], "adu_a");
        assert_eq!(units[0]["kind"], "service");
        assert_eq!(units[0]["code"], "svc_s");
        assert_eq!(units[0]["held_by"]["name"], "api");
        assert!(units[1]["held_by"].is_null());
    }

    #[test]
    fn renders_summary_and_one_row_per_unit() {
        let text = render(&sample());
        assert!(text.contains("servicios del plan") && text.contains("1 de 1"), "{text}");
        assert!(text.contains("2 (usados 1, libres 0, sin pagar 1)"), "{text}");
        assert!(text.contains("svc_s · 512 MB · 0.5 CPU"), "{text}");
        assert!(text.contains("adu_a") && text.contains("api (service)") && text.contains("activa"), "{text}");
        assert!(text.contains("adu_b") && text.contains("sin pagar") && text.contains("libre"), "{text}");
    }

    #[test]
    fn no_units_says_so_and_unlimited_plans_read_as_such() {
        let mut empty = sample();
        empty["services"] = json!({"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []});
        empty["plan"]["services"]["limit"] = json!(-1);
        let text = render(&empty);
        assert!(text.contains("no tiene extras de pago") && text.contains("1 (sin límite)"), "{text}");
    }

    #[test]
    fn databases_show_their_disk() {
        let size = json!({"code": "db_s", "memory_mb": 512, "cpu_millis": 0, "storage_mb": 5120});
        assert_eq!(size_label("databases", &size), "db_s · 512 MB · disco 5 GB");
    }

    #[test]
    fn sizes_read_as_a_table_with_what_each_costs_now() {
        let limits = json!({"plan_slug": "starter", "addons": sample()});
        let text = render_sizes(&sizes::all(&limits, &sizes::Catalog::Failed));
        assert!(text.contains("--size") && text.contains("S (512 MB)"), "{text}");
        assert!(text.contains("XS (256 MB · 1 GB de disco)") && text.contains("precio en el panel"), "{text}");
    }
}
