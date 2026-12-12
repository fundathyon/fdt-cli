//! Environments of a project (organization → project → environment →
//! resources) and the environment a command works in.
//!
//! The environment in use comes, in this order, from `--environment`,
//! `FDT_ENVIRONMENT`, the `.fdt.toml` of the repo, or the default one of the
//! project. With one of the first three, lists keep only what lives in it and
//! a name resolves inside it; the default one only decides where something
//! new is created (Core puts it there when no `environment_id` is sent).
//!
//! Core: `GET /projects/{id}/environments` answers `{enabled, environments}`.
//! `enabled: false` means the organization has no environments: everything is
//! in the default one, and every write answers 403 `projects.environments.disabled`.

use crate::api::{Api, enc};
use crate::config::OrgRef;
use crate::failure::{Failure, Kind, failure_of};
use crate::output::s;
use crate::resolve;
use anyhow::Result;
use serde_json::{Value, json};

/// The variable that names the environment, like `FDT_ORG` the organization.
pub const VAR: &str = "FDT_ENVIRONMENT";
/// Core's scope when the organization has no environments.
pub const DISABLED_SCOPE: &str = "projects.environments.disabled";

/// Where the environment in use comes from, by priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Flag,
    Var,
    Link,
    Default,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Flag => "--environment",
            Self::Var => VAR,
            Self::Link => ".fdt.toml",
            Self::Default => "el de por defecto del proyecto",
        }
    }

    /// Named for this command (flag or variable), not inherited from the repo:
    /// a resource outside it is an error, not something to use anyway.
    pub fn explicit(self) -> bool {
        matches!(self, Self::Flag | Self::Var)
    }
}

/// The environment asked for, before resolving it: a name, slug or id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub query: String,
    pub source: Source,
}

/// `--environment`, then `FDT_ENVIRONMENT`, then the linked one (only when
/// the link is of `org`). Blank values count as absent.
pub fn choose(flag: Option<&str>, var: Option<&str>, link: Option<(&str, &str)>, org: &str) -> Option<Choice> {
    let clean = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
    if let Some(query) = clean(flag) {
        return Some(Choice { query, source: Source::Flag });
    }
    if let Some(query) = clean(var) {
        return Some(Choice { query, source: Source::Var });
    }
    match link {
        Some((link_org, id)) if link_org == org && !id.trim().is_empty() => {
            Some(Choice { query: id.trim().to_owned(), source: Source::Link })
        }
        _ => None,
    }
}

pub fn list_path(project: &str) -> String {
    format!("/projects/{}/environments", enc(project))
}

pub fn item_path(project: &str, environment: &str) -> String {
    format!("{}/{}", list_path(project), enc(environment))
}

/// What `GET /projects/{id}/environments` says.
#[derive(Debug, Clone)]
pub struct View {
    pub enabled: bool,
    /// The default one first.
    pub environments: Vec<Value>,
}

pub async fn list(api: &Api, project: &str) -> Result<View> {
    let data = api.get(&list_path(project)).await?;
    Ok(View::from_data(&data))
}

impl View {
    pub fn from_data(data: &Value) -> Self {
        Self {
            enabled: data["enabled"] == true,
            environments: data["environments"].as_array().cloned().unwrap_or_default(),
        }
    }

    pub fn default_environment(&self) -> Option<&Value> {
        self.environments.iter().find(|e| e["is_default"] == true).or_else(|| self.environments.first())
    }

    /// The environment of the project that `query` names (id, slug or name).
    pub fn pick(&self, query: &str, project: &str) -> Result<Value> {
        let list = format!("fdt environment list -p {project}");
        resolve::pick(&self.environments, query, &["slug", "name"], "environment", &list).map_err(|e| {
            match failure_of(&e) {
                Some(f) if f.kind == Kind::NotFound => {
                    let mut f = f.clone();
                    f.message = format!("El proyecto «{project}» no tiene el environment «{}».", query.trim());
                    if !self.enabled {
                        f.message.push_str(&format!(" {}", disabled_note(self)));
                    }
                    f.scope = Some("projects.environments.not_found".into());
                    f.into()
                }
                _ => e,
            }
        })
    }

