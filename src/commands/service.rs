//! `fdt service list|show|create|update|delete|setup|diagnose`.

use super::service_path;
use crate::api::enc;
use crate::cli::{ServiceCreate, ServiceUpdate};
use crate::context::{Ctx, dry_run, dry_run_with};
use crate::envfile;
use crate::environments as envs;
use crate::failure::{Failure, Kind, fail};
use crate::output::{fields, path, s, when};
use crate::{resolve, sizes, ui};
use anyhow::{Context as _, Result};
use reqwest::Method;
use serde_json::{Value, json};

pub fn rows(services: &[Value]) -> Vec<Vec<String>> {
    services
        .iter()
        .map(|v| {
            vec![
                s(v, "slug"),
                ui::status(&s(v, "status")),
                s(v, "url"),
                trigger(v),
                s(v, "current_version"),
                ui::deployment_status(&v["latest_deployment"]),
                when(&v["latest_deployment"], "created_at"),
            ]
        })
        .collect()
}

pub const HEADERS: [&str; 7] = ["servicio", "estado", "url", "trigger", "versión", "último deploy", "cuándo"];

/// `branch` or `tag` (a Core without triggers: `-`).
pub fn trigger(v: &Value) -> String {
    s(v, "trigger")
}

/// Services of the org, or only those whose app is in `project`.
pub async fn of_project(api: &crate::api::Api, org: &str, project: Option<&Value>) -> Result<Vec<Value>> {
    let services = resolve::services(api, org).await?;
    let Some(project) = project else { return Ok(services) };
    let apps: Vec<String> = resolve::project_apps(api, org, &resolve::id(project)).await?.iter().map(resolve::id).collect();
    Ok(services.into_iter().filter(|s| s["app_id"].as_str().is_some_and(|a| apps.iter().any(|x| x == a))).collect())
}

pub async fn list(ctx: &Ctx, project: Option<String>) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let project = ctx.project_opt(&api, &org, project.as_deref()).await?;
    let scope = ctx.environment_scope(&api, &org, project.as_ref()).await?;
    let mut services = of_project(&api, &org.id, project.as_ref()).await?;
    if let Some(sc) = &scope {
        sc.note();
        services.retain(|v| sc.has_service(v));
    }
    let services = Value::Array(services);
    warn_paused(services.as_array().map_or(&[], |v| v));
    ctx.out.print(&services, || ui::table(&HEADERS, &rows(services.as_array().map_or(&[], |v| v))))
}

/// What a paused service looks like from outside: its URL answers a generic
/// 502 from the edge, which says nothing about the pause.
pub fn paused_note(v: &Value) -> Option<String> {
    (v["status"] == "paused").then(|| {
        let since = v["paused_at"].as_str().map(|_| format!(" desde {}", when(v, "paused_at"))).unwrap_or_default();
        format!(
            "{} está pausado{since} (0 contenedores): su URL responde 502 hasta fdt service resume {} --wait.",
            s(v, "slug"),
            s(v, "slug")
        )
    })
}

/// Says it on stderr for each paused service.
pub fn warn_paused(services: &[Value]) {
    for v in services {
        if let Some(note) = paused_note(v) {
            ui::warn(&note);
        }
    }
}

pub fn detail(v: &Value) -> String {
    let mut text = fields(&[
        ("servicio", format!("{} ({})", s(v, "name"), s(v, "slug"))),
        ("id", s(v, "id")),
        ("estado", ui::status(&s(v, "status"))),
        ("url", s(v, "url")),
        ("repo", path(v, "app.repository_full_name")),
        ("rama", s(v, "branch")),
        ("trigger", trigger_detail(v)),
        ("versión", s(v, "current_version")),
        ("puerto", s(v, "port")),
        ("memoria", format!("{} MB", s(v, "memory_mb"))),
        ("healthcheck", s(v, "health_path")),
        ("dockerfile", format!("{} (contexto {})", s(v, "dockerfile_path"), s(v, "build_context"))),
        ("workflow", format!("{} · {}", s(v, "workflow_mode"), s(v, "workflow_status"))),
        ("auto deploy", s(v, "auto_deploy")),
        ("imagen", s(v, "image_reference")),
        (
            "último deploy",
            format!(
                "{} {} {}",
                ui::deployment_status(&v["latest_deployment"]),
                path(v, "latest_deployment.source"),
                when(&v["latest_deployment"], "created_at")
            ),
        ),
    ]);
    if let Some(note) = paused_note(v) {
        text.push_str(&format!("\n\n{note}"));
    }
    text
}

/// What the trigger means, in the detail view.
fn trigger_detail(v: &Value) -> String {
    match v["trigger"].as_str() {
        Some("tag") => "tag (solo despliega versiones: fdt deploy <versión>)".to_owned(),
        Some("branch") if v["auto_deploy"] == false => format!("branch (sin auto deploy: fdt deploy {})", s(v, "slug")),
        Some("branch") => format!("branch (cada push a {} despliega)", s(v, "branch")),
        _ => "-".to_owned(),
    }
}

pub async fn show(ctx: &Ctx, query: Option<String>) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let data = api.get(&service_path(&org.id, &resolve::id(&service))).await?;
    if ctx.out.json {
        warn_paused(std::slice::from_ref(&data));
    }
    ctx.out.print(&data, || detail(&data))
}

fn pairs(items: &[String], secret: bool) -> Result<Vec<Value>> {
    items
        .iter()
        .map(|item| {
            let (k, v) = item
                .split_once('=')
                .ok_or_else(|| fail(Kind::Usage, format!("«{item}» no es KEY=VALUE")))?;
            if !envfile::valid_key(k) {
                return Err(fail(Kind::Usage, format!("nombre de variable inválido: {k}")));
            }
            Ok(json!({"key": k, "value": v, "is_secret": secret}))
        })
        .collect()
}

/// Subdomains that belong to Foundathyon: Core's `ReservedSlugs`
/// (internal/context/v1/deploy/domain/entities). 400 `deploy.slug_reserved`.
pub const RESERVED_SLUGS: [&str; 25] = [
    "www", "api", "admin", "app", "db", "registry", "mail", "status", "docs", "foundathyon", "accounts", "auth", "core",
    "gateway", "dashboard", "cdn", "static", "assets", "help", "support", "blog", "smtp", "ftp", "ns1", "ns2",
];

/// Core's `SubdomainPrefixRe`: [a-z0-9-], at least one, no hyphen at either end.
fn valid_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && !prefix.starts_with('-')
        && !prefix.ends_with('-')
        && prefix.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Core's `SlugProblem`: a DNS label of 3 to 63 (`SlugRe`), and not reserved.
