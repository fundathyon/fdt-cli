# fdt

El CLI de Foundathyon. Maneja desde la terminal la infraestructura de una
organización: proyectos, servicios de deploy, deploys, logs, variables de
entorno y bases de datos. Está pensado para personas y para agentes de IA
(Claude Code, Codex, Cursor): `--json` en todo, códigos de salida estables,
nunca pregunta sin terminal y los secretos no salen salvo que se pidan.

`fdt` es un cliente delgado sobre la API de Core, detrás del api-gateway
público (`https://api.foundathyon.com/core/api/v1`).

## Instalar

```sh
# macOS y Linux (cualquier distro; x86_64 o arm64). Instala en ~/.local/bin, sin sudo.
curl -fsSL https://github.com/fundathyon/fdt-cli/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell). Instala en %LOCALAPPDATA%\fdt\bin y lo agrega a tu PATH de usuario.
irm https://github.com/fundathyon/fdt-cli/releases/latest/download/install.ps1 | iex
```

Comprueba con `fdt --version`. Si el instalador avisa de que el directorio no
está en tu `PATH`, ejecuta la línea que te sugiere y abre una terminal nueva.

Opciones, como variables de entorno en los dos instaladores:

| Variable | Para qué |
|---|---|
| `FDT_INSTALL_DIR` | Otro directorio de instalación |
| `FDT_INSTALL_VERSION` | Una versión concreta, p. ej. `v0.1.0` (por defecto la última) |