    /// Writes need environments turned on for the organization.
    pub fn require_enabled(&self) -> Result<()> {
        if self.enabled { Ok(()) } else { Err(disabled(self)) }
    }
}

/// What an organization without environments has: one per project.
fn disabled_note(view: &View) -> String {
    let default = view.default_environment().map_or_else(|| "production".to_owned(), |e| s(e, "name"));
    format!("La organización no tiene environments activados: todo está en «{default}», el de por defecto.")
}

/// 403 like Core's, said before sending anything.
pub fn disabled(view: &View) -> anyhow::Error {
    let mut f = Failure::new(
        Kind::Forbidden,
        format!(
            "{} No se pueden crear, renombrar ni borrar environments, ni crear o mover recursos a uno.",
            disabled_note(view)
        ),
    )
    .hint("trabaja sin --environment (ni FDT_ENVIRONMENT): todo va al de por defecto. Quien opera la plataforma los activa por organización");
    f.scope = Some(DISABLED_SCOPE.into());
    f.into()
}

/// The ids of `key` (`deploy_service_ids`, `database_ids`, `service_ids`) in an environment.
pub fn ids<'a>(environment: &'a Value, key: &str) -> Vec<&'a str> {
    environment["resources"][key].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// How many resources an environment holds.
pub fn resource_count(environment: &Value) -> usize {
    ["deploy_service_ids", "database_ids", "service_ids"].iter().map(|k| ids(environment, k).len()).sum()
}

fn names_match(environment: &Value, query: &str) -> bool {
    let q = query.trim();
    let qs = resolve::slugify(q);
    environment["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(q))
        || ["slug", "name"].iter().any(|k| {
            environment[*k]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(q) || (!qs.is_empty() && resolve::slugify(v) == qs))
        })
}

/// The environments a command keeps to: one when the project is known, every
/// environment with that name across the organization's projects otherwise.
#[derive(Debug, Clone)]
pub struct Scope {
    pub choice: Choice,
    pub environments: Vec<Value>,
}

impl Scope {
    /// The environment's name(s), for messages.
    pub fn label(&self) -> String {
        let mut names: Vec<String> = self.environments.iter().map(|e| s(e, "name")).collect();
        names.dedup();
        names.join(", ")
    }

    pub fn has_service(&self, service: &Value) -> bool {
        let id = resolve::id(service);
        let env = service["environment_id"].as_str();
        self.environments.iter().any(|e| {
            ids(e, "deploy_service_ids").contains(&id.as_str()) || (env.is_some() && e["id"].as_str() == env)
        })
    }

    pub fn has_database(&self, db: &Value) -> bool {
        let id = resolve::id(db);
        self.environments.iter().any(|e| ids(e, "database_ids").contains(&id.as_str()))
    }

    /// Says on stderr that a list is cut to the environment.
    pub fn note(&self) {
        crate::ui::info(&format!("Solo el environment «{}» ({}).", self.label(), self.choice.source.label()));
    }

    /// Picks the resource `query` names among those in the scope. One that
    /// only exists outside it is an error with an explicit environment, and is
    /// used anyway when the environment comes from `.fdt.toml` (a default, not
    /// a fence): `-s <slug>` keeps working in a linked repo.
    pub fn pick(&self, items: &[Value], query: &str, keys: &[&str], what: &str, list: &str, inside: impl Fn(&Self, &Value) -> bool) -> Result<Value> {
        let within: Vec<Value> = items.iter().filter(|i| inside(self, i)).cloned().collect();
        match resolve::pick(&within, query, keys, what, list) {
            Err(e) if failure_of(&e).is_some_and(|f| f.kind == Kind::NotFound) => match resolve::pick(items, query, keys, what, list) {
                Ok(item) if self.choice.source.explicit() => Err(Failure::new(
                    Kind::NotFound,
                    format!(
                        "El {what} «{}» no está en el environment «{}» ({}).",
                        query.trim(),
                        self.label(),
                        self.choice.source.label()
                    ),
                )
                .hint(format!("quita --environment (o FDT_ENVIRONMENT), o usa el de ese {what}; {list}"))
                .details(json!({"found": resolve::id(&item), "environment": self.label()}))
                .into()),
                Ok(item) => Ok(item),
                Err(_) => Err(e),
            },
            other => other,
        }
    }
}