pub fn slug_problem(slug: &str) -> Option<&'static str> {
    let label = slug.len() >= 3
        && slug.len() <= 63
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !label {
        Some("invalid")
    } else if RESERVED_SLUGS.contains(&slug) {
        Some("reserved")
    } else {
        None
    }
}

/// The subdomain checks Core makes, before sending anything. `suffix` is the
/// org's (`GET …/deploy/subdomain`), when fdt could read it.
fn check_subdomain(prefix: &str, suffix: Option<&str>) -> Result<Option<String>> {
    let reserved = || {
        let mut f = Failure::new(
            Kind::Usage,
            format!("El subdominio «{prefix}» es de Foundathyon (reservado): elige otro."),
        )
        .hint("www, api, admin, app, db, registry, docs, auth… están reservados: p. ej. tienda-web".to_owned());
        f.scope = Some("deploy.slug_reserved".into());
        anyhow::Error::from(f)
    };
    if RESERVED_SLUGS.contains(&prefix) && suffix.is_none() {
        return Err(reserved());
    }
    if !valid_prefix(prefix) {
        let mut f = Failure::new(
            Kind::Usage,
            format!("Subdominio inválido «{prefix}»: solo a-z, 0-9 y -, sin guion al principio ni al final."),
        );
        f.scope = Some("deploy.subdomain_invalid".into());
        return Err(f.into());
    }
    let Some(suffix) = suffix else { return Ok(None) };
    let slug = format!("{prefix}-{suffix}");
    match slug_problem(&slug) {
        Some("reserved") => Err(reserved()),
        Some(_) => {
            let mut f = Failure::new(
                Kind::Usage,
                format!("El subdominio «{slug}» no es válido: con el sufijo de la organización tiene que tener de 3 a 63 caracteres."),
            );
            f.scope = Some("deploy.subdomain_invalid".into());
            Err(f.into())
        }
        None => Ok(Some(slug)),
    }
}

/// The memory sizes the org's plan allows (`meta.limits.service_memory_mb_options`), if the API says.
fn memory_options(meta: &Value) -> Vec<u64> {
    meta["limits"]["service_memory_mb_options"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

fn check_memory(memory: u32, options: &[u64]) -> Result<()> {
    if options.is_empty() || options.contains(&u64::from(memory)) {
        return Ok(());
    }
    let list = options.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
    let mut f = Failure::new(
        Kind::Quota,
        format!("El plan de la organización no permite {memory} MB por servicio: elige {list} (--size o --memory)."),
    )
    .hint(format!(
        "--size {} · o compra un extra de ese tamaño en el panel (Plan y facturación) o sube de plan; fdt addons list",
        crate::sizes::service_code(options[0] as u32).map_or_else(|| options[0].to_string(), |c| crate::sizes::letter(c).to_lowercase())
    ))
    .details(json!({"memory_mb": memory, "service_memory_mb_options": options}));
    f.scope = Some("quota.deploy.service_memory".into());
    Err(f.into())
}

/// The org's subdomain suffix and apps domain (`GET …/deploy/subdomain`); any member may read it.
async fn subdomain_info(api: &crate::api::Api, org: &str) -> Option<(String, String)> {
    let sub = api.get(&format!("/organizations/{}/deploy/subdomain", enc(org))).await.ok()?;
    Some((sub["suffix"].as_str()?.to_owned(), sub["domain"].as_str()?.to_owned()))
}

/// Core's `SlugBase`: the repo name as [a-z0-9-], at most 23 characters, or `app`.
fn slug_base(repo: &str) -> String {
    let mut base = String::new();
    for c in repo.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            base.push(c);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let mut base = base.trim_matches('-').to_owned();
    base.truncate(23);
    let base = base.trim_end_matches('-').to_owned();
    if base.is_empty() { "app".into() } else { base }
}

fn configure_path(org: &str, app: &str) -> String {
    format!("/organizations/{}/apps/{}/deploy/configure", enc(org), enc(app))
}

/// `POST …/apps/{app}/deploy/services`: another service of an app that has one.
fn add_service_path(org: &str, app: &str) -> String {
    format!("/organizations/{}/apps/{}/deploy/services", enc(org), enc(app))
}

/// The live services of the app: by `app_id`, or the one the app points at.
pub fn services_of_app<'a>(services: &'a [Value], app: &Value) -> Vec<&'a Value> {
    let id = resolve::id(app);
    let mine: Vec<&Value> = services
        .iter()
        .filter(|v| v["status"] != "deleting" && v["app_id"].as_str() == Some(id.as_str()))
        .collect();
    if !mine.is_empty() {
        return mine;
    }
    app["deploy_service"]["id"]
        .as_str()
        .and_then(|linked| services.iter().find(|v| v["id"].as_str() == Some(linked)))
        .into_iter()
        .collect()
}

/// What `service create` does with the app's services, the environment in
/// use and `--name`.
#[derive(Debug, PartialEq)]
enum Plan {
    /// `--if-not-exists` found it.
    Reuse(Value),
    /// The app has no service: `configure` creates the first.
    First,
    /// The app has one and a name and an environment were given: another one.
    Another,
}

/// Core compares names without case or surrounding spaces.
fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

pub fn in_environment(service: &Value, env: &Value) -> bool {
    service["environment_id"].as_str().is_some_and(|e| Some(e) == env["id"].as_str())
        || envs::ids(env, "deploy_service_ids").contains(&resolve::id(service).as_str())
}

fn decide(existing: &[&Value], env: Option<&Value>, name: Option<&str>, if_not_exists: bool, repo: &str) -> Result<Plan> {
    if existing.is_empty() {
        return Ok(Plan::First);
    }
    let label = |v: &Value| format!("{} ({})", s(v, "slug"), s(v, "name"));
    if if_not_exists {
        let matching: Vec<&&Value> = existing
            .iter()
            .filter(|v| env.is_none_or(|e| in_environment(v, e)) && name.is_none_or(|n| v["name"].as_str().is_some_and(|x| same_name(x, n))))
            .collect();
        match matching.as_slice() {
            [one] => return Ok(Plan::Reuse((**one).clone())),
            [] => {}
            several => {
                return Err(Failure::new(
                    Kind::Ambiguous,
                    format!("La app {repo} tiene {} servicios que encajan: --if-not-exists no sabe cuál devolver.", several.len()),
                )
                .details(json!({"candidates": several.iter().map(|v| label(v)).collect::<Vec<_>>()}))
                .hint("di cuál con --environment <env> y/o --name <nombre> (fdt service list --json muestra environment_id y name)")
                .into());
            }
        }
    }
    if env.is_some() && name.is_some() {
        return Ok(Plan::Another);
    }
    let first = existing[0];
    let missing = match (env.is_some(), name.is_some()) {
        (false, false) => "--name y --environment",
        (true, false) => "--name",
        _ => "--environment",
    };
    let mut f = Failure::new(
        Kind::Error,
        format!(
            "La app {repo} ya tiene {}: {}. Para crear otro servicio de la app falta {missing}.",
            if existing.len() == 1 { "un servicio".to_owned() } else { format!("{} servicios", existing.len()) },
            existing.iter().map(|v| label(v)).collect::<Vec<_>>().join(", ")
        ),
    )
    .hint(format!(
        "--if-not-exists para reutilizarlo, --name <nombre> --environment <env> para otro servicio de la app, o fdt service update {}",
        s(first, "slug")
    ))
    .details(json!({"service": first, "services": existing}));
    f.scope = Some("fdt.service_exists".into());
    Err(f.into())
}

