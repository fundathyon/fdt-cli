//! Context (`use`, `link`, `unlink`, `context`, `status`, `doctor`), the raw
//! `api` call and `update`.

use crate::api::{Api, api_error};
use crate::config::{self, Link, OrgRef};
use crate::context::{Ctx, org_ref};
use crate::environments::{self, Choice, Scope, Source};
use crate::failure::{Failure, Kind, fail, failure_of, report};
use crate::output::{fields, s};
use crate::{resolve, secrets, ui};
use anyhow::{Context as _, Result};
use reqwest::Method;
use serde_json::{Value, json};
use std::io::Read as _;
use std::path::PathBuf;

pub async fn use_org(ctx: &mut Ctx, query: Option<String>) -> Result<()> {
    let api = ctx.api()?;
    let orgs = resolve::orgs(&api).await?;
    let org = match query.or_else(|| ctx.org_flag.clone()) {
        Some(q) => resolve::pick(&orgs, &q, &["name"], "organización", "fdt org list")?,
        None if ctx.interactive && !orgs.is_empty() => {
            let labels: Vec<String> = orgs.iter().map(|o| s(o, "name")).collect();
            orgs[ui::select("Organización", &labels)?].clone()
        }
        None => return Err(ctx.need("<org>", "fdt use <org>")),
    };
    let org = org_ref(&org);
    ctx.config.org = Some(org.clone());
    ctx.config.save(&ctx.home)?;
    ui::success(&format!("Organización activa: {}.", org.name));
    if let Some((path, link)) = &ctx.link
        && link.org.as_deref().is_some_and(|id| id != org.id)
    {
        ui::warn(&format!("Aquí manda {} (otra organización): fdt unlink para usar la activa.", path.display()));
    }
    ctx.out.print(&json!(org), String::new)
}

pub async fn link(ctx: &Ctx, project: Option<String>, service: Option<String>) -> Result<()> {
    let api = ctx.api()?;
    let org = ctx.org(&api).await?;
    // Everything is checked against the API before .fdt.toml is written.
    let org_data = api
        .get(&format!("/organizations/{}", crate::api::enc(&org.id)))
        .await
        .map_err(|e| e.context(format!("la organización {} no existe o no tienes acceso", org.name)))?;
    let org = OrgRef { id: org.id.clone(), name: org_data["name"].as_str().map_or(org.name.clone(), str::to_owned) };
    let project = match project {
        Some(q) => Some(resolve::project(&api, &org.id, &q).await?),
        None if ctx.interactive => {
            let projects = resolve::projects(&api, &org.id).await?;
            if projects.is_empty() {
                None
            } else {
                let mut labels: Vec<String> = projects.iter().map(|p| s(p, "name")).collect();
                labels.push("(ninguno)".into());
                let i = ui::select("Proyecto", &labels)?;
                projects.get(i).cloned()
            }
        }
        None => None,
    };
    let environment = link_environment(ctx, &api, &org, project.as_ref()).await?;
    // With an environment the service is looked for in it, and one outside it is refused.
    let scope = environment.as_ref().map(|e| Scope {
        choice: Choice { query: resolve::id(e), source: Source::Flag },
        environments: vec![e.clone()],
    });
    let service = match service {
        Some(q) => Some(resolve::service(&api, &org.id, &q, scope.as_ref()).await?),
        None => None,
    };
    // A service of another project would leave .fdt.toml pointing at two
    // things that do not go together.
    if let (Some(p), Some(v)) = (&project, &service) {
        let apps = resolve::project_apps(&api, &org.id, &resolve::id(p)).await?;
        let app = v["app_id"].as_str().unwrap_or_default();
        if !apps.iter().any(|a| resolve::id(a) == app) {
            return Err(Failure::new(
                Kind::Usage,
                format!("El servicio «{}» no es del proyecto «{}»: no se escribió .fdt.toml.", s(v, "slug"), s(p, "name")),
            )
            .hint(format!("fdt service list -p {} (o fdt service create … -p {} para crear uno ahí)", s(p, "name"), s(p, "name")))
            .into());
        }
    }
    let link = Link {
        org: Some(org.id.clone()),
        org_name: Some(org.name.clone()),
        project: project.as_ref().map(resolve::id),
        project_name: project.as_ref().map(|p| s(p, "name")),
        service: service.as_ref().map(resolve::id),
        service_name: service.as_ref().map(|v| s(v, "slug")),
        environment: environment.as_ref().map(resolve::id),
        environment_name: environment.as_ref().map(|e| s(e, "name")),
    };
    let path = config::link_target(&ctx.cwd);
    config::write_link(&path, &link)?;
    ui::success(&format!("{} apunta a {}{}{}{}.", path.display(), org.name,
        link.project_name.as_ref().map(|p| format!(" / {p}")).unwrap_or_default(),
        link.environment_name.as_ref().map(|e| format!(" / {e}")).unwrap_or_default(),
        link.service_name.as_ref().map(|p| format!(" / {p}")).unwrap_or_default()));
    ctx.out.print(&json!({"path": path, "link": link}), String::new)
}

