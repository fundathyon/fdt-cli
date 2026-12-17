//! Sizes of a new service or database (`--size xs|s|m|l`) and what one of
//! that size costs the organization: included in its plan, a paid extra it
//! already has free, or a new extra to buy (with the catalog price).
//!
//! It answers the question Core answers when the resource is created
//! (`bindServiceUnit` / `bindDatabaseUnit`), as the panel does, from:
//!
//!   - `addons` of `GET …/deploy/limits` (or `limits.addons` of the database
//!     list): the plan alone (`plan`) and the paid units by size, with who
//!     holds each one;
//!   - `GET …/addons/catalog` (Core's proxy to payments' catalog): the
//!     resources and prices of each extra. Prices are never hardcoded here.
//!
//! Without `addons` (an older Core, or payments without extras) nothing here
//! applies and Core decides, as before extras.
//!
//! fdt never buys an extra: when one is needed it says which and what it
//! costs, and exits with the quota code (6).

use crate::api::{Api, enc};
use crate::failure::{Failure, Kind};
use serde_json::{Value, json};

/// A size: its code in the catalog, and the resources fdt assumes when the
/// catalog does not say (Core's `serviceAddonCodes`, payments' seed).
pub struct Size {
    pub code: &'static str,
    pub memory_mb: i64,
    pub storage_mb: i64,
}

/// Service sizes, smallest first (Core: `serviceAddonCodes`).
pub const SERVICE_SIZES: [Size; 3] = [
    Size { code: "svc_xs", memory_mb: 256, storage_mb: 0 },
    Size { code: "svc_s", memory_mb: 512, storage_mb: 0 },
    Size { code: "svc_m", memory_mb: 1024, storage_mb: 0 },
];

/// Database sizes, smallest first (Core: `databaseAddonCodes`).
pub const DATABASE_SIZES: [Size; 4] = [
    Size { code: "db_xs", memory_mb: 256, storage_mb: 1024 },
    Size { code: "db_s", memory_mb: 512, storage_mb: 5 * 1024 },
    Size { code: "db_m", memory_mb: 1024, storage_mb: 10 * 1024 },
    Size { code: "db_l", memory_mb: 1024, storage_mb: 20 * 1024 },
];

/// `svc_s` → `S`.
pub fn letter(code: &str) -> String {
    code.split_once('_').map_or(code, |(_, s)| s).to_uppercase()
}

fn find<'a>(sizes: &'a [Size], text: &str) -> Option<&'a Size> {
    let t = text.trim().to_lowercase();
    sizes.iter().find(|s| s.code == t || s.code.split_once('_').is_some_and(|(_, l)| l == t))
}

/// `--size` of a service: `xs`, `s` or `m` (or `svc_s`), or, as it always took it,
/// the memory in MB (`--size 512`). Returns the memory in MB.
pub fn parse_service_size(text: &str) -> Result<u32, String> {
    if let Some(size) = find(&SERVICE_SIZES, text) {
        return Ok(size.memory_mb as u32);
    }
    text.trim()
        .parse::<u32>()
        .map_err(|_| format!("«{text}» no es un tamaño de servicio: xs (256 MB), s (512 MB) o m (1024 MB)"))
}

/// `--size` of a database: `xs`, `s`, `m` or `l` (or `db_s`). Returns the code.
pub fn parse_database_size(text: &str) -> Result<String, String> {
    find(&DATABASE_SIZES, text)
        .map(|s| s.code.to_owned())
        .ok_or_else(|| format!("«{text}» no es un tamaño de base: xs (256 MB · 1 GB), s (512 MB · 5 GB), m (1 GB · 10 GB) o l (1 GB · 20 GB)"))
}

/// The service code of a memory size, if it is one.
pub fn service_code(memory_mb: u32) -> Option<&'static str> {
    SERVICE_SIZES.iter().find(|s| s.memory_mb == i64::from(memory_mb)).map(|s| s.code)
}

