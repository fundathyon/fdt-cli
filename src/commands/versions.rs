//! Versions of an app: a git tag of its repo whose image the workflow built
//! (only while the app has a service with `trigger: tag`). Creating the tag
//! never deploys; `fdt deploy <versión>` does, on one service.
//!
//! - `fdt versions`: `GET …/apps/{app}/deploy/versions` (token `read`).
//! - `fdt create-version`: an annotated tag pushed with the system git.

use super::service::services_of_app;
use crate::api::{Api, enc};
use crate::config::OrgRef;
use crate::context::Ctx;
use crate::failure::{Failure, Kind, failure_of};
use crate::git::{self, Repo};
use crate::output::{s, when};
use crate::{resolve, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub fn versions_path(org: &str, app: &str) -> String {
    format!("/organizations/{}/apps/{}/deploy/versions", enc(org), enc(app))
}

/// Where the app of a command came from, for messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppSource {
    Flag,
    Service(String),
    Remote(String),
    Link(String),
}

impl AppSource {
    pub fn label(&self) -> String {
        match self {
            Self::Flag => "--app".into(),
            Self::Service(slug) => format!("la app del servicio {slug}"),
            Self::Remote(repo) => format!("el repo {repo} (git remote)"),
            Self::Link(slug) => format!("la app de {slug} (.fdt.toml)"),
        }
    }
}

/// The app a command works on: `--app`, else the app of `service`, else the
/// GitHub repo of `remote` in the current folder, else the app of the
/// service in `.fdt.toml`. `None` when none of them says.
pub async fn find_app(ctx: &Ctx, api: &Api, org: &OrgRef, flag: Option<&str>, service: Option<&str>, remote: &str) -> Result<Option<(Value, AppSource)>> {
    let apps = || resolve::apps(api, &org.id);
    if let Some(q) = flag {
        return Ok(Some((resolve::app(&apps().await?, q)?, AppSource::Flag)));
    }
    if let Some(q) = service {
        let svc = ctx.service(api, org, Some(q)).await?;
        let app = app_by_id(&apps().await?, &svc)?;
        return Ok(Some((app, AppSource::Service(s(&svc, "slug")))));
    }
    let repo = Repo::discover(&ctx.cwd, ctx.interactive);
    if let Some(full) = repo.as_ref().and_then(|r| r.remote_url(remote).ok().flatten()).and_then(|u| git::github_repo(&u)) {
        let all = apps().await?;
        match resolve::app(&all, &full) {
            Ok(app) => return Ok(Some((app, AppSource::Remote(full)))),
            Err(e) if failure_of(&e).is_some_and(|f| f.kind == Kind::NotFound) => {
                return Err(Failure::new(
                    Kind::NotFound,
                    format!("El repo {full} (git remote {remote}) no es una app de la organización {}.", org.name),
                )
                .hint("conecta el repo en el panel (GitHub) o pasa --app <app>; fdt api GET /organizations/{org}/apps las lista")
                .into());
            }
            Err(e) => return Err(e),
        }
    }
    let linked = ctx.link_value(|l| l.service.clone()).filter(|_| ctx.link_value(|l| l.org.clone()).as_deref() == Some(org.id.as_str()));
    if let Some(id) = linked {
        let services = resolve::services(api, &org.id).await?;
        let svc = resolve::pick(&services, &id, &["slug", "name"], "servicio", "fdt service list")?;
        let app = app_by_id(&apps().await?, &svc)?;
        return Ok(Some((app, AppSource::Link(s(&svc, "slug")))));
    }
    Ok(None)
}

/// Like [`find_app`], failing (exit 2) when nothing names the app.
pub async fn app(ctx: &Ctx, api: &Api, org: &OrgRef, flag: Option<&str>, service: Option<&str>) -> Result<(Value, AppSource)> {
    find_app(ctx, api, org, flag, service, "origin").await?.ok_or_else(|| {
        ctx.need(
            "--app <app> (o -s <servicio>)",
            "no hay repo de GitHub en esta carpeta (git remote origin) ni servicio en .fdt.toml para saber la app",
        )
    })
}