/// The environment `fdt link` writes: `--environment` or `FDT_ENVIRONMENT`
/// (never the old `.fdt.toml`, which is being replaced), checked in the
/// project; at a terminal, asked when the project has several.
async fn link_environment(ctx: &Ctx, api: &Api, org: &OrgRef, project: Option<&Value>) -> Result<Option<Value>> {
    let choice = environments::choose(ctx.environment_flag.as_deref(), ctx.environment_var.as_deref(), None, &org.id);
    match (choice, project) {
        (Some(c), Some(p)) => {
            let view = environments::list(api, &resolve::id(p)).await?;
            let env = view.pick(&c.query, &s(p, "name"))?;
            view.require_enabled()?;
            Ok(Some(env))
        }
        (Some(c), None) => Err(ctx.need(
            "--project <proyecto>",
            &format!("el environment «{}» ({}) es de un proyecto", c.query, c.source.label()),
        )),
        (None, Some(p)) if ctx.interactive => {
            let view = environments::list(api, &resolve::id(p)).await?;
            if !view.enabled || view.environments.len() < 2 {
                return Ok(None);
            }
            let mut labels: Vec<String> = view
                .environments
                .iter()
                .map(|e| if e["is_default"] == true { format!("{} (por defecto)", s(e, "name")) } else { s(e, "name") })
                .collect();
            labels.push("(ninguno: todos los environments)".into());
            let i = ui::select("Environment", &labels)?;
            Ok(view.environments.get(i).cloned())
        }
        (None, _) => Ok(None),
    }
}

pub fn unlink(ctx: &Ctx) -> Result<()> {
    let Some((path, _)) = &ctx.link else {
        ui::info("No hay .fdt.toml en esta carpeta ni en las de arriba.");
        return ctx.out.print(&json!({"removed": null}), String::new);
    };
    std::fs::remove_file(path).with_context(|| format!("no se pudo borrar {}", path.display()))?;
    ui::success(&format!("{} borrado.", path.display()));
    ctx.out.print(&json!({"removed": path}), String::new)
}

/// Where the org comes from, without calling the API.
fn org_source(ctx: &Ctx) -> (Option<String>, &'static str) {
    if let Some(flag) = &ctx.org_flag {
        return (Some(flag.clone()), "--org / FDT_ORG");
    }
    if let Some(name) = ctx.link_value(|l| l.org_name.clone().or(l.org.clone())) {
        return (Some(name), ".fdt.toml");
    }
    if let Some(org) = &ctx.config.org {
        return (Some(org.name.clone()), "fdt use");
    }
    (None, "ninguna")
}

pub fn context(ctx: &Ctx) -> Result<()> {
    let token = ctx.token()?;
    let api_source = if ctx.api_url_flag.is_some() {
        "--api-url / FDT_API_URL"
    } else if ctx.config.api_url.is_some() {
        "config.toml"
    } else {
        "por defecto"
    };
    let cred = token.as_ref().and_then(|t| t.key.as_ref()).and_then(|k| ctx.config.credentials.get(k));
    let (org, org_from) = org_source(ctx);
    let (environment, env_source) = ctx.environment_source();
    // Without one, new things go to the default environment of the project.
    let env_from = match (&environment, ctx.link_value(|l| l.project.clone())) {
        (Some(_), _) => env_source.label(),
        (None, Some(_)) => environments::Source::Default.label(),
        (None, None) => "ninguno",
    };
    let data = json!({
        "version": crate::VERSION,
        "api_url": ctx.api_url()?, "api_url_source": api_source,
        "token": {
            "present": token.is_some(), "source": token.as_ref().map(|t| t.source),
            "kind": cred.and_then(|c| c.kind.clone()), "user": cred.and_then(|c| c.user.clone()),
            "organization_id": cred.and_then(|c| c.organization_id.clone()),
            "expires_at": cred.and_then(|c| c.expires_at.clone()),
        },
        "org": org, "org_source": org_from,
        "project": ctx.link_value(|l| l.project_name.clone().or(l.project.clone())),
        "service": ctx.link_value(|l| l.service_name.clone().or(l.service.clone())),
        "environment": environment, "environment_source": env_from,
        "link": ctx.link.as_ref().map(|(p, _)| p.clone()),
        "config_dir": ctx.home, "working_directory": ctx.cwd,
        "keyring": secrets::keyring_available(),
    });
    ctx.out.print(&data, || {
        fields(&[
            ("api", format!("{} ({api_source})", s(&data, "api_url"))),
            ("token", match &token {
                Some(t) => format!("{} · {}", t.source, cred.and_then(|c| c.kind.clone()).unwrap_or_else(|| "?".into())),
                None => "ninguno (fdt login)".into(),
            }),
            ("organización", format!("{} ({org_from})", s(&data, "org"))),
            ("proyecto", s(&data, "project")),
            ("environment", format!("{} ({env_from})", s(&data, "environment"))),
            ("servicio", s(&data, "service")),
            ("link", s(&data, "link")),
        ])
    })
}

