//! `fdt domains list|show|add|routes set|verify|remove`: custom domains of
//! Foundathyon Deploy, with routes by path (Core's `…/deploy/domains`,
//! openspec/changes/custom-domains/design.md). Reading works with any token
//! level; the rest needs `admin`. The routes hang from the organization, so a
//! token limited to projects cannot use them (403 `cli.token_scope`).

use crate::api::{Api, enc};
use crate::config::OrgRef;
use crate::context::{Ctx, dry_run, dry_run_with};
use crate::failure::{Failure, Kind, fail};
use crate::output::{fields, s, when};
use crate::{resolve, ui};
use anyhow::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::Instant;

/// Core's limit of routes per domain.
const MAX_ROUTES: usize = 10;

/// `/` or `/a/b` with Core's alphabet, no trailing slash (design.md §2.1).
static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/$|^/[A-Za-z0-9._~-]+(/[A-Za-z0-9._~-]+)*$").expect("valid regex"));

pub fn domains_path(org: &str) -> String {
    format!("/organizations/{}/deploy/domains", enc(org))
}

fn domain_path(org: &str, id: &str) -> String {
    format!("{}/{}", domains_path(org), enc(id))
}

/// `{domains, limit, used}`. The 403 of a token limited to projects says why.
async fn view(api: &Api, org: &OrgRef, what: &str) -> Result<Value> {
    api.get(&domains_path(&org.id)).await.map_err(|e| crate::api::explain_scope(e, what))
}

fn pick(view: &Value, query: &str) -> Result<Value> {
    let items = view["domains"].as_array().cloned().unwrap_or_default();
    let q = query.trim().trim_end_matches('.').to_lowercase();
    resolve::pick(&items, &q, &["hostname"], "dominio", "fdt domains list")
}

async fn find(api: &Api, org: &OrgRef, query: &str) -> Result<Value> {
    pick(&view(api, org, "ver los dominios").await?, query)
}

fn limit_text(view: &Value) -> String {
    match view["limit"].as_i64() {
        Some(-1) => format!("{} dominios, sin límite en el plan", s(view, "used")),
        Some(0) => "los dominios propios no están en el plan de la organización".to_owned(),
        _ => format!("{} de {} dominios", s(view, "used"), s(view, "limit")),
    }
}

/// `/ → web · /api → api (sin prefijo)`.
fn routes_summary(d: &Value) -> String {
    let routes: Vec<String> = d["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let service = r["service_name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| s(r, "service_id"), str::to_owned);
            let strip = if r["strip_prefix"] == true && r["path_prefix"] != "/" { " (sin prefijo)" } else { "" };
            format!("{} → {service}{strip}", s(r, "path_prefix"))
        })
        .collect();
    if routes.is_empty() { "-".to_owned() } else { routes.join(" · ") }
}

/// What each status means, in a line.
pub fn status_help(status: &str) -> &'static str {
    match status {
        "pending_dns" => "esperando los dos registros DNS (comprueba cada minuto la primera hora, luego cada 15 min, hasta 72 h)",
        "issuing" => "el DNS está bien; preparando HTTPS (suele tardar minutos; a los 30 se da por fallido)",
        "active" => "en línea con HTTPS; el DNS se revisa cada 6 h",
        "dns_disconnected" => "el DNS dejó de apuntar a Foundathyon; a los 7 días sin arreglarlo se da de baja",
        "failed" => "se dejó de intentar por last_error; corrige y ejecuta fdt domains verify",
        _ => "",
    }
}