Los instaladores verifican el SHA256 del archivo contra `SHA256SUMS` de la
release y no instalan nada si no coincide. También puedes descargar a mano el
archivo de tu plataforma desde
[Releases](https://github.com/fundathyon/fdt-cli/releases).

### Todo de una vez: CLI, login y skills

En macOS y Linux, `setup.sh` instala el CLI (con `install.sh`, verificando el
SHA256), inicia sesión en el navegador y deja todas las skills para agentes en
tu usuario (`fdt skills add all --global`: `~/.claude/skills` y
`~/.agents/skills`):

```sh
curl -fsSL https://github.com/fundathyon/fdt-cli/releases/latest/download/setup.sh | sh
```

Si ya tienes sesión, no vuelve a pedirla. Además de las variables de arriba:

| Variable | Para qué |
|---|---|
| `FDT_TOKEN` | Inicia sesión con este token `fdt_…` en vez del navegador (agentes, CI) |
| `FDT_NO_BROWSER=1` | No abre el navegador; solo muestra la URL y el código |
| `FDT_SKIP_LOGIN=1` | No inicia sesión |
| `FDT_SKIP_SKILLS=1` | No instala las skills |
| `FDT_AGENTS` | Skills solo para estos agentes: `claude,codex,cursor,copilot` |

Sin terminal y sin `FDT_TOKEN`, el login falla y dice cómo seguir. Al terminar
muestra los primeros comandos y prompts listos para pegar en tu agente.

Plataformas: macOS (Apple silicon e Intel), Linux x86_64 y arm64 (binario
estático) y Windows x64. En otras, compílalo:
`cargo install --git https://github.com/fundathyon/fdt-cli`.

**Actualizar:** `fdt update` descarga la última release, verifica su SHA256 y
reemplaza el binario; `fdt update --check` solo avisa.

Autocompletado: `fdt completions zsh > ~/.zfunc/_fdt`.

## Primeros pasos

```sh
fdt login                 # muestra un código, abre el panel y espera tu aprobación
fdt use acme              # organización por defecto de esta máquina
cd ~/code/tienda-web
fdt link --project tienda --service tienda-web   # escribe .fdt.toml (el servicio tiene que ser del proyecto)
fdt status                # servicios, último deploy y bases del proyecto
```

Llevar un repo a producción:

```sh
fdt service create tienda-web --project tienda --repo acme/tienda-web --if-not-exists --dry-run   # URL y memoria que deja el plan
# (el Dockerfile ya debe estar en la rama: el commit del workflow lanza el primer build)
fdt service create tienda-web --project tienda --repo acme/tienda-web --if-not-exists
#   → servicio tienda-web-acme (https://tienda-web-acme.foundathyon.dev), workflow y secreto del registry instalados
git pull                        # el commit del workflow dejó tu copia local atrás
fdt db create tienda-pg --project tienda --wait --if-not-exists
fdt env set DATABASE_URL --from-db tienda-pg -s tienda-web   # la URL nunca se imprime
fdt deploy tienda-web --wait    # el primer build ya lo lanzó el commit del workflow; esto espera o redespliega
fdt logs tienda-web --since 10m
fdt service diagnose tienda-web      # si algo no levanta
```

`service create` hace lo mismo que el panel (`POST …/apps/{app}/deploy/configure`):

- **Subdominio**: el argumento es la primera parte; Core le añade el sufijo
  de la organización (`tienda-web` → `tienda-web-acme`), y `--dry-run`
  muestra la URL exacta. Sin argumento, Core lo genera a partir del repo
  (`<repo>-<8 caracteres al azar>`) y solo se sabe al crearlo. `fdt`
  rechaza antes de llamar un subdominio con caracteres fuera de `a-z 0-9 -`
  o con guion en un extremo; `www`, `api`, `admin`, `app`, `db`… son de
  Foundathyon, pero con el sufijo (`api-acme`) ya no chocan.
- **Por defecto**: `--port 3000`, `--size xs` (256 MB), la rama por defecto del repo y
  `--workflow-mode commit` (como el panel: Core hace commit directo del
  workflow en la rama y guarda el secreto `FOUNDATHYON_REGISTRY_TOKEN`). Ese
  push **lanza el primer build**, así que sube el Dockerfile antes, y luego
  haz `git pull` porque tu copia local queda atrás. `--workflow-mode
  pull_request` abre un PR con el workflow (el primer build llega al
  fusionarlo) y `manual` no toca GitHub (luego `fdt service install-workflow`).
- **Tamaño** (`--size xs|s|m`: 256, 512 o 1024 MB; también acepta los MB, y
  `--memory <MB>` sigue valiendo, pero si pasas los dos tienen que coincidir o
  sale con 2). Antes de enviar nada, `fdt` dice en una línea qué hará Core con
  ese tamaño, con `addons` de `GET …/deploy/limits` y los precios del
  catálogo (`GET …/addons/catalog`): «incluido en tu plan», «usa un extra ya
  pagado (svc_s, 1 libre)» o «no hay cupo: necesitas un extra S (svc_s,
  $24/año)». En el último caso **no crea nada** y sale con 6
  (`quota.deploy.services`): `fdt` no compra extras; se compran en el panel
  (Plan y facturación, lo hace el owner). En Free los extras se pagan por año
  por adelantado; en Starter y Pro, por mes con el plan. Con `--json` el
  servicio creado (o el `--dry-run`) trae `size`
  (`{kind, size, code, memory_mb, status, price, message, free_units}`;
  `status`: `included`, `prepaid`, `needs_addon` o `not_sold`) y el error, en
  `details.size`. Con un Core sin extras, la memoria se comprueba como antes
  contra `service_memory_mb_options`: si no cabe, 6 y
  `quota.deploy.service_memory`.
- **`--no-auto-deploy`**: el workflow no corre en cada push a la rama; solo
  despliega `fdt deploy`.
- Después, el servicio se nombra por su nombre (el de la app, es decir el del
  repo: `tienda-web`; otro con `--name`) o por su slug (`tienda-web-acme`).
- **Environment**: el servicio nace en el environment en uso (`--environment`,
  `FDT_ENVIRONMENT` o el de `.fdt.toml`; ver [Environments](#environments)) o,
  sin ninguno, en el de por defecto del proyecto.
- **Varios servicios por app**: si la app no tiene servicio, `create` crea el
  primero (`configure`). Si ya tiene y pasas `--name` y un environment, crea
  **otro** servicio de la app ahí (`POST …/apps/{app}/deploy/services`): hereda
  del primero el Dockerfile, la imagen, el secreto del registry, el
  `workflow_mode` y, si no los pasas, el puerto y la memoria; no lanza deploy
  (luego `fdt deploy <slug> --wait`). Si falta `--name` o el environment, falla
  (`fdt.service_exists`, sale con 1) diciendo qué falta. `--if-not-exists`
  devuelve el servicio de la app que encaje con el environment y el `--name`
  que pases (sin ninguno, el único que tenga), aunque su subdominio lleve
  sufijo; si no hay ninguno, crea como arriba; si encajan varios, sale con 2 y
  los lista. La salida trae `created`, `additional` y, al crear, `workflow`
  (`status`: `pull_request_open`, `committed`, `failed` o `not_installed`).

  ```sh
  fdt service create --repo acme/tienda-web -p tienda --environment dev \
    --name tienda-web-dev --branch develop --if-not-exists
  ```
- Un token limitado a proyectos puede crear el servicio de una app de su
  proyecto (Core lo autoriza por la app).

## Sesión y tokens

- **Personas**: `fdt login` usa el login por dispositivo: muestra un código `ABCD-EFGH`, abre
  `<panel>/cli?code=…` y consulta hasta que lo apruebas. `--no-browser` solo
  muestra la URL.
- **Agentes y CI**: exporta `FDT_TOKEN=fdt_…` (nunca se guarda), o
  `fdt login --with-token < archivo` para guardarlo. Crea uno con
  `fdt token create ci-tienda --level deploy -p tienda --expires-in-days 30 --output .fdt-token`
  (el token sale una sola vez: `--output` lo escribe con permisos 0600,
  `--reveal` lo imprime; sin ninguno de los dos no se crea).
- Los tokens van al **llavero del sistema** (Keychain en macOS, Credential
  Manager en Windows). Sin llavero (Linux, contenedores, `FDT_NO_KEYRING=1`)
  van a `~/.fdt/credentials.toml` con permisos `0600`. `~/.fdt/config.toml`
  solo guarda la organización activa y dónde está cada token, nunca el token.
- Un token `session` sirve en todas tus organizaciones; uno `scoped` se guarda
  para su organización y la deja como activa.
- `fdt logout` revoca el token en el servidor y lo borra de la máquina. Solo
  ese: los tokens que creaste con esa sesión siguen vivos.
- Un token creado con una sesión de `fdt login` lleva `created_by_token_id`
  (`fdt token list`). Revocar la sesión (`fdt token revoke <id> --confirm
  <nombre>` desde otra sesión, o desde el panel) revoca también esos tokens;
  la salida trae `cascade_revoked`. Revocar una sesión, y sobre todo la que
  estás usando, exige `--confirm <nombre>` (su id si no tiene nombre), también
  con `--dry-run`. Un token `scoped` no lista tokens, pero se puede revocar
  a sí mismo por id (`fdt token revoke <id>`, el `token.id` de `fdt whoami`).
- Si Core responde 429 (`cli.rate_limited`, p. ej. muchos equipos detrás de
  la misma IP), `fdt login` espera lo que diga `Retry-After` (o
  `error.meta.retry_after`) y sigue: mientras espera la aprobación hasta que
  el código caduca, y al pedir el código hasta 4 intentos. Lo avisa por stderr.

Niveles de un token `scoped`: `read` (solo lectura, sin secretos), `deploy`
(lectura, `deploy`, `redeploy`, variables, `service update` y las credenciales
de bases: `db credentials --reveal`, `db url`, `env set --from-db`) y `admin`
(todo lo que puede su dueño en esa organización: también `rollback`, `service
restart|pause|resume|install-workflow`, crear y borrar, y las lecturas con
secretos de la organización, como invitaciones, tokens del registry o secretos
de CI). `db credentials` sin `--reveal` no pide la contraseña, así que funciona
con `read`. Un token limitado a
proyectos ve los listados filtrados (fdt lo avisa, y un `show` que no
encuentra algo dice que puede existir fuera del alcance del token) y no puede
crear proyectos ni bases ni listar miembros. Los 403 de un token traen
`error.scope` `cli.token_level`, `cli.token_scope` o `cli.token_forbidden` y
un `hint` con el nivel o alcance que falta. `--org <id>` de una organización
que el token no cubre llega a Core y sale con 4 (`cli.token_scope`), no con 5.

## Contexto

Cada comando trabaja sobre una organización, y algunos sobre un proyecto o un
servicio. Se eligen en este orden:

1. Flags: `--org` (o `FDT_ORG`), `--project`, `--environment` (o
   `FDT_ENVIRONMENT`), el servicio como argumento o
   `-s/--service`. `-s` funciona en todos los comandos de servicio; el
   argumento, donde no se confunde con otro: en `env set|unset` solo si no
   puede ser una variable (`fdt env set tienda-web-acme FOO=1`: el slug lleva
   guion), y nunca en `env import`. En `deploys -s <svc> <id>`
   el argumento es el deployment.
2. `.fdt.toml` del repo (`fdt link`), buscado desde la carpeta actual hacia arriba.
3. La organización activa (`fdt use`).
4. Si perteneces a una sola organización, esa.

Todo acepta nombre, slug o id. Si un nombre coincide con varios recursos, el
comando falla con código 2 y lista los candidatos. `fdt context` muestra el
contexto sin llamar a la API (también el environment y de dónde sale); `fdt
doctor` comprueba todo.

## Environments

Organización → proyecto → **environment** (`production`, `dev`, `staging`…) →
servicios y bases. Se activan por organización: sin ellos todo vive en el
environment por defecto de cada proyecto, `fdt environment list` lo dice y lo
que escribe (crear, renombrar, borrar, mover, o crear algo con
`--environment`) falla con `projects.environments.disabled` (exit 4).

```sh
fdt environment list -p tienda
fdt environment create staging -p tienda --if-not-exists
fdt environment rename staging qa -p tienda
fdt environment set-default qa -p tienda
fdt environment delete qa -p tienda --confirm qa              # solo vacío; el de por defecto: --new-default <env>
fdt service list --environment dev                            # filtra (sin -p: los «dev» de todos los proyectos)
fdt deploy --environment dev                                  # en un repo enlazado: el servicio de la app en dev
fdt service create --repo acme/web -p tienda --environment dev --name web-dev
fdt db create web-pg -p tienda --environment dev
fdt service move web-dev --to staging                         # no cambia URL, variables ni deploys
fdt db move web-pg --to staging
fdt link -p tienda --environment dev -s web-dev               # lo guarda en .fdt.toml
```

El environment en uso sale, por prioridad, de `--environment`, de
`FDT_ENVIRONMENT`, del `.fdt.toml` (`fdt link --environment`) y, para crear,
del de por defecto del proyecto. Con uno de los tres primeros:

- `service list`, `db list` y `status` muestran solo lo que vive en él (stderr
  lo avisa); sin proyecto, el environment con ese nombre de cada proyecto.
- Un servicio o una base se busca por nombre dentro de él. Con
  `--environment`/`FDT_ENVIRONMENT`, uno que está en otro environment es un
  error (exit 5), también por slug; el de `.fdt.toml` es solo un valor por
  defecto y `-s <slug>` sigue encontrando cualquier servicio.
- Sin servicio en el comando, el de `.fdt.toml`; si `--environment` nombra
  otro environment, el servicio de la misma app en él (si hay varios, exit 2).
- `service create` y `db create` crean ahí.

Crear, renombrar, cambiar el de por defecto, borrar y mover piden un token
`admin`; leer, cualquiera.

## Versiones

Cada servicio tiene un disparador (`trigger`): `branch` (por defecto, cada push
a su rama lo despliega) o `tag` (no se despliega solo). Mientras la app tenga
un servicio `tag`, crear un tag en el repo construye la imagen de esa versión
sin desplegar nada; la versión llega a un servicio solo con `fdt deploy
<versión>`. Necesita Core con versiones ([fundathyon/core#209](https://github.com/fundathyon/core/pull/209)).

```sh
fdt service update web-prod --trigger tag            # Core reescribe el workflow: haz git pull
fdt create-version v1.4.0 --dry-run                  # comprueba sin crear nada
fdt create-version v1.4.0 --wait                     # tag anotado en HEAD, push a origin, espera la imagen
fdt versions                                         # versiones de la app del repo y dónde corre cada una
fdt deploy v1.4.0 -p tienda --environment production --wait
fdt deploy web-prod v1.4.0                           # o con el servicio: -s web-prod v1.4.0
```

- `fdt create-version <versión>` usa el git del sistema: tag anotado sobre HEAD
  (o `--ref <commit|rama>`) subido a `origin` (o `--remote`), solo ese tag.
  Antes falla si hay cambios sin commitear (`--allow-dirty` para seguir), si el
  commit no está en ninguna rama del remoto, si el tag ya existe
  (`--if-not-exists` lo acepta en el mismo commit) o si el nombre no es
  razonable (letras, dígitos, `. _ - /`). Avisa si el workflow del commit no
  escucha tags o la app no tiene servicios `tag` (sin eso no se construye nada;
  con `--wait` es un error y no crea el tag). `--wait --timeout` espera a que
  la versión aparezca en `fdt versions` (exit 8 si no llega). En el registry el
  nombre va saneado (`release/1.2` → `release-1.2`).
- `fdt deploy <versión>` elige el servicio por `-s` (o `fdt deploy <servicio>
  <versión>`); si no, el de `.fdt.toml`; si no (o con `--app`/`-p`), la app del
  repo (`git remote origin`) + el proyecto (`-p`, el de `.fdt.toml` o el único
  de la app) + el environment (`--environment`, `FDT_ENVIRONMENT` o el de
  `.fdt.toml`, nunca el de por defecto sin decirlo). En una terminal pregunta
  lo que falte; sin ella (o con `--no-input`) sale con 2 diciendo qué flag
  falta. Un argumento solo es una versión si lo parece (`v1`, `1.2.0`,
  `release/1.2`) y ningún servicio se llama así: `fdt deploy <servicio>` sigue
  igual que antes.
- `fdt deploy <servicio>` sin versión en un servicio `tag` sale con 1
  (`deploy.trigger_is_tag`). `service show|list` muestran `trigger` y
  `current_version`; `fdt deploys`, la `version` de cada deployment.

## Comandos

| Comando | Qué hace |
|---|---|
| `fdt login` · `logout` · `whoami` | Sesión: login por dispositivo o con token; quién eres y qué permite el token |
| `fdt token create\|list\|revoke` | Tokens `fdt_…` con organización, proyectos, nivel y caducidad |
| `fdt use <org>` | Organización por defecto de la máquina |
| `fdt link` · `unlink` | Ata la carpeta a org/proyecto/environment/servicio en `.fdt.toml` |
| `fdt context` · `status` · `doctor` | Contexto local, resumen con servicios y bases, diagnóstico de la instalación |
| `fdt org list\|show\|usage\|members` | Organizaciones, detalle, consumo frente al plan, miembros |
| `fdt addons list` | Servicios extra (add-ons de pago): cupo del plan frente a las unidades extra y, de cada unidad, tamaño, estado (`active`, `canceling` con su fecha de fin, sin pagar) y el servicio o base que la ocupa. Lee `deploy_addons` de `GET …/usage` (Core 1.94.0); con un Core anterior lo dice. Debajo, cada tamaño de servicio y de base (`--size`) con lo que costaría uno nuevo ahora: incluido, un extra ya pagado libre o el extra que haría falta con su precio. `--json` añade `units` (lista plana), `sizes` y `reported`. `fdt org usage` suma «Servicios del plan», «Servicios extra», «Bases del plan» y «Bases extra» |
| `fdt project list\|show\|create\|rename\|delete` | Proyectos (`rename` cambia nombre y/o `--description`) |
| `fdt environment list\|create\|rename\|set-default\|delete` | Environments de un proyecto (`-p` o el de `.fdt.toml`); `delete` exige `--confirm <nombre>` y acepta `--new-default <env>` |
| `fdt service list\|show\|create\|update\|delete` | Servicios de deploy (un servicio pausado se avisa: su URL responde 502), con su `trigger` y `current_version`. `create --name --environment` crea otro servicio de una app que ya tiene; `create\|update --trigger branch\|tag`. `delete` avisa de lo que queda en el repo de GitHub (workflow y secreto) y cómo quitarlo |
| `fdt service move` · `fdt db move` | Pasan un servicio o una base a otro environment de su proyecto (`--to <env>`) |
| `fdt service setup` | Solo lectura: workflow, Dockerfiles sugeridos, token vivo; `--write-workflow` lo escribe en el repo |
| `fdt service install-workflow` | Instala workflow y secreto en GitHub (`--mode pull_request\|commit`, por defecto el modo del servicio, o `commit` si es `manual`; avisa si es otro; commit dispara un build: haz `git pull`) |
| `fdt service rotate-registry-token` | Token `fdr_` nuevo; revoca el anterior. Exige `--confirm` y `--output` o `--reveal` |
| `fdt service restart\|pause\|resume` | Reiniciar sin deployment (sin `--wait`: la API no dice cuándo vuelve); pausar (0 contenedores, `--confirm`); reanudar (`--wait`) |
| `fdt service diagnose` | Por qué no despliega: checks del repo, workflow, imagen y deployment |
| `fdt deploy <svc>` · `redeploy` | `deploy` despliega la cabeza de la rama (`--rebuild` fuerza build; si da la misma imagen que corre, termina con 0 y `unchanged: true`); `redeploy` repite la imagen que corre ahora (tras un rollback, la del rollback). `--wait --timeout` sale con 7 si falla (con los comandos para ver por qué) y 8 si se acaba el tiempo. Si la organización ya tiene en curso los deploys simultáneos de su plan, el deployment espera en cola (`waiting_reason: org_concurrency_limit`): `--wait` lo dice y sigue esperando, y `--timeout` cuenta la cola |
| `fdt create-version <versión>` | Tag anotado de git sobre HEAD (`--ref`) subido al remoto (`--remote`): construye la imagen, no despliega. `--dry-run`, `--allow-dirty`, `--if-not-exists`, `--wait --timeout` |
| `fdt versions` | Versiones de la app (`--app`, `-s`, o la del repo/`.fdt.toml`) con commit, fecha, digest y en qué servicio/environment corre cada una (`-q`, `-n`). Las etiquetas internas `fd-keep-…` del registry nunca salen ni se aceptan como versión |
| `fdt deploy <versión>` | Despliega una versión en un servicio (`-s`, o app del repo + `-p` + `--environment`); `--wait`, `--dry-run` |
| `fdt rollback <svc>` | Vuelve a una imagen anterior: `--tag`, `--digest sha256:<64 hex>` o `--to <deployment>` (live o superseded); `--wait` |
| `fdt deploys <svc> [<id>] [--job N]` | Historial, detalle con el build, log de un job. `<id>`: cualquier prefijo que no sea ambiguo. Un deployment que espera hueco sale «en cola (límite de la organización)» |
| `fdt logs <svc>` | Últimas líneas (`--tail`, `--since`, `--until`: duración o fecha RFC 3339) |
| `fdt env list\|set\|unset\|import\|pull` | Variables; los secretos salen enmascarados. `list` sin variables lo dice; `unset` avisa de las que no existen; `set\|unset\|import --wait` espera al reinicio |
| `fdt domains list\|show` | Dominios propios con su estado, motivo (`last_error`), rutas y los registros DNS que hay que crear; el cupo del plan (`used`/`limit`) |
| `fdt domains add <dominio>` | Alta con rutas por path (`--route /=web --route /api=api --strip-prefix /api`, o `-s <servicio>` para todo); comprueba el cupo antes de enviar (exit 6) |
| `fdt domains routes set` · `verify [--wait]` · `remove --confirm` | Reemplazar las rutas, «Comprobar ahora» (con `--wait` hasta `active`, `failed` con el motivo o `--timeout` con los registros que faltan) y quitar el dominio |
| `fdt db list\|show\|create\|delete` | Bases Postgres y MongoDB (`--engine` se comprueba contra los motores que ofrece la organización; `--backups-every 1d --backup-copies 7` los programa desde el principio; `--size xs\|s\|m\|l` elige el tamaño: la base del plan mientras quepa, cualquier otro tamaño o sin cupo un extra de ese código (`addon_code`), con la misma línea previa «incluido», «extra ya pagado» o «necesitas un extra» y el mismo exit 6 sin crear nada que `service create`) |
| `fdt db url --reveal` · `credentials [--reveal]` | Contraseña y cadenas: solo con `--reveal` (`url` sin él sale con 2) |
| `fdt db set-credentials` | Cambia usuario/contraseña de Postgres o MongoDB (`--password-stdin\|--password-from-env`, `--confirm`) |
| `fdt db link\|rename\|connect` | Poner en un proyecto una base que no tiene ninguno (una base pertenece a un solo proyecto y no sale de él: muévela de environment o bórrala); cambiar su nombre (`rename <base> <nombre>`); abrir `psql`/`mongosh` |
| `fdt db backups list\|create\|restore\|delete\|policy` | Backups: listar con la programación y los límites del plan, sacar uno (`--wait`), restaurar sobre la misma base (`--confirm <base>`, `--wait`), borrar (`--confirm <id>`) y programar (`--enable --every 1d --copies 7`, `--disable`) |
| `fdt db trash` · `undelete` | Bases borradas en la papelera (24 h) y recuperarlas con el mismo host y credenciales (`--name` si otra tomó su nombre) |
| `fdt api <MÉTODO> <ruta>` | Llamada cruda autenticada (como `gh api`); `{org}`, `{project}`, `{environment}`, `{service}` se rellenan. Con un error HTTP stdout queda vacío y el cuerpo va en `error.details.body` |
| `fdt skills [list\|add\|remove\|update]` · `completions` · `update` | Skills para agentes (`add all`, `remove all`; un nombre que no existe sale con 5), autocompletado, actualizar |

## Salida

- Con `--json`, o cuando stdout no es una terminal, los datos salen como JSON
  en **stdout** con el mismo esquema que el `data` de la API. En una terminal,
  tablas.
- Mensajes y progreso van a **stderr**.
- Los errores salen por **stderr**: como JSON con `--json` o sin terminal,
  así:

  ```json
  {"ok": false, "error": {"kind": "quota", "exit_code": 6, "scope": "quota.deploy.services",
    "status": 403, "message": "Deploy service limit reached",
    "hint": "compra un extra S (svc_s) en el panel (Plan y facturación → extras; lo hace el owner) o sube de plan · fdt addons list muestra los tamaños, los extras libres y los precios",
    "details": {"meta": {"limit": 1, "used": 1, "suggested_addon_code": "svc_s"}}}}
  ```

  `scope` es el `error.scope` de la API cuando lo trae. Los errores que
  decide `fdt` sin llamar a la API llevan uno estable `fdt.<kind>`
  (`fdt.not_found`, `fdt.ambiguous`, `fdt.confirmation_required`,
  `fdt.missing_input`, `fdt.usage`…); los que `fdt` comprueba en nombre de
  Core llevan el de Core (`deploy.subdomain_invalid`,
  `quota.deploy.service_memory`). Una respuesta sin `error.scope` (un 404 del
  gateway, `404 page not found`) sale sin `scope` y el mensaje dice que la
  ruta puede no estar expuesta. `hint` es el comando que lo arregla cuando se
  sabe.

## Códigos de salida

| Código | Significa | `error.kind` |
|---|---|---|
| 0 | Bien | |
| 1 | Error (API, red) y conflictos con lo que ya existe (`fdt.service_exists`, `deploy.slug_taken`) | `error`, `api`, `network`, `cancelled` |
| 2 | Uso incorrecto: flag que falta, nombre ambiguo, falta `--confirm` | `usage`, `missing_input`, `ambiguous`, `confirmation_required` |
| 3 | Sin sesión o el login no se completó | `unauthenticated`, `login_failed` |
| 4 | Sin permiso | `forbidden` |
| 5 | No existe | `not_found` |
| 6 | Cuota del plan (`error.scope` empieza por `quota.`), también cuando `--size` necesita un extra que no está pagado | `quota` |
| 7 | El deploy falló (`--wait`) | `deploy_failed` |
| 8 | Se acabó el `--timeout` de `--wait` (sigue en curso) | `timeout` |

## Uso por agentes

Reglas que `fdt` cumple para que un agente lo use sin supervisión:

- **Nunca pregunta** sin terminal o con `--no-input`: si falta un dato falla
  con código 2 y dice qué flag falta.
- **Borrar cuesta**: `project|service|db delete`, `service pause`,
  `service rotate-registry-token`, `db set-credentials` y `token revoke` de
  una sesión exigen `--confirm <nombre exacto>` (en una terminal se puede
  teclear; si la entrada se cierra, cancela con 2 en vez de esperar). Qué
  valor: `project delete` el nombre del proyecto; `db delete` y
  `db set-credentials` el nombre de la base; `token revoke` el nombre del
  token (su id si no tiene); `service delete|pause|rotate-registry-token` el
  **slug** del servicio, que lleva el sufijo de la organización
  (`tienda-web-acme`, no `tienda-web`): `fdt service show tienda-web --json`
  y lee `slug` (o `error.hint`, que trae el valor exacto). Borrar
  una organización no existe en el CLI.
- **`--dry-run`** en las mutaciones muestra la petición (método, ruta,
  cuerpo sin secretos) sin enviarla, y falla donde fallaría la de verdad:
  pide el mismo `--confirm`, valida `--digest`, `--engine`, el subdominio y
  la memoria del plan. `env set --from-db --dry-run` no lee la contraseña.
- **Repetir no rompe**: `create --if-not-exists` devuelve el recurso que ya
  existe (`project create` sale con 2 y lista los candidatos si hay varios
  con ese nombre).
- **Secretos fuera del chat**: `fdt env list` enmascara; `fdt env set KEY
  --from-db <base>` cablea una base sin imprimir la URL; `--stdin`,
  `--from-env VAR` y `--from-file RUTA` (en `service create`:
  `--secret-from-env`, `--secret-from-file`) leen un valor sin que quede en el
  historial, y fdt avisa por stderr cuando un secreto llega por la línea de
  comandos. Nada imprime una contraseña o un token sin `--reveal`
  (`db url`, `db credentials`, `token create`, `service rotate-registry-token`;
  los dos últimos aceptan `--output` a un archivo 0600). Los tokens nunca salen
  en errores ni logs.
- **Efectos visibles**: `env set|unset|import` dicen en `redeploys` (también
  con `--dry-run`) si el cambio reinicia el servicio: Core crea un deployment
  `env_change` cuando algo cambia y el servicio tiene imagen, salvo que esté
  pausado. `deploy --dry-run` trae `prediction` (workflow o redeploy, cuando
  se puede saber sin lanzar).
- **Esperar es explícito**: `--wait --timeout` en `deploy`, `redeploy`,
  `rollback`, `service resume`, `env set|unset|import` y `db create`; si se
  acaba el tiempo sale con 8.
  Esperar es por consulta periódica (el gateway corta cada petición a los
  30 s). Core no devuelve el id del run al lanzar el workflow: si aparecen
  varios deployments a la vez, la salida lo marca con `ambiguous: true`.

Skills para agentes (en `skills/`, embebidas en el binario):

```sh
fdt skills                     # disponibles y dónde están instaladas
fdt skills add all             # en .claude/skills y .agents/skills del repo
fdt skills add fdt-basics -g --agent claude   # en ~/.claude/skills
fdt skills update              # reinstala las que puso fdt
fdt skills add all --from ./skills            # desde una carpeta en vez del binario
```

| Skill | Para qué |
|---|---|
| `foundathyon` | Punto de entrada: qué es cada producto, qué skill usar y cómo crear una app desde cero |
| `fdt-basics` | Reglas base: sesión, contexto, `--json`, códigos de salida, permisos, environments del proyecto |
| `fdt-deploy` | Llevar un repo de GitHub a producción, y otros servicios de la misma app en otros environments |
| `fdt-databases` | Crear una base de datos (Postgres o MongoDB), conectarla a un servicio, backups y papelera |
| `fdt-domains` | Servir servicios en un dominio propio: rutas, registros DNS, estados y comprobación |
| `fdt-org` | Plan, consumo y cuotas, miembros y tokens para CI |
| `fdt-troubleshoot` | Diagnosticar un deploy o un servicio que falla |
| `accounts-integration` | Escribir el código que integra login, registro, tokens, OAuth y demás de Accounts |

`accounts-integration` es una copia de `.agents/accounts-integration` del repo
`fundathyon/accounts`. Para traer la última versión:
`scripts/sync-accounts-skill.sh <checkout de accounts> [ref]` (por defecto
`origin/develop`).

fdt nunca reemplaza una skill que no instaló él. Antes de escribir nada
revisa si ya existe una carpeta con el mismo nombre o otra skill que declare
el mismo `name:` en su `SKILL.md`; esas las salta con un aviso (y en
`skipped` con `--json`) e instala el resto.

## Variables de entorno

| Variable | Para qué |
|---|---|
| `FDT_TOKEN` | Token a usar (no se guarda) |
| `FDT_ORG` | Organización (como `--org`) |
| `FDT_ENVIRONMENT` | Environment del proyecto (como `--environment`; el flag manda) |
| `FDT_API_URL` | URL de la API (como `--api-url`) |
| `FDT_NO_INPUT` | Como `--no-input` |
| `FDT_HOME` | Carpeta de configuración (por defecto `~/.fdt`) |
| `FDT_NO_KEYRING` | `1` guarda el token en archivo `0600` en vez del llavero |
| `FDT_RELEASE_REPO` | Repo de releases para `fdt update` (por defecto `fundathyon/fdt-cli`) |
| `FDT_RELEASES_URL` | URL base de las releases para `fdt update` y los instaladores (un espejo; por defecto `https://github.com/fundathyon/fdt-cli/releases`) |
| `NO_COLOR` | Sin colores |

## Lo que todavía no hay

Comprar, cancelar y cambiar de tamaño los extras de pago
(`fdt addons buy|cancel|resize`) tampoco están: esas operaciones son de
payments, que pide la sesión del owner, y el gateway público no lo expone a
los tokens `fdt_`. Se hacen en el panel (Plan y facturación). Los precios sí
se leen (`fdt addons list` y la línea de `--size` al crear).

Core aún no tiene rutas para: logs en vivo (`logs -f`; el gateway tampoco
deja pasar streaming), descargar un backup o restaurarlo en otra base, activar
el acceso público de una base, ni desplegar un commit concreto (`deploy` usa la
cabeza de la rama o una versión ya construida; `rollback` vuelve a imágenes que ya existen). `fdt` no los inventa:
cuando existan se añaden. Mientras, `fdt api` cubre cualquier ruta.

## Desarrollo

```sh
cargo build
cargo clippy --all-targets -- -D warnings
cargo test            # unitarias + tests/cli.rs (el binario real contra un Core simulado con wiremock)
```

`FDT_POLL_UNIT_MS` acorta las esperas (login por dispositivo, `--wait`) en
los tests.

## Publicar una versión

Sube `version` en `Cargo.toml`, haz merge y empuja un tag `vX.Y.Z` con la misma
versión: el workflow `release` compila, publica y prueba la instalación.
Detalles en [RELEASING.md](RELEASING.md).

## Licencia

[MIT](LICENSE).
