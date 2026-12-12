//! What every command shares: flags, local config, the `.fdt.toml` link,
//! the token and the organization/project/service it works on.

use crate::api::Api;
use crate::config::{self, Config, DEFAULT_SCOPE, Link, OrgRef, credential_key};
use crate::environments::{self, Choice, Scope, Source};
use crate::failure::{Failure, Kind, fail, fail_hint};
use crate::output::Out;
use crate::resolve;
use crate::secrets;
use anyhow::Result;
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Ctx {
    pub out: Out,
    /// `--json` was passed (not just a missing terminal).
    pub json_flag: bool,
    /// A person can be asked: stdin and stdout are a TTY and no `--no-input`.
    pub interactive: bool,
    /// `--no-input` was passed.
    pub no_input: bool,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub config: Config,
    pub link: Option<(PathBuf, Link)>,
    pub org_flag: Option<String>,
    pub api_url_flag: Option<String>,
    /// `--environment`.
    pub environment_flag: Option<String>,
    /// `FDT_ENVIRONMENT`.
    pub environment_var: Option<String>,
}

/// Where the token in use came from.
#[derive(Debug, Clone)]
pub struct TokenInfo {
    pub token: String,
    /// `env`, `keyring` or `file`.
    pub source: &'static str,
    /// Credential key in config.toml, when it was saved.
    pub key: Option<String>,
}

impl Ctx {
    pub fn new(json: bool, no_input: bool, org: Option<String>, api_url: Option<String>, environment: Option<String>) -> Result<Self> {
        let tty = crate::ui::tty();
        let home = config::home()?;
        let cwd = std::env::current_dir()?;
        let config = Config::load(&home)?;
        let link = config::find_link(&cwd)?;
        Ok(Self {
            out: Out { json: json || !std::io::IsTerminal::is_terminal(&std::io::stdout()) },
            json_flag: json,
            interactive: tty && !no_input,
            no_input,
            home,
            cwd,
            config,
            link,
            org_flag: org.filter(|s| !s.trim().is_empty()),
            api_url_flag: api_url,
            environment_flag: environment.filter(|s| !s.trim().is_empty()),
            environment_var: std::env::var(environments::VAR).ok().filter(|s| !s.trim().is_empty()),
        })
    }

    /// `--api-url`, `FDT_API_URL`, the one saved by login, or the public gateway.
    pub fn api_url(&self) -> Result<String> {
        match &self.api_url_flag {
            Some(url) => config::normalize_api_url(url),
            None => Ok(self.config.api_url.clone().unwrap_or_else(|| crate::DEFAULT_API_URL.to_owned())),
        }
    }

    pub fn link_value(&self, f: impl Fn(&Link) -> Option<String>) -> Option<String> {
        self.link.as_ref().and_then(|(_, l)| f(l))
    }

    /// Fails asking for a flag when nobody can be asked.
    pub fn need(&self, flag: &str, why: &str) -> anyhow::Error {
        Failure::new(Kind::MissingInput, format!("Falta {flag}: {why}"))
            .hint(format!("vuelve a ejecutarlo con {flag}"))
            .into()
    }

    /// The token: `FDT_TOKEN`, the one saved for the org in context, or the session one.
    pub fn token(&self) -> Result<Option<TokenInfo>> {
        if let Ok(token) = std::env::var("FDT_TOKEN") {
            let token = token.trim().to_owned();
            if !token.is_empty() {
                return Ok(Some(TokenInfo { token, source: "env", key: None }));
            }
        }
        let api = self.api_url()?;
        let mut scopes = Vec::new();
        if let Some(org) = self.local_org_id() {
            scopes.push(org);
        }
        scopes.push(DEFAULT_SCOPE.to_owned());
        for scope in scopes {
            let key = credential_key(&api, &scope);
            if let Some(cred) = self.config.credentials.get(&key)
                && let Some(token) = secrets::load(&self.home, &key, cred.store)?
            {
                let source = match cred.store {
                    secrets::Store::Keyring => "keyring",
                    secrets::Store::File => "file",
                };
                return Ok(Some(TokenInfo { token, source, key: Some(key) }));
            }
        }
        // A single scoped token saved for this API.
        let prefix = format!("{api}#");
        let mine: Vec<_> = self.config.credentials.iter().filter(|(k, _)| k.starts_with(&prefix)).collect();
        if let [(key, cred)] = mine.as_slice()
            && let Some(token) = secrets::load(&self.home, key, cred.store)?
        {
            let source = if cred.store == secrets::Store::Keyring { "keyring" } else { "file" };
            return Ok(Some(TokenInfo { token, source, key: Some((*key).clone()) }));
        }
        Ok(None)
    }