/// The environment the new service goes to, when one is in use: looked for
/// in `--project`, else in the linked project and the app's projects.
async fn creation_environment(ctx: &Ctx, api: &crate::api::Api, org: &crate::config::OrgRef, app: &Value, project: Option<&Value>) -> Result<Option<Value>> {
    let Some(choice) = ctx.environment_choice(org, project) else { return Ok(None) };
    let linked = ctx.project_opt(api, org, None).await?;
    let candidates: Vec<Value> = match project {
        Some(p) => vec![p.clone()],
        None => {
            let owners: Vec<&str> = app["project_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let mut list: Vec<Value> = linked.iter().cloned().collect();
            if !owners.is_empty() {
                for p in resolve::projects(api, &org.id).await? {
                    let id = resolve::id(&p);
                    if owners.contains(&id.as_str()) && !list.iter().any(|x| resolve::id(x) == id) {
                        list.push(p);
                    }
                }
            }
            list
        }
    };
    if candidates.is_empty() {
        return Err(ctx.need(
            "--project <proyecto>",
            &format!("el environment «{}» ({}) es de un proyecto y la app no está en ninguno", choice.query, choice.source.label()),
        ));
    }
    let prefer = linked.as_ref().map(resolve::id);
    Ok(Some(envs::target(api, &candidates, &choice.query, prefer.as_deref()).await?.1))
}

/// Creates the app's service the way the panel does: the first one with
/// `POST …/apps/{app}/deploy/configure`, another one (with `--name` and an
/// environment) with `POST …/apps/{app}/deploy/services`.
pub async fn create(ctx: &Ctx, a: ServiceCreate) -> Result<()> {
    let prefix = a.subdomain.as_deref().map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty());
    // Before any call: a malformed subdomain never reaches Core.
    if let Some(p) = &prefix {
        check_subdomain(p, None).or_else(|e| match crate::failure::failure_of(&e) {
            // `api` alone is reserved, `api-<suffix>` is not: decide once the suffix is known.
            Some(f) if f.scope.as_deref() == Some("deploy.slug_reserved") => Ok(None),
            _ => Err(e),
        })?;
    }
    if a.port == Some(0) {
        return Err(fail(Kind::Usage, "--port tiene que estar entre 1 y 65535."));
    }
    let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let memory = sizes::service_memory(a.memory, a.size)?;
    let (api, org) = super::org_api(ctx).await?;
    let app = match (&a.repo, &a.app) {
        (Some(q), _) | (None, Some(q)) => resolve::app(&resolve::apps(&api, &org.id).await?, q)?,
        (None, None) if ctx.interactive => {
            let apps = resolve::apps(&api, &org.id).await?;
            if apps.is_empty() {
                return Err(fail(Kind::NotFound, "La organización no tiene apps: vincula GitHub en el panel."));
            }
            let labels: Vec<String> = apps.iter().map(|x| path(x, "repository.full_name")).collect();
            apps[ui::select("Repo", &labels)?].clone()
        }
        (None, None) => return Err(ctx.need("--repo <owner/nombre> (o --app)", "el servicio despliega el repo de una app")),
    };
    let repo = app["repository"]["full_name"].as_str().map_or_else(|| s(&app, "name"), str::to_owned);
    let (services, meta) = resolve::services_with_meta(&api, &org.id).await?;
    let project = match &a.project {
        Some(p) => Some(resolve::project(&api, &org.id, p).await?),
        None => None,
    };
    let environment = creation_environment(ctx, &api, &org, &app, project.as_ref()).await?;
    let existing = services_of_app(&services, &app);
    let plan = decide(&existing, environment.as_ref(), name, a.if_not_exists, &repo)?;
    if let Plan::Reuse(found) = &plan {
        ui::info(&format!("La app {repo} ya tenía el servicio «{}» ({}).", s(found, "slug"), s(found, "url")));
        let mut out = found.clone();
        out["created"] = json!(false);
        return ctx.out.print(&out, || detail(found));
    }
    let another = plan == Plan::Another;
    let tag = a.trigger.as_deref() == Some("tag");
    if tag && a.first_deploy.as_ref().is_some_and(|f| f["mode"] == "build") {
        let mut f = Failure::new(
            Kind::Usage,
            "--first-deploy build no va con --trigger tag: un servicio tag no despliega builds de la rama. Usa --first-deploy image:<versión> o none.",
        );
        f.scope = Some("deploy.invalid_first_deploy".into());
        return Err(f.into());
    }
    if a.first_deploy.is_some() && !another {
        return Err(fail(
            Kind::Usage,
            "--first-deploy solo vale al crear otro servicio de una app que ya tiene uno (--name y --environment): el primero arranca con el commit del workflow.",
        ));
    }
    if another
        && let (Some(n), Some(taken)) = (name, services.iter().find(|v| v["status"] != "deleting" && v["name"].as_str().is_some_and(|x| same_name(x, name.unwrap_or_default()))))
    {
        let mut f = Failure::new(Kind::Error, format!("Ya hay un servicio llamado «{n}» en la organización ({}): el nombre es único.", s(taken, "slug")))
            .hint("elige otro --name (p. ej. <app>-<environment>)".to_owned());
        f.scope = Some("deploy.service_name_taken".into());
        return Err(f.into());
    }
    let options = memory_options(&meta);
    // The size the new service gets: the one asked for, 256 MB for the first
    // service of the app, the first service's for another one.
    let size_mb = memory.or_else(|| match another {
        false => Some(256),
        true => existing.first().and_then(|v| v["memory_mb"].as_u64()).and_then(|m| u32::try_from(m).ok()),
    });
    let estimate = match size_mb {
        Some(m) => sizes::service_estimate(&api, &org.id, m).await,
        None => None,
    };
    match &estimate {
        // Core reports the extras: what it will do with this size, before
        // sending anything. fdt never buys one.
        Some(e) => {
            ui::info(&e.line());
            if let Some(f) = e.failure() {
                return Err(f.into());
            }
        }
        None if !another || memory.is_some() => check_memory(memory.unwrap_or(256), &options)?,
        None => {}
    }
    let sub = subdomain_info(&api, &org.id).await;
    // Without the suffix (the read failed) Core makes the last check.
    let slug = match (&prefix, &sub) {
        (Some(p), Some((suffix, _))) => check_subdomain(p, Some(suffix))?,
        _ => None,
    };
    if let Some(taken) = slug.as_ref().and_then(|sl| services.iter().find(|v| v["slug"].as_str() == Some(sl.as_str()))) {
        let mut f = Failure::new(
            Kind::Error,
            format!("El subdominio «{}» ya es del servicio «{}».", s(taken, "slug"), s(taken, "name")),
        )
        .hint("elige otro subdominio".to_owned());
        f.scope = Some("deploy.slug_taken".into());
        return Err(f.into());
    }

    let mut env = pairs(&a.env, false)?;
    env.extend(pairs(&a.secrets, true)?);
    if !a.secrets.is_empty() {
        ui::warn("Los valores de --secret quedan en el historial del shell y en la lista de procesos: usa --secret-from-env o --secret-from-file.");
    }
    for item in &a.secrets_from_env {
        let (key, var) = item.split_once('=').unwrap_or((item.as_str(), item.as_str()));
        if !envfile::valid_key(key) {
            return Err(fail(Kind::Usage, format!("nombre de variable inválido: {key}")));
        }
        let value = std::env::var(var)
            .map_err(|_| ctx.need(&format!("la variable de entorno {var}"), &format!("--secret-from-env {item} la lee de tu entorno")))?;
        env.push(json!({"key": key, "value": value, "is_secret": true}));
    }
    for item in &a.secrets_from_file {
        let (key, file) = item
            .split_once('=')
            .ok_or_else(|| fail(Kind::Usage, format!("«{item}» no es KEY=RUTA")))?;
        if !envfile::valid_key(key) {
            return Err(fail(Kind::Usage, format!("nombre de variable inválido: {key}")));
        }
        let value = std::fs::read_to_string(file).with_context(|| format!("no se pudo leer {file}"))?;
        env.push(json!({"key": key, "value": value.trim_end_matches(['\n', '\r']), "is_secret": true}));
    }
    // The first service gets the defaults; another one inherits port and
    // memory from the first (and its workflow mode: Core takes no other).
    let mut body = if another {
        json!({"environment_id": environment.as_ref().map(resolve::id), "name": name, "auto_deploy": !a.no_auto_deploy})
    } else {
        json!({
            "port": a.port.unwrap_or(3000), "memory_mb": memory.unwrap_or(256), "auto_deploy": !a.no_auto_deploy,
            "workflow_mode": a.workflow_mode,
        })
    };
    if another {
        for (key, value) in [("port", a.port.map(|p| json!(p))), ("memory_mb", memory.map(|m| json!(m)))] {
            if let Some(v) = value {
                body[key] = v;
            }
        }
    } else if let Some(e) = &environment {
        body["environment_id"] = json!(resolve::id(e));
    }
    for (key, value) in [
        ("subdomain", prefix.clone()),
        ("name", if another { None } else { name.map(str::to_owned) }),
        ("branch", a.branch.clone()),
        ("health_path", a.health_path.clone()),
        ("dockerfile_path", a.dockerfile.clone()),
        ("build_context", a.build_context.clone()),
        ("trigger", a.trigger.clone()),
    ] {
        if let Some(v) = value {
            body[key] = json!(v);
        }
    }
    if !env.is_empty() {
        body["env"] = json!(env);
    }
    if let Some(first) = &a.first_deploy {
        body["first_deploy"] = first.clone();
    }
    let link_path = project
        .as_ref()
        .map(|p| format!("/organizations/{}/projects/{}/apps", enc(&org.id), enc(&resolve::id(p))));
    let path_ = if another { add_service_path(&org.id, &resolve::id(&app)) } else { configure_path(&org.id, &resolve::id(&app)) };
    let place = environment.as_ref().map(|e| format!(" en el environment «{}»", s(e, "name"))).unwrap_or_default();
    if a.dry_run {
        let mut shown = body.clone();
        // get_mut, not shown["env"]: indexing a missing key inserts "env": null,
        // and the dry run would show a field the real request never sends.
        if let Some(vars) = shown.get_mut("env").and_then(Value::as_array_mut) {
            for v in vars.iter_mut().filter(|v| v["is_secret"] == true) {
                v["value"] = json!("••••••");
            }
        }
        if let Some(link) = &link_path {
            ui::info(&format!("También: POST {link} {{app_id}}"));
        }
        if another {
            ui::info(&format!(
                "La app ya tiene servicio: se crea OTRO, «{}»{place}, con el Dockerfile, la imagen, el workflow_mode y el secreto del registry del primero.",
                name.unwrap_or_default()
            ));
        }
        // With a subdomain the slug is <prefix>-<org suffix>, known now. The
        // first service without one gets <repo>-<8 random>; another one gets
        // <name>-<suffix>, or 8 random characters if that is taken.
        let base = if another { slug_base(name.unwrap_or_default()) } else { slug_base(repo.rsplit('/').next().unwrap_or(&repo)) };
        let (url, certain) = match (&slug, &sub) {
            (Some(sl), Some((_, domain))) => (Some(format!("https://{sl}.{domain}")), true),
            (None, Some((suffix, domain))) if another => (Some(format!("https://{base}-{suffix}.{domain}")), false),
            (None, Some((_, domain))) => (Some(format!("https://{base}-xxxxxxxx.{domain}")), false),
            _ => (None, false),
        };
        match (&url, certain) {
            (Some(u), true) => ui::info(&format!("URL: {u}")),
            (Some(u), false) if another => ui::info(&format!("URL: {u} (si ese subdominio está tomado, Core usa 8 letras al azar)")),
            (Some(u), false) => ui::info(&format!(
                "URL: {u} (Core elige las 8 letras al crear; para saberla antes pasa el subdominio: fdt service create <subdominio> …)"
            )),
            _ => ui::info("URL: no se pudo leer el sufijo de la organización (GET …/deploy/subdomain); Core la dirá al crear."),
        }
        if another && memory.is_none() {
            ui::info("Memoria y puerto: los del primer servicio de la app.");
        } else if options.is_empty() {
            ui::info(&format!("Memoria: {} MB (la API no dijo qué tamaños deja el plan).", memory.unwrap_or(256)));
        } else {
            ui::info(&format!(
                "Memoria: {} MB (el plan deja {} MB).",
                memory.unwrap_or(256),
                options.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")
            ));
        }
        if tag {
            ui::info(TAG_NOTE);
        }
        if !another {
            match a.workflow_mode.as_str() {
                "commit" => ui::warn("Con --workflow-mode commit Core hace commit del workflow en la rama: ese push lanza el primer build (con auto_deploy; el Dockerfile debe estar ya en la rama) y tu copia local queda atrás: haz git pull."),
                "pull_request" => ui::info("Con --workflow-mode pull_request Core abre un pull request con el workflow; el primer build llega al fusionarlo."),
                _ => ui::info("Con --workflow-mode manual Core no toca GitHub: después, fdt service install-workflow."),
            }
        }
        return dry_run_with(
            ctx,
            "service create",
            "POST",
            &path_,
            Some(shown),
            json!({
                "url": url, "url_certain": certain, "service_memory_mb_options": options, "repo": repo,
                "additional": another, "environment": environment, "size": estimate.as_ref().map(sizes::Estimate::json),
            }),
        );
    }
    if let Some(link) = &link_path {
        api.post(link, &json!({"app_id": resolve::id(&app)}))
            .await
            .map_err(|e| crate::api::explain_scope(e, "poner apps en proyectos"))
            .context("no se pudo poner la app en el proyecto")?;
    }
    let data = api
        .post(&path_, &body)
        .await
        .map_err(|e| crate::api::explain_scope(e, "crear servicios"))?;
    let service = &data["service"];
    let workflow = &data["workflow"];
    let slug = s(service, "slug");
    ui::success(&format!("Servicio «{slug}» creado{place}: {}", s(service, "url")));
    if another {
        report_additional(workflow, &data["first_deploy"], &slug, &s(service, "branch"));
    } else {
        match workflow["status"].as_str().unwrap_or_default() {
            "committed" => ui::info(&format!("Workflow en la rama {} (commit {}): el build arranca solo; síguelo con fdt deploys {slug}. Tu copia local queda atrás: haz git pull.", s(service, "branch"), path(workflow, "commit_sha").chars().take(7).collect::<String>())),
            "pull_request_open" => ui::info(&format!("Pull request con el workflow: {}. Al fusionarlo llega el primer build (fdt deploys {slug}).", s(workflow, "pull_request_url"))),
            "failed" => workflow_failed(workflow, &slug),
            _ => ui::info(&format!("Siguiente: fdt service install-workflow {slug} (sube antes el Dockerfile; con --mode commit haz después git pull), y fdt deploy {slug}")),
        }
    }
    if service["trigger"] == "tag" || (tag && service["trigger"].is_null()) {
        ui::info(TAG_NOTE);
    }
    let mut out = service.clone();
    out["workflow"] = workflow.clone();
    if !data["first_deploy"].is_null() {
        out["first_deploy"] = data["first_deploy"].clone();
    }
    out["created"] = json!(true);
    out["additional"] = json!(another);
    if let Some(e) = &estimate {
        out["size"] = e.json();
    }
    ctx.out.print(&out, || detail(service))
}

