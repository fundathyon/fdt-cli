---
name: fdt-databases
description: Crea una base de datos (Postgres o MongoDB) en Foundathyon con `fdt`, la liga a un proyecto y la conecta a un servicio con `fdt env set --from-db` sin que la contraseña pase por el contexto del agente; también backups (manuales, programados, restaurar) y la papelera de bases borradas. Actívala cuando la persona pida una base de datos, "conecta la app a Postgres/Mongo", DATABASE_URL o MONGO_URL, migraciones contra la base de producción, un backup o respaldo, restaurar datos, recuperar una base borrada, o renombrar una base o pasarla a otro environment del proyecto. Explica URL interna vs pública.
metadata:
  version: "0.7.1"
  owner: fundathyon
---

# fdt-databases

Lee antes `fdt-basics`. Regla central: **la contraseña no pasa por ti**.
`fdt db url` falla (exit 2) sin `--reveal`, y `fdt db credentials` sin
`--reveal` enmascara la contraseña (y ni siquiera la pide a la API). No uses
`--reveal` salvo petición explícita de la persona. Leer la contraseña
(`db credentials --reveal`, `db url --reveal`, `env set --from-db`) exige un
token de nivel `deploy` o más: con uno `read` sale exit 4 `cli.token_level`.

## Crear, ligar, conectar

```sh
fdt org usage --json                                   # cupo: deploy.databases {used, limit}
fdt service show tienda-web --json                     # el proyecto del servicio al que se conecta
fdt db create tienda-pg --project tienda --wait --if-not-exists --dry-run --json   # primero en seco
fdt db create tienda-pg --project tienda --wait --if-not-exists --json     # --engine mongo para MongoDB
#   con backups desde el principio: --backups-every 1d --backup-copies 7 (ver "Backups")
fdt db show tienda-pg --json                           # sin contraseña
fdt env set DATABASE_URL --from-db tienda-pg -s tienda-web
fdt env list -s tienda-web --json                      # DATABASE_URL aparece enmascarada
```

- `--wait` (por defecto hasta 10 min) termina con `data.status` = `ready`. `failed` → exit 1 con `error.message`; `timeout` → `fdt db show tienda-pg --json` y espera, no recrees.
- Nombre: 3-32, `a-z0-9-`. Motor: `postgres` (por defecto) o `mongo`, si la organización lo ofrece (`engines` en `fdt db list --json`; si no, exit 2 antes de enviar). `--db-name` / `--db-user` eligen el nombre interno y el usuario (por defecto `fd_<org>_<nombre>`).
- `--wait` que agota `--timeout` sale con 8: la base sigue creándose.
- Si la base ya existe sin proyecto: `fdt db link tienda-pg --project tienda` (una base pertenece a un solo proyecto y no sale de él: `db link` falla con `deploy.database_in_another_project` si ya es de otro, y `db unlink` está obsoleto y Core lo rechaza con `deploy.database_unlink_forbidden`; para quitarla, `fdt db delete`; para cambiar el nombre, `fdt db rename <base> <nombre>`, que no toca host, usuario ni contraseña, y si el nombre ya es de otra base sale 409 `deploy.database_name_taken`: elige otro).
- Environment: `db create --project` la deja en el environment en uso (`--environment <env>`, `FDT_ENVIRONMENT` o el de `.fdt.toml`) o, sin ninguno, en el **por defecto** del proyecto; `db link`, siempre en el por defecto. Una base vive en un solo environment de su proyecto; para pasarla a otro, ver "Environments" abajo.
- `--from-db` guarda la cadena como **secreto** y nunca la imprime. Con `--dry-run` no lee la contraseña (vale con un token `read` y no deja lectura de secreto en la auditoría).

### MongoDB

Mismo flujo con `--engine mongo` (comprueba antes que `engines` de
`fdt db list --json` lo incluya). Cada Mongo es una instancia dedicada.

```sh
fdt db create tienda-mongo --engine mongo -p tienda --wait --if-not-exists --json
fdt env set MONGO_URL --from-db tienda-mongo -s tienda-web    # el nombre que lea la app: MONGO_URL, MONGODB_URI…
```

- Mira en el código qué variable lee la app (`process.env.MONGODB_URI`,
  `os.environ["MONGO_URL"]`…) y usa ese nombre; no inventes uno.
- La cadena (`mongodb://…`) lleva usuario y contraseña: igual que en
  Postgres, nunca pasa por ti. La base de datos va en la cadena; si la app
  pide el nombre aparte, sácalo de `db_name` en `fdt db show --json`.
- `fdt db connect tienda-mongo` abre `mongosh` (necesita acceso público y
  terminal: pídeselo a la persona).
