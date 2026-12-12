//! `fdt environment list|create|rename|set-default|delete`: the environments
//! of a project (`/projects/{id}/environments`). Resolving the environment a
//! command works in lives in `crate::environments`.

use crate::context::{Ctx, dry_run};
use crate::environments::{self as envs, View};
use crate::failure::{Failure, Kind, fail};
use crate::output::{fields, s, when};
use crate::{resolve, ui};
use anyhow::Result;
use reqwest::Method;
use serde_json::{Value, json};

fn rows(environments: &[Value]) -> Vec<Vec<String>> {
    environments
        .iter()
        .map(|e| {
            vec![
                s(e, "name"),
                s(e, "slug"),
                if e["is_default"] == true { "sí".into() } else { String::new() },
                envs::ids(e, "deploy_service_ids").len().to_string(),
                envs::ids(e, "database_ids").len().to_string(),
                envs::ids(e, "service_ids").len().to_string(),
                s(e, "id"),
            ]
        })
        .collect()
}

const HEADERS: [&str; 7] = ["environment", "slug", "por defecto", "servicios", "bases", "accounts/cronify", "id"];

fn detail(e: &Value) -> String {
    fields(&[
        ("environment", s(e, "name")),
        ("slug", s(e, "slug")),
        ("id", s(e, "id")),
        ("por defecto", if e["is_default"] == true { "sí".into() } else { "no".into() }),
        ("servicios", envs::ids(e, "deploy_service_ids").len().to_string()),
        ("bases", envs::ids(e, "database_ids").len().to_string()),
        ("creado", when(e, "created_at")),
    ])
}

/// The project (`-p` or the linked one) and its environments.
async fn project_view(ctx: &Ctx, project: Option<&str>) -> Result<(crate::api::Api, Value, View)> {
    let (api, org) = super::org_api(ctx).await?;
    let project = ctx.project(&api, &org, project).await?;
    let view = envs::list(&api, &resolve::id(&project)).await?;
    Ok((api, project, view))
}

pub async fn list(ctx: &Ctx, project: Option<String>) -> Result<()> {
    let (_, project, view) = project_view(ctx, project.as_deref()).await?;
    if !view.enabled {
        ui::info(&format!(
            "La organización no tiene environments activados: todo lo del proyecto «{}» está en el de por defecto.",
            s(&project, "name")
        ));
    }
    let data = json!({
        "project": {"id": resolve::id(&project), "name": s(&project, "name")},
        "enabled": view.enabled,
        "environments": view.environments,
    });
    ctx.out.print(&data, || ui::table(&HEADERS, &rows(&view.environments)))
}