/// What a service with `trigger: tag` does and does not do.
const TAG_NOTE: &str = "Con --trigger tag el servicio no despliega con los pushes a su rama: crea una versión (fdt create-version <versión>, que construye la imagen sin desplegar) y despliégala con fdt deploy <versión>.";

fn workflow_failed(workflow: &Value, slug: &str) {
    ui::warn(&format!(
        "El servicio quedó creado, pero GitHub no aceptó el workflow: {} ({}). Reintenta con fdt service install-workflow {slug} --mode pull_request (o --mode commit) · fdt service diagnose {slug}",
        path(workflow, "error.message"),
        path(workflow, "error.code")
    ));
}

/// What happened after creating another service of the app: its workflow
/// (on its branch, with the first service's mode) and its first deploy.
fn report_additional(workflow: &Value, first: &Value, slug: &str, branch: &str) {
    match workflow["status"].as_str().unwrap_or_default() {
        "failed" => workflow_failed(workflow, slug),
        "committed" => ui::info(&format!("Workflow en la rama {branch}: si es la tuya, haz git pull.")),
        "pull_request_open" => ui::info(&format!("Pull request con el workflow para la rama {branch}: {}.", s(workflow, "pull_request_url"))),
        _ => {}
    }
    match first["status"].as_str().unwrap_or("none") {
        "queued" => ui::info(&format!("Primer deploy en cola con la imagen {}: fdt deploys {slug}.", s(first, "image"))),
        "dispatched" => ui::info(&format!("Build lanzado en {branch}: síguelo con fdt deploy {slug} --wait.")),
        "failed" => ui::warn(&format!(
            "El servicio quedó creado, pero su primer deploy no arrancó: {} ({}). Despliégalo con fdt deploy {slug} --wait.",
            path(first, "error.message"),
            path(first, "error.code")
        )),
        _ => ui::info(&format!("El servicio espera su primer deploy: fija sus variables (fdt env set … -s {slug}) y luego fdt deploy {slug} --wait.")),
    }
}

