---
name: fdt-troubleshoot
description: Diagnostica un deploy que falló o un servicio caído en Foundathyon con `fdt`: `service diagnose`, `deploys`, logs de los jobs del build en GitHub Actions y `logs` de ejecución. Incluye árbol de decisión por código de salida y `error.scope` (también `quota.*`, `cli.*`, dominios propios y backups). Actívala cuando `fdt deploy --wait` salga con 7 u 8, un servicio no levante, se quede en awaiting_first_deploy, devuelva 5xx, un push no despliegue uno de los servicios de la app (environments), una versión (tag) no aparezca o no se pueda desplegar, un deploy se quede en cola, o la persona pregunte "por qué no despliega" o "por qué está caído".
metadata:
  version: "0.11.0"
  owner: fundathyon
---

# fdt-troubleshoot

Solo lectura hasta entender la causa. Lee antes `fdt-basics`.

## Orden fijo

```sh
fdt status --json                           # 0. qué servicios hay y cuál falla (último deploy)
fdt service diagnose tienda-web --json      # 1. checks en orden; --refresh si cambió el repo hace <60 s
fdt deploys tienda-web --json               # 2. historial: status, source, error_code
fdt deploys tienda-web <id> --json          # 3. detalle (<id>: cualquier prefijo no ambiguo): data.deployment + data.build (run y jobs de Actions)
fdt deploys tienda-web <id> --job <job_id> --tail 300 --json   # 4. log del job fallido (data.text)
fdt logs tienda-web --tail 200 --since 15m --json              # 5. logs del contenedor: data.lines[] {at, stream, text}
fdt logs tienda-web --since 2026-11-23T10:00:00Z --until 2026-11-23T10:15:00Z --json   # una ventana concreta
```

`diagnose` devuelve `summary` (`action_required|warning|unknown|pending|ok`),
`next_step` (el `id` del primer check roto) y `checks[]` `{id, status, code, details}`.
**Arregla `next_step` primero**: los checks posteriores dependen de él.

## Qué hacer según el check

| `id` / `code` | Causa | Arreglo |
|---|---|---|
| `repo_access`: `installation_missing`, `repo_not_accessible`, `repo_archived` | la GitHub App no ve el repo | persona: panel de GitHub / Foundathyon |
| `workflow_present`: `not_found`, `no_workflows_dir` | falta el workflow | `fdt service install-workflow tienda-web --mode pull_request` (o `--mode commit` y luego `git pull`) |
| `workflow_present`: `pull_request_open` | el PR del workflow no está fusionado | la persona lo fusiona (`details.pull_request_url`) |
| `workflow_present`: `install_failed` | GitHub rechazó la instalación (`details.error_code`) | `fdt service install-workflow tienda-web --mode pull_request` o `fdt service setup tienda-web --write-workflow` + commit |
| `workflow_present`: `branch_not_found` | la rama del servicio no existe | `fdt service update tienda-web --branch <rama>` |
| `workflow_inputs`: `*_mismatch`, `inputs_missing`, `token_not_a_secret` | el YAML no coincide con el servicio | `fdt service setup tienda-web --write-workflow` y commit (reemplaza el archivo) |
| `workflow_trigger`: `branch_mismatch`, `no_push_trigger` | el `on:` no dispara con la rama | reescribir el workflow como arriba |
| `dockerfile_present`: `not_found`, `dockerfile_mismatch` | Dockerfile no está donde dice el servicio | crearlo, o `fdt service update tienda-web --dockerfile <ruta> --build-context <dir>` |
| `registry_token`: `never_created` / `created_never_used` | el secreto del repo no tiene el token | pedir permiso y `fdt service rotate-registry-token tienda-web --confirm tienda-web-acme --output <archivo>` (revoca el anterior; la persona pone el archivo en el secreto `FOUNDATHYON_REGISTRY_TOKEN`), o reinstalar el workflow, que también guarda el secreto |
| `workflow_run`: `failed` | falló el build | pasos 3 y 4 de arriba |
| `workflow_run`: `never_ran` | Actions deshabilitado o sin push | `fdt deploy tienda-web --wait` lanza el workflow |
| `image_pushed`: `run_ok_but_no_image` | el build pasó pero no llegó imagen | revisa el log del job (login al registry) |
| `deployment`: `failed` | falló al arrancar | `details.phase` + `error_code` (abajo) |