/// `--memory` and `--size` together must say the same.
pub fn service_memory(memory: Option<u32>, size: Option<u32>) -> anyhow::Result<Option<u32>> {
    match (memory, size) {
        (Some(m), Some(s)) if m != s => Err(Failure::new(
            Kind::Usage,
            format!("--size ({s} MB) y --memory ({m} MB) no coinciden: pasa solo --size (xs, s o m)."),
        )
        .into()),
        (m, s) => Ok(m.or(s)),
    }
}

/// The add-ons catalog as fdt read it.
#[derive(Debug, Clone)]
pub enum Catalog {
    /// Not asked for (no price was needed).
    Unread,
    /// `GET …/addons/catalog` failed: prices unknown.
    Failed,
    Items(Vec<Value>),
}

impl Catalog {
    /// The catalog from `data` of `GET …/addons/catalog`: a list, or `{addons: […]}`.
    pub fn from_data(data: &Value) -> Self {
        let list = data.as_array().or_else(|| data["addons"].as_array());
        list.map_or(Self::Failed, |items| Self::Items(items.clone()))
    }

    fn item(&self, code: &str) -> Option<&Value> {
        match self {
            Self::Items(items) => items.iter().find(|i| i["code"] == code),
            _ => None,
        }
    }
}

/// A price of the catalog, in cents.
#[derive(Debug, Clone, PartialEq)]
pub struct Price {
    pub cents: i64,
    pub currency: String,
    /// `month` or `year`.
    pub interval: String,
}

impl Price {
    /// `$24/año`, `$2.50/mes`, `24 EUR/año`.
    pub fn text(&self) -> String {
        let amount = if self.cents % 100 == 0 { (self.cents / 100).to_string() } else { format!("{:.2}", self.cents as f64 / 100.0) };
        let per = if self.interval == "year" { "año" } else { "mes" };
        if self.currency.eq_ignore_ascii_case("usd") {
            format!("${amount}/{per}")
        } else {
            format!("{amount} {}/{per}", self.currency.to_uppercase())
        }
    }

    fn json(&self) -> Value {
        json!({"amount": self.cents, "currency": self.currency, "interval": self.interval, "text": self.text()})
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Fits what the plan includes: nothing to pay.
    Included,
    /// Over the plan, and a paid unit of this size is free: Core binds it.
    Prepaid { free_units: i64 },
    /// Over the plan and no free unit: an extra has to be bought first.
    /// `price` is `None` when the catalog could not be read.
    NeedsAddon { price: Option<Price> },
    /// Over the plan, and the plan does not sell extras of this size.
    NotSold,
    /// The database size is not the plan's and Core reports no extras.
    NoAddons,
}

impl Status {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Included => "included",
            Self::Prepaid { .. } => "prepaid",
            Self::NeedsAddon { .. } => "needs_addon",
            Self::NotSold => "not_sold",
            Self::NoAddons => "no_addons",
        }
    }
}

/// What creating one resource of a size means for the organization.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// `service` or `database`.
    pub kind: &'static str,
    pub code: String,
    pub memory_mb: i64,
    /// Disk of a database.
    pub storage_mb: Option<i64>,
    /// What goes in `addon_code` of a new database; `None` lets Core pick.
    pub addon_code: Option<String>,
    pub status: Status,
}

/// `512 MB`, `5 GB`.
pub fn mb(n: i64) -> String {
    if n >= 1024 && n % 1024 == 0 { format!("{} GB", n / 1024) } else { format!("{n} MB") }
}

impl Estimate {
    /// `S (512 MB)`, `S (512 MB · 5 GB de disco)`.
    pub fn label(&self) -> String {
        match self.storage_mb {
            Some(disk) if disk > 0 => format!("{} ({} · {} de disco)", letter(&self.code), mb(self.memory_mb), mb(disk)),
            _ => format!("{} ({})", letter(&self.code), mb(self.memory_mb)),
        }
    }