/// `fdt service move`: the service goes to another environment of its project.
pub async fn move_to(ctx: &Ctx, query: Option<String>, to: String, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let id = resolve::id(&service);
    let slug = s(&service, "slug");
    // The project is one of the app's (and the linked one first).
    let app_id = service["app_id"].as_str().unwrap_or_default();
    let owners: Vec<String> = resolve::apps(&api, &org.id)
        .await?
        .iter()
        .find(|x| resolve::id(x) == app_id)
        .and_then(|x| x["project_ids"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let linked = ctx.project_opt(&api, &org, None).await?.map(|p| resolve::id(&p));
    let mut projects: Vec<Value> = resolve::projects(&api, &org.id)
        .await?
        .into_iter()
        .filter(|p| owners.contains(&resolve::id(p)) || linked.as_deref() == Some(resolve::id(p).as_str()))
        .collect();
    projects.sort_by_key(|p| linked.as_deref() != Some(resolve::id(p).as_str()));
    let holding = envs::project_holding(&api, &projects, |e| in_environment(&service, e)).await?;
    let Some((project, _, current)) = holding else {
        return Err(Failure::new(Kind::NotFound, format!("No encuentro el proyecto del servicio «{slug}»: su app no está en ningún proyecto con environments.")).hint("fdt project show <proyecto> · fdt environment list -p <proyecto>").into());
    };
    let (_, target) = envs::target(&api, std::slice::from_ref(&project), &to, None).await?;
    super::move_resource(
        ctx,
        &api,
        super::Moved { action: "service move", kind: "servicio", name: &slug, key: "deploy_service_ids", id: &id, project: &project, target: &target, current: Some(current), dry },
    )
    .await
}

pub async fn update(ctx: &Ctx, a: ServiceUpdate) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, a.service.get().as_deref()).await?;
    let mut body = serde_json::Map::new();
    let mut put = |k: &str, v: Value| {
        body.insert(k.to_owned(), v);
    };
    if let Some(v) = a.name {
        put("name", json!(v));
    }
    if let Some(v) = a.branch {
        put("branch", json!(v));
    }
    if let Some(v) = a.port {
        put("port", json!(v));
    }
    if let Some(v) = sizes::service_memory(a.memory, a.size)? {
        let (_, meta) = resolve::services_with_meta(&api, &org.id).await?;
        check_memory(v, &memory_options(&meta))?;
        put("memory_mb", json!(v));
    }
    if let Some(v) = a.health_path {
        put("health_path", if v.trim().is_empty() { Value::Null } else { json!(v) });
    }
    if let Some(v) = a.dockerfile {
        put("dockerfile_path", json!(v));
    }
    if let Some(v) = a.build_context {
        put("build_context", json!(v));
    }
    if let Some(v) = a.auto_deploy {
        put("auto_deploy", json!(v));
    }
    if let Some(v) = a.workflow_mode {
        put("workflow_mode", json!(v));
    }
    if let Some(v) = &a.trigger {
        put("trigger", json!(v));
    }
    if body.is_empty() {
        return Err(fail(Kind::Usage, "No hay nada que cambiar: pasa al menos un flag (fdt service update --help)."));
    }
    let path = service_path(&org.id, &resolve::id(&service));
    let body = Value::Object(body);
    if a.dry_run {
        return dry_run(ctx, "service update", "PATCH", &path, Some(body));
    }
    let data = api.patch(&path, &body).await?;
    ui::success(&format!("Servicio «{}» actualizado.", s(&data, "slug")));
    if a.trigger.is_some() {
        report_trigger_change(&data);
    }
    ctx.out.print(&data, || detail(&data))
}