    /// An org id known without asking the API: `--org` if it is a saved id,
    /// the link, or the active org.
    fn local_org_id(&self) -> Option<String> {
        if let Some(flag) = &self.org_flag {
            let api = self.api_url().ok()?;
            if self.config.credentials.contains_key(&credential_key(&api, flag)) {
                return Some(flag.clone());
            }
            return None;
        }
        self.link_value(|l| l.org.clone())
            .or_else(|| self.config.org.as_ref().map(|o| o.id.clone()))
    }

    /// A client without a token (for the public device-login routes).
    pub fn anonymous(&self) -> Result<Api> {
        Api::new(&self.api_url()?, None)
    }

    /// A client with the token; exit code 3 if there is none.
    pub fn api(&self) -> Result<Api> {
        match self.token()? {
            Some(info) => Api::new(&self.api_url()?, Some(info.token)),
            None => Err(fail_hint(
                Kind::Unauthenticated,
                "No hay sesión de fdt.",
                "fdt login (o exporta FDT_TOKEN con un token fdt_…)",
            )),
        }
    }

    /// The organization to work on: `--org`, `.fdt.toml`, `fdt use`, or the only one.
    pub async fn org(&self, api: &Api) -> Result<OrgRef> {
        if let Some(query) = &self.org_flag {
            let item = resolve::org(api, query).await?;
            return Ok(org_ref(&item));
        }
        if let Some(id) = self.link_value(|l| l.org.clone()) {
            let name = self.link_value(|l| l.org_name.clone()).unwrap_or_else(|| id.clone());
            return Ok(OrgRef { id, name });
        }
        if let Some(org) = &self.config.org {
            return Ok(org.clone());
        }
        let orgs = resolve::orgs(api).await?;
        match orgs.len() {
            0 => Err(fail(Kind::NotFound, "Tu usuario no pertenece a ninguna organización.")),
            1 => Ok(org_ref(&orgs[0])),
            _ if self.interactive => {
                let labels: Vec<String> = orgs.iter().map(|o| crate::output::s(o, "name")).collect();
                let i = crate::ui::select("Organización", &labels)?;
                Ok(org_ref(&orgs[i]))
            }
            _ => Err(Failure::new(Kind::MissingInput, "Perteneces a varias organizaciones: indica cuál.")
                .hint("fdt use <org>, o --org <org> en cada comando")
                .details(serde_json::json!({
                    "candidates": orgs.iter().map(|o| crate::output::s(o, "name")).collect::<Vec<_>>()
                }))
                .into()),
        }
    }

    /// The project in `query`, or the linked one; `None` if neither.
    pub async fn project_opt(&self, api: &Api, org: &OrgRef, query: Option<&str>) -> Result<Option<Value>> {
        if let Some(q) = query {
            return resolve::project(api, &org.id, q).await.map(Some);
        }
        if self.link_value(|l| l.org.clone()).as_deref() == Some(org.id.as_str())
            && let Some(id) = self.link_value(|l| l.project.clone())
        {
            let name = self.link_value(|l| l.project_name.clone()).unwrap_or_else(|| id.clone());
            return Ok(Some(serde_json::json!({"id": id, "name": name})));
        }
        Ok(None)
    }

    /// The project in `query` or the linked one; fails if neither.
    pub async fn project(&self, api: &Api, org: &OrgRef, query: Option<&str>) -> Result<Value> {
        match self.project_opt(api, org, query).await? {
            Some(p) => Ok(p),
            None if self.interactive => {
                let projects = resolve::projects(api, &org.id).await?;
                if projects.is_empty() {
                    return Err(fail_hint(Kind::NotFound, "La organización no tiene proyectos.", "fdt project create <nombre>"));
                }
                let labels: Vec<String> = projects.iter().map(|p| crate::output::s(p, "name")).collect();
                let i = crate::ui::select("Proyecto", &labels)?;
                Ok(projects[i].clone())
            }
            None => Err(self.need("--project <proyecto>", "no hay proyecto en .fdt.toml (fdt link)")),
        }
    }