/// What to do about each `last_error` code.
pub fn last_error_help(code: &str) -> String {
    match code {
        "dns_timeout" => "pasaron 72 h sin los registros correctos: revísalos en el proveedor de DNS y fdt domains verify".into(),
        "caa_blocks_letsencrypt" => {
            "un registro CAA del dominio no deja a Let's Encrypt emitir certificados: añade un CAA que permita letsencrypt.org (o quita el que lo bloquea) y fdt domains verify".into()
        }
        "certificate_not_issued" => {
            "no se pudo activar HTTPS en 30 min: el DNS debe apuntar solo a Foundathyon (sin proxy de Cloudflare ni otros A/AAAA); luego fdt domains verify".into()
        }
        "certificate_renewal_failed" => {
            "no se pudo renovar HTTPS (el dominio sigue sirviendo): revisa el DNS y los CAA y fdt domains verify".into()
        }
        "dns_disconnected_too_long" => "el DNS estuvo desconectado más de 7 días: vuelve a poner los registros y fdt domains verify".into(),
        "deployer_unavailable" => "no se pudo publicar la ruta; Core lo reintenta solo. Si sigue, escribe a soporte".into(),
        "no_routes" => "se borró el servicio al que apuntaba: fdt domains routes set <dominio> --route /=<servicio>".into(),
        other => format!("código {other}"),
    }
}

fn records_table(d: &Value) -> String {
    let rows: Vec<Vec<String>> = d["dns_records"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let purpose = match r["purpose"].as_str() {
                Some("traffic") => "tráfico",
                Some("ownership") => "propiedad",
                _ => "-",
            };
            let check = if r["ok"] == true { ui::status("ok") } else { ui::status("pendiente") };
            vec![purpose.to_owned(), s(r, "type"), s(r, "host_label"), s(r, "name"), s(r, "value"), check]
        })
        .collect();
    ui::table(&["para", "tipo", "nombre (columna)", "nombre completo", "valor", "estado"], &rows)
}

fn detail(d: &Value) -> String {
    let status = s(d, "status");
    let mut rows = vec![
        ("dominio", s(d, "hostname")),
        ("id", s(d, "id")),
        ("tipo", if d["apex"] == true { "raíz (ALIAS)".to_owned() } else { "subdominio (CNAME)".to_owned() }),
        ("estado", format!("{} — {}", ui::status(&status), status_help(&status))),
    ];
    if let Some(code) = d["last_error"].as_str().filter(|c| !c.is_empty()) {
        rows.push(("motivo", format!("{code}: {}", last_error_help(code))));
    }
    rows.push(("rutas", routes_summary(d)));
    rows.push(("destino", s(d, "target")));
    rows.push(("comprobado", when(&d["checks"], "last_checked_at")));
    rows.push(("próxima", when(&d["checks"], "next_check_at")));
    let mut text = fields(&rows);
    text.push_str("\n\nRegistros DNS que hay que crear en el proveedor del dominio:\n");
    text.push_str(&records_table(d));
    if d["apex"] == true {
        text.push_str("\n\nRaíz: si el proveedor no admite ALIAS/ANAME (o CNAME flattening), usa www con CNAME y redirige la raíz, o mueve el DNS a Cloudflare (gratis).");
    }
    text.push_str("\nCon Cloudflare: nube en gris (solo DNS); con proxy no se emite el certificado.");
    text
}

pub async fn list(ctx: &Ctx) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let data = view(&api, &org, "ver los dominios").await?;
    ctx.out.print(&data, || {
        let rows: Vec<Vec<String>> = data["domains"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| vec![s(d, "hostname"), ui::status(&s(d, "status")), s(d, "last_error"), routes_summary(d), s(d, "id")])
            .collect();
        format!("{}\n\n{}", ui::table(&["dominio", "estado", "motivo", "rutas", "id"], &rows), limit_text(&data))
    })
}

pub async fn show(ctx: &Ctx, query: String) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let domain = find(&api, &org, &query).await?;
    let data = api.get(&domain_path(&org.id, &resolve::id(&domain))).await?;
    ctx.out.print(&data, || detail(&data))
}

/// What the person typed as a hostname, cleaned like Core does (lowercase,
/// no trailing dot), refusing what is clearly not one.
fn hostname(raw: &str) -> Result<String> {
    let h = raw.trim().trim_end_matches('.').to_lowercase();
    if h.contains("://") || h.contains('/') || h.contains(':') || h.contains('*') || !h.contains('.') || h.contains(' ') {
        return Err(Failure::new(
            Kind::Usage,
            format!("«{raw}» no es un dominio: escribe el nombre completo, como app.tuempresa.com, sin https://, puerto, rutas ni comodines."),
        )
        .hint("fdt domains add app.tuempresa.com --route /=<servicio>")
        .into());
    }
    Ok(h)
}

