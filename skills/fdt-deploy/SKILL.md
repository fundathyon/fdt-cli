---
name: fdt-deploy
description: Lleva un repo de GitHub a producción en Foundathyon de punta a punta con `fdt`: Dockerfile, proyecto, servicio, workflow de GitHub Actions, variables y secretos, `fdt deploy --wait` y verificación. Actívala cuando la persona diga "despliega esta app", "súbela a Foundathyon", "crea el servicio", "pon esto en producción" o quiera el primer deploy de un repo, o pida otro servicio de la misma app en otro environment (dev, staging) o con otra rama, o publicar y desplegar versiones (tags de git: "saca la v1.4.0", "despliega la 1.4.0 en producción", `fdt create-version`, `fdt deploy <versión>`). Para redeploys de un servicio ya vivo basta fdt-basics.
argument-hint: "[dockerize]"
metadata:
  version: "0.11.0"
  owner: fundathyon
---

# fdt-deploy: repo a producción

Flujo real: el build corre en **GitHub Actions del repo** (workflow con
`fundathyon/deploy-action`), sube la imagen al registry y Foundathyon la
despliega. `fdt` crea el servicio, instala el workflow y lanza/espera el deploy.
Lee antes `fdt-basics` (sesión, `--json`, códigos, seguridad).