fn app_by_id(apps: &[Value], service: &Value) -> Result<Value> {
    let id = service["app_id"].as_str().unwrap_or_default();
    apps.iter().find(|a| resolve::id(a) == id).cloned().ok_or_else(|| {
        Failure::new(Kind::NotFound, format!("No encuentro la app del servicio {} ({id}).", s(service, "slug")))
            .hint("pasa --app <app>")
            .into()
    })
}

pub fn app_label(app: &Value) -> String {
    app["repository"]["full_name"].as_str().filter(|r| !r.is_empty()).map_or_else(|| s(app, "name"), str::to_owned)
}

/// The live services of the app with `trigger: tag` (those a version is for).
pub fn tag_services(services: &[Value], app: &Value) -> Vec<Value> {
    services_of_app(services, app).into_iter().filter(|v| v["trigger"] == "tag").cloned().collect()
}

/// `slug (environment)` for each service a version runs on.
fn in_use(item: &Value) -> String {
    let list: Vec<String> = item["in_use_by"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|u| match u["environment_name"].as_str().filter(|e| !e.is_empty()) {
            Some(env) => format!("{} ({env})", s(u, "name")),
            None => s(u, "name"),
        })
        .collect();
    if list.is_empty() { "-".into() } else { list.join(", ") }
}

fn short_digest(digest: &str) -> String {
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
    if hex.is_empty() { "-".into() } else { format!("sha256:{}", &hex[..hex.len().min(12)]) }
}

pub fn rows(items: &[Value]) -> Vec<Vec<String>> {
    items
        .iter()
        .map(|v| {
            vec![
                s(v, "version"),
                s(v, "commit_sha").chars().take(7).collect(),
                when(v, "pushed_at"),
                short_digest(v["digest"].as_str().unwrap_or_default()),
                in_use(v),
            ]
        })
        .collect()
}

pub async fn list(ctx: &Ctx, app_flag: Option<String>, service: Option<String>, q: Option<String>, limit: u32) -> Result<()> {
    if !(1..=100).contains(&limit) {
        return Err(crate::failure::fail(Kind::Usage, "--limit debe estar entre 1 y 100."));
    }
    let (api, org) = super::org_api(ctx).await?;
    let (app, source) = app(ctx, &api, &org, app_flag.as_deref(), service.as_deref()).await?;
    let mut query = vec![("limit".to_owned(), limit.to_string())];
    if let Some(q) = q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        query.push(("q".into(), q.to_owned()));
    }
    let data = api.get_query(&versions_path(&org.id, &resolve::id(&app)), &query).await?;
    let (items, hidden) = without_protection_tags(data["items"].as_array().cloned().unwrap_or_default());
    let total = data["total"].as_u64().unwrap_or((items.len() + hidden) as u64).saturating_sub(hidden as u64);
    if !matches!(source, AppSource::Flag) {
        ui::info(&format!("App {} ({}).", app_label(&app), source.label()));
    }
    let out = json!({"app": {"id": app["id"], "name": app["name"], "repository": app_label(&app)}, "items": items, "total": total});
    ctx.out.print(&out, || {
        if items.is_empty() {
            return format!(
                "La app {} no tiene versiones con imagen. Crea una con fdt create-version <versión> (la app necesita un servicio con --trigger tag).",
                app_label(&app)
            );
        }
        let mut text = ui::table(&["versión", "commit", "publicada", "digest", "en uso por"], &rows(&items));
        if total > items.len() as u64 {
            text.push_str(&format!("\n\n{} de {total}: --limit o -q para ver otras.", items.len()));
        }
        text
    })
}

/// The items that are versions, and how many were Core's internal protection
/// tags (`fd-keep-…`), which are never shown or offered as versions.
pub fn without_protection_tags(items: Vec<Value>) -> (Vec<Value>, usize) {
    let before = items.len();
    let kept: Vec<Value> = items.into_iter().filter(|i| !i["version"].as_str().is_some_and(git::is_protection_tag)).collect();
    let hidden = before - kept.len();
    (kept, hidden)
}