/// Resolves `choice` in `project`, or across every project of the org.
pub async fn scope(api: &Api, org: &OrgRef, choice: Choice, project: Option<&Value>) -> Result<Scope> {
    if let Some(p) = project {
        let view = list(api, &resolve::id(p)).await?;
        let env = view.pick(&choice.query, &s(p, "name"))?;
        return Ok(Scope { choice, environments: vec![env] });
    }
    let projects = resolve::projects(api, &org.id).await?;
    let mut found = Vec::new();
    let mut enabled = false;
    for p in &projects {
        let view = list(api, &resolve::id(p)).await?;
        enabled |= view.enabled;
        found.extend(view.environments.into_iter().filter(|e| names_match(e, &choice.query)));
    }
    if found.is_empty() {
        let mut message = format!("Ningún proyecto de la organización tiene el environment «{}».", choice.query.trim());
        if !enabled && !projects.is_empty() {
            message.push_str(" La organización no tiene environments activados: cada proyecto solo tiene el de por defecto.");
        }
        let mut f = Failure::new(Kind::NotFound, message)
            .hint(format!("fdt environment list -p <proyecto> (viene de {})", choice.source.label()));
        f.scope = Some("projects.environments.not_found".into());
        return Err(f.into());
    }
    Ok(Scope { choice, environments: found })
}

/// One environment of one of `projects` for a write (creating or moving
/// something into it): it has to exist in exactly one of them, and the org
/// has to have environments. Returns the project and the environment.
pub async fn target(api: &Api, projects: &[Value], query: &str, prefer: Option<&str>) -> Result<(Value, Value)> {
    let mut found: Vec<(Value, Value)> = Vec::new();
    let mut first_error = None;
    for p in projects {
        let view = list(api, &resolve::id(p)).await?;
        match view.pick(query, &s(p, "name")) {
            Ok(env) => {
                view.require_enabled()?;
                found.push((p.clone(), env));
            }
            Err(e) => {
                if !view.enabled {
                    return Err(disabled(&view));
                }
                first_error.get_or_insert(e);
            }
        }
    }
    if found.len() > 1
        && let Some(pref) = prefer
        && let Some(i) = found.iter().position(|(p, _)| resolve::id(p) == pref)
    {
        return Ok(found.swap_remove(i));
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(first_error.unwrap_or_else(|| {
            crate::failure::fail_hint(Kind::NotFound, format!("No hay environment «{}».", query.trim()), "fdt environment list -p <proyecto>")
        })),
        _ => {
            let candidates: Vec<String> = found.iter().map(|(p, e)| format!("{} / {} ({})", s(p, "name"), s(e, "name"), s(e, "id"))).collect();
            Err(Failure::new(Kind::Ambiguous, format!("«{}» es un environment de {} proyectos: indica cuál.", query.trim(), found.len()))
                .details(json!({"candidates": candidates}))
                .hint("--project <proyecto>, o el id del environment")
                .into())
        }
    }
}