`deployment.details.phase`: `pulling` (imagen/registry), `starting` (el
proceso muere: mira `fdt logs`), `health_check` (puerto o `--health-path`
incorrectos), `routing`. `error_code: internal` es de la plataforma, no del repo: avisa a la persona.

Causas típicas en `health_check`/`starting`: puerto distinto al de
`fdt service show tienda-web` (`fdt service update tienda-web --port N`), falta una
variable (`fdt env list -s tienda-web --json`), la app escucha en `127.0.0.1`
en vez de `0.0.0.0`, memoria corta (`fdt service update tienda-web --size m`, si el plan o un extra lo permite).

Tras corregir: `fdt deploy tienda-web --wait --timeout 15m --json` (o `fdt redeploy tienda-web --wait`
si solo cambiaron variables y la imagen es buena). **Un intento por causa
corregida**; no entres en bucle de redeploys.

Otras salidas, con permiso de la persona (piden token `admin`):
`fdt service restart tienda-web` (mismo contenedor, sin deployment; no sirve si está
pausado), `fdt rollback tienda-web --to <deployment-bueno> --wait --json` (volver a
una imagen que funcionaba), `fdt service resume tienda-web --wait` (si `status` es
`paused`).

## Árbol por código de salida

- **7** deploy falló: ejecuta `error.details.commands.detail` (`fdt deploys <svc> <id>`: `error_code`/`phase` y el build con sus jobs) y `error.details.commands.logs` (`fdt logs <svc> --since <inicio>`: el contenedor, si llegó a arrancar) → tabla de arriba. Si el 7 viene del build (`error.details.workflow_run`), no hay deployment: abre el log del run (`details.run_url`) o `fdt service diagnose`.
- **8 `timeout`**: no es un fallo confirmado. `error.message` dice qué vio fdt del build (run en cola, corriendo o terminado sin imagen nueva) o que el deploy sigue en cola por el límite de la organización (`error.details.deployment.waiting_reason`, abajo); `fdt service diagnose tienda-web --json` y `fdt deploys tienda-web --json`; no lances otro deploy encima.
- `deploy --rebuild --wait` con 0 y `unchanged: true`: no es un error; el build dio la misma imagen y no hay deployment nuevo. Si querías reiniciar, `fdt redeploy <svc> --wait`.
- **1 `api`/`network`**: reintenta una vez; si persiste, `fdt doctor --json`.
- **2**: falta flag o nombre ambiguo; `error.hint`.
- **3**: sin sesión → persona. **4**: sin permiso → `error.scope` y `error.hint` (abajo), `fdt whoami --json` (`fdt-basics`).
- **5**: no existe → `fdt service list --json`, `--org`, `--project`. Con un token limitado a proyectos puede existir fuera de su alcance (el mensaje lo dice).
- **6 `quota.*`**: `fdt org usage --json`.

## `error.scope`