/// Polls `…/deploy/versions` until `version` (the image tag) is there.
pub async fn wait_for_version(api: &Api, org: &str, app: &str, version: &str, deadline: Instant, hint: &str) -> Result<Value> {
    let path = versions_path(org, app);
    let query = [("q".to_owned(), version.to_owned()), ("limit".to_owned(), "100".to_owned())];
    loop {
        let data = api.get_query(&path, &query).await?;
        let (items, _) = without_protection_tags(data["items"].as_array().cloned().unwrap_or_default());
        if let Some(item) = items.into_iter().find(|i| i["version"] == version) {
            return Ok(item);
        }
        if Instant::now() > deadline {
            return Err(Failure::new(
                Kind::Timeout,
                format!("La versión {version} aún no tiene imagen al acabar --timeout (salida 8: el build puede seguir en GitHub Actions)."),
            )
            .hint(hint.to_owned())
            .into());
        }
        tokio::time::sleep(poll_every()).await;
    }
}

/// Says a warning on stderr and keeps it for the JSON output.
fn warn(list: &mut Vec<String>, text: String) {
    ui::warn(&text);
    list.push(text);
}

fn poll_every() -> Duration {
    super::poll_unit() * 5
}

/// The flags of `fdt create-version`.
pub struct CreateArgs {
    pub version: String,
    pub git_ref: Option<String>,
    pub remote: String,
    pub message: Option<String>,
    pub app: Option<String>,
    pub allow_dirty: bool,
    pub if_not_exists: bool,
    pub wait: bool,
    pub timeout: Duration,
    pub dry_run: bool,
}

/// What exists of the tag before creating it, and so what is left to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagState {
    /// Nowhere: create it and push it.
    New,
    /// Only local, on the same commit: push it.
    LocalOnly,
    /// On the remote, on the same commit: nothing to do.
    Pushed,
}

/// Decides from where the tag already is. `local` and `remote` are the
/// commits the tag points at there; `commit` the one asked for.
pub fn tag_state(name: &str, commit: &str, local: Option<&str>, remote: Option<&str>, remote_name: &str, if_not_exists: bool) -> Result<TagState> {
    let short = |c: &str| c.chars().take(7).collect::<String>();
    let exists = |where_: &str, at: &str| {
        let mut f = Failure::new(Kind::Error, format!("La versión {name} ya existe {where_} (commit {}).", short(at)));
        f.scope = Some("fdt.version_exists".into());
        f
    };
    for (place, at) in [(format!("en {remote_name}"), remote), ("en tu repo local".to_owned(), local)] {
        if let Some(at) = at
            && at != commit
        {
            let mut f = exists(&place, at);
            f.message.push_str(&format!(" No apunta al commit pedido ({}): elige otro nombre de versión.", short(commit)));
            return Err(f.hint("fdt versions · git tag --list").into());
        }
    }
    match (local, remote) {
        (_, Some(_)) if if_not_exists => Ok(TagState::Pushed),
        (Some(_), None) if if_not_exists => Ok(TagState::LocalOnly),
        (None, None) => Ok(TagState::New),
        (_, Some(at)) => Err(exists(&format!("en {remote_name}"), at)
            .hint("--if-not-exists la da por buena si apunta al mismo commit; para otra, otro nombre")
            .into()),
        (Some(at), None) => Err(exists("en tu repo local, sin subir", at)
            .hint(format!("--if-not-exists la sube; o bórrala con git tag -d {name}"))
            .into()),
    }
}

/// Whether the workflow file at the commit builds tags (Core adds
/// `on.push.tags` while the app has a service with `trigger: tag`).
pub fn workflow_builds_tags(yaml: &str) -> bool {
    yaml.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("tags:") || t.starts_with("\"tags\":") || t.starts_with("'tags':")
    })
}

