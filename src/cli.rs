//! The `fdt` command tree and its dispatch.

use crate::commands::{self, addons, backups, db, deploy, domains, env, environment, misc, org, project, service, session, versions};
use crate::context::Ctx;
use crate::failure;
use crate::ui;
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "fdt",
    version = crate::VERSION,
    about = "La infraestructura de tu organización en Foundathyon desde la terminal: proyectos, servicios, deploys, variables, dominios y bases de datos",
    after_help = "Árbol de comandos:\n\
\x20\x20sesión     login [--token|--with-token] [--no-browser] · logout · whoami · token create|list|revoke\n\
\x20\x20contexto   use <org> · link [-p] [-s] [--environment] · unlink · context · status [-p] · doctor\n\
\x20\x20org        list · show · usage · members · (fdt addons list: extras de pago y tamaños)\n\
\x20\x20project    list · show · create [--if-not-exists] · rename · delete --confirm\n\
\x20\x20environment list [-p] · create [--if-not-exists] · rename · set-default · delete --confirm [--new-default]\n\
\x20\x20service    list [-p] · show · create [--repo|--app] [--size] [--name --environment] [--trigger] [--if-not-exists] · update [--trigger] · move --to\n\
\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20delete --confirm · setup · diagnose · install-workflow · rotate-registry-token --confirm\n\
\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20restart · pause --confirm · resume [--wait]\n\
\x20\x20deploys    deploy [--rebuild] [--wait --timeout] · redeploy [--wait] · rollback --tag|--digest|--to [--wait]\n\
\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20deploys [<id>] [--job] · logs [--tail --since --until]\n\
\x20\x20versiones  create-version <versión> [--ref --remote --wait] · versions [--app -q -n] · deploy <versión> [-s|--app -p --environment] [--wait]\n\
\x20\x20env        list · set [--secret] [--stdin|--from-env|--from-file|--from-db] [--wait] · unset [--wait] · import <.env> [--wait] · pull\n\
\x20\x20domains    list · show · add --route [--strip-prefix] · routes set · verify [--wait] · remove --confirm\n\
\x20\x20db         list · show · create [--engine --size --backups-every --wait] · delete --confirm · url --reveal · credentials [--reveal]\n\
\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20set-credentials --confirm · rename · link · move --to · connect · trash · undelete\n\
\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20backups list · create [--wait] · restore --confirm [--wait] · delete --confirm · policy\n\
\x20\x20otros      api <MÉTODO> <ruta> · completions <shell> · skills [list|add|remove|update] · update [--check]\n\
\x20\x20Las mutaciones aceptan --dry-run. Nada imprime una contraseña o un token sin --reveal. Detalle: fdt <comando> --help.\n\
\x20\x20--environment <env> (o FDT_ENVIRONMENT, o el de .fdt.toml) filtra servicios y bases y elige dónde se crean.\n\n\
Primeros pasos: fdt login · fdt use <org> · fdt link · fdt status\n\
Agentes y CI: exporta FDT_TOKEN con un token fdt_… (fdt token create) y usa --json.\n\
Códigos de salida: 0 bien, 1 error, 2 uso incorrecto, 3 sin sesión, 4 sin permiso, 5 no existe, 6 cuota del plan, 7 el deploy falló, 8 se acabó el --timeout de --wait.\n\
Skills para agentes: fdt skills."
)]
pub struct Cli {
    /// Salida JSON en stdout (los errores, también en JSON por stderr). Sin terminal ya es JSON.
    #[arg(long, global = true)]
    pub json: bool,
    /// Nunca pregunta: si falta un dato, falla diciendo qué flag falta. Sin terminal es lo mismo.
    #[arg(long, global = true, env = "FDT_NO_INPUT")]
    pub no_input: bool,
    /// Organización (nombre o id) en lugar de la de .fdt.toml o `fdt use`.
    #[arg(long, global = true, env = "FDT_ORG", value_name = "ORG")]
    pub org: Option<String>,
    /// URL de la API de Core (por defecto https://api.foundathyon.com/core/api/v1).
    #[arg(long, global = true, env = "FDT_API_URL", value_name = "URL")]
    pub api_url: Option<String>,
    /// Environment del proyecto (nombre, slug o id): filtra los listados de servicios y bases, elige entre
    /// ellos por nombre y dice dónde se crean. Si no, FDT_ENVIRONMENT, luego el de .fdt.toml.
    #[arg(long, global = true, value_name = "ENV")]
    pub environment: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args, Clone, Copy)]
pub struct Wait {
    /// Espera a que termine; sale con 7 si el deploy falla y con 8 si se acaba --timeout. Si la organización ya tiene en curso los deploys simultáneos de su plan, el deploy queda en cola y sigue esperando.
    #[arg(long)]
    pub wait: bool,
    /// Con --wait, cuánto esperar como máximo (30s, 10m, 1h). Cuenta también el tiempo en cola por el límite de deploys simultáneos de la organización.
    #[arg(long, value_name = "DURACIÓN", default_value = "15m", value_parser = commands::parse_duration)]
    pub timeout: std::time::Duration,
}

/// The service a command works on: as an argument or with -s/--service
/// (the same thing), or the one in .fdt.toml.
#[derive(Args, Clone, Default)]
pub struct Svc {
    /// Servicio (slug, nombre o id); por defecto el de .fdt.toml. Lo mismo que -s.
    #[arg(value_name = "SERVICIO")]
    pub service: Option<String>,
    /// Servicio (slug, nombre o id); lo mismo que el argumento.
    #[arg(long = "service", short = 's', value_name = "SERVICIO", conflicts_with = "service")]
    pub service_flag: Option<String>,
}

impl Svc {
    pub fn get(self) -> Option<String> {
        self.service.or(self.service_flag)
    }
}

/// The -s/--service flag alone, for commands whose arguments are something else.
#[derive(Args, Clone, Default)]
pub struct SvcFlag {
    /// Servicio (slug, nombre o id); por defecto el de .fdt.toml.
    #[arg(long = "service", short = 's', value_name = "SERVICIO")]
    pub service: Option<String>,
}

