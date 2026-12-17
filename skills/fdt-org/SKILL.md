---
name: fdt-org
description: La organización de Foundathyon con `fdt`: plan, consumo y cuotas (`fdt org usage`), miembros, y tokens para agentes y CI (`fdt token`). Actívala cuando la persona pregunte cuánto lleva usado, qué incluye su plan, por qué algo falla con `quota.*` o exit 6, quién está en la organización, o pida un token para GitHub Actions, otro agente o un script.
metadata:
  version: "0.6.0"
  owner: fundathyon
---

# fdt-org: plan, cuotas, miembros y tokens

Reglas base (sesión, `--json`, códigos de salida, seguridad): skill `fdt-basics`.

## Plan y consumo

```sh
fdt org show --json     # nombre, id, my_role (owner|admin|member)
fdt org usage --json    # consumo del periodo frente al plan
```

`fdt org usage --json` trae `plan_name`, `plan_slug`, `period` (`AAAA-MM`) y un
bloque por producto. Cada contador es `{used, limit, over, overage_allowed, limit_key}`;
`limit: -1` significa sin límite.

| Bloque | Contadores |
|---|---|
| `deploy` | `services`, `services_memory_mb`, `databases`, `custom_domains`, `concurrent_deploys` |
| `accounts` | `accounts_apps`, `accounts_users`, `mau`, `api_keys`, `oauth_providers`, `roles`, `webhooks` |
| `platform` | `projects`, `services`, `members`, `api_requests` |
| `crons` | `jobs`, `execution_minutes` (y `crons_paused`) |
| `monitoring` | `monitors` |
| `registry_storage` | `used_bytes`, `limit_bytes` (imágenes del registry) |

`deploy.custom_domains` son los dominios propios: Free 0, Starter 1, Pro 5,
Enterprise sin límite (`-1`). Con `limit: 0` la función no está en el plan.

`deploy.concurrent_deploys` son los deploys en curso a la vez en toda la
organización (Free 2, Starter 5, Pro 20). No es una cuota que falle: lo que
pasa del límite espera en cola y arranca solo (skill `fdt-troubleshoot`, «Un
deploy que se queda en cola»). Si Core lo publica, `fdt org usage` añade
`deploy_limits` con `queued_deploys` (los que esperan) e `image_retention`
(imágenes que se conservan por repositorio; `-1` todas; las desplegadas no se
borran nunca). En la tabla salen como «Deploys simultáneos» e «Imágenes por
repositorio»; con un Core anterior no aparecen.

### Servicios extra (add-ons de pago)

```sh
fdt addons list --json   # cupo del plan, unidades extra, el recurso que ocupa cada una y `sizes`
```

Los extras suman al cupo del plan (servicios y bases). `fdt addons list`
y `fdt org usage` los separan: `deploy_addons.plan` es el cupo del plan solo, y
`services` / `databases` traen las unidades extra (`total`, `used`, `free`,
`unpaid`) por tamaño (`svc_xs|s|m`, `db_xs|s|m|l`). Cada unidad (`adu_…`) tiene
`status` (`active`, o `canceling` con `ends_at`), `usable` (`false` si no está
pagada) y `held_by` (el servicio o base que la ocupa; `null` si está libre).
`covered: false` quiere decir que un cobro falló y los extras ya no suman.
Con un Core anterior a 1.94.0 `fdt addons list` sale con `reported: false`.
Debajo de las unidades, una tabla con cada tamaño (`--size` de
`fdt service create` y `fdt db create`) y lo que costaría crear uno ahora
(`sizes` en `--json`, con `status`: `included`, `prepaid`, `needs_addon`,
`not_sold` o `no_addons`, y `price`). Al crear con `--size`, `fdt` ya escribe
esa misma línea antes de enviar nada: no hace falta mirar `addons list` antes.

`fdt` solo **lee** los extras. Comprar, cancelar, cambiar de tamaño y ver los
precios se hace en el panel (Facturación, solo el owner): no ofrezcas ni
intentes comprarlos con `fdt api`, que no llega a payments. Si un
`quota.deploy.services` o `quota.deploy.databases` trae `suggested_addon_code`
en `error.details.meta` (o `details.suggested_addon_code` si falló un `--size`),
díselo a la persona con el precio de la línea: es el extra que resolvería el
límite.