    /// The environment asked for: `--environment`, `FDT_ENVIRONMENT`, or the
    /// one in `.fdt.toml` when the link is of `org` and of `project` (when the
    /// command names another project, the linked environment is not its).
    pub fn environment_choice(&self, org: &OrgRef, project: Option<&Value>) -> Option<Choice> {
        let link = self.link.as_ref().and_then(|(_, l)| {
            let other_project = project.is_some_and(|p| l.project.as_deref() != Some(resolve::id(p).as_str()));
            if other_project { None } else { Some((l.org.as_deref()?, l.environment.as_deref()?)) }
        });
        environments::choose(self.environment_flag.as_deref(), self.environment_var.as_deref(), link, &org.id)
    }

    /// Where the environment would come from, without calling the API (for
    /// `fdt context`): the value as given and its source.
    pub fn environment_source(&self) -> (Option<String>, Source) {
        if let Some(v) = &self.environment_flag {
            return (Some(v.clone()), Source::Flag);
        }
        if let Some(v) = &self.environment_var {
            return (Some(v.clone()), Source::Var);
        }
        if let Some(v) = self.link_value(|l| l.environment_name.clone().or(l.environment.clone())) {
            return (Some(v), Source::Link);
        }
        (None, Source::Default)
    }

    /// The environment scope lists and names are cut to, if one was asked
    /// for: in `project`, else in the linked project, else across the org.
    pub async fn environment_scope(&self, api: &Api, org: &OrgRef, project: Option<&Value>) -> Result<Option<Scope>> {
        let Some(choice) = self.environment_choice(org, project) else { return Ok(None) };
        let linked = match project {
            Some(_) => None,
            None => self.project_opt(api, org, None).await?,
        };
        environments::scope(api, org, choice, project.or(linked.as_ref())).await.map(Some)
    }

    /// The service in `query` or the linked one, inside the environment in use.
    pub async fn service(&self, api: &Api, org: &OrgRef, query: Option<&str>) -> Result<Value> {
        let scope = self.environment_scope(api, org, None).await?;
        let query = match query {
            Some(q) => q.to_owned(),
            None => match self.link_value(|l| l.service.clone()) {
                Some(id) if self.link_value(|l| l.org.clone()).as_deref() == Some(org.id.as_str()) => {
                    return self.linked_service(api, org, &id, scope.as_ref()).await;
                }
                _ => {
                    if self.interactive {
                        let mut services = resolve::services(api, &org.id).await?;
                        if let Some(sc) = &scope {
                            services.retain(|v| sc.has_service(v));
                        }
                        if services.is_empty() {
                            return Err(fail_hint(Kind::NotFound, "No hay servicios aquí.", "fdt service create"));
                        }
                        let labels: Vec<String> = services.iter().map(|s| crate::output::s(s, "slug")).collect();
                        let i = crate::ui::select("Servicio", &labels)?;
                        return Ok(services[i].clone());
                    }
                    return Err(self.need("--service <servicio>", "no hay servicio en .fdt.toml (fdt link -s <servicio>)"));
                }
            },
        };
        resolve::service(api, &org.id, &query, scope.as_ref()).await
    }