    /// The status in a few words, after the size.
    pub fn summary(&self) -> String {
        match &self.status {
            Status::Included => "incluido en tu plan".to_owned(),
            Status::Prepaid { free_units } => {
                format!("usa un extra ya pagado ({}, {free_units} libre{})", self.code, if *free_units == 1 { "" } else { "s" })
            }
            Status::NeedsAddon { price } => format!(
                "no hay cupo: necesitas un extra {} ({})",
                letter(&self.code),
                price.as_ref().map_or_else(|| format!("{}; precio en el panel", self.code), |p| format!("{}, {}", self.code, p.text()))
            ),
            Status::NotSold => format!("no hay cupo y tu plan no vende el extra {}", self.code),
            Status::NoAddons => "Core no informa de extras: solo el tamaño del plan".to_owned(),
        }
    }

    /// The line fdt prints before creating.
    pub fn line(&self) -> String {
        let what = if self.kind == "database" { "Base" } else { "Servicio" };
        format!("{what} {}: {}.", self.label(), self.summary())
    }

    pub fn json(&self) -> Value {
        let price = match &self.status {
            Status::NeedsAddon { price: Some(p) } => p.json(),
            _ => Value::Null,
        };
        let mut out = json!({
            "kind": self.kind,
            "size": letter(&self.code).to_lowercase(),
            "code": self.code,
            "memory_mb": self.memory_mb,
            "status": self.status.key(),
            "price": price,
            "message": self.summary(),
        });
        if let Status::Prepaid { free_units } = self.status {
            out["free_units"] = json!(free_units);
        }
        if self.kind == "database" {
            out["storage_mb"] = json!(self.storage_mb);
            out["addon_code"] = json!(self.addon_code);
        }
        out
    }

    /// Whether the catalog is needed to finish the estimate (a price).
    pub fn needs_catalog(&self) -> bool {
        matches!(self.status, Status::NeedsAddon { .. })
    }

    /// The refusal when the resource cannot be created at this size: fdt does
    /// not buy extras.
    pub fn failure(&self) -> Option<Failure> {
        let scope = if self.kind == "database" { "quota.deploy.databases" } else { "quota.deploy.services" };
        let noun = if self.kind == "database" { "una base" } else { "un servicio" };
        let flag = if self.kind == "database" { "xs, s, m o l" } else { "xs, s o m" };
        let mut f = match &self.status {
            Status::Included | Status::Prepaid { .. } => return None,
            Status::NeedsAddon { .. } => Failure::new(
                Kind::Quota,
                format!("No hay cupo para {noun} {}: {}. fdt no compra extras.", self.label(), self.summary().trim_start_matches("no hay cupo: ")),
            )
            .hint(format!(
                "compra un extra {} en el panel (Plan y facturación → extras; lo hace el owner) y repite el comando, \
                 o sube de plan. fdt addons list muestra los tamaños, los extras libres y los precios",
                letter(&self.code)
            )),
            Status::NotSold => Failure::new(Kind::Quota, format!("No hay cupo para {noun} {} y tu plan no vende el extra {}.", self.label(), self.code))
                .hint(format!("sube de plan en el panel (Plan y facturación), o elige otro tamaño (--size {flag}): fdt addons list")),
            Status::NoAddons => {
                return Some(
                    Failure::new(
                        Kind::Usage,
                        format!("Core no informa de extras de pago: solo se puede crear {noun} del tamaño del plan, sin --size {}.", letter(&self.code).to_lowercase()),
                    )
                    .hint("quita --size (Core 1.94.0 o posterior y un payments con extras lo permiten)"),
                );
            }
        };
        f.scope = Some(scope.into());
        f = f.details(json!({"size": self.json(), "suggested_addon_code": self.code}));
        Some(f)
    }
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64()
}