pub async fn status(ctx: &Ctx, project: Option<String>) -> Result<()> {
    let (api, org) = super::org_api(ctx).await?;
    let project = ctx.project_opt(&api, &org, project.as_deref()).await?;
    let scope = ctx.environment_scope(&api, &org, project.as_ref()).await?;
    let mut services = super::service::of_project(&api, &org.id, project.as_ref()).await?;
    let mut databases = match &project {
        Some(p) => api
            .get(&format!("/organizations/{}/projects/{}/databases", crate::api::enc(&org.id), crate::api::enc(&resolve::id(p))))
            .await?
            .as_array()
            .cloned()
            .unwrap_or_default(),
        None => resolve::databases(&api, &org.id).await?,
    };
    if let Some(sc) = &scope {
        sc.note();
        services.retain(|v| sc.has_service(v));
        databases.retain(|d| sc.has_database(d));
    }
    let environment = scope.as_ref().map(Scope::label);
    super::service::warn_paused(&services);
    let data = json!({"org": org, "project": project, "environment": environment, "services": services, "databases": databases});
    ctx.out.print(&data, || {
        let header = format!(
            "{}{}{}",
            org.name,
            project.as_ref().map(|p| format!(" / {}", s(p, "name"))).unwrap_or_default(),
            environment.as_ref().map(|e| format!(" / {e}")).unwrap_or_default()
        );
        let dbs: Vec<Vec<String>> = databases.iter().map(|d| vec![s(d, "name"), s(d, "engine"), ui::status(&s(d, "status"))]).collect();
        format!(
            "{}\n\n{}\n\n{}",
            ui::Colors::stdout().bold(&header),
            if services.is_empty() { "Sin servicios.".to_owned() } else { ui::table(&super::service::HEADERS, &super::service::rows(&services)) },
            if dbs.is_empty() { "Sin bases de datos.".to_owned() } else { ui::table(&["base", "motor", "estado"], &dbs) }
        )
    })
}