pub async fn create(ctx: &Ctx, a: CreateArgs) -> Result<()> {
    let version = a.version.trim().to_owned();
    if let Some(problem) = git::version_problem(&version) {
        return Err(Failure::new(Kind::Usage, format!("La versión «{version}» no vale: {problem}."))
            .hint("p. ej. v1.2.0, 1.2.0-rc.1 o release/1.2")
            .into());
    }
    let image = git::image_tag(&version).unwrap_or_else(|| version.clone());
    let repo = Repo::open(&ctx.cwd, ctx.interactive)?;
    if !repo.valid_tag_name(&version)? {
        return Err(Failure::new(Kind::Usage, format!("git no acepta «{version}» como nombre de tag.")).hint("git check-ref-format --help").into());
    }
    let mut warnings: Vec<String> = Vec::new();

    // 1. The commit, and that the tag would hold what the person sees.
    let rev = a.git_ref.clone().unwrap_or_else(|| "HEAD".to_owned());
    let commit = repo.commit(&rev)?.ok_or_else(|| {
        Failure::new(Kind::NotFound, format!("«{rev}» no es un commit, rama ni tag de este repo."))
            .hint("--ref <commit|rama> (git log --oneline)")
    })?;
    let short = commit.chars().take(7).collect::<String>();
    if a.git_ref.is_none() {
        let changes = repo.changes()?;
        if !changes.is_empty() && !a.allow_dirty {
            let mut f = Failure::new(
                Kind::Error,
                format!(
                    "Hay {} archivo(s) con cambios sin commitear: el tag sería de HEAD ({short}) y no los incluiría.",
                    changes.len()
                ),
            )
            .hint("haz commit y push antes, o --allow-dirty si la versión es HEAD tal cual está en el remoto")
            .details(json!({"changes": changes}));
            f.scope = Some("fdt.dirty_worktree".into());
            return Err(f.into());
        }
        if !changes.is_empty() {
            warn(&mut warnings, format!("Hay {} archivo(s) con cambios sin commitear: la versión es HEAD ({short}) sin ellos.", changes.len()));
        }
    }

    // 2. The remote has the commit (and the tag, maybe).
    if repo.remote_url(&a.remote)?.is_none() {
        return Err(Failure::new(Kind::Usage, format!("Este repo no tiene el remoto «{}».", a.remote)).hint("git remote -v · --remote <nombre>").into());
    }
    repo.fetch(&a.remote)?;
    let branches = repo.remote_branches_with(&a.remote, &commit)?;
    if branches.is_empty() {
        let mut f = Failure::new(
            Kind::Error,
            format!("El commit {short} no está en ninguna rama de {}: sube antes la rama (la versión tiene que ser un commit que el remoto ya tiene).", a.remote),
        )
        .hint(format!("git push {} <rama>", a.remote));
        f.scope = Some("fdt.commit_not_pushed".into());
        return Err(f.into());
    }
    let local = repo.local_tag(&version)?;
    let remote_tag = repo.remote_tag(&a.remote, &version)?;
    let state = tag_state(&version, &commit, local.as_deref(), remote_tag.as_deref(), &a.remote, a.if_not_exists)?;

    // 3. GitHub builds a tag with the workflow of the tagged commit.
    let workflow_problem = match repo.file_at(&commit, git::WORKFLOW_PATH)? {
        None => Some(format!(
            "El commit {short} no tiene {}: GitHub no construirá la imagen de este tag (configura el deploy y haz git pull antes).",
            git::WORKFLOW_PATH
        )),
        Some(yaml) if !workflow_builds_tags(&yaml) => Some(format!(
            "El workflow del commit {short} no escucha tags: GitHub no construirá la imagen. Core lo reescribe al tener la app un servicio con trigger tag (fdt service update <servicio> --trigger tag); haz git pull y crea la versión desde ese commit."
        )),
        Some(_) => None,
    };
    let workflow_ok = workflow_problem.is_none();
    if let Some(problem) = workflow_problem {
        warn(&mut warnings, problem);
    }

    // 4. Foundathyon: the app of the repo and its services with trigger tag.
    let mut app_out = Value::Null;
    let mut tag_svcs: Vec<Value> = Vec::new();
    let mut api_org: Option<(Api, OrgRef, Value)> = None;
    match check_app(ctx, &a).await {
        Ok(Some((api, org, app, services))) => {
            tag_svcs = tag_services(&services, &app);
            app_out = json!({"id": app["id"], "name": app["name"], "repository": app_label(&app)});
            if tag_svcs.is_empty() {
                warn(&mut warnings, format!(
                    "La app {} no tiene ningún servicio con trigger tag: su workflow no construye tags, así que esta versión no tendrá imagen y ningún servicio la recibirá. Crea uno (fdt service create … --trigger tag) o cambia uno (fdt service update <servicio> --trigger tag).",
                    app_label(&app)
                ));
            }
            api_org = Some((api, org, app));
        }
        Ok(None) => warn(&mut warnings, "No sé qué app de Foundathyon es este repo (el remoto no es de GitHub y no hay .fdt.toml): no compruebo sus servicios. Pasa --app <app>.".to_owned()),
        Err(e) if !a.wait => warn(&mut warnings, format!("No pude comprobar la app en Foundathyon ({}): sigo sin comprobarlo.", crate::failure::report(&e).0["error"]["message"].as_str().unwrap_or("error"))),
        Err(e) => return Err(e),
    }
    if a.wait && (api_org.is_none() || tag_svcs.is_empty() || !workflow_ok) {
        let mut f = Failure::new(Kind::Error, "Con --wait esperaría una imagen que no se va a construir (ver los avisos): no creo el tag.")
            .hint("quita --wait, o arregla lo que dicen los avisos");
        f.scope = Some("fdt.version_not_buildable".into());
        f.details = Some(json!({"warnings": warnings}));
        return Err(f.into());
    }

    let message = a.message.clone().unwrap_or_else(|| version.clone());
    let mut out = json!({
        "version": version, "image_version": image, "commit": commit, "ref": rev, "remote": a.remote,
        "branches": branches, "app": app_out,
        "tag_services": tag_svcs.iter().map(|v| json!({"id": v["id"], "slug": v["slug"], "name": v["name"], "environment_id": v["environment_id"], "current_version": v["current_version"]})).collect::<Vec<_>>(),
        "warnings": warnings,
    });
    if image != version {
        ui::info(&format!("En el registry la versión se llamará {image} (Core sanea el nombre del tag)."));
    }
    let (create_tag, push) = match state {
        TagState::New => (true, true),
        TagState::LocalOnly => (false, true),
        TagState::Pushed => (false, false),
    };
    if a.dry_run {
        out["dry_run"] = json!(true);
        out["would"] = json!({"create_tag": create_tag, "push": push, "message": message});
        ui::info(&format!(
            "--dry-run: no se cambió nada. {}",
            match state {
                TagState::New => format!("Crearía el tag anotado {version} en {short} y lo subiría a {}.", a.remote),
                TagState::LocalOnly => format!("El tag {version} ya está en local en {short}: lo subiría a {}.", a.remote),
                TagState::Pushed => format!("El tag {version} ya está en {} en {short}: no haría nada.", a.remote),
            }
        ));
        return ctx.out.print(&out, || format!("{version} → {short} ({})", a.remote));
    }
    if create_tag {
        repo.create_tag(&version, &commit, &message)?;
    }
    if push && let Err(e) = repo.push_tag(&a.remote, &version) {
        if create_tag {
            // Leave the repo as it was: a local tag nobody pushed only gets in the way.
            let _ = repo.delete_tag(&version);
        }
        return Err(e);
    }
    out["created"] = json!(create_tag);
    out["pushed"] = json!(push);
    match state {
        TagState::Pushed => ui::info(&format!("La versión {version} ya estaba en {} en {short}: no hice nada.", a.remote)),
        _ => ui::success(&format!("Versión {version} creada en {short} y subida a {}: GitHub Actions construye su imagen (no despliega nada).", a.remote)),
    }
    if let Some((api, org, app)) = api_org.filter(|_| a.wait) {
        let hint = format!("fdt versions --app {} · el run del tag en GitHub Actions", app_label(&app));
        ui::info(&format!("Esperando a que la imagen de {image} llegue al registry…"));
        let item = wait_for_version(&api, &org.id, &resolve::id(&app), &image, Instant::now() + a.timeout, &hint).await?;
        ui::success(&format!("La versión {image} tiene imagen ({}).", short_digest(item["digest"].as_str().unwrap_or_default())));
        out["image"] = item;
    }
    let next = tag_svcs.first().map(|v| format!("fdt deploy -s {} {version}", s(v, "slug"))).unwrap_or_else(|| format!("fdt deploy {version}"));
    ui::info(&format!("Para desplegarla: {next}"));
    ctx.out.print(&out, || format!("{version} → {short}"))
}