/// After a PATCH of `trigger`: what it means now and what Core did with the
/// shared workflow (`workflow`, only when its triggers changed).
fn report_trigger_change(data: &Value) {
    let slug = s(data, "slug");
    match data["trigger"].as_str() {
        Some("tag") => ui::info(&format!("«{slug}» ya no despliega con los pushes: fdt create-version <versión> y luego fdt deploy -s {slug} <versión>.")),
        Some("branch") => ui::info(&format!("«{slug}» vuelve a desplegar la rama {} con cada push (si tiene auto deploy).", s(data, "branch"))),
        _ => {}
    }
    let workflow = &data["workflow"];
    match workflow["status"].as_str() {
        Some("committed") => ui::info(&format!(
            "Core reescribió el workflow en las ramas de la app (commit {}): haz git pull antes de crear una versión, GitHub construye un tag con el workflow del commit etiquetado.",
            path(workflow, "commit_sha").chars().take(7).collect::<String>()
        )),
        Some("pull_request_open") => ui::info(&format!("Pull request con el workflow nuevo: {}. Fusiónalo antes de crear versiones.", s(workflow, "pull_request_url"))),
        Some("failed") => ui::warn(&format!(
            "El trigger cambió, pero GitHub no aceptó el workflow nuevo: {} ({}). Reinstálalo con fdt service install-workflow {slug}.",
            path(workflow, "error.message"),
            path(workflow, "error.code")
        )),
        _ => {}
    }
}

/// What deleting a service leaves in its GitHub repo, as the panel says it:
/// the workflow and the secret with the registry token, now revoked. `others`
/// is how many other live services the app keeps: they share the workflow
/// file and the secret, so there is nothing to remove (Core writes the
/// workflow again without the deleted service).
pub fn github_leftovers(service: &Value, others: usize) -> Value {
    const WORKFLOW: &str = ".github/workflows/foundathyon.yml";
    const SECRET: &str = "FOUNDATHYON_REGISTRY_TOKEN";
    let repo = service["app"]["repository_full_name"].as_str().filter(|r| !r.is_empty());
    let branch = service["branch"].as_str().filter(|b| !b.is_empty());
    let runs_on_push = service["auto_deploy"] != false;
    if others > 0 {
        return json!({
            "repository": repo,
            "workflow_path": WORKFLOW,
            "secret_name": SECRET,
            "shared_with": others,
            "remove": [],
        });
    }
    json!({
        "repository": repo,
        "workflow_path": WORKFLOW,
        "secret_name": SECRET,
        "runs_on_push": runs_on_push,
        "branch": branch,
        "remove": [
            format!("git rm {WORKFLOW} && git commit -m \"chore: remove Foundathyon deploy\" && git push"),
            format!("gh secret delete {SECRET} --repo {}", repo.unwrap_or("<dueño/repo>")),
        ],
    })
}

fn leftovers_message(l: &Value) -> String {
    if let Some(others) = l["shared_with"].as_u64() {
        let (noun, verb) = if others == 1 { ("otro servicio", "usa") } else { ("otros servicios", "usan") };
        return format!(
            "El workflow y el secreto {} del repo se quedan: {others} {noun} de la app los {verb}. No los quites.",
            s(l, "secret_name"),
        );
    }
    let repo = l["repository"].as_str().map(|r| format!(" {r}")).unwrap_or_default();
    let effect = match (l["runs_on_push"].as_bool(), l["branch"].as_str()) {
        (Some(true), Some(b)) => format!("cada push a {b} correrá ese workflow y fallará al entrar al registry"),
        (Some(true), None) => "cada push a la rama correrá ese workflow y fallará al entrar al registry".to_owned(),
        _ => "si alguien corre ese workflow, fallará al entrar al registry".to_owned(),
    };
    format!(
        "En el repo de GitHub{repo} se quedan {} y el secreto {} (su token queda revocado): {effect}. Quítalos con: {} · {} (o vuelve a configurar el deploy, que los reinstala con un token nuevo).",
        s(l, "workflow_path"),
        s(l, "secret_name"),
        l["remove"][0].as_str().unwrap_or_default(),
        l["remove"][1].as_str().unwrap_or_default(),
    )
}

/// How many other live services the app of `service` has. An org listing that
/// fails counts as none: the usual warning stays, which is the cautious side.
async fn other_services(api: &crate::api::Api, org: &str, service: &Value) -> usize {
    let (id, app) = (service["id"].as_str(), service["app_id"].as_str());
    let Some(app) = app.filter(|a| !a.is_empty()) else { return 0 };
    resolve::services(api, org)
        .await
        .unwrap_or_default()
        .iter()
        .filter(|o| o["app_id"].as_str() == Some(app) && o["id"].as_str() != id && o["status"] != "deleting")
        .count()
}