/// `--route PREFIJO=SERVICIO` (repeated) and `--strip-prefix PREFIJO` into
/// Core's `routes`, resolving each service once against the org's list.
pub async fn routes_body(api: &Api, org: &OrgRef, routes: &[String], strip: &[String]) -> Result<Vec<Value>> {
    if routes.is_empty() {
        return Err(Failure::new(Kind::MissingInput, "Falta al menos una ruta: --route /=<servicio>.")
            .hint("--route /=<servicio> (y --route /api=<otro> para repartir por path)")
            .into());
    }
    if routes.len() > MAX_ROUTES {
        return Err(fail(Kind::Usage, format!("Un dominio admite como máximo {MAX_ROUTES} rutas (pasaste {}).", routes.len())));
    }
    let mut parsed: Vec<(String, String)> = Vec::new();
    for r in routes {
        let Some((prefix, service)) = r.split_once('=') else {
            return Err(Failure::new(Kind::Usage, format!("--route «{r}»: usa PREFIJO=SERVICIO, como /=web o /api=api.")).into());
        };
        let prefix = prefix.trim().to_owned();
        if prefix.len() > 100 || !PREFIX.is_match(&prefix) {
            return Err(Failure::new(
                Kind::Usage,
                format!("Prefijo «{prefix}» inválido: usa / o algo como /api (letras, números, . _ ~ -, sin / al final, hasta 100)."),
            )
            .into());
        }
        if parsed.iter().any(|(p, _)| *p == prefix) {
            return Err(fail(Kind::Usage, format!("El prefijo «{prefix}» está dos veces: cada prefijo va una sola vez.")));
        }
        parsed.push((prefix, service.trim().to_owned()));
    }
    for p in strip {
        if p == "/" {
            return Err(fail(Kind::Usage, "--strip-prefix / no hace nada: el prefijo / no se quita."));
        }
        if !parsed.iter().any(|(prefix, _)| prefix == p) {
            return Err(fail(Kind::Usage, format!("--strip-prefix «{p}» no es el prefijo de ninguna --route.")));
        }
    }
    let services = resolve::services(api, &org.id).await?;
    let mut out = Vec::new();
    for (prefix, query) in parsed {
        let service = resolve::pick(&services, &query, &["slug", "name"], "servicio", "fdt service list")?;
        out.push(json!({"path_prefix": prefix, "service_id": resolve::id(&service), "strip_prefix": strip.contains(&prefix)}));
    }
    Ok(out)
}

pub struct AddArgs {
    pub hostname: String,
    pub routes: Vec<String>,
    pub strip: Vec<String>,
    pub service: Option<String>,
    pub if_not_exists: bool,
    pub dry_run: bool,
}

