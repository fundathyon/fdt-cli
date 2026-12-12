//! `fdt deploy <versión>`: deploys one version (a built git tag) on one
//! service, with `POST …/deploy/services/{id}/deploy-version`.
//!
//! The service, in this order:
//! 1. `-s <servicio>` (or `fdt deploy <servicio> <versión>`);
//! 2. the service of `.fdt.toml` when no `--app`/`--project` says otherwise
//!    (with `--environment`, the app's service in that environment);
//! 3. the app (`--app`, the GitHub repo of `git remote origin`, the app of
//!    `.fdt.toml`) + project + environment. The project is `-p`, the linked
//!    one, or the app's only project; the environment is `--environment`,
//!    `FDT_ENVIRONMENT` or the linked one. Never the project's default one: a
//!    version does not go to production because nobody said where. In a
//!    terminal fdt asks what is missing; without one it fails naming the flag.

use super::service::{in_environment, services_of_app};
use super::{service_path, versions};
use crate::api::Api;
use crate::cli::Wait;
use crate::config::OrgRef;
use crate::context::{Ctx, dry_run_with};
use crate::environments as envs;
use crate::failure::{Failure, Kind};
use crate::git;
use crate::output::s;
use crate::{resolve, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::Instant;

pub struct Args {
    pub version: String,
    pub service: Option<String>,
    pub app: Option<String>,
    pub project: Option<String>,
    pub wait: Wait,
    pub dry_run: bool,
}

/// The positional arguments of `fdt deploy`, sorted out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Positional {
    /// Nothing: the service of `.fdt.toml` (or asked).
    None,
    /// A service (the old `fdt deploy <servicio>`).
    Service(String),
    /// A version, the service found by the rules above (or by -s).
    Version(String),
    /// A service and a version.
    Both(String, String),
    /// One argument that may be either: decided once the services are known.
    Either(String),
}

/// `fdt deploy [SERVICIO|VERSIÓN] [VERSIÓN] [-s SERVICIO]`.
pub fn sort_out(first: Option<String>, second: Option<String>, flag: Option<String>) -> Result<(Option<String>, Positional)> {
    match (flag, first, second) {
        (Some(_), Some(_), Some(_)) => Err(Failure::new(Kind::Usage, "Con -s el servicio ya está: pasa solo la versión (fdt deploy -s <servicio> <versión>).").into()),
        (Some(f), Some(v), None) => Ok((Some(f), Positional::Version(v))),
        (Some(f), None, _) => Ok((Some(f), Positional::None)),
        (None, Some(sv), Some(v)) => Ok((None, Positional::Both(sv, v))),
        (None, Some(one), None) if git::looks_like_version(&one) => Ok((None, Positional::Either(one))),
        (None, Some(one), None) => Ok((None, Positional::Service(one))),
        (None, None, _) => Ok((None, Positional::None)),
    }
}

/// A lone argument that reads as a version is still a service when a
/// service has that slug, name or id: the old `fdt deploy <servicio>` keeps
/// working whatever the service is called.
pub fn is_service(services: &[Value], text: &str) -> bool {
    resolve::pick(services, text, &["slug", "name"], "servicio", "").is_ok()
}

fn path(org: &str, service: &str) -> String {
    format!("{}/deploy-version", service_path(org, service))
}