/// The session, the app of the repo and the org's services; `None` when
/// fdt cannot tell which app the repo is.
async fn check_app(ctx: &Ctx, a: &CreateArgs) -> Result<Option<(Api, OrgRef, Value, Vec<Value>)>> {
    let (api, org) = super::org_api(ctx).await?;
    let Some((app, _)) = find_app(ctx, &api, &org, a.app.as_deref(), None, &a.remote).await? else { return Ok(None) };
    let services = resolve::services(&api, &org.id).await?;
    Ok(Some((api, org, app, services)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(r: Result<TagState>) -> String {
        failure_of(&r.unwrap_err()).unwrap().scope.clone().unwrap_or_default()
    }

    #[test]
    fn an_existing_tag_is_an_error_unless_it_is_the_same_commit_and_allowed() {
        let (c, other) = ("c1", "c2");
        assert_eq!(tag_state("v1", c, None, None, "origin", false).unwrap(), TagState::New);
        assert_eq!(tag_state("v1", c, Some(c), None, "origin", true).unwrap(), TagState::LocalOnly);
        assert_eq!(tag_state("v1", c, Some(c), Some(c), "origin", true).unwrap(), TagState::Pushed);
        assert_eq!(tag_state("v1", c, None, Some(c), "origin", true).unwrap(), TagState::Pushed);
        assert_eq!(scope(tag_state("v1", c, None, Some(c), "origin", false)), "fdt.version_exists");
        assert_eq!(scope(tag_state("v1", c, Some(c), None, "origin", false)), "fdt.version_exists");
        // Another commit: never, not even with --if-not-exists.
        let err = tag_state("v1", c, None, Some(other), "origin", true).unwrap_err();
        assert!(failure_of(&err).unwrap().message.contains("No apunta al commit pedido"));
        assert!(tag_state("v1", c, Some(other), None, "origin", true).is_err());
    }

    #[test]
    fn the_workflow_builds_tags_only_with_a_tags_trigger() {
        assert!(workflow_builds_tags("on:\n  push:\n    branches: [\"main\"]\n    tags: [\"**\"]\n"));
        assert!(!workflow_builds_tags("on:\n  push:\n    branches: [\"main\"]\n"));
    }

    #[test]
    fn rows_say_where_each_version_runs() {
        let item = json!({"version": "v1.0.1", "digest": format!("sha256:{}", "a".repeat(64)), "commit_sha": "0123456789abcdef",
            "pushed_at": null, "in_use_by": [{"name": "web", "environment_name": "production"}, {"name": "web-dev", "environment_name": null}]});
        let r = rows(&[item]);
        assert_eq!(r[0][0], "v1.0.1");
        assert_eq!(r[0][1], "0123456");
        assert_eq!(r[0][3], "sha256:aaaaaaaaaaaa");
        assert_eq!(r[0][4], "web (production), web-dev");
        assert_eq!(rows(&[json!({"version": "v2", "in_use_by": []})])[0][4], "-");
    }
}