pub async fn add(ctx: &Ctx, a: AddArgs) -> Result<()> {
    let host = hostname(&a.hostname)?;
    let (api, org) = super::org_api(ctx).await?;
    let current = view(&api, &org, "añadir dominios").await?;
    if let Some(existing) = current["domains"].as_array().into_iter().flatten().find(|d| d["hostname"].as_str() == Some(host.as_str())) {
        if a.if_not_exists {
            ui::info(&format!("El dominio {host} ya estaba en la organización."));
            return ctx.out.print(existing, || detail(existing));
        }
        return Err(Failure::new(Kind::Error, format!("{host} ya es un dominio de esta organización."))
            .hint(format!("fdt domains show {host} (o --if-not-exists); para cambiar sus rutas: fdt domains routes set {host} --route …"))
            .into());
    }
    // The plan's quota, before sending anything (also in a dry run).
    let (limit, used) = (current["limit"].as_i64().unwrap_or(-1), current["used"].as_i64().unwrap_or(0));
    if limit != -1 && used >= limit {
        let message = if limit == 0 {
            "Los dominios propios no están en el plan de la organización (Free: 0; Starter: 1, Pro: 5, Enterprise: sin límite).".to_owned()
        } else {
            format!("La organización ya usa {used} de {limit} dominios de su plan.")
        };
        let mut f = Failure::new(Kind::Quota, message)
            .hint("fdt org usage (sube de plan en el panel o borra un dominio que ya no uses)")
            .details(json!({"meta": {"limit_key": "max_deploy_custom_domains", "limit": limit, "used": used}}));
        f.scope = Some("quota.custom_domains_exceeded".to_owned());
        return Err(f.into());
    }
    let routes = if a.routes.is_empty() {
        // -s, or the linked service: everything to it.
        let service = ctx.service(&api, &org, a.service.as_deref()).await?;
        if !a.strip.is_empty() {
            return Err(fail(Kind::Usage, "--strip-prefix necesita --route: con un solo servicio en / no hay prefijo que quitar."));
        }
        vec![json!({"path_prefix": "/", "service_id": resolve::id(&service), "strip_prefix": false})]
    } else {
        routes_body(&api, &org, &a.routes, &a.strip).await?
    };
    let body = json!({"hostname": host, "routes": routes});
    if a.dry_run {
        return dry_run_with(ctx, "domains add", "POST", &domains_path(&org.id), Some(body), json!({"limit": limit, "used": used}));
    }
    let data = api.post(&domains_path(&org.id), &body).await.map_err(|e| crate::api::explain_scope(e, "añadir dominios"))?;
    ui::success(&format!("Dominio {host} añadido (pending_dns). Crea los dos registros DNS de abajo y luego: fdt domains verify {host} --wait"));
    ctx.out.print(&data, || detail(&data))
}

pub async fn set_routes(ctx: &Ctx, query: String, routes: Vec<String>, strip: Vec<String>, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let domain = find(&api, &org, &query).await?;
    let body = json!({"routes": routes_body(&api, &org, &routes, &strip).await?});
    let path = format!("{}/routes", domain_path(&org.id, &resolve::id(&domain)));
    if dry {
        return dry_run(ctx, "domains routes set", "PUT", &path, Some(body));
    }
    let data = api.put(&path, &body).await?;
    ui::success(&format!("Rutas de {} cambiadas: {}", s(&data, "hostname"), routes_summary(&data)));
    ctx.out.print(&data, || detail(&data))
}

pub async fn verify(ctx: &Ctx, query: String, wait: bool, timeout: std::time::Duration) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let domain = find(&api, &org, &query).await?;
    let base = domain_path(&org.id, &resolve::id(&domain));
    let host = s(&domain, "hostname");
    let mut data = check(&api, &base, &domain, true).await?;
    if wait {
        let deadline = Instant::now() + timeout;
        let mut last_verify = Instant::now();
        loop {
            match data["status"].as_str().unwrap_or_default() {
                "active" => break,
                "failed" => {
                    let code = s(&data, "last_error");
                    return Err(Failure::new(Kind::Error, format!("El dominio {host} quedó en failed: {}", last_error_help(&code)))
                        .hint(format!("fdt domains show {host}"))
                        .details(json!({"status": "failed", "last_error": code}))
                        .into());
                }
                _ => {}
            }
            if Instant::now() > deadline {
                let missing: Vec<String> = data["dns_records"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r["ok"] != true)
                    .map(|r| format!("{} {} → {}", s(r, "type"), s(r, "name"), s(r, "value")))
                    .collect();
                let status = s(&data, "status");
                let mut message = format!("{host} sigue en {status} al acabar --timeout ({}).", status_help(&status));
                if !missing.is_empty() {
                    message.push_str(&format!(" Faltan: {}.", missing.join("; ")));
                }
                return Err(Failure::new(Kind::Timeout, message)
                    .hint(format!("fdt domains show {host} (Core sigue comprobando solo; vuelve a mirar más tarde)"))
                    .details(json!({"status": status, "missing_records": missing}))
                    .into());
            }
            tokio::time::sleep(super::poll_unit() * 10).await;
            // While the DNS is missing, ask for a check now and then (at most
            // one every 10 s per domain on Core's side); otherwise just read.
            let pending = data["status"] == "pending_dns";
            if pending && last_verify.elapsed() >= super::poll_unit() * 30 {
                last_verify = Instant::now();
                data = check(&api, &base, &domain, false).await?;
            } else {
                data = api.get(&base).await?;
            }
        }
        ui::success(&format!("{host} está activo con HTTPS."));
    }
    ctx.out.print(&data, || detail(&data))
}