| scope | Qué es | Qué hacer |
|---|---|---|
| `quota.deploy.services` | tope de servicios, o sin cupo para el `--size` pedido (`details.size`, `details.suggested_addon_code`) | informa; ofrece comprar el extra en el panel (lo hace el owner) o subir de plan; no compres ni borres servicios para hacer sitio |
| `quota.deploy.memory` | memoria total del plan | informa: un extra o subir de plan; baja el `--size` de otro servicio solo si la persona lo decide |
| `quota.deploy.service_memory` | memoria máxima por servicio | usa un `--size` menor, o informa del extra o de subir de plan |
| `quota.deploy.databases` | tope de bases, o sin cupo para el `--size` pedido | informa; extra en el panel (lo hace el owner) o subir de plan |
| `deploy.addon_size_fixed` | el servicio ocupa un extra de pago y su tamaño es el del extra | informa: el tamaño se cambia en el panel (Plan y facturación → extras); `fdt addons list` |
| `quota.custom_domains_exceeded` | dominios propios: el plan no los incluye (Free) o están todos usados (Starter 1, Pro 5) | informa `used`/`limit` (`error.details.meta`); no borres dominios para hacer sitio |
| `quota.deploy.db_backup_interval`, `quota.deploy.db_backup_copies` | backups programados fuera del plan | `fdt db backups policy <base>` muestra los límites; usa valores dentro |
| `deploy.domain_taken` | el dominio ya está en Foundathyon (otra organización, o esta: `--if-not-exists`) | si es de la persona en otra organización, que lo quite allí |
| `deploy.verify_too_soon` | una comprobación de dominio cada 10 s | espera; `fdt domains show <dominio>` |
| `deploy.deployer_unavailable` | el servidor de despliegues no respondió; no se guardó nada | reintenta una vez en unos minutos |
| `deploy.backups_unavailable` | el entorno no tiene almacenamiento de backups | informa; no hay backups ni papelera |
| `deploy.backup_in_progress`, `deploy.backup_not_restorable`, `deploy.database_not_ready` | ya hay un backup en curso / el backup no es `succeeded` / la base no está `ready` | `fdt db backups list <base>`, `fdt db show <base>` y espera |
| `deploy.database_restore_name_taken` | otra base tomó el nombre de la que está en la papelera | `fdt db undelete <base> --name <nuevo>` |
| `deploy.workflow_missing` | el workflow no está en la rama o no acepta `workflow_dispatch` | fusionar el PR o reinstalar: `fdt service install-workflow <svc> --mode pull_request` |
| `deploy.subdomain_invalid`, `deploy.slug_reserved`, `deploy.slug_taken` | subdominio de `service create` mal formado, de Foundathyon o en uso | otro subdominio (`--dry-run` muestra la URL final) |
| `fdt.service_exists` | `service create` de una app que ya tiene servicio, sin `--name` o sin environment (el mensaje dice cuál falta) | `--if-not-exists` devuelve el que encaje; `fdt service update` lo cambia; otro servicio de la app: `--name <nombre> --environment <env>` (`fdt-deploy`, "Más servicios de la misma app") |
| `fdt.ambiguous` en `service create --if-not-exists` | la app tiene varios servicios y nada dice cuál | pasa `--environment` y/o `--name`; no elijas tú |
| `deploy.service_name_taken` | otro servicio de la organización ya tiene ese nombre (de cualquier environment) | otro `--name`; no se creó nada |
| `deploy.app_not_configured` | crear otro servicio de una app sin servicio | crea el primero con `fdt service create` |
| `deploy.environment_required`, `deploy.environment_not_found`, `deploy.environment_requires_project` | falta el environment, no es de un proyecto de la app (o de la base), o se mandó sin proyecto | `fdt environment list -p <proyecto>`; pasa `-p` y `--environment <env>` |
| `deploy.database_name_taken` | `db create` o `db rename` con un nombre que ya es de otra base | `db create`: `--if-not-exists` si es la misma; `db rename`: otro nombre |
| `deploy.database_unlink_forbidden`, `deploy.database_in_another_project` | una base es de un solo proyecto: no se desliga ni se liga a otro | moverla de environment (`fdt-databases`) o crear otra |
| `projects.environments.disabled` (exit 4) | la organización no tiene environments activados | trabaja sin environments (todo va en el de por defecto); no reintentes |
| `projects.environments.name_taken`, `projects.environments.limit_reached` | nombre repetido en el proyecto / ya tiene 100 | otro nombre / informa |
| `projects.environments.not_empty`, `projects.environments.last_environment` | borrar un environment con recursos / el único del proyecto | mover o borrar antes lo que tiene, con permiso; el último no se borra |
| `projects.environments.resource_not_in_project` | mover algo que no es un recurso vivo de ese proyecto (no se movió nada) | `fdt service list -p <proyecto>` / `fdt db list -p <proyecto>` |
| `projects.environments.not_found` (exit 5) | el environment de `--environment`, `FDT_ENVIRONMENT` o `.fdt.toml` no existe en ese proyecto (o en ninguno) | `fdt environment list -p <proyecto>`; `fdt context` dice de dónde sale |
| `fdt.not_found` «no está en el environment» (exit 5) | el servicio o la base existe, pero en otro environment que el de `--environment`/`FDT_ENVIRONMENT` | confirma con la persona cuál quiere; no quites el environment para «arreglarlo» |
| `fdt.<kind>` (`fdt.not_found`, `fdt.ambiguous`, `fdt.confirmation_required`, `fdt.missing_input`, `fdt.usage`) | lo decidió fdt sin llamar a la API | `error.hint` |
| sin `scope`, 404 y "el gateway no la expone" | la ruta no llegó a Core (`fdt api` con una ruta mal escrita o no publicada) | revisa la ruta; es relativa a …/api/v1 |
| `deploy.*_not_found` | org/servicio inexistente | exit 5: lista y revisa `--org` |
| `cli.token_level` | el nivel del token no alcanza (p. ej. `deploy` intentando `rollback`, o `read` leyendo credenciales de una base: "needs a token of level deploy") | la persona usa un token del nivel que dice `error.hint` o su sesión |
| `cli.token_scope` | el token no cubre esa org o proyecto, o está limitado a proyectos y la acción es de toda la org | token de esa org sin `-p`, o la sesión |
| `cli.token_forbidden` | nada con un token `fdt_` lo permite (o un `scoped` gestionando tokens) | se hace en el panel o con la sesión |
| `cli.invalid_token` | token revocado (también en cascada al revocar la sesión que lo creó), caducado o mal formado: exit 3 | la persona crea otro o hace `fdt login` |
| `cli.invalid_project` | `project_ids` con un id que no es uuid o de otra org (422) | `fdt project list` y usa sus ids |
| `deploy.trigger_is_tag` | `fdt deploy <svc>` sin versión en un servicio con `trigger: tag`: solo despliega versiones | `fdt versions -s <svc>` y `fdt deploy -s <svc> <versión>` |
| `deploy.version_not_found` (exit 5) | la versión no tiene imagen: el tag no existe, aún se construye, o se creó sin servicio `tag` | `fdt versions`; ver "Una versión que no aparece" |
| `deploy.invalid_version` | el nombre queda vacío o con forma de SHA al sanearlo | usa el tag de git o el nombre de `fdt versions` |
| `deploy.invalid_trigger`, `deploy.invalid_first_deploy` | `--trigger` distinto de `branch`/`tag` / `--first-deploy build` en un servicio `tag` | `--trigger branch|tag`; `--first-deploy image:<versión>` o `none` |
| `deploy.registry_unavailable` (502), `deploy.registry_not_configured` (503) | `versions`/`deploy <versión>` no pudieron leer el registry | reintenta una vez; si sigue, informa |
| `deploy.service_deleting` | el servicio se está borrando | `fdt service list` |
| `fdt.dirty_worktree`, `fdt.commit_not_pushed`, `fdt.version_exists`, `fdt.version_not_buildable` | `create-version` se negó antes de crear el tag | `error.message` y `error.hint`; nada que deshacer |
| `deploy.service_paused`, `deploy.not_paused` | restart de un pausado / resume de uno activo | `fdt service show tienda-web --json` y elige |
| (sin error) URL con 502 genérico | el servicio está `paused` (0 contenedores); `fdt status` lo avisa | con permiso, `fdt service resume tienda-web --wait` |