Argumento: si la persona invoca `/fdt-deploy dockerize` (o pide "¿está listo mi
repo para Docker?", "revisa mi Dockerfile", "dockeriza esto"), haz **solo** la
sección "Modo dockerize" y para. Sin argumento, sigue el flujo completo.

## Modo dockerize: revisar y recomendar

Solo lee el repo: no crea proyecto ni servicio, no llama a la API, no escribe
archivos ni hace commit hasta que la persona lo apruebe. No hace falta sesión
de `fdt`.

1. **Detecta** leyendo el repo (no inventes; si algo no se puede saber, dilo):
   - Stack y versión: `package.json` (+ lockfile: npm, pnpm, yarn, bun),
     `go.mod`, `requirements.txt`/`pyproject.toml`, `Cargo.toml`, `pom.xml`/
     `build.gradle`, `Gemfile`, `composer.json`; versión de `.nvmrc`,
     `engines`, `go` del go.mod, `python_requires`…
   - Monorepo: workspaces, `apps/*`, `packages/*`, varios `go.mod`. Decide
     qué carpeta es la app y si el build necesita la raíz (paquetes compartidos).
   - Dockerfile: busca `Dockerfile*` y `*.dockerfile` en todo el repo (sin
     `node_modules`, `vendor`, `target`). Anota ruta y build context.
   - Puerto: `listen(`, `.Listen(`, `bind`, `uvicorn --port`, `PORT`, `EXPOSE`,
     scripts `start` del package.json, defaults del framework (Next 3000, Vite
     preview 4173, Flask 5000, Django 8000, Rails 3000). Si lee `$PORT`, dilo.
     Si las fuentes no coinciden, manda lo que de verdad arranca (el código y
     el `CMD`); un `EXPOSE` distinto es un ❌.
   - Host: juzga el comando que corre en el contenedor (el `CMD`, o el que
     vas a proponer si no hay Dockerfile), no `python main.py` ni otro.
     Escuchan en `0.0.0.0` por defecto: `next start`. En `127.0.0.1` por
     defecto (hay que pasar el host): `uvicorn` y `flask run` sin `--host`,
     `vite preview` sin `--host`. Next standalone (`node server.js`) usa
     `HOSTNAME`: pon `ENV HOSTNAME=0.0.0.0`.
   - Salud: rutas tipo `/health`, `/healthz`, `/api/health`, `/status`.
   - Arranque: comando de producción (`start`, binario, `gunicorn`…), no el de dev
     (`next dev`, `npm run dev`, `--reload`, `flask run --debug`).
   - Variables: las que lee el código (`process.env.X`, `os.Getenv`,
     `os.environ`, `.env.example`). Marca cada una: secreta, con default u
     obligatoria. Secreta = el nombre lleva `KEY`, `SECRET`, `TOKEN`,
     `PASSWORD`, o es una URL con credenciales (`DATABASE_URL`, `REDIS_URL`). `PORT` no va: la fija la plataforma. `NEXT_PUBLIC_*` (y
     `VITE_*`) se meten en el JS al hacer el build: si la página no es dinámica,
     van como `ARG` en la etapa de build; son públicas, no secretas.
   - Base de datos o migraciones al arrancar (Prisma, Drizzle, Alembic,
     goose…): ver `fdt-databases`.

2. **Revisa el Dockerfile** si existe, regla por regla (✅/⚠️/❌):
   - Construye la app en modo producción y el `CMD` arranca el comando de
     producción.
   - `EXPOSE` coincide con el puerto que escucha la app.
   - Escucha en `0.0.0.0`.
   - `.dockerignore` existe y deja fuera `.git`, `node_modules`, `.env*`,
     artefactos de build.
   - Sin secretos en `ENV`/`ARG`/`COPY .env`. Si ya hay uno en un archivo
     versionado, está en el historial de git: di que hay que **rotarlo**, no
     solo quitarlo, y que va como secreto del servicio (`fdt env set K --secret
     --stdin`).
   - Dependencias reproducibles: con lockfile, `npm ci` / `pnpm install
     --frozen-lockfile`; copia los manifiestos e instala **antes** de `COPY . .`
     (caché de capas).
   - Imagen base oficial y con versión fija (no `latest`) que coincida con la
     del repo (`.nvmrc`, `.python-version`…); multi-stage si hay paso de build;
     no corre como root si la imagen lo permite.
   - Next.js: `output: "standalone"` en `next.config.*` y `COPY` de `public/`
     solo si la carpeta existe (si no, el build falla).
   - Cabe en memoria: el plan Free/Starter da 256 MB. Di "debería bastar" para
     un solo proceso ligero; avisa si es pesado (Java sin `-Xmx`, Next sin
     standalone, varios procesos) y que solo se sabe midiendo.
   - Rutas: `COPY` relativas al build context que vas a recomendar.

   Sin Dockerfile no repitas regla por regla: la línea "Dockerfile" ya dice
   que falta y lleva un resumen de una línea del que propones; la revisión es
   solo lo demás que le falta al repo (`.dockerignore`, `standalone`, ruta de
   salud…).

3. **Responde con este informe**, en el idioma de la persona. Corto: en
   "Revisión" solo lo que no pasa, ❌ si rompe el deploy o la seguridad (no
   arranca, puerto u host mal, modo dev, secreto, `latest`, falta
   `.dockerignore`), ⚠️ si es una mejora (caché, root, `npm ci`); nada de ✅
   ni de reglas que no aplican. Si el Dockerfile está mal, escribe "hoy → debe":

   ```
   Stack:          Next.js 15 (pnpm), Node 22
   Dockerfile:     ./Dockerfile (existe) | no existe → propongo ./Dockerfile
   Build context:  .            (monorepo: --dockerfile apps/web/Dockerfile --build-context .)
   Puerto:         3000 (lee $PORT; next start)   → --port 3000   | EXPOSE 8080 → 3000 ❌
   Host:           0.0.0.0 ✅    | CMD con --host 127.0.0.1 → 0.0.0.0 ❌
   Health:         /api/health  → --health-path /api/health  | no hay: propongo crearla
   Arranque:       node server.js   | hoy npm run dev ❌
   Memoria:        256 MB debería bastar
   Variables:      DATABASE_URL (secreta), NEXT_PUBLIC_API_URL (build), LOG_LEVEL (default info)
   Repo:           acme/tienda-web en GitHub (git remote) ✅; la GitHub App se comprueba en el panel | sin remoto: hay que crearlo y subirlo
   Revisión:
     ❌ ENV STRIPE_KEY=… en el Dockerfile → quitarlo, rotar la llave, fdt env set --secret
     ⚠️ npm install → npm ci
   ```

   Cierra con:
   - Los flags para `fdt service create`: siempre `--port` y `--health-path`;
     `--dockerfile`/`--build-context` solo si no son `./Dockerfile` y `.`;
     `--size s|m` solo si no basta con `xs` (256 MB).
   - El orden: el Dockerfile tiene que estar en la rama (commit y push) antes
     de crear el servicio, porque el workflow lanza el primer build con ese push.
   - Una pregunta con los archivos exactos que tocarías: ¿escribo/arreglo el
     `Dockerfile`, el `.dockerignore` (y `next.config.*`, la ruta de salud…)?

4. **Si dice que sí**: escribe o corrige esos archivos (si ya hay servicio,
   parte de la plantilla de `fdt service setup <svc> --json`,
   `data.setup.recommended_dockerfile`). `.dockerignore` con `.git`, `.env*`
   (y `!.env.example` si la app lo lee) más lo del stack: Node `node_modules`,
   `.next`, `dist`; Python `__pycache__`, `.venv`; Go/Rust el binario o
   `target`. **No ejecutes Docker**: nada de `docker build`, `docker run`,
   `docker compose` ni arrancar Docker Desktop. El build real corre en GitHub
   Actions y no hace falta Docker en la máquina; si la persona quiere
   probarlo en local, dale el comando para que lo corra ella. Commit y push
   solo con permiso explícito; recuerda que con el workflow ya instalado ese
   push dispara un build.

Requisito: la organización tiene la GitHub App instalada y el repo accesible
(se vincula en el panel; no hay comando). Si `service create` falla con
exit 5 por el repo/app, díselo a la persona.

## 1. Preparar

```sh
fdt context --json && fdt whoami --json     # level debe ser admin para crear
fdt org usage --json                        # ¿hay cupo de servicios y memoria?
```

Antes de nada, el código tiene que estar en un repo de GitHub con la GitHub
App de Foundathyon instalada en la organización (eso se hace en el panel). Si
la carpeta no es un repo de git o no tiene remoto en GitHub, para: pide a la
persona el `owner/repo`, que lo cree y suba el código, y que instale la App.
No crees el servicio hasta entonces.

Mira el repo: ¿hay `Dockerfile`? ¿qué puerto escucha la app (busca `listen`,
`bind`, `PORT`, `EXPOSE`; pásalo con `--port`, el defecto es 3000)? ¿ruta de
salud? ¿qué variables lee (`.env.example`, `process.env`, `os.environ`)? Si la
persona pide "configura las variables" sin decir cuáles, lista las que lee el
código y pregúntale los valores; no inventes ninguna.
Sin Dockerfile, escribe uno mínimo (imagen oficial del lenguaje, `EXPOSE` del
puerto, `CMD` que arranca la app) y súbelo (commit y push, con permiso) ANTES
del paso 2: el workflow que instala `service create` dispara el primer build
con ese push. Tras crear el servicio, compáralo con la plantilla de
`fdt service setup` (paso 3).

Si hay que fijar variables antes del primer build (llaves, `DATABASE_URL`),
crea el servicio con `--workflow-mode manual`, fija las variables (paso 4) y
luego instala el workflow (`fdt service install-workflow --mode commit`), que
lanza el build ya con todo.

## 2. Proyecto y servicio

```sh
fdt project create tienda --if-not-exists --json
fdt service create tienda-web --project tienda --repo acme/tienda-web \
  --health-path /health --if-not-exists --dry-run --json   # revisa url y service_memory_mb_options
fdt service create tienda-web --project tienda --repo acme/tienda-web \
  --health-path /health --if-not-exists --json
git pull                                     # el commit del workflow dejó tu copia local atrás
fdt link --project tienda -s tienda-web      # .fdt.toml; lo demás ya no necesita flags
```

- Crea el servicio como el panel (`POST …/apps/{app}/deploy/configure`). El
  argumento es la **primera parte del subdominio**: Core le añade el sufijo de
  la organización (`tienda-web` → slug `tienda-web-acme`). `--dry-run` trae la
  URL exacta en `data.url` (`url_certain: true`); sin argumento Core genera
  `<repo>-<8 al azar>` y no se sabe hasta crear. Lee siempre `data.url` y
  `data.slug` de la respuesta.
- Al servicio se le llama luego por su **nombre** (el de la app: el nombre del
  repo, `tienda-web`; cámbialo con `--name`) o por su **slug** (`tienda-web-acme`).
  El nombre es único entre los servicios de la organización: si otro ya lo
  usa, Core responde 409 `deploy.service_name_taken` y no crea nada; elige
  otro con `--name`.
- Subdominio: `a-z0-9-`, sin guion en los extremos (exit 2 `deploy.subdomain_invalid`
  antes de llamar a la API). Nombres como `api` o `admin` son de Foundathyon, pero el argumento es solo un prefijo y el resultado lleva el sufijo de la organización (`api-acme`), así que no chocan.
- Por defecto: `--port 3000`, `--size xs` (256 MB), la rama por defecto del
  repo. El puerto debe ser el que escucha el contenedor.
- Tamaño: `--size xs|s|m` (256, 512 o 1024 MB; también acepta los MB, y
  `--memory` vale igual, pero si van los dos tienen que coincidir o sale con
  2). Antes de crear, `fdt` escribe en stderr una línea con el coste de ese
  tamaño: «incluido en tu plan», «usa un extra ya pagado (svc_s, 1 libre)» o
  «no hay cupo: necesitas un extra S (svc_s, $24/año)». Solo en el último caso
  no crea nada y sale con 6 `quota.deploy.services`
  (`details.size.status: needs_addon`, `details.suggested_addon_code`). No
  compres nada ni lo intentes con `fdt api`: dile a la persona el tamaño y el
  precio de la línea, que el extra se compra en el panel (Plan y facturación,
  solo el owner) o que puede subir de plan o elegir otro tamaño, y para. Si
  compra el extra, repite el mismo comando. `fdt addons list` muestra todos los
  tamaños con su coste ahora. `fdt service update --size` usa los mismos
  nombres; un servicio que ya ocupa un extra tiene el tamaño del extra y Core
  responde `deploy.addon_size_fixed`: cambiarlo es del panel.
- `--workflow-mode`: `commit` (por defecto, como el panel: Core hace commit del
  workflow en la rama y guarda el secreto del registry; **ese push dispara el
  primer build**), `pull_request` (abre un PR; el build llega al fusionarlo) o
  `manual` (no toca GitHub; luego `fdt service install-workflow`). Por eso el
  **Dockerfile debe estar subido antes de crear el servicio**; si aún no lo
  está, usa `--workflow-mode manual` y sigue el paso 3. Tras `commit`, haz
  `git pull`. `data.workflow.status` dice qué pasó.
- `--no-auto-deploy`: el workflow no corre en cada push a la rama; solo con `fdt deploy`.
- Monorepo: `--dockerfile <ruta>` y `--build-context <carpeta>`.
- Environment: el servicio nace en el environment en uso (`--environment
  <env>`, `FDT_ENVIRONMENT` o el de `.fdt.toml`) o, sin ninguno, en el **por
  defecto** del proyecto (`production` en los proyectos que ya existían).
  Si la persona pide otro (`dev`, `staging`), pásalo: `--environment dev`.
- Si la app ya tiene servicio, `fdt service create` sin `--name` y
  environment sale con 1 (`fdt.service_exists`: conflicto con lo existente,
  no uso incorrecto; el mensaje dice qué falta). Con `--if-not-exists`
  devuelve el de la app que encaje con el environment y `--name` que pases
  (`created: false`); si encajan varios, exit 2 con los candidatos: no
  elijas tú, pregunta o pasa `--environment`/`--name`. Otro servicio de la
  app: sección "Más servicios de la misma app".
- Estado inicial: `awaiting_first_deploy`.
- exit 6 `quota.deploy.services|service_memory|memory`: para e informa (ver `fdt-basics`); falta de cupo para el `--size` pedido = extra o subir de plan, ver "Por defecto" arriba.

## 3. Dockerfile y workflow

```sh
fdt service setup tienda-web --json
```

Lee `data.setup.recommended_dockerfile` (`template_id`, `warnings`) y el
`content` de esa plantilla en `data.setup.dockerfiles[]`; el puerto ya va
puesto. Si el repo no tiene Dockerfile, escribe ese contenido. Next.js exige
`output: "standalone"` en su config.

**Orden importante**: el workflow se dispara con cada push a la rama. Si el
servicio ya se creó con el modo por defecto (`commit`), el workflow ya está en
la rama y el Dockerfile debía estar antes; si el primer build falló por eso,
sube el Dockerfile y lanza `fdt deploy tienda-web --rebuild --wait`. Con
`manual`, haz commit y push del Dockerfile **antes** de instalar el workflow.
Pide permiso a la persona para el commit/push si no lo pidió.

`fdt service setup` solo lee. Instalar es otro comando:

```sh
fdt service install-workflow tienda-web --mode commit --dry-run --json   # revisa
fdt service install-workflow tienda-web --mode commit --json         # commit directo a la rama
fdt service install-workflow tienda-web --mode pull_request --json   # abre un PR
```

Sin `--mode` usa el modo del servicio (o `commit` si es `manual`), y
avisa por stderr si pasas otro. Salida: `data.workflow.status` = `committed` o `pull_request_open` (con
`data.workflow.pull_request_url`: la persona debe fusionarlo). Con `--mode
commit` el push dispara un build y tu copia local queda atrás: **haz `git pull`**
(fdt lo avisa por stderr). Si GitHub lo rechaza (exit 1, `error.details.workflow.error`:
`branch_protected`, `permission_missing`…), usa `--mode pull_request` o
`fdt service setup tienda-web --write-workflow` (escribe `.github/workflows/foundathyon.yml`
local; luego commit y push) y pide la secret `FOUNDATHYON_REGISTRY_TOKEN` a la persona.

No rotes el token del registry salvo que `diagnose` diga `registry_token`:
`fdt service rotate-registry-token tienda-web --confirm tienda-web-acme --output <archivo>` revoca
el anterior y rompe el workflow hasta actualizar el secreto (o reinstalar el workflow).
`--confirm` (también en `service delete` y `service pause`) exige el **slug** completo, con el
sufijo de la organización: léelo con `fdt service show tienda-web --json` (campo `slug`);
si te equivocas, `error.hint` trae el valor exacto.

## 4. Variables y secretos

```sh
fdt env set NODE_ENV=production LOG_LEVEL=info -s tienda-web
fdt env set STRIPE_KEY --secret --stdin -s tienda-web < ruta/al/archivo   # tú no lo lees
fdt env set STRIPE_KEY --secret --from-env STRIPE_KEY -s tienda-web      # de una variable de entorno local
fdt env set STRIPE_KEY --secret --from-file ruta/al/archivo -s tienda-web
fdt env import .env.production -s tienda-web --secret-key STRIPE_KEY --dry-run   # luego sin --dry-run
fdt env list -s tienda-web --json     # secretos enmascarados
```

- Valores no secretos pueden ir en `KEY=VALUE`. **Un secreto nunca en la línea de comandos** (`KEY=VALUE --secret`, `service create --secret K=V`): queda en el historial y en tu contexto, y fdt lo avisa. Usa `--stdin`, `--from-env` o `--from-file` (en `service create`: `--secret-from-env KEY[=VAR]` / `--secret-from-file KEY=RUTA`), o pide a la persona que ejecute `fdt env set KEY --secret` en su terminal (pregunta sin eco).
- Bases de datos: skill `fdt-databases` (`--from-db`).
- Cada cambio redespliega si ya hay imagen (la salida trae `redeploys` y `deployment`; con `--dry-run` también `redeploys`); fija las variables **antes del primer deploy**. Con `--wait` espera a que ese reinicio (`env_change`) quede `live` (exit 7 si falla).
- El servicio va con `-s`; `fdt env set tienda-web-acme FOO=1` también vale (el slug lleva guion: no puede ser una variable).

## 5. Deploy y verificación

```sh
fdt deploy tienda-web --dry-run --json
fdt deploy tienda-web --wait --timeout 15m --json
```

- `--dry-run` trae `data.prediction`: `would` = `workflow` (sin imagen o con `--rebuild`) o `redeploy_or_workflow` (Core decide según la cabeza de la rama; `certain: false`).
- Sin imagen aún, `deploy` lanza el workflow (`data.dispatched: true`, `reason: no_image|new_commits`) y `--wait` espera a que llegue la imagen y se despliegue. `--rebuild` fuerza un build nuevo.
- `--rebuild --wait` cuando el build produce **la misma imagen** que ya corre: el registry no avisa y Core no crea deployment. fdt lo detecta (run nuevo terminado bien en `fdt service diagnose` y su imagen = la del deployment live) y sale con 0, `data.unchanged: true`, `data.unchanged_reason: "same_image"` y `data.deployment` = el live. Si la imagen del commit ya existía pero no es la que corre, sale con 1 y `error.hint` dice cómo desplegarla (`fdt deploy` sin `--rebuild`). Si el build falla, exit 7 con la URL del run.
- Si con `--wait` aparecen varios deployments a la vez (otro deploy en paralelo), la salida trae `ambiguous: true` y `candidates`: confirma con `fdt deploys tienda-web --json` cuál es el tuyo.
- Si la organización ya tiene en curso los deploys simultáneos de su plan, el deployment queda `queued` con `waiting_reason: "org_concurrency_limit"`: `--wait` lo dice y sigue esperando (el `--timeout` cuenta la cola); no lo relances (skill `fdt-troubleshoot`).
- Éxito: exit 0, `data.deployment.status` = `live`. `superseded` = otro deploy más nuevo lo reemplazó; revisa `fdt deploys tienda-web --json`.
- Exit 7 (falló): `error.details.commands` trae `fdt deploys <svc> <id>` y `fdt logs <svc> --since <inicio>`; luego `fdt-troubleshoot`. Exit 8 (`timeout`): `error.message` dice qué vio del build (en cola, corriendo, terminó sin imagen nueva).
- Verifica: `fdt status --json`, `fdt logs tienda-web --since 5m --json` y, si hay `health_path`, un GET a `data.url` con curl.

Redeploy sin build: `fdt redeploy tienda-web --wait --json` repite **la imagen que corre** (tras un rollback, la del rollback); `fdt deploy` vuelve a la cabeza de la rama. Volver a una imagen anterior: `fdt rollback tienda-web --to <deployment> --wait --json` (solo un deployment `live` o `superseded`: uno `failed` sale con 2; o `--tag`, `--digest`; pide admin).

Borrar el servicio (`fdt service delete … --confirm <slug>`, con permiso) no toca GitHub: en el repo quedan `.github/workflows/foundathyon.yml` y el secreto `FOUNDATHYON_REGISTRY_TOKEN` (revocado), y con auto deploy cada push correrá el workflow y fallará. La salida (y el `--dry-run`) trae `data.github_leftovers.remove` con los comandos (`git rm …`, `gh secret delete …`); pide permiso antes de ejecutarlos. Si la app tiene otros servicios, no: siguen usando el workflow y el secreto, `remove` sale vacío (`shared_with` dice cuántos) y Core reescribe el workflow sin el servicio borrado; si GitHub lo rechaza, `data.workflow.status` es `failed`.

## 6. Opcional: login en la app

Si la persona quiere usuarios, registro o login: la app de Accounts la crea
ella en el panel (`fdt` no opera Accounts). Pídele el `app_id`, la publishable
key y `ACCOUNTS_BASE_URL`, guárdalos con `fdt env set`, y que ella guarde la
secret key con `fdt env set ACCOUNTS_SECRET_KEY --secret -s <servicio>` en su
terminal (nunca en el frontend ni por el chat). El código, con la skill
`accounts-integration`.

## Más servicios de la misma app (environments)

Una app (un repo) puede tener varios servicios, en el mismo environment del
proyecto o en distintos (`production`, `dev`…; ver "Environments" en
`fdt-basics`). Comparten el repositorio de imágenes, el Dockerfile y el build
context, el secreto `FOUNDATHYON_REGISTRY_TOKEN` y un solo workflow. Cada
servicio tiene lo suyo: nombre (único en la organización), subdominio, rama,
puerto, memoria, variables y `auto_deploy`. Un push a una rama despliega los
servicios que escuchan esa rama con `auto_deploy` encendido; uno con
`auto_deploy` apagado solo se despliega con `fdt deploy <svc>`
(`fdt service update <svc> --auto-deploy false|true`, `--branch <rama>`).

Con permiso de la persona y token `admin`, `fdt service create` con
`--name` y `--environment` crea otro servicio de una app que ya tiene uno
(`POST …/apps/{app}/deploy/services`, la ruta del panel):

```sh
fdt environment list -p tienda --json              # data.enabled y el environment de destino
fdt org usage --json                               # cada servicio cuenta en la cuota
fdt service create --repo acme/tienda-web -p tienda --environment dev --name tienda-web-dev \
  --branch develop --health-path /health --if-not-exists --dry-run --json   # additional: true, URL probable
fdt service create --repo acme/tienda-web -p tienda --environment dev --name tienda-web-dev \
  --branch develop --health-path /health --if-not-exists --json
fdt env set NODE_ENV=development -s <slug>          # sus variables; los secretos, como en el paso 4
fdt deploy <slug> --wait --timeout 15m --json
```

- Con `data.enabled: false` la organización no tiene environments
  activados y trabaja como antes (un servicio por app): `--environment` sale
  con 4 `projects.environments.disabled`. No insistas; díselo a la persona.
- `--name` es obligatorio y único en la organización (`fdt` lo comprueba
  antes: `deploy.service_name_taken`). El environment tiene que ser de un
  proyecto de la app (`-p`, el de `.fdt.toml` o los de la app; si está en
  varios, exit 2: pasa `-p`). Sin `-p` y con la app en ningún proyecto,
  `fdt` pide `--project`.
- Hereda del primer servicio el Dockerfile, el build context, la imagen, el
  secreto del registry y el `workflow_mode`; `--port` y `--size`, si no los
  pasas, también. `--branch` (por defecto la del repo), `--health-path` (no
  se hereda: sin él no hay healthcheck), `--no-auto-deploy` y el subdominio
  (argumento; sin él sale del nombre, `<nombre>-<sufijo>`, o 8 letras al azar
  si está en uso) son suyos. No pases `--dockerfile`/`--build-context` salvo
  que la persona lo pida: son de la app y cambian en todos sus servicios. No
  pongas secretos en `--secret`: fíjalos después con `fdt env set`.
- `--first-deploy`: sin él (`none`) el servicio espera su primer deploy (fija
  las variables y luego `fdt deploy`); `build` lanza el workflow en su rama;
  `image:<tag o sha256:…>` despliega sin build una imagen que ya está en el
  repositorio de la app (404 `deploy.image_not_found` si no está, y no crea
  nada). Solo vale en un servicio adicional (en el primero, exit 2).
- Core instala el workflow en la rama del servicio con el modo del primero:
  con `commit`, haz `git pull` si es tu rama. La salida trae `slug`, `url`,
  `additional: true`, `workflow` y `first_deploy` (`status`: `none`,
  `queued`, `dispatched` o `failed` con `error`; un fallo ahí no borra el
  servicio).

Mover un servicio que ya existe a otro environment (no cambia su URL, sus
variables ni sus deploys): `fdt service move <servicio> --to <env>` (admin;
`--dry-run` primero). Desde un repo enlazado a un servicio, `fdt deploy
--environment dev` despliega el de la misma app en `dev`. No hay promover
entre environments: cada servicio se despliega por su rama o con `fdt deploy`.

## Versiones (servicios con trigger tag)

Cada servicio tiene `trigger`: `branch` (por defecto: cada push a su rama lo
despliega, con `auto_deploy`) o `tag` (no se despliega solo: ni con pushes ni
al crear un tag). Con un servicio `tag` vivo, el workflow de la app construye
la imagen de **cada tag** que se crea en el repo y la guarda como versión; la
versión solo llega a un servicio con `fdt deploy <versión>`. Es el flujo para
producción con releases: `main` despliega a `staging` (branch) y producción
(`tag`) solo recibe versiones.

```sh
# 1. Un servicio que solo despliega versiones (nuevo o uno que ya existe; pide permiso)
fdt service create --repo acme/tienda-web -p tienda --environment production --name tienda-web-prod --trigger tag --dry-run --json
fdt service update tienda-web-prod --trigger tag --json     # data.workflow: Core reescribe el workflow → git pull
# 2. Crear la versión: tag anotado sobre HEAD subido a origin; construye la imagen, NO despliega
fdt create-version v1.4.0 --dry-run --json                  # comprueba todo sin crear nada (warnings[])
fdt create-version v1.4.0 --wait --timeout 20m --json       # --wait: hasta que la imagen está (exit 8 si no)
# 3. Ver las versiones y dónde corre cada una
fdt versions --json                                         # items[] {version, digest, commit_sha, pushed_at, in_use_by[]}
# 4. Desplegarla en UN servicio (token deploy)
fdt deploy v1.4.0 -p tienda --environment production --dry-run --json
fdt deploy v1.4.0 -p tienda --environment production --wait --json
```

- `fdt create-version` usa el git del sistema y las credenciales de git de la
  persona (crear un tag en su repo es una escritura: pide permiso antes, y
  haz `--dry-run` primero). Falla sin tocar nada si hay cambios sin
  commitear (`fdt.dirty_worktree`; `--allow-dirty` solo si la persona lo
  decide), si el commit no está en ninguna rama del remoto
  (`fdt.commit_not_pushed`: `git push` antes) o si la versión ya existe
  (`fdt.version_exists`; `--if-not-exists` la da por buena si es el mismo
  commit y nunca mueve un tag). `--ref <commit|rama>` etiqueta otro commit;
  `--remote` otro remoto.
- Avisa (en `warnings[]`) cuando no se va a construir nada: el workflow del
  commit no escucha tags (tras pasar un servicio a `tag`, haz `git pull`:
  GitHub construye el tag con el workflow del commit etiquetado) o la app no
  tiene ningún servicio `tag`. Con `--wait` esos avisos son un error
  (`fdt.version_not_buildable`) y no crea el tag.
- En el registry la versión se llama como el tag saneado
  (`release/1.2` → `release-1.2`, `data.image_version`); `fdt deploy` acepta
  las dos formas.
- `fdt deploy <versión>` elige el servicio así: `-s <servicio>` (o
  `fdt deploy <servicio> <versión>`); si no, el de `.fdt.toml`; si no (o con
  `--app`/`-p`), la app del repo (`git remote origin`, o `--app`), el proyecto
  (`-p`, el de `.fdt.toml` o el único de la app) y el environment
  (`--environment`, `FDT_ENVIRONMENT` o el de `.fdt.toml`; **nunca** el de por
  defecto sin decirlo). Sin terminal falla con exit 2 nombrando el flag que
  falta (`error.details.candidates` trae las opciones); con varios servicios
  de la app en ese environment, exit 2 con los candidatos: pregunta a la
  persona y usa `-s`.
- Un servicio `branch` también acepta una versión (fdt avisa: el próximo push
  a su rama la reemplaza). `fdt deploy <svc>` sin versión en un servicio `tag`
  sale con 1 `deploy.trigger_is_tag`. `fdt service show` trae `trigger` y
  `current_version`; `fdt deploys` la `version` de cada deployment.

## Si ya existe

Todo es idempotente: `--if-not-exists` devuelve lo existente; `service setup`
sin flags solo lee. Antes de crear nada, `fdt status --json` por si el
servicio ya está.