Las cuotas son de la organización: los servicios y bases de todos los
environments de todos los proyectos (`production`, `dev`…) suman en el mismo
contador. Un servicio más por environment es un servicio más del plan.

Al responder "¿cuánto llevo?" resume solo lo que la persona usa (lo que tiene
`used > 0` o está cerca del límite), con `used / limit`, y di el plan y el periodo.

## Cuando algo falla por cuota (exit 6, `error.scope` = `quota.*`)

1. `fdt org usage --json` y busca el contador con `used >= limit`.
2. Explica cuál es, en números, y qué lo consume (`fdt status --json`,
   `fdt db list --json`; las apps de Accounts se ven en el panel).
3. Para ahí. Las salidas son de la persona: comprar un extra o subir de plan
   en el panel de Foundathyon (solo el owner), o liberar algo que ya no use.
   **Nunca** borres, pauses ni reduzcas memoria de nada para hacer sitio sin
   que lo pida con el nombre exacto del recurso.

Errores habituales:

| `error.scope` | Qué pasa |
|---|---|
| `quota.deploy.services`, `quota.deploy.databases` | Deploy lleno: servicios o bases |
| `quota.deploy.memory` | La memoria total de los servicios superaría el plan |
| `quota.deploy.service_memory` | La memoria pedida para un servicio supera el máximo por servicio |
| `quota.custom_domains_exceeded` | Dominios propios: el plan no los incluye (`limit` 0, Free) o ya están todos usados (skill `fdt-domains`) |
| `quota.deploy.db_backup_interval`, `quota.deploy.db_backup_copies` | Backups programados más seguidos o con más copias de lo que deja el plan (`fdt db backups policy <base>` muestra los límites) |
| `quota.users_exceeded` | La app de Accounts llegó al máximo de usuarios del plan |
| `quota.api_keys_exceeded`, `quota.roles_exceeded`, `quota.webhooks_exceeded`, `quota.oauth_providers_exceeded` | Accounts: ese contador del plan está lleno |
| `quota.tenant_read_only` | La organización quedó en solo lectura (pago o límite superado): solo se puede leer |
| `quota.feature_not_in_plan` | La función (p. ej. Embedded Auth, geo_access) es de un plan superior |

El error de fdt trae los números en `error.details.meta` (`limit_key`, `limit`, `used`).

## Miembros

```sh
fdt org members --json   # email, name, role (owner|admin|member), user_id
```

Invitar, cambiar el rol o quitar a alguien **no** está en `fdt`: se hace en el
panel (Organización → Miembros). Dilo así; no lo intentes con `fdt api`.

## Tokens para agentes y CI

Un token `fdt_…` con alcance sirve para GitHub Actions, otro agente o un
script. Lo crea la persona, porque el valor se muestra una sola vez:

```sh
fdt token create ci-tienda --level deploy -p tienda --expires-in-days 30 --output .fdt-token
fdt token list --json         # tus tokens, sin secreto
fdt token revoke ci-tienda    # revocar uno (una sesión exige --confirm)
```

- Nivel: el mínimo que funcione. `read` para mirar, `deploy` para desplegar y
  cambiar variables (lo normal en CI), `admin` solo si hay que crear o borrar
  recursos o leer credenciales de Accounts.
- Alcance: `-p <proyecto>` (se repite) para que no vea el resto de la organización.
  Vale en todos los environments de ese proyecto: no hay token limitado a un
  environment (si la persona pide uno solo para `dev`, dile que hoy no
  existe).
- Environments: un token `deploy` despliega y cambia variables en cualquier
  environment de su proyecto, pero no crea, renombra ni borra environments ni
  mueve recursos entre ellos (403 `cli.token_level`): eso pide `admin`.
- Caducidad corta (`--expires-in-days`, 1 a 365).
- Escríbelo con `--output <archivo>` (permisos 0600), nunca con `--reveal` en
  tu propio contexto. En GitHub, la persona lo guarda como secreto
  (`FDT_TOKEN`) y el workflow hace `echo "$FDT_TOKEN" | fdt login --with-token`
  o simplemente exporta `FDT_TOKEN`.
- **Nunca** pidas que te peguen un token en el chat.