#[derive(Subcommand)]
pub enum Command {
    // ------------------------------------------------------------ sesión
    /// Inicia sesión: login por dispositivo en el navegador, o --token / --with-token para agentes y CI.
    #[command(after_help = "Ejemplos:\n  fdt login\n  fdt login --no-browser\n  echo \"$FDT_TOKEN\" | fdt login --with-token\n\nEl token se guarda en el llavero del sistema (o en ~/.fdt/credentials.toml con permisos 0600 si no hay llavero).\nPara no guardar nada, exporta FDT_TOKEN.")]
    Login {
        /// Guarda este token fdt_… (mejor --with-token: así no queda en el historial del shell).
        #[arg(long, value_name = "TOKEN", conflicts_with = "with_token")]
        token: Option<String>,
        /// Lee el token de stdin.
        #[arg(long)]
        with_token: bool,
        /// No intenta abrir el navegador; solo muestra la URL y el código.
        #[arg(long)]
        no_browser: bool,
    },
    /// Cierra la sesión: revoca el token en el servidor y lo borra de esta máquina.
    Logout,
    /// Quién eres: usuario, token (clase, nivel, alcance, caducidad) y organización activa.
    Whoami,
    /// Tokens fdt_… para agentes y CI.
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },

    // ------------------------------------------------------------ contexto
    /// Fija la organización por defecto de esta máquina.
    Use {
        /// Nombre o id; sin él se pregunta (en una terminal).
        org: Option<String>,
    },
    /// Ata este repo a una organización, proyecto, environment y servicio (escribe .fdt.toml). Con -p y -s,
    /// el servicio tiene que ser de ese proyecto; con --environment, de ese environment.
    #[command(after_help = "Con --environment (o FDT_ENVIRONMENT) guarda ese environment del proyecto: los comandos lo usan\nsi no pasas otro (prioridad: --environment > FDT_ENVIRONMENT > .fdt.toml > el de por defecto del proyecto).\nEn una terminal, si el proyecto tiene varios environments, pregunta cuál.\n\nEjemplos:\n  fdt link -p tienda -s tienda-web\n  fdt link -p tienda --environment dev -s tienda-web-dev")]
    Link {
        /// Proyecto (nombre o id).
        #[arg(long, short = 'p')]
        project: Option<String>,
        /// Servicio de deploy (slug, nombre o id).
        #[arg(long, short = 's')]
        service: Option<String>,
    },
    /// Borra el .fdt.toml de este repo.
    Unlink,
    /// Hacia dónde apunta esta carpeta (sin llamar a la API): URL, token, org, proyecto, servicio.
    Context,
    /// Resumen del contexto: servicios con su último deploy y bases de datos.
    Status {
        /// Proyecto (por defecto el de .fdt.toml; sin él, toda la organización).
        #[arg(long, short = 'p')]
        project: Option<String>,
    },
    /// Comprueba la instalación: API, sesión, organización, .fdt.toml y llavero.
    Doctor,

    // ------------------------------------------------------------ recursos
    /// Organizaciones.
    Org {
        #[command(subcommand)]
        command: OrgCommand,
    },
    /// Proyectos de la organización.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Environments de un proyecto (production, dev, staging…): cada uno con sus servicios y bases.
    #[command(after_help = "El proyecto es -p o el de .fdt.toml. Leer vale con cualquier token; crear, renombrar, cambiar el de\npor defecto, borrar y mover recursos (fdt service move, fdt db move) piden nivel admin.\nSi la organización no tiene environments activados, list lo dice y lo demás falla con\nprojects.environments.disabled (exit 4): todo vive en el de por defecto.\n\nEjemplos:\n  fdt environment list -p tienda\n  fdt environment create staging -p tienda --if-not-exists\n  fdt environment rename staging qa -p tienda\n  fdt environment set-default qa -p tienda\n  fdt environment delete qa -p tienda --confirm qa\n  fdt environment delete production -p tienda --confirm production --new-default qa")]
    Environment {
        #[command(subcommand)]
        command: EnvironmentCommand,
    },
    /// Servicios de deploy.
    Service {
        #[command(subcommand)]
        command: Box<ServiceCommand>,
    },
    /// Lanza un deploy: sin versión, la cabeza de la rama del servicio (redespliega su imagen si ya existe, o
    /// lanza el workflow de GitHub Actions); con una versión (fdt deploy <versión>), esa versión ya construida.
    #[command(after_help = "Sin versión despliega la cabeza de la rama (también después de un rollback); fdt redeploy, en cambio, repite la\nimagen que corre. Un servicio con trigger tag no despliega la rama: solo versiones (deploy.trigger_is_tag).\n\nCon --rebuild y --wait: si el build produce la misma imagen que ya corre, el registry no avisa y Core no crea\ndeployment; fdt lo detecta con el run y la imagen de fdt service diagnose y termina con 0 y unchanged: true.\n\nSi la organización ya tiene en curso tantos deploys como permite su plan, el deployment queda en cola\n(waiting_reason: org_concurrency_limit) y empieza solo cuando termine otro; --wait sigue esperando y --timeout\nsigue contando.\n\nCon una versión (un tag de git ya construido: fdt versions, fdt create-version) la despliega en UN servicio:\n  1. -s <servicio>, o fdt deploy <servicio> <versión>;\n  2. si no, el servicio de .fdt.toml (con --environment, el de la misma app en ese environment);\n  3. con --app o -p, o sin servicio en .fdt.toml: la app (--app, o la del repo: git remote origin), el\n     proyecto (-p, el de .fdt.toml o el único de la app) y el environment (--environment, FDT_ENVIRONMENT o\n     el de .fdt.toml; nunca el de por defecto sin decirlo). En una terminal pregunta lo que falte; con\n     --no-input (o sin terminal) falla diciendo qué flag falta. Si hay varios servicios, pregunta o lista.\nUn argumento solo es la versión si lo parece (v1, 1.2.0, release/1.2) y ningún servicio se llama así.\n\nEjemplos:\n  fdt deploy tienda-web --wait --json\n  fdt deploy -s tienda-web --rebuild\n  fdt deploy --wait --timeout 20m   # el servicio de .fdt.toml\n  fdt deploy v1.4.0 --project tienda --environment production --wait\n  fdt deploy -s tienda-web-staging v1.4.0-rc.1 --dry-run\n  fdt deploy tienda-web v1.4.0 --wait")]
    Deploy {
        /// Servicio (slug, nombre o id) o versión; por defecto el servicio de .fdt.toml.
        #[arg(value_name = "SERVICIO|VERSIÓN")]
        first: Option<String>,
        /// Versión, cuando el primer argumento es el servicio.
        #[arg(value_name = "VERSIÓN")]
        second: Option<String>,
        /// Servicio (slug, nombre o id); con él, el único argumento es la versión.
        #[arg(long = "service", short = 's', value_name = "SERVICIO")]
        service_flag: Option<String>,
        /// Con una versión: la app (id, slug, nombre u owner/repo) en vez de la del repo.
        #[arg(long)]
        app: Option<String>,
        /// Con una versión: el proyecto donde buscar el environment.
        #[arg(long, short = 'p')]
        project: Option<String>,
        /// Siempre lanza el workflow (build nuevo), sin reutilizar la imagen; saca de la pausa.
        #[arg(long)]
        rebuild: bool,
        #[command(flatten)]
        wait: Wait,
        /// Muestra la petición sin enviarla.
        #[arg(long)]
        dry_run: bool,
    },
    /// Redespliega la imagen que corre ahora (o, si nunca hubo una live, la última que llegó), sin build.
    #[command(after_help = "redeploy vs deploy:\n  fdt redeploy   vuelve a desplegar la imagen que corre ahora, sin mirar la rama. Después de un\n                 rollback se queda en la imagen del rollback (avisa si hay una más nueva).\n  fdt deploy     despliega la cabeza de la rama: su imagen si ya existe, o lanza el build. Es lo\n                 que te devuelve a la última versión después de un rollback.\n\nEjemplos:\n  fdt redeploy tienda-web --dry-run   # dice qué imagen redesplegaría (data.image, data.newer_image)\n  fdt redeploy tienda-web --wait")]
    Redeploy {
        #[command(flatten)]
        service: Svc,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        dry_run: bool,
    },
    /// Vuelve a una imagen anterior del servicio, por tag, digest o deployment.
    #[command(after_help = "Ejemplos:\n  fdt rollback tienda-web --tag v1.3.0 --wait\n  fdt rollback tienda-web --to 3f2a      # la imagen de ese deployment (fdt deploys tienda-web)\n  fdt rollback tienda-web --digest sha256:<64 hex> --dry-run")]
    Rollback {
        #[command(flatten)]
        service: Svc,
        /// Tag de la imagen en el registry.
        #[arg(long, conflicts_with_all = ["digest", "to"])]
        tag: Option<String>,
        /// Digest de la imagen (sha256:<64 hex>).
        #[arg(long, conflicts_with = "to")]
        digest: Option<String>,
        /// Id de un deployment anterior (live o superseded), o cualquier prefijo que no sea ambiguo: se usa su digest.
        #[arg(long, value_name = "DEPLOYMENT")]
        to: Option<String>,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        dry_run: bool,
    },
    /// Historial de deploys de un servicio, o el detalle de uno (con --job, el log de ese job del build).
    #[command(after_help = "Ejemplos:\n  fdt deploys tienda-web\n  fdt deploys tienda-web 3f2a          # cualquier prefijo del id que no sea ambiguo\n  fdt deploys -s tienda-web 3f2a --job 42   # con -s, el único argumento es el deployment")]
    Deploys {
        /// Servicio (slug, nombre o id); por defecto el de .fdt.toml. Con -s, este argumento es el deployment.
        #[arg(value_name = "SERVICIO")]
        service: Option<String>,
        /// Id del deployment, o cualquier prefijo que no sea ambiguo.
        deployment: Option<String>,
        /// Servicio (slug, nombre o id); lo mismo que el primer argumento.
        #[arg(long = "service", short = 's', value_name = "SERVICIO")]
        service_flag: Option<String>,
        /// Cuántos mostrar (máximo 50, lo que guarda la API).
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Con un deployment: id del job de GitHub Actions cuyo log mostrar.
        #[arg(long, value_name = "JOB_ID")]
        job: Option<i64>,
        /// Con --job: líneas del log (1-5000).
        #[arg(long, requires = "job", default_value_t = 1000)]
        tail: u32,
    },
    /// Versiones de una app (tags de git con imagen construida) y en qué servicio y environment corre cada una.
    #[command(after_help = "La app es --app, la del servicio de -s, la del repo de esta carpeta (git remote origin) o la del servicio de\n.fdt.toml. Lectura: vale con un token de nivel read.\n\nEjemplos:\n  fdt versions\n  fdt versions --app acme/tienda-web -q 1.4 -n 5 --json\n  fdt versions -s tienda-web")]
    Versions {
        /// App (id, slug, nombre u owner/repo).
        #[arg(long, conflicts_with = "service")]
        app: Option<String>,
        /// La app de este servicio.
        #[arg(long = "service", short = 's', value_name = "SERVICIO")]
        service: Option<String>,
        /// Busca en la versión, el commit y el digest.
        #[arg(long = "query", short = 'q', value_name = "TEXTO")]
        query: Option<String>,
        /// Cuántas mostrar (1-100), las más recientes primero.
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u32,
    },
    /// Crea una versión: un tag anotado de git sobre HEAD (o --ref) subido al remoto. GitHub Actions construye su
    /// imagen; no despliega nada (luego fdt deploy <versión>).
    #[command(after_help = "Antes de crear el tag comprueba, sin cambiar nada:\n  · que estás en un repo git y la versión es un nombre razonable (letras, dígitos, . _ - /);\n  · que no hay cambios sin commitear (si no, falla: --allow-dirty para seguir; con --ref no se mira);\n  · que el commit ya está en una rama del remoto (git push antes);\n  · que el tag no existe ni en local ni en el remoto (--if-not-exists lo da por bueno si es el mismo commit);\n  · que el workflow de ese commit escucha tags, y que la app del repo tiene algún servicio con trigger tag:\n    sin eso no se construye ninguna imagen (avisa; con --wait falla sin crear el tag).\nUsa el git del sistema y tus credenciales de git. En el registry la versión lleva el nombre del tag saneado\n(release/1.2 → release-1.2).\n\nEjemplos:\n  fdt create-version v1.4.0\n  fdt create-version v1.4.0 --dry-run --json\n  fdt create-version v1.4.1 --ref main --wait --timeout 20m   # en CI: espera a que la imagen exista\n  fdt create-version v1.4.0 --if-not-exists && fdt deploy v1.4.0 --environment staging --wait")]
    CreateVersion {
        /// Nombre de la versión (el tag de git): v1.4.0, 1.4.0-rc.1, release/1.4…
        version: String,
        /// Commit, rama o tag a etiquetar (por defecto HEAD).
        #[arg(long = "ref", value_name = "COMMIT|RAMA")]
        git_ref: Option<String>,
        /// Remoto al que se sube el tag.
        #[arg(long, default_value = "origin", value_name = "REMOTO")]
        remote: String,
        /// Mensaje del tag anotado (por defecto, la versión).
        #[arg(long, short = 'm')]
        message: Option<String>,
        /// App de Foundathyon que se comprueba (por defecto la del repo).
        #[arg(long)]
        app: Option<String>,
        /// Sigue aunque haya cambios sin commitear (no entran en la versión).
        #[arg(long)]
        allow_dirty: bool,
        /// Si el tag ya existe en el mismo commit, no falla (lo sube si solo estaba en local).
        #[arg(long)]
        if_not_exists: bool,
        /// Espera a que la imagen de la versión esté en el registry (fdt versions); sale con 8 si se acaba --timeout.
        #[arg(long)]
        wait: bool,
        #[arg(long, value_name = "DURACIÓN", default_value = "20m", value_parser = commands::parse_duration)]
        timeout: std::time::Duration,
        /// Hace todas las comprobaciones y dice qué haría, sin crear ni subir nada.
        #[arg(long)]
        dry_run: bool,
    },
    /// Logs de ejecución de un servicio (las últimas líneas; sin seguimiento en vivo).
    #[command(after_help = "Ejemplos:\n  fdt logs tienda-web --since 10m\n  fdt logs -s tienda-web --tail 50")]
    Logs {
        #[command(flatten)]
        service: Svc,
        /// Líneas (1-1000).
        #[arg(long, default_value_t = 200)]
        tail: u32,
        /// Desde: una duración hacia atrás (30s, 10m, 2h, 1d) o una fecha RFC 3339.
        #[arg(long, value_parser = commands::parse_instant, value_name = "DURACIÓN|FECHA")]
        since: Option<chrono::DateTime<chrono::Utc>>,
        /// Hasta: una duración hacia atrás o una fecha RFC 3339.
        #[arg(long, value_parser = commands::parse_instant, value_name = "DURACIÓN|FECHA")]
        until: Option<chrono::DateTime<chrono::Utc>>,
    },
    /// Variables de entorno de un servicio. La API reemplaza el conjunto: fdt lee, mezcla y escribe.
    Env {
        #[command(subcommand)]
        command: EnvCommand,
    },
    /// Bases de datos (Postgres, MongoDB), sus backups y la papelera.
    Db {
        #[command(subcommand)]
        command: DbCommand,
    },
    /// Dominios propios (acme.com, app.acme.com) con rutas por path hacia los servicios.
    #[command(after_help = "Leer vale con cualquier token; añadir, cambiar rutas, comprobar y quitar piden nivel admin.\nUn token limitado a proyectos no los ve (cli.token_scope): son de la organización.\nCupo del plan: Free 0, Starter 1, Pro 5, Enterprise sin límite (fdt domains list lo muestra).\n\nEjemplos:\n  fdt domains add app.acme.com -s web                      # todo a un servicio\n  fdt domains add acme.com --route /=web --route /api=api --strip-prefix /api\n  fdt domains show acme.com                                # registros DNS que hay que crear y su estado\n  fdt domains verify acme.com --wait --timeout 30m\n  fdt domains routes set acme.com --route /=web-v2\n  fdt domains remove acme.com --confirm acme.com")]
    Domains {
        #[command(subcommand)]
        command: DomainsCommand,
    },
    /// Servicios extra (add-ons de pago): los que tiene la organización y qué recurso ocupa cada unidad.
    #[command(after_help = "Leer vale con cualquier token. Debajo de las unidades, cada tamaño (--size de service create y\ndb create) con lo que costaría uno nuevo ahora: incluido, un extra ya pagado libre o el extra que\nharía falta con su precio. Comprar, cancelar y cambiar de tamaño los extras se hace en el panel\n(Plan y facturación): payments pide la sesión del owner y el gateway público no lo expone a los\ntokens del CLI.\n\nEjemplos:\n  fdt addons list\n  fdt addons list --json | jq '.units[] | select(.held_by == null)'   # unidades libres\n  fdt addons list --json | jq '.sizes[] | {code, status, price: .price.text}'")]
    Addons {
        #[command(subcommand)]
        command: AddonsCommand,
    },
    /// Llamada cruda y autenticada a la API, como `gh api`. {org}, {project}, {environment} y {service} se reemplazan por el contexto.
    #[command(after_help = "Con un error HTTP stdout queda vacío: el error va por stderr (en JSON con --json o sin terminal), con el cuerpo de la respuesta en error.details.body.\n{environment} es el environment en uso (--environment, FDT_ENVIRONMENT, .fdt.toml) o el de por defecto del proyecto.\n\nEjemplos:\n  fdt api GET /organizations/{org}/apps\n  fdt api GET /projects/{project}/environments\n  fdt api PATCH /organizations/{org}/deploy/services/{service} --data '{\"name\":\"API\"}'\n  fdt api POST /organizations/{org}/projects --input body.json")]
    Api {
        /// GET, POST, PUT, PATCH o DELETE.
        method: String,
        /// Ruta relativa a la URL de la API (p. ej. /organizations/{org}/usage).
        path: String,
        /// Cuerpo JSON en línea.
        #[arg(long, short = 'd', conflicts_with = "input")]
        data: Option<String>,
        /// Cuerpo JSON desde un archivo (- es stdin).
        #[arg(long)]
        input: Option<PathBuf>,
        /// Parámetro de query k=v (se puede repetir).
        #[arg(long = "query", short = 'q', value_name = "K=V")]
        query: Vec<String>,
    },

    // ------------------------------------------------------------ herramienta
    /// Script de autocompletado para tu shell.
    Completions { shell: clap_complete::Shell },
    /// Skills para agentes (Claude Code, Codex, Cursor): lista, instala, quita o actualiza.
    Skills {
        #[command(subcommand)]
        command: Option<SkillsCommand>,
        /// En tu usuario (~/.claude/skills, ~/.agents/skills) en vez de este repo.
        #[arg(short = 'g', long, global = true)]
        global: bool,
        /// Solo estos agentes: claude, codex, cursor, copilot (separados por comas).
        #[arg(long, global = true, value_name = "AGENTES")]
        agent: Option<String>,
        /// Lee las skills de una carpeta (skills/<nombre>/SKILL.md) en vez de las del binario.
        #[arg(long, global = true, value_name = "RUTA")]
        from: Option<PathBuf>,
    },
    /// Actualiza fdt al último binario publicado en GitHub.
    Update {
        /// Solo avisa si hay una versión nueva.
        #[arg(long)]
        check: bool,
    },
}