- `env set` redespliega el servicio si ya tiene imagen: avisa si es producción.
- MongoDB no corre en el extra XS de pago: `--engine mongo --size xs` (cuando
  XS no es la base del plan) sale con 2 antes de enviar nada y pide `--size s`;
  Core lo rechaza igual con 409 `deploy.addon_engine_not_supported`. La base
  Mongo incluida en el plan (sin extra) sí puede ser XS.
- Sin cupo (`used >= limit`, o exit 6 `quota.deploy.databases`): no crees.
  Ofrece reutilizar una base existente (`fdt db list --json`, `fdt db link`)
  o que la persona suba de plan en el panel.
- Tamaño: `--size xs|s|m|l` (256 MB y 1 GB de disco, 512 MB y 5 GB, 1 GB y
  10 GB, 1 GB y 20 GB). Antes de crear, `fdt` escribe en stderr una línea:
  «incluido en tu plan», «usa un extra ya pagado (db_s, 1 libre)» o «no hay
  cupo: necesitas un extra S (db_s, precio)». Solo en el último caso no crea
  nada y sale con 6 `quota.deploy.databases` (`details.size`,
  `details.suggested_addon_code` con `--json`). No compres nada: dile a la
  persona el tamaño y el precio de la línea, que el extra se compra en el
  panel (Plan y facturación, solo el owner), que puede subir de plan o elegir
  otro tamaño (`fdt addons list` los muestra con su coste), y para. Sin
  `--size`, la base del plan.

## Environments

Una base está en un solo environment de su proyecto (`production`, `dev`…;
ver "Environments" en `fdt-basics`). Los environments de la organización
comparten red, así que nada impide que un servicio de `dev` use la base de
`production`: conecta cada servicio (`--from-db`) a la base de **su**
environment y, si la persona pide una base para otro environment, crea otra
(`fdt db create tienda-pg-dev -p tienda …`) y muévela.

```sh
fdt db list --environment dev --json                              # las bases de dev (sin -p: el «dev» de cada proyecto)
fdt db create tienda-pg-dev -p tienda --environment dev --wait --if-not-exists --json
fdt env set DATABASE_URL --from-db tienda-pg-dev -s tienda-web-dev --environment dev   # las dos, de dev
fdt db move tienda-pg-dev --to dev --dry-run --json                # pasar una que ya existe
```

- Con `--environment` (o `FDT_ENVIRONMENT`) la base se busca en ese
  environment: si está en otro, exit 5 y no se lee nada. Úsalo con
  `--from-db`, `db url` y `db credentials` para no conectar `dev` a la base
  de `production` por error.
- `db create --environment` necesita el proyecto (`-p` o el de
  `.fdt.toml`; si no, exit 2 pidiendo `--project`). Con `--if-not-exists`, si
  la base ya existía en otro environment, lo avisa (no la mueve).
- Mover (`fdt db move <base> --to <env>`) pide token `admin` y permiso de la
  persona; no toca datos, host ni credenciales. Con `data.enabled: false`
  (`fdt environment list`) no hay otro environment al que moverla: exit 4
  `projects.environments.disabled`.
- Solo se mueven bases ligadas a ese proyecto (si no, 422
  `projects.environments.resource_not_in_project`). No se liga a un segundo
  proyecto ni se desliga del suyo.

## Interna o pública

| | Interna (por defecto) | Pública (`--public`) |
|---|---|---|
| Quién la usa | Servicios de Foundathyon de la misma org (`internal_host`, p. ej. `k3f9x2qa-acme` o `db-<id>`) | Tu máquina, CI, herramientas externas |
| Cuándo | **Siempre para servicios desplegados** | Migraciones o inspección desde fuera |
| Requisito | ninguno | que la base tenga acceso público (`public_host` no vacío en `db show`) |

```sh
fdt env set DATABASE_URL --from-db tienda-pg -s tienda-web            # interna: lo normal
fdt env set DATABASE_URL --from-db tienda-pg --public -s tienda-web   # solo si el servicio debe salir por internet; evítalo
```

Sin acceso público, `--public` falla con exit 1 y "usa la cadena interna".
No hay comando para activar el acceso público: es del panel.

## Usar la base desde la máquina sin ver la clave

- `fdt db connect tienda-pg`: abre `psql`/`mongosh` ya conectado, pero **necesita terminal interactiva**: pídeselo a la persona.
- Migraciones: **tú no las corres contra producción** (no lees la URL). La
  receta es que corran al arrancar el servicio, con la `DATABASE_URL` interna:
  1. Añade las migraciones al repo con la herramienta del proyecto (Prisma,
     Alembic, golang-migrate, Knex…), idempotentes.
  2. Haz que el contenedor las ejecute antes de la app: en el `Dockerfile`,
     `CMD ["sh", "-c", "<migrar> && exec <arrancar la app>"]` (o un entrypoint).
  3. `fdt env set DATABASE_URL --from-db <base> -s <servicio>` **antes** del
     deploy: ese `env set` reinicia la imagen vieja, que aún no migra.
  4. Commit y push (con permiso), `fdt deploy <servicio> --wait`, y confirma en
     `fdt logs <servicio> --since 10m --json` que la migración corrió.
  Si la persona prefiere migrar desde su máquina, la base necesita acceso
  público (`public_host` en `fdt db show`; si está vacío se activa en el panel)
  y ella ejecuta en su terminal `DATABASE_URL=$(fdt db url <base> --reveal --public) <migrar>`.