pub async fn delete(ctx: &Ctx, query: Option<String>, confirm: Option<String>, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    // The slug in --confirm is what protects it, also with the linked service.
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let slug = s(&service, "slug");
    let path = service_path(&org.id, &resolve::id(&service));
    // Also in a dry run: it would pass where the real one is refused otherwise.
    ctx.confirm(&slug, confirm.as_deref(), "borrar el servicio")?;
    let leftovers = github_leftovers(&service, other_services(&api, &org.id, &service).await);
    if dry {
        ui::warn(&leftovers_message(&leftovers));
        return dry_run_with(ctx, "service delete", "DELETE", &path, None, json!({"github_leftovers": leftovers}));
    }
    let mut data = api.delete(&path).await?;
    ui::success(&format!("Servicio «{slug}» en borrado (deleting): desaparece cuando el deployer confirma."));
    ui::warn(&leftovers_message(&leftovers));
    // Core writes the shared workflow again for the services that stay; if
    // GitHub refused, the file still lists this one.
    if data["workflow"]["status"] == "failed" {
        let why = data["workflow"]["error"]["message"].as_str().unwrap_or("GitHub no aceptó el commit");
        ui::warn(&format!("Core no pudo reescribir el workflow sin este servicio ({why}): reinstálalo desde otro servicio de la app."));
    }
    match &mut data {
        Value::Object(map) => {
            map.insert("github_leftovers".into(), leftovers);
        }
        other => *other = json!({"result": other.clone(), "github_leftovers": leftovers}),
    }
    ctx.out.print(&data, String::new)
}

/// Read-only: what the repo needs. Writing the workflow locally is the only side effect.
pub async fn setup(ctx: &Ctx, query: Option<String>, write: Option<std::path::PathBuf>) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let base = service_path(&org.id, &resolve::id(&service));
    let setup = api.get(&format!("{base}/setup")).await?;
    let mut out = json!({"setup": setup});
    if let Some(file) = write {
        let yaml = setup["workflow_yaml"].as_str().ok_or_else(|| fail(Kind::Api, "La API no devolvió workflow_yaml."))?;
        let target = if file.is_absolute() { file } else { ctx.cwd.join(file) };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, yaml).with_context(|| format!("no se pudo escribir {}", target.display()))?;
        ui::success(&format!("Workflow escrito en {}. Haz commit y push (y guarda el secreto {} en el repo).", target.display(), s(&setup, "secret_name")));
        out["written"] = json!(target);
    }
    ctx.out.print(&out, || {
        fields(&[
            ("servicio", s(&service, "slug")),
            ("workflow", s(&setup, "workflow_path")),
            ("imagen", s(&setup, "image_repository")),
            ("registry", format!("{} (usuario {})", s(&setup, "registry_host"), s(&setup, "registry_username"))),
            ("secreto del repo", s(&setup, "secret_name")),
            ("token vivo", if setup["registry_token"].is_null() { "ninguno".into() } else { path(&setup, "registry_token.id") }),
            ("Dockerfile sugerido", serde_json::to_string(&setup["recommended_dockerfile"]).unwrap_or_default()),
        ])
    })
}

pub async fn install_workflow(ctx: &Ctx, query: Option<String>, mode: Option<String>, dry: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let path_ = format!("{}/workflow", service_path(&org.id, &resolve::id(&service)));
    // Without --mode, the mode the service already has (commit or
    // pull_request); manual has no install, so commit (the panel's default).
    let configured = service["workflow_mode"].as_str().filter(|m| matches!(*m, "commit" | "pull_request"));
    let mode = mode.or_else(|| configured.map(str::to_owned)).unwrap_or_else(|| "commit".to_owned());
    if let Some(current) = configured
        && current != mode
    {
        ui::warn(&format!(
            "El servicio {} tiene workflow_mode {current}; esto lo instala con {mode} y deja el servicio en {mode}.",
            s(&service, "slug")
        ));
    }
    let body = json!({"workflow_mode": mode});
    if mode == "commit" {
        ui::warn(&format!(
            "Con --mode commit Core hace commit del workflow en la rama {}: ese push dispara un build (y un deploy si auto_deploy está activo), y tu copia local queda atrás: haz git pull antes de seguir.",
            s(&service, "branch")
        ));
    } else {
        ui::info("Con --mode pull_request Core abre un pull request; el build empieza cuando lo fusiones.");
    }
    if dry {
        return dry_run(ctx, "service install-workflow", "POST", &path_, Some(body));
    }
    let result = api.post(&path_, &body).await?;
    let error = &result["workflow"]["error"];
    if error.is_null() {
        ui::success(&format!("Workflow instalado ({}).", path(&result, "workflow.status")));
        if let Some(url) = result["workflow"]["pull_request_url"].as_str() {
            ui::info(&format!("Pull request: {url}"));
        }
    } else {
        return Err(Failure::new(
            Kind::Api,
            format!("GitHub no aceptó el workflow: {} ({})", s(error, "message"), s(error, "code")),
        )
        .details(json!({"workflow": result["workflow"]}))
        .hint(format!("fdt service diagnose {}", s(&service, "slug")))
        .into());
    }
    ctx.out.print(&result, String::new)
}

pub async fn rotate_registry_token(
    ctx: &Ctx,
    query: Option<String>,
    confirm: Option<String>,
    reveal: bool,
    output: Option<std::path::PathBuf>,
    dry: bool,
) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let slug = s(&service, "slug");
    let path_ = format!("{}/registry-token", service_path(&org.id, &resolve::id(&service)));
    ui::warn("Rotar crea un token fdr_ nuevo y REVOCA el anterior: el workflow del repo no podrá publicar imágenes hasta que guardes el nuevo en su secreto.");
    if dry {
        ctx.confirm(&slug, confirm.as_deref(), "revocar y rotar el token del registry del servicio")?;
        return dry_run(ctx, "service rotate-registry-token", "POST", &path_, None);
    }
    if !reveal && output.is_none() {
        return Err(Failure::new(
            Kind::MissingInput,
            "El token nuevo se muestra una sola vez: indica --output <archivo> (0600) o --reveal.",
        )
        .hint(format!("fdt service rotate-registry-token {slug} --confirm {slug} --output .fdr-token"))
        .into());
    }
    ctx.confirm(&slug, confirm.as_deref(), "revocar y rotar el token del registry del servicio")?;
    let mut token = api.call(Method::POST, &path_, None).await?;
    if let Some(file) = &output {
        crate::secrets::write_private(file, &format!("{}\n", s(&token, "secret")))?;
        ui::success(&format!("Token nuevo en {} (0600).", file.display()));
        token["secret"] = json!(crate::secrets::MASK);
        token["secret_file"] = json!(file);
    }
    let setup = api.get(&format!("{}/setup", service_path(&org.id, &resolve::id(&service)))).await.unwrap_or_default();
    ui::warn(&format!(
        "Guarda el token nuevo en el secreto {} del repo (o reinstala el workflow: fdt service install-workflow {slug}).",
        s(&setup, "secret_name")
    ));
    ctx.out.print(&token, || {
        fields(&[
            ("token", s(&token, "secret")),
            ("usuario", s(&token, "username")),
            ("registry", s(&token, "registry_host")),
            ("repositorio", s(&token, "repository")),
        ])
    })
}