#[derive(Subcommand)]
pub enum TokenCommand {
    /// Crea un token scoped para una organización (y opcionalmente unos proyectos). Se muestra una sola vez.
    Create {
        /// Nombre para reconocerlo (p. ej. ci-tienda).
        name: String,
        /// read (solo lectura), deploy (lectura, deploys y variables) o admin.
        #[arg(long, default_value = "deploy", value_parser = ["read", "deploy", "admin"])]
        level: String,
        /// Limita el token a este proyecto (se puede repetir).
        #[arg(long = "project", short = 'p')]
        projects: Vec<String>,
        /// Caducidad en días (1-365).
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(1..=365))]
        expires_in_days: u16,
        /// Imprime el token (se muestra una sola vez).
        #[arg(long)]
        reveal: bool,
        /// Escribe el token en este archivo (permisos 0600) en vez de imprimirlo.
        #[arg(long, short = 'o', value_name = "ARCHIVO")]
        output: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Tus tokens (sin secreto).
    List,
    /// Revoca un token (por id o nombre). Una sesión (sobre todo la actual) exige --confirm: cierra
    /// esa sesión y revoca en cascada los tokens creados con ella.
    Revoke {
        token: String,
        /// Con una sesión: su nombre exacto (o su id si no tiene nombre).
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum OrgCommand {
    /// Tus organizaciones y tu rol en cada una.
    List,
    /// Detalle de una organización (por defecto la del contexto).
    Show { org: Option<String> },
    /// Consumo frente a los límites del plan.
    Usage { org: Option<String> },
    /// Miembros de la organización.
    Members { org: Option<String> },
}

#[derive(Subcommand)]
pub enum ProjectCommand {
    /// Proyectos de la organización.
    List,
    /// Un proyecto con sus apps y bases de datos.
    Show { project: Option<String> },
    /// Crea un proyecto.
    Create {
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Si ya existe uno con ese nombre, lo devuelve en vez de fallar (si hay varios, sale con 2 y los lista).
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Cambia el nombre y/o la descripción de un proyecto.
    Rename {
        project: String,
        /// Nombre nuevo.
        new_name: Option<String>,
        /// Descripción nueva ("" la vacía).
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Borra un proyecto (debe estar sin servicios). Exige --confirm <nombre exacto>, también con --dry-run.
    Delete {
        project: String,
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum EnvironmentCommand {
    /// Environments del proyecto, el de por defecto primero, con cuántos servicios y bases tiene cada uno.
    List {
        #[arg(long, short = 'p')]
        project: Option<String>,
    },
    /// Crea un environment (1-63 caracteres, al menos una letra o un dígito). Nunca nace como el de por defecto.
    Create {
        name: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        /// Si ya hay uno con ese nombre (o slug), lo devuelve en vez de fallar.
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Cambia el nombre (y con él el slug) de un environment.
    Rename {
        /// Environment (nombre, slug o id).
        environment: String,
        new_name: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Hace de este el environment por defecto del proyecto (donde nace lo que se crea sin --environment).
    SetDefault {
        environment: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Borra un environment vacío (mueve o borra antes lo que tenga). Exige --confirm <nombre exacto>, también
    /// con --dry-run. Si es el de por defecto, --new-default elige cuál pasa a serlo (sin él, en una terminal
    /// pregunta; si no, Core elige el más antiguo).
    Delete {
        environment: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        /// Environment que pasa a ser el de por defecto (solo al borrar el de por defecto).
        #[arg(long, value_name = "ENV")]
        new_default: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args)]
pub struct ServiceCreate {
    /// Primera parte del subdominio: la URL queda https://<subdominio>-<sufijo de la org>.<dominio>
    /// (--dry-run la muestra). Sin él, Core lo genera a partir del repo (<repo>-<8 caracteres>).
    #[arg(value_name = "SUBDOMINIO")]
    pub subdomain: Option<String>,
    /// Repo de GitHub (owner/nombre) de la app a desplegar.
    #[arg(long, conflicts_with = "app")]
    pub repo: Option<String>,
    /// App de Core (id, slug o nombre) en vez de --repo.
    #[arg(long)]
    pub app: Option<String>,
    /// Pone la app en este proyecto (idempotente).
    #[arg(long, short = 'p')]
    pub project: Option<String>,
    /// Nombre visible (por defecto el de la app). Con un environment y una app que ya tiene servicio, crea
    /// otro servicio de la app con este nombre (único en la organización).
    #[arg(long)]
    pub name: Option<String>,
    /// Rama que se despliega (por defecto la rama por defecto del repo).
    #[arg(long)]
    pub branch: Option<String>,
    /// Puerto en el que escucha el contenedor (por defecto 3000; en un servicio adicional, el del primero).
    #[arg(long)]
    pub port: Option<u16>,
    /// Tamaño del servicio: xs (256 MB), s (512 MB) o m (1024 MB). Por defecto xs; en un servicio adicional,
    /// el del primero. Antes de crear dice si sale incluido en el plan, si usa un extra ya pagado o qué extra
    /// hace falta (con su precio); en ese caso no crea nada y sale con 6: el extra se compra en el panel.
    /// También acepta los MB (--size 512).
    #[arg(long, value_name = "TAMAÑO", value_parser = crate::sizes::parse_service_size)]
    pub size: Option<u32>,
    /// Memoria en MB (256, 512 o 1024). Igual que --size, que es la forma recomendada; los dos a la vez
    /// tienen que coincidir.
    #[arg(long)]
    pub memory: Option<u32>,
    /// Ruta del healthcheck (p. ej. /health).
    #[arg(long)]
    pub health_path: Option<String>,
    /// Dockerfile, relativo a --build-context (por defecto Dockerfile).
    #[arg(long)]
    pub dockerfile: Option<String>,
    /// Carpeta de contexto del build (por defecto .).
    #[arg(long)]
    pub build_context: Option<String>,
    /// El workflow no corre en cada push a la rama: solo despliega con fdt deploy (auto_deploy=false).
    #[arg(long)]
    pub no_auto_deploy: bool,
    /// branch (por defecto: cada push a la rama despliega) o tag (no despliega solo: crea versiones con
    /// fdt create-version y despliégalas con fdt deploy <versión>).
    #[arg(long, value_parser = ["branch", "tag"])]
    pub trigger: Option<String>,
    /// Cómo instala Core el workflow y el secreto del registry en el repo: commit (por defecto, como el
    /// panel: commit directo en la rama; ese push lanza el primer build y tu copia local queda atrás: haz
    /// git pull; sube el Dockerfile ANTES), pull_request (abre un PR; el primer build llega al fusionarlo) o
    /// manual (no toca GitHub; luego fdt service install-workflow).
    #[arg(long, value_parser = ["commit", "pull_request", "manual"], default_value = "commit")]
    pub workflow_mode: String,
    /// Variable inicial KEY=VALUE (se puede repetir).
    #[arg(long = "env", short = 'e', value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Secreto inicial KEY=VALUE (se puede repetir). Queda en el historial del shell: mejor --secret-from-env/--secret-from-file.
    #[arg(long = "secret", value_name = "KEY=VALUE")]
    pub secrets: Vec<String>,
    /// Secreto inicial leído de una variable de entorno local: KEY o KEY=VARIABLE (se puede repetir).
    #[arg(long = "secret-from-env", value_name = "KEY[=VAR]")]
    pub secrets_from_env: Vec<String>,
    /// Secreto inicial leído de un archivo: KEY=RUTA (se puede repetir).
    #[arg(long = "secret-from-file", value_name = "KEY=RUTA")]
    pub secrets_from_file: Vec<String>,
    /// Solo en otro servicio de una app que ya tiene uno: none (por defecto; espera a fdt deploy), build (lanza
    /// el workflow en su rama) o image:<tag|sha256:…> (despliega sin build esa imagen del repositorio de la app).
    #[arg(long, value_name = "MODO", value_parser = parse_first_deploy)]
    pub first_deploy: Option<serde_json::Value>,
    /// Si la app ya tiene el servicio pedido, lo devuelve en vez de fallar: lo reconoce por la app/repo (aunque
    /// Core le haya puesto sufijo al subdominio) y, si se dan, por el environment y --name. Si varios encajan,
    /// sale con 2 y los lista.
    #[arg(long)]
    pub if_not_exists: bool,
    #[arg(long)]
    pub dry_run: bool,
}

/// `none`, `build` or `image:<ref>` → Core's `first_deploy`.
fn parse_first_deploy(text: &str) -> Result<serde_json::Value, String> {
    match text.trim() {
        "none" | "build" => Ok(serde_json::json!({"mode": text.trim()})),
        other => match other.strip_prefix("image:").map(str::trim) {
            Some(image) if !image.is_empty() => Ok(serde_json::json!({"mode": "image", "image": image})),
            _ => Err(format!("«{text}» no vale: none, build o image:<tag|sha256:…>")),
        },
    }
}

#[derive(Args)]
pub struct ServiceUpdate {
    #[command(flatten)]
    pub service: Svc,
    /// Nombre visible.
    #[arg(long)]
    pub name: Option<String>,
    /// Rama que se despliega (no reescribe el workflow: fdt service install-workflow).
    #[arg(long)]
    pub branch: Option<String>,
    /// Puerto del contenedor.
    #[arg(long)]
    pub port: Option<u16>,
    /// Tamaño: xs (256 MB), s (512 MB) o m (1024 MB), lo que deje el plan (o los MB). Un servicio ligado a
    /// un extra pagado tiene el tamaño del extra: Core lo rechaza con deploy.addon_size_fixed.
    #[arg(long, value_name = "TAMAÑO", value_parser = crate::sizes::parse_service_size)]
    pub size: Option<u32>,
    /// Memoria en MB (256, 512 o 1024). Igual que --size; los dos a la vez tienen que coincidir.
    #[arg(long)]
    pub memory: Option<u32>,
    /// Ruta del healthcheck; "" lo quita.
    #[arg(long)]
    pub health_path: Option<String>,
    #[arg(long)]
    pub dockerfile: Option<String>,
    #[arg(long)]
    pub build_context: Option<String>,
    /// true: el workflow corre en cada push a la rama; false: solo con fdt deploy.
    #[arg(long, value_name = "BOOL")]
    pub auto_deploy: Option<bool>,
    #[arg(long, value_parser = ["manual", "commit", "pull_request"])]
    pub workflow_mode: Option<String>,
    /// branch o tag. Pasar a tag (o volver) reescribe el workflow de la app en sus ramas: haz git pull.
    #[arg(long, value_parser = ["branch", "tag"])]
    pub trigger: Option<String>,
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand)]
pub enum ServiceCommand {
    /// Servicios de la organización o de un proyecto, con URL, estado y último deploy.
    List {
        #[arg(long, short = 'p')]
        project: Option<String>,
    },
    /// Un servicio.
    Show {
        #[command(flatten)]
        service: Svc,
    },
    /// Crea el servicio de deploy de una app, como el panel: subdominio con el sufijo de la organización,
    /// imagen con el nombre del repo, y el workflow con el secreto del registry instalados en el repo.
    #[command(after_help = "Ejemplos:\n  fdt service create tienda-web --repo acme/tienda-web --project tienda --if-not-exists --json\n  fdt service create tienda-web --repo acme/tienda-web --port 8080 --size s --workflow-mode pull_request\n  fdt service create --repo acme/tienda-web --dry-run     # Core elige el subdominio\n  fdt service create --repo acme/tienda-web -p tienda --environment dev --name tienda-web-dev --branch develop --if-not-exists\n  fdt service create --repo acme/tienda-web -p tienda --environment production --name tienda-web-prod --trigger tag\n\nPor defecto: puerto 3000, tamaño xs (256 MB), la rama por defecto del repo y\n--workflow-mode commit (commit directo del workflow en la rama: dispara el primer build, así que sube el\nDockerfile antes, y luego haz git pull).\n\nEnvironment (--environment, FDT_ENVIRONMENT o el de .fdt.toml; si no, el de por defecto del proyecto):\n  · La app no tiene servicio: crea el primero en ese environment (POST …/apps/{app}/deploy/configure).\n  · La app ya tiene servicio y pasas --name y un environment: crea OTRO servicio de la app ahí\n    (POST …/apps/{app}/deploy/services). Hereda del primero el Dockerfile, la imagen, el secreto del\n    registry, el workflow_mode y, si no los pasas, el puerto y la memoria. No lanza deploy: luego fdt deploy.\n  · La app ya tiene servicio y falta --name o el environment: falla con fdt.service_exists.\n    --first-deploy build|image:<tag> lo despliega al crearlo.\n  · --if-not-exists devuelve el servicio de la app que encaje con el environment y --name que pases (si\n    no pasas ninguno, el único que tenga); si no hay ninguno, crea según lo anterior; si hay varios, exit 2.")]
    Create(Box<ServiceCreate>),
    /// Cambia ajustes (nombre, rama, trigger, puerto, memoria, healthcheck, build).
    #[command(after_help = "Ejemplos:\n  fdt service update tienda-web --size s\n  fdt service update tienda-web-prod --trigger tag   # solo despliega versiones (fdt deploy <versión>)")]
    Update(ServiceUpdate),
    /// Mueve el servicio a otro environment de su proyecto. No cambia su URL, variables ni deploys.
    #[command(after_help = "Ejemplos:\n  fdt service move tienda-web-dev --to dev\n  fdt service move -s tienda-web --to staging --dry-run")]
    Move {
        #[command(flatten)]
        service: Svc,
        /// Environment de destino (nombre, slug o id).
        #[arg(long, value_name = "ENV")]
        to: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Borra un servicio. Exige --confirm <slug exacto>, también con --dry-run.
    #[command(after_help = "No toca el repo de GitHub: allí quedan .github/workflows/foundathyon.yml y el secreto\nFOUNDATHYON_REGISTRY_TOKEN (revocado). Con auto deploy, cada push a la rama corre el workflow y falla al\nentrar al registry. Si la app tiene otros servicios, siguen usando el workflow y el secreto: no los quites (Core reescribe el workflow sin el servicio borrado). Si era el último, quítalos con:\n  git rm .github/workflows/foundathyon.yml && git commit -m \"chore: remove Foundathyon deploy\" && git push\n  gh secret delete FOUNDATHYON_REGISTRY_TOKEN --repo <dueño/repo>")]
    Delete {
        #[command(flatten)]
        service: Svc,
        #[arg(long, value_name = "SLUG")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Solo lectura: workflow de GitHub Actions, Dockerfiles sugeridos y estado del token del registry.
    Setup {
        #[command(flatten)]
        service: Svc,
        /// Escribe el workflow en este repo (por defecto .github/workflows/foundathyon.yml).
        #[arg(long, value_name = "RUTA", num_args = 0..=1, default_missing_value = ".github/workflows/foundathyon.yml")]
        write_workflow: Option<PathBuf>,
    },
    /// Instala el workflow y su secreto en el repo de GitHub, por commit o pull request.
    #[command(after_help = "Sin --mode usa el workflow_mode del servicio (commit o pull_request), o commit si es manual.\nCon --mode commit, Core hace commit en la rama: ese push dispara un build y deja tu copia local atrás (haz git pull).")]
    InstallWorkflow {
        #[command(flatten)]
        service: Svc,
        /// commit o pull_request (por defecto el modo del servicio, o commit si es manual).
        #[arg(long, value_parser = ["commit", "pull_request"])]
        mode: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Crea un token fdr_ nuevo del registry y REVOCA el anterior: el workflow deja de poder publicar
    /// imágenes hasta que actualices el secreto del repo. Exige --confirm <slug>, también con --dry-run.
    RotateRegistryToken {
        #[command(flatten)]
        service: Svc,
        #[arg(long, value_name = "SLUG")]
        confirm: Option<String>,
        /// Imprime el token nuevo.
        #[arg(long)]
        reveal: bool,
        /// Escribe el token nuevo en este archivo (0600).
        #[arg(long, short = 'o', value_name = "ARCHIVO")]
        output: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Reinicia el contenedor con la misma imagen y ajustes (sin deployment nuevo).
    #[command(after_help = "Termina cuando el deployer acepta el reinicio. No tiene --wait: no crea deployment y la API no\ndice cuándo el contenedor nuevo vuelve a responder. Para un reinicio que se pueda esperar: fdt redeploy --wait.")]
    Restart {
        #[command(flatten)]
        service: Svc,
        #[arg(long)]
        dry_run: bool,
    },
    /// Pausa el servicio: 0 contenedores (deja de responder). Exige --confirm <slug>, también con --dry-run.
    Pause {
        #[command(flatten)]
        service: Svc,
        #[arg(long, value_name = "SLUG")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Reanuda un servicio pausado con la imagen más reciente.
    Resume {
        #[command(flatten)]
        service: Svc,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        dry_run: bool,
    },
    /// Explica por qué un servicio no despliega: los checks del repo, el workflow, la imagen y el deployment.
    Diagnose {
        #[command(flatten)]
        service: Svc,
        /// Vuelve a leer GitHub sin esperar a la caché de 60 s.
        #[arg(long)]
        refresh: bool,
    },
}

#[derive(Subcommand)]
pub enum EnvCommand {
    /// Variables del servicio; los secretos salen enmascarados (la API nunca devuelve su valor).
    #[command(after_help = "Ejemplos:\n  fdt env list tienda-web\n  fdt env list -s tienda-web --json")]
    List {
        #[command(flatten)]
        service: Svc,
    },
    /// Crea o cambia variables. Un cambio redespliega el servicio (env_change) si tiene imagen.
    #[command(after_help = "El servicio va con -s; también vale primero (fdt env set tienda-web-acme FOO=1) cuando no puede ser\nun nombre de variable (un slug lleva guion). --wait espera al reinicio (deployment env_change).\n\nEjemplos:\n  fdt env set LOG_LEVEL=debug MODE=prod --service tienda-web --wait\n  fdt env set STRIPE_KEY --secret --stdin -s tienda-web < key.txt\n  fdt env set STRIPE_KEY --secret --from-env STRIPE_KEY -s tienda-web\n  fdt env set DATABASE_URL --from-db tienda-pg -s tienda-web   # sin imprimir la URL")]
    Set {
        /// KEY=VALUE (o solo KEY con --stdin, --from-env, --from-file o --from-db).
        #[arg(required = true, value_name = "KEY=VALUE")]
        assignments: Vec<String>,
        #[command(flatten)]
        service: SvcFlag,
        /// Guarda las variables como secretas.
        #[arg(long)]
        secret: bool,
        /// El valor es la cadena de conexión de esta base (se guarda como secreto, nunca se imprime).
        #[arg(long, value_name = "BASE", conflicts_with_all = ["stdin", "from_env", "from_file"])]
        from_db: Option<String>,
        /// Toma el valor (de una sola KEY) de esta variable de entorno local.
        #[arg(long, value_name = "VARIABLE", conflicts_with_all = ["stdin", "from_file"])]
        from_env: Option<String>,
        /// Toma el valor (de una sola KEY) de este archivo.
        #[arg(long, value_name = "RUTA", conflicts_with = "stdin")]
        from_file: Option<PathBuf>,
        /// Con --from-db, la cadena pública en vez de la interna (db-<id>).
        #[arg(long, requires = "from_db")]
        public: bool,
        /// Lee el valor (de una sola KEY) de stdin.
        #[arg(long)]
        stdin: bool,
        /// Muestra el cambio sin escribirlo (con --from-db no lee la contraseña de la base).
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        wait: Wait,
    },
    /// Quita variables. Avisa de las que no existen.
    Unset {
        #[arg(required = true)]
        keys: Vec<String>,
        #[command(flatten)]
        service: SvcFlag,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        wait: Wait,
    },
    /// Sube un archivo .env y lo mezcla con lo que hay.
    Import {
        /// El archivo .env (- es stdin).
        file: PathBuf,
        #[command(flatten)]
        service: SvcFlag,
        /// Todas las del archivo como secretas.
        #[arg(long)]
        secret: bool,
        /// Solo estas como secretas (se puede repetir).
        #[arg(long = "secret-key", value_name = "KEY")]
        secret_keys: Vec<String>,
        /// Quita las variables que no están en el archivo.
        #[arg(long)]
        replace: bool,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        wait: Wait,
    },
    /// Baja las variables no secretas en formato .env (los secretos van como comentario).
    Pull {
        #[command(flatten)]
        service: Svc,
        /// Archivo de salida (por defecto stdout).
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum DbCommand {
    /// Bases de la organización o de un proyecto: motor, host y estado.
    List {
        #[arg(long, short = 'p')]
        project: Option<String>,
    },
    /// Una base (sin contraseña).
    Show { db: String },
    /// Crea una base Postgres o MongoDB.
    Create {
        /// 3-32 caracteres a-z, 0-9, -.
        name: String,
        /// Motor: postgres o mongo, si la organización lo ofrece (fdt db list --json → engines).
        #[arg(long, value_parser = ["postgres", "mongo"], default_value = "postgres")]
        engine: String,
        /// Nombre de la base dentro del motor (por defecto fd_<org>_<nombre>).
        #[arg(long)]
        db_name: Option<String>,
        /// Usuario (por defecto igual que --db-name).
        #[arg(long)]
        db_user: Option<String>,
        /// Tamaño: xs (256 MB · 1 GB de disco), s (512 MB · 5 GB), m (1 GB · 10 GB) o l (1 GB · 20 GB). Sin
        /// él, la base del plan mientras quepa y, si no, el primer extra libre. Antes de crear dice si sale
        /// incluida en el plan, si usa un extra ya pagado o qué extra hace falta (con su precio); en ese caso
        /// no crea nada y sale con 6: el extra se compra en el panel.
        #[arg(long, value_name = "TAMAÑO", value_parser = crate::sizes::parse_database_size)]
        size: Option<String>,
        /// La pone en este proyecto (con --environment, el de .fdt.toml si no se pasa).
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long)]
        if_not_exists: bool,
        /// Backups programados desde el principio: cada cuánto (30m, 6h, 1d). Va con --backup-copies.
        #[arg(long, value_parser = commands::parse_duration, value_name = "DURACIÓN", requires = "backup_copies")]
        backups_every: Option<std::time::Duration>,
        /// Con --backups-every: cuántas copias guardar (la más vieja se borra al llegar la siguiente).
        #[arg(long, value_name = "N", requires = "backups_every", value_parser = clap::value_parser!(u32).range(1..))]
        backup_copies: Option<u32>,
        /// Espera a que esté ready.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "10m", value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        timeout: std::time::Duration,
        #[arg(long)]
        dry_run: bool,
    },
    /// Borra una base. Exige --confirm <nombre exacto>, también con --dry-run. Si la plataforma tiene
    /// backups, antes saca un backup final y la base pasa 24 h por la papelera (fdt db trash, fdt db undelete).
    Delete {
        db: String,
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Imprime la cadena de conexión CON contraseña (interna por defecto: la que usan los servicios).
    Url {
        db: String,
        /// Necesario: la URL lleva la contraseña.
        #[arg(long)]
        reveal: bool,
        /// La cadena pública (si la base tiene acceso público).
        #[arg(long)]
        public: bool,
    },
    /// Usuario, host y cadenas; la contraseña solo con --reveal. Cada lectura queda en auditoría.
    Credentials {
        db: String,
        /// Muestra la contraseña y las cadenas completas.
        #[arg(long)]
        reveal: bool,
    },
    /// Cambia el usuario y/o la contraseña de una base (Postgres o MongoDB). Las apps que la usan dejan de
    /// conectar hasta que actualices su cadena (fdt env set DATABASE_URL --from-db). Exige --confirm <nombre>,
    /// también con --dry-run.
    SetCredentials {
        db: String,
        /// Usuario nuevo.
        #[arg(long)]
        user: Option<String>,
        /// Lee la contraseña nueva de stdin.
        #[arg(long, conflicts_with = "password_from_env")]
        password_stdin: bool,
        /// Lee la contraseña nueva de esta variable de entorno.
        #[arg(long, value_name = "VARIABLE")]
        password_from_env: Option<String>,
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Pone en un proyecto una base que no tiene ninguno. Una base pertenece a un solo proyecto: si ya es de otro, falla.
    Link {
        db: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Obsoleto: una base pertenece a su proyecto y Core ya no deja quitársela (409 deploy.database_unlink_forbidden).
    /// Solo queda para bases de antes que siguen en varios proyectos.
    #[command(hide = true)]
    Unlink {
        db: String,
        #[arg(long, short = 'p')]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Mueve la base a otro environment de su proyecto. No cambia host, usuario ni credenciales.
    #[command(after_help = "Ejemplos:\n  fdt db move tienda-pg --to dev\n  fdt db move tienda-pg --to staging --dry-run")]
    Move {
        db: String,
        /// Environment de destino (nombre, slug o id).
        #[arg(long, value_name = "ENV")]
        to: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Cambia el nombre de una base (solo el nombre que ves; host, usuario y credenciales no cambian).
    Rename {
        db: String,
        /// Nombre nuevo (3-32, a-z0-9-).
        new_name: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Abre psql o mongosh ya conectado (necesita acceso público y una terminal).
    Connect { db: String },
    /// Backups de una base: listar, sacar uno, restaurar, borrar y programarlos.
    #[command(after_help = "Listar vale con cualquier token; lo demás pide nivel admin. No hay descarga: los backups no salen de la plataforma.\n\nEjemplos:\n  fdt db backups list tienda-pg\n  fdt db backups create tienda-pg --wait\n  fdt db backups policy tienda-pg --enable --every 1d --copies 7\n  fdt db backups restore tienda-pg 3f2a --confirm tienda-pg --wait   # reemplaza los datos actuales\n  fdt db backups delete tienda-pg 3f2a --confirm <id completo>")]
    Backups {
        #[command(subcommand)]
        command: BackupsCommand,
    },
    /// Bases borradas que siguen en la papelera (24 h) y si se pueden recuperar.
    Trash,
    /// Recupera una base de la papelera con el mismo host, usuario y contraseña (restaura su backup final).
    Undelete {
        /// Nombre o id de la base en la papelera (fdt db trash).
        db: String,
        /// Nombre nuevo, si otra base activa tomó el suyo (deploy.database_restore_name_taken).
        #[arg(long)]
        name: Option<String>,
        /// Espera a que esté ready.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "30m", value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        timeout: std::time::Duration,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum BackupsCommand {
    /// La programación (policy), los límites del plan y los backups, del más nuevo al más viejo.
    List { db: String },
    /// Saca un backup manual ahora (la base tiene que estar ready).
    Create {
        db: String,
        /// Espera a que termine (succeeded); sale con 1 si falla y con 8 si se acaba --timeout.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "30m", value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        timeout: std::time::Duration,
        #[arg(long)]
        dry_run: bool,
    },
    /// Restaura un backup sobre la MISMA base: reemplaza todos sus datos actuales. Exige --confirm <nombre
    /// de la base>, también con --dry-run. Si falla, la base vuelve a ready con sus datos intactos.
    Restore {
        db: String,
        /// Id del backup, o cualquier prefijo que no sea ambiguo (fdt db backups list).
        backup: String,
        #[arg(long, value_name = "NOMBRE")]
        confirm: Option<String>,
        /// Espera a que la base vuelva a estar ready.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "30m", value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        timeout: std::time::Duration,
        #[arg(long)]
        dry_run: bool,
    },
    /// Borra un backup. Exige --confirm <id completo del backup>, también con --dry-run.
    Delete {
        db: String,
        backup: String,
        #[arg(long, value_name = "ID")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Sin flags muestra la programación; con ellos la cambia (al encender, el primer backup sale ya).
    Policy {
        db: String,
        /// Enciende los backups programados (la primera vez, con --every y --copies).
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// Los apaga (los backups que hay se quedan).
        #[arg(long)]
        disable: bool,
        /// Cada cuánto (30m, 6h, 1d), sin bajar del mínimo del plan.
        #[arg(long, value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        every: Option<std::time::Duration>,
        /// Cuántas copias guardar (1 hasta el máximo del plan); al bajar, se borran las sobrantes ya.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        copies: Option<u32>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum AddonsCommand {
    /// Extras de pago de la organización: cupo del plan frente a las unidades extra, el recurso que ocupa cada una y qué costaría ahora cada tamaño (--size).
    List,
}

#[derive(Subcommand)]
pub enum DomainsCommand {
    /// Dominios de la organización con su estado y rutas, y el cupo del plan (used/limit).
    List,
    /// Un dominio: estado, motivo, rutas y los registros DNS que hay que crear (con su check).
    Show {
        /// Hostname o id.
        domain: String,
    },
    /// Añade un dominio con sus rutas (de 1 a 10). Responde los registros DNS que hay que crear.
    #[command(after_help = "Sin --route, todo el dominio va al servicio de -s (o al de .fdt.toml).\nUn subdominio pide un CNAME y la raíz un ALIAS/ANAME; los dos, un TXT _foundathyon.<dominio> de propiedad.\nNo hace falta tener Cloudflare; si el DNS está en Cloudflare, los registros van con la nube en gris (solo DNS).")]
    Add {
        /// El dominio completo, sin https:// ni rutas (app.acme.com o acme.com).
        hostname: String,
        /// Ruta PREFIJO=SERVICIO (se puede repetir): /=web, /api=api. Gana el prefijo más largo.
        #[arg(long = "route", short = 'r', value_name = "PREFIJO=SERVICIO", conflicts_with = "service")]
        routes: Vec<String>,
        /// El servicio recibe la ruta sin este prefijo (/api/users → /users). Se puede repetir.
        #[arg(long = "strip-prefix", value_name = "PREFIJO")]
        strip: Vec<String>,
        /// Todo el dominio (/) a este servicio, en vez de --route.
        #[arg(long = "service", short = 's', value_name = "SERVICIO")]
        service: Option<String>,
        /// Si el dominio ya es de esta organización, lo devuelve en vez de fallar.
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Rutas de un dominio.
    Routes {
        #[command(subcommand)]
        command: DomainRoutesCommand,
    },
    /// Comprueba el DNS y el certificado ahora («Comprobar ahora»; una vez cada 10 s). Un dominio failed
    /// vuelve a empezar.
    #[command(after_help = "Con --wait sigue el dominio hasta active (exit 0), failed (exit 1, con last_error) o --timeout (exit 8,\ncon los registros que faltan). El DNS puede tardar horas en propagarse: Core sigue comprobando solo.")]
    Verify {
        domain: String,
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "15m", value_parser = commands::parse_duration, value_name = "DURACIÓN")]
        timeout: std::time::Duration,
    },
    /// Quita un dominio: deja de servir y el nombre queda libre. Exige --confirm <dominio>, también con --dry-run.
    Remove {
        domain: String,
        #[arg(long, value_name = "DOMINIO")]
        confirm: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum DomainRoutesCommand {
    /// Reemplaza TODAS las rutas del dominio por las de --route.
    Set {
        domain: String,
        /// Ruta PREFIJO=SERVICIO (se puede repetir).
        #[arg(long = "route", short = 'r', value_name = "PREFIJO=SERVICIO", required = true)]
        routes: Vec<String>,
        /// El servicio recibe la ruta sin este prefijo. Se puede repetir.
        #[arg(long = "strip-prefix", value_name = "PREFIJO")]
        strip: Vec<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum SkillsCommand {
    /// Skills disponibles y dónde están instaladas (lo mismo que `fdt skills`).
    List,
    /// Instala skills (all = todas).
    Add {
        #[arg(required = true)]
        skills: Vec<String>,
    },
    /// Quita skills que instaló fdt (all = todas las suyas; nunca una escrita a mano).
    Remove {
        #[arg(required = true)]
        skills: Vec<String>,
    },
    /// Reinstala las skills que fdt instaló aquí.
    Update,
}

/// Runs the CLI; errors become JSON on stderr (agents, `--json`, no terminal) or a short message.
pub async fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // Usage errors exit 2; --help and --version exit 0. With --json, as JSON.
            let json = std::env::args().any(|a| a == "--json") || !std::io::stderr().is_terminal();
            let code = error.exit_code();
            if code != 0 && json {
                let detail = error.to_string();
                // The first line says what was wrong ("invalid value 'ayer' for
                // '--since': …"); the kind alone ("invalid value for one of the
                // arguments") does not.
                let message = detail
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| l.trim().trim_start_matches("error: ").to_owned())
                    .unwrap_or_else(|| error.kind().to_string());
                let body = serde_json::json!({"ok": false, "error": {
                    "kind": "usage", "exit_code": 2, "scope": "fdt.usage", "message": message, "detail": detail.trim(),
                    "hint": "fdt <comando> --help",
                }});
                eprintln!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
                std::process::exit(2);
            }
            error.exit();
        }
    };
    let json_errors = cli.json || !std::io::stdout().is_terminal() || !std::io::stderr().is_terminal();
    if let Err(error) = run(cli).await {
        let (report, code) = failure::report(&error);
        if json_errors {
            eprintln!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        } else {
            let c = ui::Colors::stderr();
            let e = &report["error"];
            let scope = e["scope"].as_str().map(|s| format!(" [{s}]")).unwrap_or_default();
            eprintln!("{} {}{}", c.red("✖"), e["message"].as_str().unwrap_or("error"), c.gray(&scope));
            if let Some(candidates) = e["details"]["candidates"].as_array() {
                for candidate in candidates {
                    eprintln!("  · {}", candidate.as_str().unwrap_or_default());
                }
            }
            if let Some(hint) = e["hint"].as_str() {
                eprintln!("  {} {hint}", c.dim("→"));
            }
        }
        std::process::exit(code);
    }
}

pub async fn run(cli: Cli) -> Result<()> {
    let mut ctx = Ctx::new(cli.json, cli.no_input, cli.org, cli.api_url, cli.environment)?;
    match cli.command {
        Command::Login { token, with_token, no_browser } => session::login(&mut ctx, token, with_token, no_browser).await,
        Command::Logout => session::logout(&mut ctx).await,
        Command::Whoami => session::whoami(&ctx).await,
        Command::Token { command } => match command {
            TokenCommand::Create { name, level, projects, expires_in_days, reveal, output, dry_run } => {
                session::token_create(&ctx, name, level, projects, expires_in_days, reveal, output, dry_run).await
            }
            TokenCommand::List => session::token_list(&ctx).await,
            TokenCommand::Revoke { token, confirm, dry_run } => session::token_revoke(&ctx, token, confirm, dry_run).await,
        },
        Command::Use { org } => misc::use_org(&mut ctx, org).await,
        Command::Link { project, service } => misc::link(&ctx, project, service).await,
        Command::Unlink => misc::unlink(&ctx),
        Command::Context => misc::context(&ctx),
        Command::Status { project } => misc::status(&ctx, project).await,
        Command::Doctor => misc::doctor(&ctx).await,
        Command::Org { command } => match command {
            OrgCommand::List => org::list(&ctx).await,
            OrgCommand::Show { org: o } => org::show(&ctx, o).await,
            OrgCommand::Usage { org: o } => org::usage(&ctx, o).await,
            OrgCommand::Members { org: o } => org::members(&ctx, o).await,
        },
        Command::Project { command } => match command {
            ProjectCommand::List => project::list(&ctx).await,
            ProjectCommand::Show { project: p } => project::show(&ctx, p).await,
            ProjectCommand::Create { name, description, if_not_exists, dry_run } => {
                project::create(&ctx, name, description, if_not_exists, dry_run).await
            }
            ProjectCommand::Rename { project: p, new_name, description, dry_run } => {
                project::rename(&ctx, p, new_name, description, dry_run).await
            }
            ProjectCommand::Delete { project: p, confirm, dry_run } => project::delete(&ctx, p, confirm, dry_run).await,
        },
        Command::Environment { command } => match command {
            EnvironmentCommand::List { project: p } => environment::list(&ctx, p).await,
            EnvironmentCommand::Create { name, project: p, if_not_exists, dry_run } => {
                environment::create(&ctx, p, name, if_not_exists, dry_run).await
            }
            EnvironmentCommand::Rename { environment: e, new_name, project: p, dry_run } => {
                environment::rename(&ctx, p, e, new_name, dry_run).await
            }
            EnvironmentCommand::SetDefault { environment: e, project: p, dry_run } => {
                environment::set_default(&ctx, p, e, dry_run).await
            }
            EnvironmentCommand::Delete { environment: e, project: p, confirm, new_default, dry_run } => {
                environment::delete(&ctx, environment::DeleteArgs { project: p, environment: e, confirm, new_default, dry_run }).await
            }
        },
        Command::Service { command } => match *command {
            ServiceCommand::List { project: p } => service::list(&ctx, p).await,
            ServiceCommand::Show { service: s } => service::show(&ctx, s.get()).await,
            ServiceCommand::Create(args) => service::create(&ctx, *args).await,
            ServiceCommand::Update(args) => service::update(&ctx, args).await,
            ServiceCommand::Move { service: s, to, dry_run } => service::move_to(&ctx, s.get(), to, dry_run).await,
            ServiceCommand::Delete { service: s, confirm, dry_run } => {
                service::delete(&ctx, s.get(), confirm, dry_run).await
            }
            ServiceCommand::Setup { service: s, write_workflow } => service::setup(&ctx, s.get(), write_workflow).await,
            ServiceCommand::InstallWorkflow { service: s, mode, dry_run } => {
                service::install_workflow(&ctx, s.get(), mode, dry_run).await
            }
            ServiceCommand::RotateRegistryToken { service: s, confirm, reveal, output, dry_run } => {
                service::rotate_registry_token(&ctx, s.get(), confirm, reveal, output, dry_run).await
            }
            ServiceCommand::Restart { service: s, dry_run } => service::lifecycle(&ctx, s.get(), "restart", None, None, dry_run).await,
            ServiceCommand::Pause { service: s, confirm, dry_run } => {
                service::lifecycle(&ctx, s.get(), "pause", confirm, None, dry_run).await
            }
            ServiceCommand::Resume { service: s, wait, dry_run } => {
                service::lifecycle(&ctx, s.get(), "resume", None, Some(wait), dry_run).await
            }
            ServiceCommand::Diagnose { service: s, refresh } => service::diagnose(&ctx, s.get(), refresh).await,
        },
        Command::Deploy { first, second, service_flag, app, project: p, rebuild, wait, dry_run } => {
            deploy::command(&ctx, deploy::DeployArgs { first, second, service: service_flag, app, project: p, rebuild, wait, dry_run }).await
        }
        Command::Versions { app, service: s, query, limit } => versions::list(&ctx, app, s, query, limit).await,
        Command::CreateVersion { version, git_ref, remote, message, app, allow_dirty, if_not_exists, wait, timeout, dry_run } => {
            versions::create(&ctx, versions::CreateArgs { version, git_ref, remote, message, app, allow_dirty, if_not_exists, wait, timeout, dry_run }).await
        }
        Command::Rollback { service: s, tag, digest, to, wait, dry_run } => {
            deploy::rollback(&ctx, s.get(), tag, digest, to, wait, dry_run).await
        }
        Command::Redeploy { service: s, wait, dry_run } => deploy::redeploy(&ctx, s.get(), wait, dry_run).await,
        Command::Deploys { service: s, deployment, service_flag, limit, job, tail } => {
            // With -s (or a linked service) a single argument is the deployment.
            let (s, deployment) = match (service_flag, s, deployment) {
                (Some(_), Some(_), Some(_)) => {
                    return Err(failure::fail(
                        failure::Kind::Usage,
                        "Con -s el servicio ya está: pasa solo el deployment (fdt deploys -s <servicio> <deployment>).",
                    ));
                }
                (Some(flag), first, None) => (Some(flag), first),
                (None, first, second) => (first, second),
                (Some(flag), None, second) => (Some(flag), second),
            };
            if job.is_some() && deployment.is_none() {
                return Err(failure::fail_hint(
                    failure::Kind::Usage,
                    "--job necesita el deployment: fdt deploys <servicio> <deployment> --job <id>.",
                    "fdt deploys <servicio> para ver los deployments",
                ));
            }
            deploy::deploys(&ctx, s, deployment, limit, job, tail).await
        }
        Command::Logs { service: s, tail, since, until } => deploy::logs(&ctx, s.get(), tail, since, until).await,
        Command::Env { command } => match command {
            EnvCommand::List { service: s } => env::list(&ctx, s.get()).await,
            EnvCommand::Set { assignments, service: s, secret, from_db, from_env, from_file, public, stdin, dry_run, wait } => {
                env::set(&ctx, env::SetArgs { assignments, service: s.service, secret, from_db, from_env, from_file, public, stdin, dry_run, wait }).await
            }
            EnvCommand::Unset { keys, service: s, dry_run, wait } => env::unset(&ctx, keys, s.service, dry_run, wait).await,
            EnvCommand::Import { file, service: s, secret, secret_keys, replace, dry_run, wait } => {
                env::import(&ctx, file, s.service, secret, secret_keys, replace, dry_run, wait).await
            }
            EnvCommand::Pull { service: s, output } => env::pull(&ctx, s.get(), output).await,
        },
        Command::Db { command } => match command {
            DbCommand::List { project: p } => db::list(&ctx, p).await,
            DbCommand::Show { db: d } => db::show(&ctx, d).await,
            DbCommand::Create { name, engine, db_name, db_user, size, project: p, if_not_exists, backups_every, backup_copies, wait, timeout, dry_run } => {
                db::create(&ctx, db::CreateArgs { name, engine, db_name, db_user, size, project: p, if_not_exists, backups_every, backup_copies, wait, timeout, dry_run }).await
            }
            DbCommand::Delete { db: d, confirm, dry_run } => db::delete(&ctx, d, confirm, dry_run).await,
            DbCommand::Url { db: d, reveal, public } => db::url(&ctx, d, public, reveal).await,
            DbCommand::Credentials { db: d, reveal } => db::credentials(&ctx, d, reveal).await,
            DbCommand::SetCredentials { db: d, user, password_stdin, password_from_env, confirm, dry_run } => {
                db::set_credentials(&ctx, d, user, password_stdin, password_from_env, confirm, dry_run).await
            }
            DbCommand::Link { db: d, project: p, dry_run } => db::link(&ctx, d, p, dry_run, true).await,
            DbCommand::Unlink { db: d, project: p, dry_run } => db::link(&ctx, d, p, dry_run, false).await,
            DbCommand::Move { db: d, to, dry_run } => db::move_to(&ctx, d, to, dry_run).await,
            DbCommand::Rename { db: d, new_name, dry_run } => db::rename(&ctx, d, new_name, dry_run).await,
            DbCommand::Connect { db: d } => db::connect(&ctx, d).await,
            DbCommand::Trash => backups::trash(&ctx).await,
            DbCommand::Undelete { db: d, name, wait, timeout, dry_run } => backups::undelete(&ctx, d, name, wait, timeout, dry_run).await,
            DbCommand::Backups { command } => match command {
                BackupsCommand::List { db: d } => backups::list(&ctx, d).await,
                BackupsCommand::Create { db: d, wait, timeout, dry_run } => backups::create(&ctx, d, wait, timeout, dry_run).await,
                BackupsCommand::Restore { db: d, backup, confirm, wait, timeout, dry_run } => {
                    backups::restore(&ctx, backups::RestoreArgs { db: d, backup, confirm, wait, timeout, dry_run }).await
                }
                BackupsCommand::Delete { db: d, backup, confirm, dry_run } => backups::delete(&ctx, d, backup, confirm, dry_run).await,
                BackupsCommand::Policy { db: d, enable, disable, every, copies, dry_run } => {
                    backups::policy(&ctx, backups::PolicyArgs { db: d, enable, disable, every, copies, dry_run }).await
                }
            },
        },
        Command::Domains { command } => match command {
            DomainsCommand::List => domains::list(&ctx).await,
            DomainsCommand::Show { domain } => domains::show(&ctx, domain).await,
            DomainsCommand::Add { hostname, routes, strip, service: s, if_not_exists, dry_run } => {
                domains::add(&ctx, domains::AddArgs { hostname, routes, strip, service: s, if_not_exists, dry_run }).await
            }
            DomainsCommand::Routes { command: DomainRoutesCommand::Set { domain, routes, strip, dry_run } } => {
                domains::set_routes(&ctx, domain, routes, strip, dry_run).await
            }
            DomainsCommand::Verify { domain, wait, timeout } => domains::verify(&ctx, domain, wait, timeout).await,
            DomainsCommand::Remove { domain, confirm, dry_run } => domains::remove(&ctx, domain, confirm, dry_run).await,
        },
        Command::Addons { command } => match command {
            AddonsCommand::List => addons::list(&ctx).await,
        },
        Command::Api { method, path, data, input, query } => misc::api(&ctx, method, path, data, input, query).await,
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "fdt", &mut std::io::stdout());
            Ok(())
        }
        Command::Skills { command, global, agent, from } => {
            let action = match command {
                None | Some(SkillsCommand::List) => crate::skills::Action::List,
                Some(SkillsCommand::Add { skills }) => crate::skills::Action::Add(skills),
                Some(SkillsCommand::Remove { skills }) => crate::skills::Action::Remove(skills),
                Some(SkillsCommand::Update) => crate::skills::Action::Update,
            };
            crate::skills::run(&ctx, action, crate::skills::Options { global, agents: agent, from })
        }
        Command::Update { check } => misc::update(&ctx, check).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["fdt"], args].concat())
    }

    #[test]
    fn command_tree_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn accepts_the_plan_examples() {
        assert!(parse(&["service", "create", "tienda-web", "--project", "tienda", "--repo", "acme/tienda-web", "--size", "512", "--json"]).is_ok());
        assert!(parse(&["env", "set", "DATABASE_URL", "--from-db", "tienda-pg", "--service", "api"]).is_ok());
        assert!(parse(&["deploy", "api", "--wait", "--json"]).is_ok());
        assert!(parse(&["logs", "api", "--since", "10m"]).is_ok());
        assert!(parse(&["service", "diagnose", "api", "--json"]).is_ok());
        assert!(parse(&["deploys", "api", "abc123", "--job", "42"]).is_ok());
        // --job without a deployment is refused when it runs (-s changes which argument is which).
        assert!(parse(&["deploys", "-s", "tienda-web", "abc", "--job", "42"]).is_ok());
        assert!(parse(&["env", "list", "tienda-web"]).is_ok());
        assert!(parse(&["env", "list", "-s", "tienda-web"]).is_ok());
        assert!(parse(&["env", "list", "tienda-web", "-s", "otro"]).is_err());
        assert!(parse(&["logs", "-s", "tienda-web"]).is_ok());
        assert!(parse(&["service", "pause", "-s", "tienda-web", "--confirm", "tienda-web"]).is_ok());
        assert!(parse(&["service", "create", "--repo", "acme/web", "--size", "256"]).is_ok());
        assert!(parse(&["token", "revoke", "x", "--confirm", "x"]).is_ok());
        assert!(parse(&["project", "delete", "tienda", "--confirm", "tienda", "--dry-run"]).is_ok());
        assert!(parse(&["token", "create", "ci", "--level", "deploy", "-p", "tienda", "--expires-in-days", "30"]).is_ok());
        assert!(parse(&["token", "create", "ci", "--level", "owner"]).is_err());
        assert!(parse(&["token", "create", "ci", "--expires-in-days", "400"]).is_err());
        assert!(parse(&["env", "set", "A", "--public"]).is_err());
        assert!(parse(&["skills", "add", "fdt-basics", "-g", "--agent", "claude"]).is_ok());
        assert!(parse(&["deploy", "--timeout", "nope"]).is_err());
        assert!(parse(&["service", "setup", "api", "--write-workflow"]).is_ok());
        assert!(parse(&["service", "setup", "api", "--install-workflow", "commit"]).is_err());
        assert!(parse(&["service", "install-workflow", "api", "--mode", "commit"]).is_ok());
        assert!(parse(&["service", "rotate-registry-token", "api", "--confirm", "api", "-o", "t"]).is_ok());
        assert!(parse(&["service", "pause", "api", "--confirm", "api"]).is_ok());
        assert!(parse(&["service", "resume", "api", "--wait"]).is_ok());
        assert!(parse(&["service", "restart", "api", "--dry-run"]).is_ok());
        assert!(parse(&["rollback", "api", "--tag", "v1", "--digest", "sha256:x"]).is_err());
        assert!(parse(&["rollback", "api", "--to", "abc123", "--wait"]).is_ok());
        assert!(parse(&["deploy", "api", "--rebuild", "--dry-run"]).is_ok());
        assert!(parse(&["logs", "api", "--since", "2026-11-23T10:00:00Z", "--until", "5m"]).is_ok());
        assert!(parse(&["env", "set", "K", "--from-env", "K", "--stdin"]).is_err());
        assert!(parse(&["db", "url", "pg", "--reveal"]).is_ok());
        assert!(parse(&["project", "rename", "tienda", "--description", "x"]).is_ok());
        assert!(parse(&["token", "create", "ci", "--output", "t"]).is_ok());
        assert!(parse(&["api", "GET", "/organizations/{org}/usage", "-q", "a=b"]).is_ok());
    }

    #[test]
    fn accepts_the_version_commands() {
        assert!(parse(&["create-version", "v1.4.0"]).is_ok());
        assert!(parse(&["create-version", "v1.4.0", "--ref", "main", "--remote", "upstream", "-m", "x", "--allow-dirty", "--if-not-exists", "--wait", "--timeout", "5m", "--dry-run"]).is_ok());
        assert!(parse(&["create-version"]).is_err(), "the version is required");
        assert!(parse(&["versions"]).is_ok());
        assert!(parse(&["versions", "--app", "acme/web", "-q", "1.4", "-n", "5", "--json"]).is_ok());
        assert!(parse(&["versions", "--app", "acme/web", "-s", "web"]).is_err(), "--app or -s");
        // The old deploy, and the new one with a version.
        assert!(parse(&["deploy"]).is_ok());
        assert!(parse(&["deploy", "api", "--wait"]).is_ok());
        assert!(parse(&["deploy", "-s", "api", "--rebuild"]).is_ok());
        assert!(parse(&["deploy", "v1.4.0", "-p", "tienda", "--environment", "production", "--wait"]).is_ok());
        assert!(parse(&["deploy", "api", "v1.4.0", "--dry-run"]).is_ok());
        assert!(parse(&["deploy", "-s", "api", "v1.4.0"]).is_ok());
        assert!(parse(&["deploy", "v1.4.0", "--app", "acme/web"]).is_ok());
        assert!(parse(&["deploy", "a", "b", "c"]).is_err());
        assert!(parse(&["service", "create", "--repo", "a/b", "--trigger", "tag"]).is_ok());
        assert!(parse(&["service", "create", "--repo", "a/b", "--trigger", "manual"]).is_err());
        assert!(parse(&["service", "update", "web", "--trigger", "branch"]).is_ok());
    }

    #[test]
    fn accepts_the_domain_and_backup_commands() {
        assert!(parse(&["domains", "add", "acme.com", "--route", "/=web", "-r", "/api=api", "--strip-prefix", "/api"]).is_ok());
        assert!(parse(&["domains", "add", "app.acme.com", "-s", "web", "--dry-run"]).is_ok());
        assert!(parse(&["domains", "add", "acme.com", "-s", "web", "--route", "/=web"]).is_err(), "-s or --route, not both");
        assert!(parse(&["domains", "routes", "set", "acme.com"]).is_err(), "set needs a --route");
        assert!(parse(&["domains", "routes", "set", "acme.com", "-r", "/=web"]).is_ok());
        assert!(parse(&["domains", "verify", "acme.com", "--wait", "--timeout", "30m"]).is_ok());
        assert!(parse(&["domains", "remove", "acme.com", "--confirm", "acme.com"]).is_ok());
        assert!(parse(&["db", "create", "pg", "--backups-every", "1d", "--backup-copies", "7"]).is_ok());
        assert!(parse(&["db", "create", "pg", "--backups-every", "1d"]).is_err(), "every needs copies");
        assert!(parse(&["db", "create", "pg", "--backup-copies", "0", "--backups-every", "1d"]).is_err());
        assert!(parse(&["db", "backups", "list", "pg"]).is_ok());
        assert!(parse(&["db", "backups", "create", "pg", "--wait"]).is_ok());
        assert!(parse(&["db", "backups", "restore", "pg", "3f2a", "--confirm", "pg", "--wait"]).is_ok());
        assert!(parse(&["db", "backups", "policy", "pg", "--enable", "--disable"]).is_err());
        assert!(parse(&["db", "backups", "policy", "pg", "--enable", "--every", "6h", "--copies", "3"]).is_ok());
        assert!(parse(&["db", "trash"]).is_ok());
        assert!(parse(&["db", "undelete", "pg", "--name", "pg2", "--wait"]).is_ok());
    }

    #[test]
    fn accepts_the_environment_commands_and_flag() {
        assert!(parse(&["environment", "list", "-p", "tienda"]).is_ok());
        assert!(parse(&["environment", "create", "staging", "-p", "tienda", "--if-not-exists", "--dry-run"]).is_ok());
        assert!(parse(&["environment", "rename", "staging", "qa", "-p", "tienda"]).is_ok());
        assert!(parse(&["environment", "rename", "staging"]).is_err(), "rename needs the new name");
        assert!(parse(&["environment", "set-default", "qa"]).is_ok());
        assert!(parse(&["environment", "delete", "qa", "--confirm", "qa", "--new-default", "dev"]).is_ok());
        assert!(parse(&["service", "move", "web", "--to", "dev", "--dry-run"]).is_ok());
        assert!(parse(&["service", "move", "-s", "web", "--to", "dev"]).is_ok());
        assert!(parse(&["service", "move", "web"]).is_err(), "move needs --to");
        assert!(parse(&["db", "move", "pg", "--to", "dev"]).is_ok());
        // Global: before or after the subcommand.
        assert!(parse(&["--environment", "dev", "service", "list"]).is_ok());
        assert!(parse(&["db", "list", "--environment", "dev"]).is_ok());
        assert!(parse(&["link", "-p", "tienda", "--environment", "dev"]).is_ok());
        assert!(parse(&["service", "create", "--repo", "a/b", "--environment", "dev", "--name", "b-dev", "-e", "A=1"]).is_ok());
        assert!(parse(&["service", "create", "--repo", "a/b", "--first-deploy", "image:v1.2"]).is_ok());
        assert!(parse(&["service", "create", "--repo", "a/b", "--first-deploy", "image:"]).is_err());
        assert!(parse(&["service", "create", "--repo", "a/b", "--first-deploy", "now"]).is_err());
        // `fdt env` stays the variables of a service.
        assert!(parse(&["env", "list", "web"]).is_ok());
    }
}