## Backups

```sh
fdt db backups list tienda-pg --json        # available, policy, limits y backups (más nuevos primero)
fdt db backups create tienda-pg --wait --json                       # uno manual ahora
fdt db backups policy tienda-pg --enable --every 1d --copies 7 --dry-run --json   # programarlos
fdt db backups policy tienda-pg --disable --json                    # apagarlos (los que hay se quedan)
```

- `available: false`: el entorno no tiene almacenamiento de backups; no hay
  backups ni papelera. Dilo y para.
- `kind`: `manual`, `scheduled` o `final` (el que se saca al borrar la base).
  `status`: `pending` → `running` → `succeeded` o `failed` (`error_code`).
- Programar: la primera vez van `--every` (30m, 6h, 1d) **y** `--copies`; luego
  cualquiera de los dos por separado. Al encender, el primer backup sale ya;
  al llegar la copia N+1 se borra la más vieja. Límites del plan en `limits`
  (`min_interval_minutes`, `max_copies`): fuera de ellos, exit 6
  `quota.deploy.db_backup_interval` / `quota.deploy.db_backup_copies`.
- Antes de algo arriesgado (una migración destructiva, `set-credentials`,
  restaurar), ofrece un backup manual: `fdt db backups create <base> --wait`.
- `create` con uno en curso: `deploy.backup_in_progress`; espera, no repitas.
- No hay descarga: los backups no salen de la plataforma, ni para ti ni para
  la persona. No se puede restaurar en otra base.
- Todo menos `list` pide token `admin`.

### Restaurar (destructivo)

```sh
fdt db backups list tienda-pg --json                                         # elige un succeeded
fdt db backups restore tienda-pg <backup> --confirm tienda-pg --dry-run --json
fdt db backups restore tienda-pg <backup> --confirm tienda-pg --wait --json
```

Reemplaza **todos** los datos actuales de la base por los del backup; lo escrito
después se pierde. Antes, di a la persona la fecha del backup (`created_at`) y
que las apps verán la base en `restoring` hasta que termine; pide permiso
explícito para esa base y ese backup, y ofrece antes un backup manual del
estado actual. `<backup>` es el id o un prefijo. Solo se restaura un
`succeeded` (si no, exit 2). Si la restauración falla, la base vuelve a
`ready` con sus datos de antes y `--wait` sale con 1 con el error.

`fdt db backups delete <base> <backup> --confirm <id completo>` borra un backup:
también con permiso explícito. Los `final` de una base en la papelera no se borran.

## Borrar y papelera

`fdt db delete <base> --confirm <nombre exacto>` (también con `--dry-run`). Si
el entorno tiene backups, Core saca un backup final y la base pasa **24 h por
la papelera**; después se purga para siempre. Sin backups (`available: false`),
el borrado es inmediato. Solo con permiso explícito de la persona para esa
base, tras `--dry-run`.

```sh
fdt db trash --json                                   # name, trashed_at, purge_at, restorable
fdt db undelete tienda-pg --wait --json               # vuelve con el mismo host, usuario y contraseña
fdt db undelete tienda-pg --name tienda-pg-2 --wait   # si otra base activa tomó el nombre
```

Recuperarla restaura su backup final: las cadenas de los servicios siguen
valiendo. `deploy.database_restore_name_taken` → repite con `--name`.

## Cambiar usuario o contraseña

```sh
fdt db set-credentials tienda-pg --password-from-env NEW_PG_PASSWORD --confirm tienda-pg --dry-run --json
fdt db set-credentials tienda-pg --password-from-env NEW_PG_PASSWORD --confirm tienda-pg --json
fdt env set DATABASE_URL --from-db tienda-pg -s tienda-web     # las apps no se actualizan solas
```

Corta las sesiones abiertas: las apps fallan hasta que actualices su
`DATABASE_URL` (o `MONGO_URL`). Solo con permiso explícito. También `--user <nuevo>` y
`--password-stdin`. Vale para Postgres y MongoDB. La contraseña nueva la pone
la persona en su variable de entorno o en un archivo; tú no la inventas ni la
ves.

## Lo que `fdt` no hace hoy

Descargar un backup, restaurarlo en otra base, activar el acceso público, el
editor SQL y el explorador Mongo (son del panel; ningún token de CI entra).
Dilo; no lo improvises con `fdt api`.