    /// The service of `.fdt.toml`. With an environment named for this command
    /// that it is not in, the service of the same app in that environment:
    /// `fdt deploy --environment dev` in a repo linked to production deploys
    /// the app's dev service.
    async fn linked_service(&self, api: &Api, org: &OrgRef, id: &str, scope: Option<&Scope>) -> Result<Value> {
        let services = resolve::services(api, &org.id).await?;
        let linked = resolve::pick(&services, id, &["slug", "name"], "servicio", "fdt service list")?;
        let Some(sc) = scope.filter(|sc| sc.choice.source.explicit() && !sc.has_service(&linked)) else {
            return Ok(linked);
        };
        let app = linked["app_id"].as_str().unwrap_or_default();
        let siblings: Vec<&Value> = services
            .iter()
            .filter(|v| !app.is_empty() && v["app_id"].as_str() == Some(app) && v["status"] != "deleting" && sc.has_service(v))
            .collect();
        let slug = crate::output::s(&linked, "slug");
        match siblings.as_slice() {
            [one] => {
                crate::ui::info(&format!(
                    "Uso «{}», el servicio de la app en «{}» ({}), en vez del de .fdt.toml («{slug}»).",
                    crate::output::s(one, "slug"),
                    sc.label(),
                    sc.choice.source.label()
                ));
                Ok((*one).clone())
            }
            [] => Err(Failure::new(
                Kind::NotFound,
                format!("La app del servicio de .fdt.toml («{slug}») no tiene servicio en el environment «{}» ({}).", sc.label(), sc.choice.source.label()),
            )
            .hint(format!("crea uno: fdt service create --app {app} --name <nombre> --environment {} (o -s <servicio>)", sc.choice.query))
            .into()),
            several => Err(Failure::new(
                Kind::Ambiguous,
                format!("La app tiene {} servicios en el environment «{}»: indica cuál.", several.len(), sc.label()),
            )
            .details(json!({"candidates": several.iter().map(|v| crate::output::s(v, "slug")).collect::<Vec<_>>()}))
            .hint("-s <servicio>")
            .into()),
        }
    }

    /// A database by name or id, inside the environment in use.
    pub async fn database(&self, api: &Api, org: &OrgRef, query: &str) -> Result<Value> {
        let scope = self.environment_scope(api, org, None).await?;
        resolve::database(api, &org.id, query, scope.as_ref()).await
    }

    /// Destructive commands: `--confirm <exact name>`, or typed at a terminal.
    /// `action` is what happens, e.g. "borrar el proyecto".
    pub fn confirm(&self, expected: &str, given: Option<&str>, action: &str) -> Result<()> {
        match given {
            Some(g) if g == expected => Ok(()),
            Some(g) => Err(Failure::new(
                Kind::ConfirmationRequired,
                format!("--confirm «{g}» no coincide con el nombre exacto «{expected}»."),
            )
            .hint(format!("--confirm {expected}"))
            .into()),
            None if self.interactive => {
                match crate::ui::ask_line(&format!("Vas a {action} «{expected}». Escribe su nombre para confirmar")) {
                    Some(typed) if typed == expected => Ok(()),
                    Some(_) => Err(fail(Kind::Cancelled, "El nombre no coincide; no se hizo nada.")),
                    // EOF or a read error: nobody can answer, so cancel (exit 2) instead of waiting.
                    None => Err(Failure::new(
                        Kind::ConfirmationRequired,
                        format!("No se pudo leer la confirmación (fin de la entrada): no se hizo nada. {} «{expected}» exige --confirm con su nombre exacto.", capitalize(action)),
                    )
                    .hint(format!("--confirm {expected}"))
                    .into()),
                }
            }
            None => Err(Failure::new(
                Kind::ConfirmationRequired,
                format!("{} «{expected}» exige --confirm con su nombre exacto.", capitalize(action)),
            )
            .hint(format!("--confirm {expected}"))
            .into()),
        }
    }
}

pub fn org_ref(item: &Value) -> OrgRef {
    OrgRef {
        id: resolve::id(item),
        name: item["name"].as_str().unwrap_or_default().to_owned(),
    }
}

/// What a `--dry-run` prints: the request that would be sent, without secret values.
pub fn dry_run(ctx: &Ctx, action: &str, method: &str, path: &str, body: Option<Value>) -> Result<()> {
    dry_run_with(ctx, action, method, path, body, Value::Null)
}

/// `dry_run` plus extra fields (what the server would do, when fdt can tell).
pub fn dry_run_with(ctx: &Ctx, action: &str, method: &str, path: &str, body: Option<Value>, extra: Value) -> Result<()> {
    let mut data = serde_json::json!({
        "dry_run": true, "action": action, "method": method, "path": path, "body": body,
    });
    if let Value::Object(map) = extra {
        for (k, v) in map {
            data[k] = v;
        }
    }
    crate::ui::info(&format!("--dry-run: no se cambió nada ({action})."));
    ctx.out.print(&data, || {
        let mut text = format!("{method} {path}");
        if let Some(body) = &data["body"].as_object() {
            text.push('\n');
            text.push_str(&serde_json::to_string_pretty(body).unwrap_or_default());
        }
        text
    })
}

fn capitalize(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}