/// `used + extra <= limit`, with `-1` (or no limit) as no ceiling.
fn fits(item: &Value, extra: i64) -> bool {
    match int(&item["limit"]) {
        Some(limit) if limit >= 0 => int(&item["used"]).unwrap_or(0) + extra <= limit,
        _ => true,
    }
}

/// Paid units of `code` that are usable and held by nothing.
fn free_units(addons: &Value, key: &str, code: &str) -> i64 {
    if addons["covered"] == false {
        return 0;
    }
    let Some(size) = addons[key]["by_size"].as_array().into_iter().flatten().find(|s| s["code"] == code) else { return 0 };
    match size["units"].as_array() {
        Some(units) if !units.is_empty() => units.iter().filter(|u| u["usable"] != false && u["held_by"].is_null()).count() as i64,
        _ => int(&size["free"]).unwrap_or(0).max(0),
    }
}

/// The interval extras are billed at: a year ahead on Free, monthly with the
/// plan's invoice on Starter and Pro.
fn interval(plan_slug: &str) -> &'static str {
    if plan_slug == "free" { "year" } else { "month" }
}

/// The status of a size the plan does not include: a free unit, or a new
/// extra with its price (or why it cannot be bought).
fn addon_status(limits: &Value, catalog: &Catalog, key: &str, code: &str) -> Status {
    let free = free_units(&limits["addons"], key, code);
    if free > 0 {
        return Status::Prepaid { free_units: free };
    }
    let plan = limits["plan_slug"].as_str().unwrap_or_default();
    if plan == "enterprise" {
        return Status::NotSold;
    }
    match catalog {
        Catalog::Unread | Catalog::Failed => Status::NeedsAddon { price: None },
        Catalog::Items(_) => {
            let Some(item) = catalog.item(code) else { return Status::NotSold };
            let sold_in: Vec<&str> = item["sold_in"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            if !plan.is_empty() && !sold_in.is_empty() && !sold_in.contains(&plan) {
                return Status::NotSold;
            }
            let at = interval(plan);
            let other = if at == "year" { "month" } else { "year" };
            let price = [at, other].into_iter().find_map(|i| {
                let p = &item["prices"][i];
                Some(Price { cents: int(&p["unit_amount"])?, currency: p["currency"].as_str().unwrap_or("usd").to_owned(), interval: i.to_owned() })
            });
            Status::NeedsAddon { price }
        }
    }
}

fn catalog_number(catalog: &Catalog, code: &str, key: &str) -> Option<i64> {
    catalog.item(code).and_then(|i| int(&i[key])).filter(|n| *n > 0)
}

/// A new service of `memory_mb`. `limits` is `GET …/deploy/limits`; `None`
/// when Core reports no extras or the memory is not a size.
pub fn service(limits: &Value, catalog: &Catalog, memory_mb: u32) -> Option<Estimate> {
    let addons = &limits["addons"];
    if !addons.is_object() {
        return None;
    }
    let code = service_code(memory_mb)?;
    let plan = &addons["plan"];
    let max = int(&plan["service_memory_mb_max"]).or_else(|| int(&limits["service_memory_mb_max"]));
    let memory = i64::from(memory_mb);
    let included = fits(&plan["services"], 1) && max.is_none_or(|m| m < 0 || memory <= m) && fits(&plan["services_memory_mb"], memory);
    let status = if included { Status::Included } else { addon_status(limits, catalog, "services", code) };
    Some(Estimate { kind: "service", code: code.to_owned(), memory_mb: memory, storage_mb: None, addon_code: None, status })
}

/// The catalog size that stands for the plan's own database: the one with its
/// memory (XS when unknown).
fn database_plan_code(limits: &Value) -> &'static str {
    let memory = int(&limits["database_plan"]["memory_mb"]).filter(|m| *m > 0).unwrap_or(DATABASE_SIZES[0].memory_mb);
    DATABASE_SIZES.iter().find(|s| s.memory_mb == memory).unwrap_or(&DATABASE_SIZES[0]).code
}