/// The project (and its environments) that holds the resource `holds` finds,
/// among `projects`.
pub async fn project_holding(api: &Api, projects: &[Value], holds: impl Fn(&Value) -> bool) -> Result<Option<(Value, View, Value)>> {
    for p in projects {
        let view = list(api, &resolve::id(p)).await?;
        if let Some(env) = view.environments.iter().find(|e| holds(e)).cloned() {
            return Ok(Some((p.clone(), view, env)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envs() -> View {
        View::from_data(&json!({"enabled": true, "environments": [
            {"id": "e-prod", "name": "production", "slug": "production", "is_default": true,
             "resources": {"deploy_service_ids": ["s1"], "database_ids": ["d1"], "service_ids": []}},
            {"id": "e-dev", "name": "Dev", "slug": "dev", "is_default": false,
             "resources": {"deploy_service_ids": ["s2"], "database_ids": [], "service_ids": ["a1"]}},
        ]}))
    }

    #[test]
    fn the_flag_beats_the_variable_and_the_variable_beats_the_link() {
        let link = Some(("o1", "e-link"));
        assert_eq!(choose(Some("dev"), Some("qa"), link, "o1").unwrap(), Choice { query: "dev".into(), source: Source::Flag });
        assert_eq!(choose(None, Some("qa"), link, "o1").unwrap().source, Source::Var);
        assert_eq!(choose(Some("  "), Some(""), link, "o1").unwrap(), Choice { query: "e-link".into(), source: Source::Link });
        assert!(choose(None, None, link, "o2").is_none(), "a link of another org does not count");
        assert!(choose(None, None, None, "o1").is_none());
        assert!(Source::Flag.explicit() && Source::Var.explicit() && !Source::Link.explicit());
    }

    #[test]
    fn picks_by_name_slug_or_id_and_says_when_environments_are_off() {
        let view = envs();
        assert_eq!(resolve::id(&view.pick("dev", "Tienda").unwrap()), "e-dev");
        assert_eq!(resolve::id(&view.pick("e-prod", "Tienda").unwrap()), "e-prod");
        assert_eq!(resolve::id(view.default_environment().unwrap()), "e-prod");
        let err = view.pick("staging", "Tienda").unwrap_err();
        let f = failure_of(&err).unwrap();
        assert_eq!(f.kind, Kind::NotFound);
        assert_eq!(f.scope.as_deref(), Some("projects.environments.not_found"));
        let mut off = envs();
        off.enabled = false;
        let msg = failure_of(&off.pick("staging", "Tienda").unwrap_err()).unwrap().message.clone();
        assert!(msg.contains("no tiene environments activados"), "{msg}");
        let err = off.require_enabled().unwrap_err();
        let f = failure_of(&err).unwrap();
        assert_eq!((f.kind, f.scope.as_deref()), (Kind::Forbidden, Some(DISABLED_SCOPE)));
        assert!(envs().require_enabled().is_ok());
    }

    #[test]
    fn a_scope_keeps_its_resources_and_fences_only_when_explicit() {
        let view = envs();
        let items = vec![json!({"id": "s1", "slug": "web", "name": "Web"}), json!({"id": "s2", "slug": "web-dev", "name": "Web dev"})];
        let dev = |source| Scope { choice: Choice { query: "dev".into(), source }, environments: vec![view.environments[1].clone()] };
        let flag = dev(Source::Flag);
        assert!(flag.has_service(&items[1]) && !flag.has_service(&items[0]));
        assert!(flag.has_service(&json!({"id": "new", "environment_id": "e-dev"})), "environment_id counts too");
        assert_eq!(resolve::id(&flag.pick(&items, "web-dev", &["slug", "name"], "servicio", "l", Scope::has_service).unwrap()), "s2");
        let err = flag.pick(&items, "web", &["slug", "name"], "servicio", "l", Scope::has_service).unwrap_err();
        let f = failure_of(&err).unwrap();
        assert_eq!(f.kind, Kind::NotFound);
        assert!(f.message.contains("no está en el environment «Dev»"), "{}", f.message);
        // From .fdt.toml the environment is a default: the slug still resolves.
        let linked = dev(Source::Link);
        assert_eq!(resolve::id(&linked.pick(&items, "web", &["slug", "name"], "servicio", "l", Scope::has_service).unwrap()), "s1");
        assert!(linked.pick(&items, "nope", &["slug"], "servicio", "l", Scope::has_service).is_err());
        assert!(!flag.has_database(&json!({"id": "d1"})));
        assert_eq!(resource_count(&view.environments[1]), 2);
    }
}