/// `POST …/verify`. A 429 (`deploy.verify_too_soon`) when following is not an
/// error: the domain is read instead.
async fn check(api: &Api, base: &str, domain: &Value, first: bool) -> Result<Value> {
    match api.call(reqwest::Method::POST, &format!("{base}/verify"), None).await {
        Ok(data) => Ok(data),
        Err(e) if !first && crate::failure::failure_of(&e).and_then(|f| f.scope.as_deref()) == Some("deploy.verify_too_soon") => {
            api.get(base).await
        }
        Err(e) => Err(if crate::failure::failure_of(&e).and_then(|f| f.scope.as_deref()) == Some("deploy.verify_too_soon") {
            let mut f = crate::failure::failure_of(&e).cloned().unwrap_or_else(|| Failure::new(Kind::Api, "verify_too_soon"));
            f.hint = Some(format!("espera 10 s; o fdt domains show {} para ver la última comprobación", s(domain, "hostname")));
            f.into()
        } else {
            e
        }),
    }
}

pub async fn remove(ctx: &Ctx, query: String, confirm: Option<String>, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let domain = find(&api, &org, &query).await?;
    let host = s(&domain, "hostname");
    let path = domain_path(&org.id, &resolve::id(&domain));
    ui::warn("El dominio deja de servir tráfico desde Foundathyon. Los registros DNS del proveedor no se borran: quítalos tú.");
    // Also in a dry run: it would pass where the real one is refused otherwise.
    ctx.confirm(&host, confirm.as_deref(), "eliminar el dominio")?;
    if dry {
        return dry_run(ctx, "domains remove", "DELETE", &path, None);
    }
    api.delete(&path).await?;
    ui::success(&format!("Dominio {host} eliminado; el nombre queda libre."));
    ctx.out.print(&json!({"ok": true, "deleted": resolve::id(&domain), "hostname": host}), String::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames_are_cleaned_and_urls_refused() {
        assert_eq!(hostname(" App.Acme.COM. ").unwrap(), "app.acme.com");
        for bad in ["https://acme.com", "acme.com/api", "*.acme.com", "localhost", "acme.com:443"] {
            assert!(hostname(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn prefixes_follow_core_rules() {
        for good in ["/", "/api", "/v1/users", "/a.b_c~d-e"] {
            assert!(PREFIX.is_match(good), "{good}");
        }
        for bad in ["", "api", "/api/", "//", "/a b", "/ñ"] {
            assert!(!PREFIX.is_match(bad), "{bad}");
        }
    }

    #[test]
    fn every_status_and_error_has_an_explanation() {
        for st in ["pending_dns", "issuing", "active", "dns_disconnected", "failed"] {
            assert!(!status_help(st).is_empty(), "{st}");
        }
        assert!(last_error_help("caa_blocks_letsencrypt").contains("letsencrypt.org"));
        assert_eq!(last_error_help("nuevo"), "código nuevo");
    }

    #[test]
    fn the_route_summary_marks_stripped_prefixes() {
        let d = json!({"routes": [
            {"path_prefix": "/", "service_name": "web", "strip_prefix": false},
            {"path_prefix": "/api", "service_name": "api", "strip_prefix": true}
        ]});
        assert_eq!(routes_summary(&d), "/ → web · /api → api (sin prefijo)");
    }
}