/// A new database, of `code` or (`None`) the size Core picks. `limits` is
/// `limits` of the database list or `GET …/deploy/limits`; `None` when Core
/// reports no extras and no size was asked for.
pub fn database(limits: &Value, catalog: &Catalog, code: Option<&str>) -> Option<Estimate> {
    let addons = &limits["addons"];
    let plan_code = database_plan_code(limits);
    let room = fits(&addons["plan"]["databases"], 1);
    let size = |c: &str| DATABASE_SIZES.iter().find(|s| s.code == c).unwrap_or(&DATABASE_SIZES[0]);
    let make = |c: &str, addon_code: Option<String>, status: Status| {
        let s = size(c);
        let (memory, disk) = if status == Status::Included {
            let plan = &limits["database_plan"];
            (
                int(&plan["memory_mb"]).filter(|n| *n > 0).unwrap_or(s.memory_mb),
                int(&plan["storage_mb"]).filter(|n| *n > 0).unwrap_or(s.storage_mb),
            )
        } else {
            (catalog_number(catalog, c, "memory_mb").unwrap_or(s.memory_mb), catalog_number(catalog, c, "storage_mb").unwrap_or(s.storage_mb))
        };
        Estimate { kind: "database", code: c.to_owned(), memory_mb: memory, storage_mb: Some(disk), addon_code, status }
    };
    if !addons.is_object() {
        return match code {
            Some(c) if c != plan_code => Some(make(c, Some(c.to_owned()), Status::NoAddons)),
            _ => None,
        };
    }
    match code {
        // The plan's own database while it has room: sent without addon_code.
        Some(c) if c == plan_code && room => Some(make(c, None, Status::Included)),
        None if room => Some(make(plan_code, None, Status::Included)),
        // Asked for a size: always a unit of that code.
        Some(c) => Some(make(c, Some(c.to_owned()), addon_status(limits, catalog, "databases", c))),
        // No size and no room: Core takes the first free database unit, or
        // suggests the smallest extra.
        None => {
            let free = DATABASE_SIZES.iter().find(|s| free_units(addons, "databases", s.code) > 0);
            let c = free.map_or(DATABASE_SIZES[0].code, |s| s.code);
            Some(make(c, None, addon_status(limits, catalog, "databases", c)))
        }
    }
}

/// Every size of both kinds, for `fdt addons list`.
pub fn all(limits: &Value, catalog: &Catalog) -> Vec<Estimate> {
    let mut out: Vec<Estimate> = SERVICE_SIZES.iter().filter_map(|s| service(limits, catalog, s.memory_mb as u32)).collect();
    if limits["addons"].is_object() {
        out.extend(DATABASE_SIZES.iter().filter_map(|s| database(limits, catalog, Some(s.code))));
    }
    out
}

/// `GET …/addons/catalog`, Core's proxy to payments' catalog (any member, CLI
/// tokens included). A failure only leaves the prices unknown.
pub async fn read_catalog(api: &Api, org: &str) -> Catalog {
    match api.get(&format!("/organizations/{}/addons/catalog", enc(org))).await {
        Ok(data) => Catalog::from_data(&data),
        Err(_) => Catalog::Failed,
    }
}

/// `GET …/deploy/limits`; `Null` when it cannot be read (an older Core, a
/// token that may not): then Core alone decides, as before extras.
pub async fn read_limits(api: &Api, org: &str) -> Value {
    api.get(&format!("/organizations/{}/deploy/limits", enc(org))).await.unwrap_or(Value::Null)
}