pub async fn create(ctx: &Ctx, project: Option<String>, name: String, if_not_exists: bool, dry: bool) -> Result<()> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 63 || resolve::slugify(&name).is_empty() {
        let mut f = Failure::new(Kind::Usage, format!("Nombre de environment inválido «{name}»: de 1 a 63 caracteres, con al menos una letra o un dígito."));
        f.scope = Some("projects.environments.invalid_input".into());
        return Err(f.into());
    }
    let (api, project, view) = project_view(ctx, project.as_deref()).await?;
    view.require_enabled()?;
    let pname = s(&project, "name");
    let slug = resolve::slugify(&name);
    let existing = view
        .environments
        .iter()
        .find(|e| e["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&name)) || e["slug"].as_str() == Some(slug.as_str()));
    if let Some(e) = existing {
        if if_not_exists {
            ui::info(&format!("El proyecto «{pname}» ya tenía el environment «{}».", s(e, "name")));
            let mut out = e.clone();
            out["created"] = json!(false);
            return ctx.out.print(&out, || detail(e));
        }
        let mut f = Failure::new(Kind::Error, format!("El proyecto «{pname}» ya tiene el environment «{}» (slug {}).", s(e, "name"), s(e, "slug")))
            .hint("--if-not-exists para reutilizarlo, u otro nombre (fdt environment list)")
            .details(json!({"environment": e}));
        f.scope = Some("projects.environments.name_taken".into());
        return Err(f.into());
    }
    let path = envs::list_path(&resolve::id(&project));
    let body = json!({"name": name});
    if dry {
        return dry_run(ctx, "environment create", "POST", &path, Some(body));
    }
    let mut data = api.post(&path, &body).await.map_err(|e| crate::api::explain_scope(e, "crear environments"))?;
    ui::success(&format!("Environment «{}» creado en «{pname}».", s(&data, "name")));
    data["created"] = json!(true);
    ctx.out.print(&data, || detail(&data))
}

pub async fn rename(ctx: &Ctx, project: Option<String>, environment: String, new_name: String, dry: bool) -> Result<()> {
    let new_name = new_name.split_whitespace().collect::<Vec<_>>().join(" ");
    if new_name.is_empty() || resolve::slugify(&new_name).is_empty() {
        return Err(fail(Kind::Usage, "Indica el nombre nuevo: de 1 a 63 caracteres, con al menos una letra o un dígito."));
    }
    let (api, project, view) = project_view(ctx, project.as_deref()).await?;
    view.require_enabled()?;
    let env = view.pick(&environment, &s(&project, "name"))?;
    let path = envs::item_path(&resolve::id(&project), &resolve::id(&env));
    let body = json!({"name": new_name});
    if dry {
        return dry_run(ctx, "environment rename", "PATCH", &path, Some(body));
    }
    let data = api.patch(&path, &body).await?;
    ui::success(&format!("Environment «{}» renombrado a «{}» (slug {}).", s(&env, "name"), s(&data, "name"), s(&data, "slug")));
    ui::info("Un .fdt.toml o un FDT_ENVIRONMENT con el nombre viejo deja de encontrarlo (fdt link guarda el id).");
    ctx.out.print(&data, || detail(&data))
}

pub async fn set_default(ctx: &Ctx, project: Option<String>, environment: String, dry: bool) -> Result<()> {
    let (api, project, view) = project_view(ctx, project.as_deref()).await?;
    view.require_enabled()?;
    let env = view.pick(&environment, &s(&project, "name"))?;
    if env["is_default"] == true {
        ui::info(&format!("«{}» ya es el environment por defecto de «{}».", s(&env, "name"), s(&project, "name")));
        return ctx.out.print(&env, || detail(&env));
    }
    let path = envs::item_path(&resolve::id(&project), &resolve::id(&env));
    let body = json!({"is_default": true});
    if dry {
        return dry_run(ctx, "environment set-default", "PATCH", &path, Some(body));
    }
    let data = api.patch(&path, &body).await?;
    ui::success(&format!("«{}» es ahora el environment por defecto de «{}».", s(&data, "name"), s(&project, "name")));
    ctx.out.print(&data, || detail(&data))
}

pub struct DeleteArgs {
    pub project: Option<String>,
    pub environment: String,
    pub confirm: Option<String>,
    pub new_default: Option<String>,
    pub dry_run: bool,
}

/// Why an environment cannot go, said before asking for the confirmation:
/// the same 409s Core would answer.
fn refuse_delete(view: &View, env: &Value) -> Result<()> {
    if view.environments.len() <= 1 {
        let mut f = Failure::new(Kind::Error, format!("«{}» es el único environment del proyecto: un proyecto siempre conserva uno.", s(env, "name")))
            .hint("crea otro antes (fdt environment create <nombre>) si quieres borrar este");
        f.scope = Some("projects.environments.last_environment".into());
        return Err(f.into());
    }
    if envs::resource_count(env) > 0 {
        let mut f = Failure::new(
            Kind::Error,
            format!(
                "El environment «{}» no está vacío: {} servicios de deploy, {} bases y {} servicios de Accounts o Cronify.",
                s(env, "name"),
                envs::ids(env, "deploy_service_ids").len(),
                envs::ids(env, "database_ids").len(),
                envs::ids(env, "service_ids").len()
            ),
        )
        .hint(format!(
            "muévelos (fdt service move <servicio> --to <otro>, fdt db move <base> --to <otro>) o bórralos antes; fdt service list --environment {} los muestra",
            s(env, "slug")
        ))
        .details(json!({"resources": env["resources"]}));
        f.scope = Some("projects.environments.not_empty".into());
        return Err(f.into());
    }
    Ok(())
}

pub async fn delete(ctx: &Ctx, a: DeleteArgs) -> Result<()> {
    let (api, project, view) = project_view(ctx, a.project.as_deref()).await?;
    view.require_enabled()?;
    let pname = s(&project, "name");
    let env = view.pick(&a.environment, &pname)?;
    let name = s(&env, "name");
    let is_default = env["is_default"] == true;
    let others: Vec<Value> = view.environments.iter().filter(|e| e["id"] != env["id"]).cloned().collect();
    // Before any question: the successor is checked, and what Core refuses is said now.
    let successor = match &a.new_default {
        Some(_) if !is_default => {
            return Err(fail(Kind::Usage, format!("--new-default solo vale al borrar el environment por defecto, y «{name}» no lo es.")));
        }
        Some(q) => {
            let others_view = View { enabled: view.enabled, environments: others.clone() };
            Some(others_view.pick(q, &pname)?)
        }
        None => None,
    };
    refuse_delete(&view, &env)?;
    let successor = match successor {
        Some(e) => Some(e),
        None if is_default && ctx.interactive => {
            let labels: Vec<String> = others.iter().map(|e| s(e, "name")).collect();
            Some(others[ui::select("Environment que pasa a ser el de por defecto", &labels)?].clone())
        }
        None => None,
    };
    if is_default && successor.is_none() {
        ui::info("Es el environment por defecto: Core hace de por defecto el más antiguo que quede (--new-default <env> para elegirlo).");
    }
    // Also in a dry run: it would pass where the real one is refused otherwise.
    ctx.confirm(&name, a.confirm.as_deref(), "borrar el environment")?;
    let path = envs::item_path(&resolve::id(&project), &resolve::id(&env));
    let query: Vec<(String, String)> = successor.iter().map(|e| ("new_default_id".to_owned(), resolve::id(e))).collect();
    if a.dry_run {
        let shown = match query.first() {
            Some((k, v)) => format!("{path}?{k}={v}"),
            None => path,
        };
        return dry_run(ctx, "environment delete", "DELETE", &shown, None);
    }
    let data = api.envelope(Method::DELETE, &path, &query, None).await?["data"].take();
    ui::success(&format!(
        "Environment «{name}» borrado de «{pname}». Por defecto: «{}».",
        crate::output::path(&data, "default_environment.name")
    ));
    if ctx.link_value(|l| l.environment.clone()).as_deref() == Some(resolve::id(&env).as_str()) {
        ui::warn("El .fdt.toml de aquí apuntaba a ese environment: vuelve a enlazar (fdt link) o quítalo (fdt unlink).");
    }
    ctx.out.print(&data, String::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(envs: Value) -> View {
        View::from_data(&json!({"enabled": true, "environments": envs}))
    }

    #[test]
    fn delete_refuses_the_last_one_and_a_non_empty_one() {
        let empty = json!({"id": "e1", "name": "qa", "resources": {"deploy_service_ids": [], "database_ids": [], "service_ids": []}});
        let busy = json!({"id": "e2", "name": "dev", "resources": {"deploy_service_ids": ["s1"], "database_ids": ["d1"], "service_ids": []}});
        let last = crate::failure::failure_of(&refuse_delete(&view(json!([empty.clone()])), &empty).unwrap_err()).unwrap().clone();
        assert_eq!(last.scope.as_deref(), Some("projects.environments.last_environment"));
        let full = crate::failure::failure_of(&refuse_delete(&view(json!([empty.clone(), busy.clone()])), &busy).unwrap_err()).unwrap().clone();
        assert_eq!(full.scope.as_deref(), Some("projects.environments.not_empty"));
        assert!(full.message.contains("1 servicios de deploy, 1 bases"), "{}", full.message);
        assert!(refuse_delete(&view(json!([empty.clone(), busy])), &empty).is_ok());
    }

    #[test]
    fn rows_count_the_resources_and_mark_the_default() {
        let r = rows(&[json!({"name": "production", "slug": "production", "is_default": true, "id": "e1",
            "resources": {"deploy_service_ids": ["a", "b"], "database_ids": ["d"], "service_ids": []}})]);
        assert_eq!(r[0][2], "sí");
        assert_eq!((r[0][3].as_str(), r[0][4].as_str(), r[0][5].as_str()), ("2", "1", "0"));
    }
}