## Un push que no despliega uno de los servicios

Una app puede tener varios servicios (environments): un build despliega la
imagen en los servicios que escuchan la rama de la que salió y tienen
`auto_deploy` encendido. Compara `branch` y `auto_deploy` de
`fdt service list -p <proyecto> --json` (también `environment_id`; con
`--environment <env>`, solo los de ese environment): con
`auto_deploy: false` solo se despliega con `fdt deploy <svc> --wait`; con
otra rama, `fdt service update <svc> --branch <rama>` (pide permiso; no
reescribe el workflow: si `diagnose` marca `workflow_trigger`, reinstálalo).
Antes de redesplegar, confirma con la persona en qué environment está el
servicio que quiere cambiar: es fácil tocar el de `production` creyendo que
es el de `dev`.

## Un deploy que se queda en cola

Cada plan deja un número de deploys a la vez en toda la organización (todos
los servicios, proyectos y environments): Free 2, Starter 5, Pro 20. El que
pasa de ahí **no falla**: queda `queued` con
`waiting_reason: "org_concurrency_limit"` y Core lo lanza solo (el más viejo
primero) en cuanto otro termina (`live`, `failed` o cancelado).

- `fdt deploy --wait` lo dice («En cola: tu organización ya tiene N deploys en
  curso…») y sigue esperando; `--timeout` cuenta también la cola. Con `--json`,
  `waiting_reason` va tal cual en el deployment.