/// The estimate of a new service of `memory_mb`, reading the catalog only
/// when a price is needed.
pub async fn service_estimate(api: &Api, org: &str, memory_mb: u32) -> Option<Estimate> {
    let limits = read_limits(api, org).await;
    let estimate = service(&limits, &Catalog::Unread, memory_mb)?;
    if !estimate.needs_catalog() {
        return Some(estimate);
    }
    service(&limits, &read_catalog(api, org).await, memory_mb)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(plan_slug: &str, services: (i64, i64), databases: (i64, i64)) -> Value {
        json!({
            "plan_slug": plan_slug,
            "service_memory_mb_max": 512,
            "database_plan": {"memory_mb": 256, "storage_mb": 2048},
            "addons": {
                "covered": true,
                "plan": {
                    "services": {"used": services.0, "limit": services.1},
                    "services_memory_mb": {"used": services.0 * 256, "limit": 1024},
                    "service_memory_mb_max": 256,
                    "databases": {"used": databases.0, "limit": databases.1},
                },
                "services": {"total": 1, "used": 0, "free": 1, "unpaid": 0, "by_size": [
                    {"code": "svc_s", "total": 1, "used": 0, "free": 1,
                     "units": [{"id": "adu_free", "status": "active", "usable": true, "held_by": null}]}]},
                "databases": {"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []},
            }
        })
    }

    fn catalog() -> Catalog {
        let price = |cents: i64| json!({"unit_amount": cents, "currency": "usd"});
        Catalog::from_data(&json!([
            {"code": "svc_xs", "kind": "service", "memory_mb": 256, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(100), "year": price(1200)}},
            {"code": "svc_s", "kind": "service", "memory_mb": 512, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(200), "year": price(2400)}},
            {"code": "svc_m", "kind": "service", "memory_mb": 1024, "sold_in": ["starter", "pro"], "prices": {"month": price(400), "year": price(4800)}},
            {"code": "db_s", "kind": "database", "memory_mb": 512, "storage_mb": 5120, "sold_in": [], "prices": {"month": price(300), "year": price(3600)}},
        ]))
    }

    #[test]
    fn parses_size_names_and_the_old_memory_numbers() {
        assert_eq!(parse_service_size("s"), Ok(512));
        assert_eq!(parse_service_size("XS"), Ok(256));
        assert_eq!(parse_service_size("svc_m"), Ok(1024));
        assert_eq!(parse_service_size("512"), Ok(512));
        assert!(parse_service_size("l").is_err());
        assert_eq!(parse_database_size("l").as_deref(), Ok("db_l"));
        assert_eq!(parse_database_size("db_s").as_deref(), Ok("db_s"));
        assert!(parse_database_size("xl").is_err());
    }

    #[test]
    fn size_and_memory_must_agree() {
        assert_eq!(service_memory(Some(512), Some(512)).unwrap(), Some(512));
        assert_eq!(service_memory(None, Some(256)).unwrap(), Some(256));
        let err = service_memory(Some(256), Some(512)).unwrap_err();
        assert_eq!(crate::failure::failure_of(&err).unwrap().kind, Kind::Usage);
    }

    #[test]
    fn a_service_within_the_plan_is_included() {
        let e = service(&limits("free", (0, 1), (0, 1)), &Catalog::Unread, 256).unwrap();
        assert_eq!(e.status, Status::Included);
        assert_eq!(e.line(), "Servicio XS (256 MB): incluido en tu plan.");
    }

    #[test]
    fn over_the_plan_a_free_unit_of_the_same_size_is_used() {
        // 512 MB is above the plan's own ceiling (256): needs svc_s, and one is free.
        let e = service(&limits("free", (0, 1), (0, 1)), &Catalog::Unread, 512).unwrap();
        assert_eq!(e.status, Status::Prepaid { free_units: 1 });
        assert!(e.line().contains("usa un extra ya pagado (svc_s, 1 libre)"), "{}", e.line());
        assert!(e.failure().is_none());
    }

    #[test]
    fn without_a_free_unit_it_says_the_price_and_refuses_with_6() {
        let l = limits("free", (1, 1), (0, 1));
        let unread = service(&l, &Catalog::Unread, 256).unwrap();
        assert!(unread.needs_catalog());
        let e = service(&l, &catalog(), 256).unwrap();
        // Free pays extras a year ahead.
        assert_eq!(e.status, Status::NeedsAddon { price: Some(Price { cents: 1200, currency: "usd".into(), interval: "year".into() }) });
        assert!(e.line().contains("no hay cupo: necesitas un extra XS (svc_xs, $12/año)"), "{}", e.line());
        let f = e.failure().unwrap();
        assert_eq!(f.kind.exit_code(), 6);
        assert_eq!(f.scope.as_deref(), Some("quota.deploy.services"));
        assert!(f.hint.as_deref().unwrap().contains("Plan y facturación"));
        assert_eq!(f.details.as_ref().unwrap()["size"]["price"]["text"], "$12/año");
        // Starter pays monthly.
        let starter = service(&limits("starter", (1, 1), (0, 1)), &catalog(), 1024).unwrap();
        assert!(starter.line().contains("$4/mes"), "{}", starter.line());
        // svc_m is not sold in Free.
        assert_eq!(service(&l, &catalog(), 1024).unwrap().status, Status::NotSold);
        // A catalog that failed: still refused, the price is in the panel.
        let failed = service(&l, &Catalog::Failed, 256).unwrap();
        assert!(failed.line().contains("precio en el panel"), "{}", failed.line());
        assert!(failed.failure().is_some());
    }

    #[test]
    fn unpaid_extras_bind_nothing_and_older_cores_report_nothing() {
        let mut l = limits("free", (0, 1), (0, 1));
        l["addons"]["covered"] = json!(false);
        assert!(service(&l, &Catalog::Unread, 512).unwrap().needs_catalog());
        assert!(service(&json!({"service_memory_mb_options": [256]}), &Catalog::Unread, 256).is_none());
        assert!(service(&limits("free", (0, 1), (0, 1)), &Catalog::Unread, 300).is_none());
    }

    #[test]
    fn databases_follow_the_plan_then_the_extras() {
        let room = limits("pro", (0, 1), (0, 1));
        let plan = database(&room, &Catalog::Unread, None).unwrap();
        assert_eq!((plan.status.clone(), plan.addon_code.clone(), plan.storage_mb), (Status::Included, None, Some(2048)));
        assert_eq!(database(&room, &Catalog::Unread, Some("db_xs")).unwrap().status, Status::Included);
        // Another size always takes an extra of that code, even with room.
        let s = database(&room, &catalog(), Some("db_s")).unwrap();
        assert_eq!(s.addon_code.as_deref(), Some("db_s"));
        assert!(s.line().contains("S (512 MB · 5 GB de disco)") && s.line().contains("$3/mes"), "{}", s.line());
        // No room and no free unit: the smallest extra.
        let full = database(&limits("pro", (0, 1), (1, 1)), &Catalog::Unread, None).unwrap();
        assert_eq!(full.code, "db_xs");
        assert!(full.needs_catalog());
        assert_eq!(full.failure().unwrap().scope.as_deref(), Some("quota.deploy.databases"));
        // An older Core: only the plan's size.
        let old = json!({"database_plan": {"memory_mb": 256}});
        assert!(database(&old, &Catalog::Unread, None).is_none());
        assert!(database(&old, &Catalog::Unread, Some("db_xs")).is_none());
        let refused = database(&old, &Catalog::Unread, Some("db_m")).unwrap().failure().unwrap();
        assert_eq!(refused.kind, Kind::Usage);
    }

    #[test]
    fn prices_read_well() {
        let p = |cents, interval: &str| Price { cents, currency: "usd".into(), interval: interval.into() };
        assert_eq!(p(200, "month").text(), "$2/mes");
        assert_eq!(p(250, "month").text(), "$2.50/mes");
        assert_eq!(Price { cents: 2400, currency: "eur".into(), interval: "year".into() }.text(), "24 EUR/año");
    }
}