pub async fn doctor(ctx: &Ctx) -> Result<()> {
    let mut checks = Vec::new();
    let mut first_failure: Option<Kind> = None;
    let mut check = |name: &str, result: Result<String>| {
        match result {
            Ok(detail) => checks.push(json!({"check": name, "ok": true, "detail": detail})),
            Err(e) => {
                let (r, _) = report(&e);
                first_failure.get_or_insert(failure_of(&e).map_or(Kind::Error, |f| f.kind));
                checks.push(json!({"check": name, "ok": false, "error": r["error"]}));
            }
        }
    };
    check("version", Ok(crate::VERSION.to_owned()));
    check("api_url", ctx.api_url());
    check("keyring", Ok(if secrets::keyring_available() { "llavero del sistema".into() } else { "archivo 0600 (sin llavero)".into() }));
    let link = match &ctx.link {
        Some((p, _)) => Ok(p.display().to_string()),
        None => Ok("sin .fdt.toml (opcional)".into()),
    };
    check("link", link);
    let api = match ctx.api() {
        Ok(api) => Some(api),
        Err(e) => {
            check("token", Err(e));
            None
        }
    };
    if let Some(api) = api {
        let token = ctx.token()?.map(|t| t.source).unwrap_or("-");
        check("token", Ok(token.to_owned()));
        let who = api.get("/cli/whoami").await;
        let ok = who.is_ok();
        check("whoami", who.map(|w| s(&w["user"], "email")));
        if ok {
            check("org", ctx.org(&api).await.map(|o: OrgRef| format!("{} ({})", o.name, o.id)));
        }
    }
    let ok = first_failure.is_none();
    let data = json!({"ok": ok, "checks": checks});
    ctx.out.print(&data, || {
        let c = ui::Colors::stdout();
        checks
            .iter()
            .map(|ch| {
                let mark = if ch["ok"] == true { c.green("✔") } else { c.red("✖") };
                let detail = if ch["ok"] == true { s(ch, "detail") } else { s(&ch["error"], "message") };
                format!("{mark} {:<8} {detail}", s(ch, "check"))
            })
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    match first_failure {
        None => Ok(()),
        Some(kind) => Err(Failure::new(kind, "fdt doctor encontró problemas (mira los checks).").into()),
    }
}

/// Replaces `{org}`, `{project}`, `{environment}` and `{service}` with ids
/// from the context. `{environment}` is the one in use, or the project's default.
async fn fill(ctx: &Ctx, api: &Api, path: &str) -> Result<String> {
    let mut out = path.to_owned();
    if ["{org}", "{project}", "{environment}", "{service}"].iter().any(|k| out.contains(k)) {
        let org = ctx.org(api).await?;
        if out.contains("{project}") || out.contains("{environment}") {
            let p = ctx.project(api, &org, None).await?;
            if out.contains("{environment}") {
                let view = environments::list(api, &resolve::id(&p)).await?;
                let env = match ctx.environment_choice(&org, Some(&p)) {
                    Some(c) => view.pick(&c.query, &s(&p, "name"))?,
                    None => view.default_environment().cloned().ok_or_else(|| fail(Kind::NotFound, "El proyecto no tiene environments."))?,
                };
                out = out.replace("{environment}", &resolve::id(&env));
            }
            out = out.replace("{project}", &resolve::id(&p));
        }
        if out.contains("{service}") {
            let v = ctx.service(api, &org, None).await?;
            out = out.replace("{service}", &resolve::id(&v));
        }
        out = out.replace("{org}", &org.id);
    }
    Ok(out)
}

pub async fn api(
    ctx: &Ctx,
    method: String,
    path: String,
    data: Option<String>,
    input: Option<PathBuf>,
    query: Vec<String>,
) -> Result<()> {
    let method = match method.to_uppercase().as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        "HEAD" => Method::HEAD,
        other => return Err(fail(Kind::Usage, format!("Método no soportado: {other}"))),
    };
    let raw = match (data, input) {
        (Some(d), _) => Some(d),
        (None, Some(p)) if p.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            Some(s)
        }
        (None, Some(p)) => Some(std::fs::read_to_string(&p).with_context(|| format!("no se pudo leer {}", p.display()))?),
        (None, None) => None,
    };
    let body: Option<Value> = match raw {
        Some(r) => Some(serde_json::from_str(&r).map_err(|e| fail(Kind::Usage, format!("El cuerpo no es JSON válido: {e}")))?),
        None => None,
    };
    let query: Vec<(String, String)> = query
        .iter()
        .map(|q| {
            q.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .ok_or_else(|| fail(Kind::Usage, format!("«{q}» no es k=v")))
        })
        .collect::<Result<_>>()?;
    let api = ctx.api()?;
    let path = fill(ctx, &api, &path).await?;
    let path = if path.starts_with('/') { path } else { format!("/{path}") };
    let answer = api.raw(method, &path, &query, body.as_ref()).await?;
    // An error never reaches stdout: a script reading it would take the error
    // for data. The body goes inside the error (details.body), as text if it
    // is not JSON.
    if !(200..300).contains(&answer.status) || answer.body["success"] == json!(false) {
        let mut failure = api_error(answer.status, &answer.body);
        let mut details = match failure.details.take() {
            Some(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        details.insert("body".into(), answer.body.clone());
        details.insert("path".into(), json!(path));
        failure.details = Some(Value::Object(details));
        return Err(failure.into());
    }
    match &answer.body {
        Value::Null => {}
        Value::String(text) => println!("{text}"),
        other => crate::output::print_json(other)?,
    }
    Ok(())
}

pub async fn update(ctx: &Ctx, check: bool) -> Result<()> {
    use crate::update::Status;
    let (status, current, latest) = crate::update::update(crate::VERSION, check).await?;
    let label = match status {
        Status::UpToDate => "up-to-date",
        Status::Available => "available",
        Status::Updated => "updated",
    };
    match status {
        Status::UpToDate => ui::success(&format!("fdt {current} ya es la última versión.")),
        Status::Available => ui::info(&format!("Hay una versión nueva: {latest} (tienes {current}). Instálala con `fdt update`.")),
        Status::Updated => ui::success(&format!("fdt actualizado: {current} → {latest}.")),
    }
    ctx.out.print(&json!({"status": label, "current": current, "latest": latest}), String::new)
}