- `fdt deploys <svc>` y `fdt service show|list`/`fdt status` lo muestran como
  «en cola (límite de la organización)»; `fdt org usage --json` trae
  `deploy.concurrent_deploys {used, limit}` y `deploy_limits.queued_deploys`.

Qué hacer: **nada que arreglar en el servicio**. No relances ni canceles: un
deploy nuevo del mismo servicio reemplaza (`cancelled`) al que espera y vuelve
a la cola. Si tarda, mira qué deploys siguen en curso (`fdt status --json`,
`deploying`) y espera con `fdt deploys <svc> <id> --json` o un `--timeout`
mayor. Si la persona necesita más a la vez, es su plan (`fdt-org`). Un
deployment que no reporta deja de ocupar hueco a la hora; si algo lleva más
que eso en cola, avisa a la persona: es de la plataforma.

## Una versión que no aparece o no se despliega

`fdt versions --json` lista las versiones con imagen (`in_use_by` dice dónde
corre cada una). Si falta la que se creó con `fdt create-version`:

1. ¿La app tiene un servicio con `trigger: tag`? (`fdt service list --json`).
   Sin él, el workflow no escucha tags y no se construye nada.
2. ¿El workflow del commit etiquetado escucha tags? GitHub usa el workflow de
   ese commit: si el tag se creó antes de que Core reescribiera el workflow
   (al pasar un servicio a `tag`), no construye. La persona hace `git pull` y
   crea otra versión desde un commit nuevo (los tags no se mueven).
3. ¿El build del tag falló o sigue? `fdt service diagnose <svc-tag> --json`
   (`workflow_run`) o el run del tag en GitHub Actions.

Con la versión en la lista, `fdt deploy <versión> --dry-run --json` dice qué
servicio la recibiría; `deploy.version_not_found` con una versión que sí está
suele ser otra app (revisa `--app` / el repo). Las etiquetas `fd-keep-<hex>`
del registry son internas (Core protege así una imagen desplegada que se quedó
sin tag): `fdt versions` las oculta y `fdt deploy`/`create-version` las
rechazan; nunca son una versión. Una versión desplegada en un
servicio `branch` dura hasta el próximo push a su rama.

## Un dominio propio que no carga

`fdt domains show <dominio> --json`: `status`, `last_error` y `dns_records[].ok`.
`pending_dns` con algún `ok: false` → faltan registros o no se han propagado;
`failed` → `last_error`; `dns_disconnected` → alguien cambió el DNS. Si el
dominio está `active` y responde 502, el problema es el servicio de su ruta
(`routes[].service_name`): sigue el orden fijo de arriba con ese servicio. Las
causas y arreglos de cada estado y código están en la skill `fdt-domains`.

Para cualquier scope nuevo: lee `error.message` y `error.hint`; si no resuelven, informa con el JSON del error. Sin cuota tampoco se "arregla" con otra cuenta o `fdt api`.

## Informe

Entrega: causa (check/código/fase), evidencia (línea del log, sin secretos), qué
cambiaste, y qué falta de la persona. Los logs pueden contener secretos de la
app: cita solo la línea relevante.