pub async fn run(ctx: &Ctx, a: Args) -> Result<()> {
    let version = a.version.trim().to_owned();
    if git::image_tag(&version).is_none() {
        let mut f = Failure::new(Kind::Usage, format!("«{version}» no es una versión: queda vacía o con forma de SHA de commit al sanearla."))
            .hint("fdt versions lista las que hay");
        f.scope = Some("deploy.invalid_version".into());
        return Err(f.into());
    }
    if git::is_protection_tag(&version) {
        let mut f = Failure::new(
            Kind::Usage,
            format!(
                "«{version}» no es una versión: las etiquetas {} son internas de Foundathyon (evitan que se borre una imagen desplegada) y no se despliegan.",
                git::PROTECTION_TAG_PREFIX
            ),
        )
        .hint("fdt versions lista las que hay");
        f.scope = Some("deploy.invalid_version".into());
        return Err(f.into());
    }
    let (api, org) = super::org_api(ctx).await?;
    let (service, environment) = target(ctx, &api, &org, &a).await?;
    let slug = s(&service, "slug");
    let base = service_path(&org.id, &resolve::id(&service));
    let place = environment.as_ref().map(|e| format!(" (environment «{}»)", s(e, "name"))).unwrap_or_default();
    ui::info(&format!("Despliego la versión {version} en «{slug}»{place}."));
    if service["trigger"] != "tag" && service["auto_deploy"] != false {
        ui::warn(&format!(
            "«{slug}» tiene trigger branch: el próximo push a {} lo vuelve a desplegar con la imagen de la rama y deja atrás esta versión.",
            s(&service, "branch")
        ));
    }
    let body = json!({"version": version});
    let summary = json!({
        "id": service["id"], "slug": service["slug"], "name": service["name"], "trigger": service["trigger"],
        "environment_id": service["environment_id"], "current_version": service["current_version"],
    });
    if a.dry_run {
        return dry_run_with(ctx, "deploy version", "POST", &path(&org.id, &resolve::id(&service)), Some(body), json!({"service": summary, "environment": environment.as_ref().map(|e| json!({"id": e["id"], "name": e["name"], "slug": e["slug"]}))}));
    }
    let deadline = Instant::now() + a.wait.timeout;
    let mut data = api.post(&path(&org.id, &resolve::id(&service)), &body).await?;
    ui::info(&format!("Deployment {} en cola con la versión {version}.", s(&data, "id")));
    if a.wait.wait {
        data = super::deploy::wait_for(&api, &base, &resolve::id(&data), &slug, deadline).await?;
        ui::success(&format!("{slug} está live con la versión {version}: {}", s(&service, "url")));
    }
    let id = s(&data, "id");
    ctx.out.print(&data, || format!("deployment {id} · fdt deploys {slug} {}", &id[..id.len().min(8)]))
}

/// The service the version goes to and, when fdt chose it, its environment.
async fn target(ctx: &Ctx, api: &Api, org: &OrgRef, a: &Args) -> Result<(Value, Option<Value>)> {
    if let Some(q) = &a.service {
        return Ok((ctx.service(api, org, Some(q)).await?, None));
    }
    let linked = ctx.link_value(|l| l.service.clone()).is_some() && ctx.link_value(|l| l.org.clone()).as_deref() == Some(org.id.as_str());
    if linked && a.app.is_none() && a.project.is_none() {
        return Ok((ctx.service(api, org, None).await?, None));
    }
    let (app, source) = versions::app(ctx, api, org, a.app.as_deref(), None).await?;
    let label = versions::app_label(&app);
    if !matches!(source, versions::AppSource::Flag) {
        ui::info(&format!("App {label} ({}).", source.label()));
    }
    let services = resolve::services(api, &org.id).await?;
    let mine: Vec<Value> = services_of_app(&services, &app).into_iter().cloned().collect();
    if mine.is_empty() {
        return Err(Failure::new(Kind::NotFound, format!("La app {label} no tiene servicios de deploy.")).hint("fdt service create --app <app> --trigger tag").into());
    }
    let Some(project) = project(ctx, api, org, &app, a.project.as_deref()).await? else {
        // An app outside every project has no environments: its services decide.
        return one_of(ctx, &mine, &label, "").map(|v| (v, None));
    };
    let view = envs::list(api, &resolve::id(&project)).await?;
    let environment = match ctx.environment_choice(org, Some(&project)) {
        Some(choice) => view.pick(&choice.query, &s(&project, "name"))?,
        None => {
            let with_service: Vec<&Value> = view.environments.iter().filter(|e| mine.iter().any(|v| in_environment(v, e))).collect();
            let names: Vec<String> = with_service.iter().map(|e| s(e, "name")).collect();
            if !ctx.interactive {
                return Err(Failure::new(
                    Kind::MissingInput,
                    format!(
                        "Falta --environment <env>: fdt no despliega una versión en el environment por defecto sin que lo digas. Environments del proyecto {} con servicio de la app: {}.",
                        s(&project, "name"),
                        if names.is_empty() { "ninguno".to_owned() } else { names.join(", ") }
                    ),
                )
                .hint("vuelve a ejecutarlo con --environment <env> (o FDT_ENVIRONMENT, o fdt link --environment)")
                .details(json!({"candidates": names}))
                .into());
            }
            if with_service.is_empty() {
                return Err(Failure::new(Kind::NotFound, format!("Ningún environment del proyecto {} tiene un servicio de la app {label}.", s(&project, "name")))
                    .hint("fdt service create --app <app> --environment <env> --name <nombre> --trigger tag")
                    .into());
            }
            with_service[ui::select("Environment", &names)?].clone()
        }
    };
    let here: Vec<Value> = mine.iter().filter(|v| in_environment(v, &environment)).cloned().collect();
    if here.is_empty() {
        return Err(Failure::new(
            Kind::NotFound,
            format!("La app {label} no tiene servicio en el environment «{}» del proyecto {}.", s(&environment, "name"), s(&project, "name")),
        )
        .hint(format!("fdt service create --app {label} --environment {} --name <nombre> --trigger tag", s(&environment, "slug")))
        .into());
    }
    let env_label = format!(" en el environment «{}»", s(&environment, "name"));
    one_of(ctx, &here, &label, &env_label).map(|v| (v, Some(environment)))
}