/// `restart`, `pause` (destructive: confirm) and `resume` (may wait).
pub async fn lifecycle(
    ctx: &Ctx,
    query: Option<String>,
    action: &str,
    confirm: Option<String>,
    wait: Option<crate::cli::Wait>,
    dry: bool,
) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let slug = s(&service, "slug");
    let base = service_path(&org.id, &resolve::id(&service));
    let path_ = format!("{base}/{action}");
    if action == "pause" {
        if dry {
            ui::warn("Pausar deja el servicio en 0 contenedores: deja de responder hasta fdt service resume.");
        }
        // Also in a dry run: it would pass where the real one is refused otherwise.
        ctx.confirm(&slug, confirm.as_deref(), "pausar (0 contenedores) el servicio")?;
    }
    if dry {
        return dry_run(ctx, &format!("service {action}"), "POST", &path_, None);
    }
    let data = api.call(Method::POST, &path_, None).await?;
    match action {
        "restart" => ui::success(&format!("{slug} reiniciado con la misma imagen.")),
        "pause" => ui::success(&format!("{slug} pausado (0 contenedores). Reanuda con fdt service resume {slug}.")),
        _ => ui::info(&format!("{slug}: deployment {} en cola para reanudar.", s(&data, "id"))),
    }
    if action == "resume"
        && let Some(w) = wait.filter(|w| w.wait)
    {
        let done = super::deploy::wait_for(&api, &base, &resolve::id(&data), &slug, std::time::Instant::now() + w.timeout).await?;
        ui::success(&format!("{slug} está live."));
        return ctx.out.print(&done, String::new);
    }
    ctx.out.print(&data, String::new)
}

pub async fn diagnose(ctx: &Ctx, query: Option<String>, refresh: bool) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let service = ctx.service(&api, &org, query.as_deref()).await?;
    let q = if refresh { vec![("refresh".to_owned(), "true".to_owned())] } else { vec![] };
    let data = api.get_query(&format!("{}/diagnostics", service_path(&org.id, &resolve::id(&service))), &q).await?;
    ctx.out.print(&data, || {
        let rows: Vec<Vec<String>> = data["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| vec![s(c, "id"), ui::status(&s(c, "status")), s(c, "code")])
            .collect();
        format!(
            "{}\n\n{}\n{}",
            ui::table(&["check", "estado", "código"], &rows),
            s(&data, "summary"),
            data["next_step"].as_str().map(|n| format!("Siguiente paso: {n}")).unwrap_or_default()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_and_invalid_subdomains_are_refused_locally() {
        assert_eq!(slug_problem("api"), Some("reserved"));
        assert_eq!(slug_problem("ab"), Some("invalid"));
        assert_eq!(slug_problem("tienda-web"), None);
        // `api` alone is reserved; with the org suffix it is a different subdomain.
        assert!(check_subdomain("api", None).is_err());
        assert_eq!(check_subdomain("api", Some("acme")).unwrap().as_deref(), Some("api-acme"));
        assert!(check_subdomain("-web", Some("acme")).is_err());
        assert!(check_subdomain("Web_1", None).is_err());
        let long = "a".repeat(60);
        assert!(check_subdomain(&long, Some("acme")).is_err(), "more than 63 with the suffix");
    }

    #[test]
    fn memory_is_checked_against_the_plan() {
        assert!(check_memory(256, &[256]).is_ok());
        assert!(check_memory(512, &[]).is_ok(), "no options from the API: Core decides");
        let err = check_memory(512, &[256]).unwrap_err();
        let f = crate::failure::failure_of(&err).unwrap();
        assert_eq!(f.kind, Kind::Quota);
        assert_eq!(f.scope.as_deref(), Some("quota.deploy.service_memory"));
    }

    #[test]
    fn create_plans_first_another_reuse_or_refuses() {
        let prod = json!({"id": "s1", "slug": "web", "name": "web", "environment_id": "e-prod"});
        let dev = json!({"id": "s2", "slug": "web-dev", "name": "web-dev", "environment_id": "e-dev"});
        let e_dev = json!({"id": "e-dev", "name": "dev", "resources": {"deploy_service_ids": ["s2"]}});
        let e_qa = json!({"id": "e-qa", "name": "qa", "resources": {"deploy_service_ids": []}});
        let both = [&prod, &dev];
        assert_eq!(decide(&[], None, None, false, "r").unwrap(), Plan::First);
        assert_eq!(decide(&[], Some(&e_dev), None, true, "r").unwrap(), Plan::First);
        // An existing app: another one only with a name and an environment.
        assert_eq!(decide(&both, Some(&e_qa), Some("web-qa"), false, "r").unwrap(), Plan::Another);
        for (env, name) in [(None, None), (Some(&e_qa), None), (None, Some("web-qa"))] {
            let err = decide(&both, env, name, false, "r").unwrap_err();
            assert_eq!(crate::failure::failure_of(&err).unwrap().scope.as_deref(), Some("fdt.service_exists"));
        }
        // --if-not-exists finds the one of the environment and/or name…
        assert_eq!(decide(&both, Some(&e_dev), None, true, "r").unwrap(), Plan::Reuse(dev.clone()));
        assert_eq!(decide(&both, None, Some("WEB "), true, "r").unwrap(), Plan::Reuse(prod.clone()));
        assert_eq!(decide(&[&prod], None, None, true, "r").unwrap(), Plan::Reuse(prod.clone()));
        // …creates when none matches and it can…
        assert_eq!(decide(&both, Some(&e_qa), Some("web-qa"), true, "r").unwrap(), Plan::Another);
        // …and never picks one at random.
        let err = decide(&both, None, None, true, "r").unwrap_err();
        assert_eq!(crate::failure::failure_of(&err).unwrap().kind, Kind::Ambiguous);
    }

    #[test]
    fn slug_base_follows_core() {
        assert_eq!(slug_base("Deploy_Test.API"), "deploy-test-api");
        assert_eq!(slug_base("a-very-long-repository-name-indeed"), "a-very-long-repository");
        assert_eq!(slug_base("__"), "app");
    }
}