/// One service among the candidates: the only one, the one picked in a
/// terminal, or a list of them (exit 2) to choose with -s.
fn one_of(ctx: &Ctx, candidates: &[Value], app: &str, place: &str) -> Result<Value> {
    if let [one] = candidates {
        return Ok(one.clone());
    }
    let labels: Vec<String> = candidates
        .iter()
        .map(|v| format!("{} ({}, trigger {})", s(v, "slug"), s(v, "name"), v["trigger"].as_str().unwrap_or("branch")))
        .collect();
    if ctx.interactive {
        return Ok(candidates[ui::select("Servicio", &labels)?].clone());
    }
    Err(Failure::new(Kind::Ambiguous, format!("La app {app} tiene {} servicios{place}: indica cuál.", candidates.len()))
        .details(json!({"candidates": labels}))
        .hint("-s <servicio> (fdt deploy -s <servicio> <versión>)")
        .into())
}

/// The project of the app the environment is looked for in: `-p` (one of
/// the app's), the linked one if it is the app's, or the app's only one. In
/// a terminal, asked among the app's projects; `None` if the app is in none.
async fn project(ctx: &Ctx, api: &Api, org: &OrgRef, app: &Value, flag: Option<&str>) -> Result<Option<Value>> {
    let owners: Vec<&str> = app["project_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if let Some(q) = flag {
        let p = resolve::project(api, &org.id, q).await?;
        if !owners.is_empty() && !owners.contains(&resolve::id(&p).as_str()) {
            return Err(Failure::new(Kind::NotFound, format!("La app {} no está en el proyecto {}.", versions::app_label(app), s(&p, "name")))
                .hint("fdt project show <proyecto> muestra sus apps")
                .into());
        }
        return Ok(Some(p));
    }
    if let Some(linked) = ctx.project_opt(api, org, None).await?
        && owners.contains(&resolve::id(&linked).as_str())
    {
        return Ok(Some(linked));
    }
    let projects: Vec<Value> = resolve::projects(api, &org.id).await?.into_iter().filter(|p| owners.contains(&resolve::id(p).as_str())).collect();
    match projects.len() {
        0 => Ok(None),
        1 => Ok(projects.into_iter().next()),
        _ if ctx.interactive => {
            let labels: Vec<String> = projects.iter().map(|p| s(p, "name")).collect();
            Ok(Some(projects[ui::select("Proyecto", &labels)?].clone()))
        }
        _ => Err(Failure::new(
            Kind::MissingInput,
            format!("Falta --project <proyecto>: la app {} está en {} proyectos.", versions::app_label(app), projects.len()),
        )
        .hint("vuelve a ejecutarlo con --project <proyecto>")
        .details(json!({"candidates": projects.iter().map(|p| s(p, "name")).collect::<Vec<_>>()}))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_arguments_keep_the_old_deploy_working() {
        let some = |v: &str| Some(v.to_owned());
        assert_eq!(sort_out(None, None, None).unwrap(), (None, Positional::None));
        assert_eq!(sort_out(some("tienda-web"), None, None).unwrap(), (None, Positional::Service("tienda-web".into())));
        assert_eq!(sort_out(some("v1.0.1"), None, None).unwrap(), (None, Positional::Either("v1.0.1".into())));
        assert_eq!(sort_out(some("web"), some("v1"), None).unwrap(), (None, Positional::Both("web".into(), "v1".into())));
        assert_eq!(sort_out(some("v1"), None, some("web")).unwrap(), (some("web"), Positional::Version("v1".into())));
        assert_eq!(sort_out(None, None, some("web")).unwrap(), (some("web"), Positional::None));
        assert!(sort_out(some("web"), some("v1"), some("web")).is_err());
    }

    #[test]
    fn a_version_like_argument_is_a_service_when_one_is_called_so() {
        let services = vec![json!({"id": "s1", "slug": "v2-acme", "name": "v2"})];
        assert!(is_service(&services, "v2-acme"));
        assert!(is_service(&services, "v2"));
        assert!(!is_service(&services, "v1.0.1"));
    }
}
