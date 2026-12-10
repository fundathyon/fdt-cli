# Análisis de brechas de `fdt` frente a Core (diciembre de 2026)

Fecha: 2026-12-10. Compara `fdt` 0.1.7 con lo que Core (`fundathyon/core`,
`develop` en 1.75.1) expone para Deploy, y con lo que el gateway público
(`api.foundathyon.com`, `deploy/krakend.production-v2.json` de
`fundathyon/gateway`) deja pasar. Las rutas son relativas a
`/core/api/v1/organizations/{id}`.

## Cómo se comprobó

- Rutas y contratos: `internal/api/v1/deploy/setup.go`, `domains.go`,
  `backups.go` y los casos de uso de Core; `openspec/changes/custom-domains/design.md`.
- Permisos de los tokens `fdt_`: `internal/api/middlewares/cli_token.go`.
- Gateway: petición sin token a cada ruta. `401` con el cuerpo de Core = la
  ruta está publicada; `404 page not found` (texto plano) = el gateway no la
  expone.
- Cómo las usa el panel: `admin/src/lib/deploy-domains*.ts`,
  `deploy-db-backups.ts`, `deploy-limits.ts` (el panel llama a Core por
  `dokploy-network`, no por el gateway).

## Resumen

| Área | Core | Gateway hoy | `fdt` 0.1.7 | Este cambio |
|---|---|---|---|---|
| Dominios propios: listar, alta con rutas, detalle con DNS, rutas, comprobar, borrar | sí (1.75.0) | **404** las 6 rutas | no | `fdt domains …` + rutas en el gateway |
| MongoDB: crear | sí | sí | `db create --engine mongo` | sin cambios |
| MongoDB: cadena sin pasar por el agente | sí | sí | `env set --from-db` (genérico) | sin cambios; la skill nombra `MONGO_URL` |
| MongoDB: cambiar usuario/contraseña | sí (1.68.0) | sí | `db set-credentials` (la ayuda decía «solo Postgres») | ayuda y skill corregidas |
| Backups: listar, manual, restaurar, borrar | sí (1.67.0) | **404** | no | `fdt db backups list\|create\|restore\|delete` + gateway |
| Backups: programación (política) | sí | **404** | no | `fdt db backups policy` + gateway |
| Backups al crear la base | sí (1.69.0) | sí (`POST …/databases`) | no | `db create --backups-every --backup-copies` |
| Backups: descargar | **no existe** | — | — | fuera de alcance (falta en Core) |
| Papelera de bases y recuperar | sí (1.67.0) | **404** | no | `fdt db trash`, `fdt db undelete` + gateway |
| Pausar / reanudar | sí | sí | `service pause\|resume` (0.1.3) | sin cambios |
| Rollback a una imagen | sí | sí | `rollback --tag\|--digest\|--to` | sin cambios |
| Logs de ejecución y del build | sí | sí | `logs`, `deploys --job` | sin cambios |
| Imágenes del registry (listar tags) | sí (`/registry/repository`) | 404 a propósito | no | fuera de alcance (política del gateway) |
| Límites de Deploy | `GET /deploy/limits` (1.72.0) | **404** | no lo necesita | no se expone (ver abajo) |
| Uso con `custom_domains` | sí (`/usage`, 1.75.0) | sí | `org usage` lo muestra (genérico) | sin cambios; la skill lo explica |
| Editor SQL / explorador Mongo | sí | 404 | no | fuera de alcance: Core los cierra a todo token scoped |

## Detalle por área

### Dominios propios

Core 1.75.0: `GET`/`POST /deploy/domains`, `GET`/`DELETE /deploy/domains/{domainId}`,
`PUT /deploy/domains/{domainId}/routes`, `POST /deploy/domains/{domainId}/verify`.
La vista (`CustomDomainView`) trae `status` (`pending_dns`, `issuing`,
`active`, `dns_disconnected`, `failed`), `last_error` (`dns_timeout`,
`caa_blocks_letsencrypt`, `certificate_not_issued`,
`certificate_renewal_failed`, `dns_disconnected_too_long`,
`deployer_unavailable`, `no_routes`), `dns_records[]` (tráfico CNAME, o ALIAS
en la raíz, y propiedad TXT `_foundathyon.<host>`, cada uno con `ok`) y
`routes[]`. La lista trae `{domains, limit, used}`.

Errores: `400 deploy.invalid_hostname|invalid_path_prefix|duplicate_path_prefix|routes_required|too_many_routes|route_service_not_found`,
`403 quota.custom_domains_exceeded` (Free 0, Starter 1, Pro 5, Enterprise sin límite),
`404 deploy.domain_not_found`, `409 deploy.domain_taken`, `429 deploy.verify_too_soon`
(una comprobación cada 10 s), `503 deploy.deployer_unavailable`.

Tokens `fdt_`: leer vale con `read`; crear, cambiar rutas, comprobar y borrar
son mutaciones que no están en la lista de `deploy`, así que piden `admin`.
Las rutas cuelgan de la organización, no de un servicio: un token limitado a
proyectos recibe `403 cli.token_scope` (también al listar).

Gateway: las seis rutas responden `404 page not found`.

### Bases MongoDB

Ya estaba: `db create --engine mongo` (comprobado contra `engines`),
`env set <VAR> --from-db <base>` (toma `internal_connection_string`, sea cual
sea el motor) y `db connect`, que abre `mongosh`. Desde Core 1.68.0,
`PATCH …/credentials` también cambia usuario y contraseña de una Mongo
dedicada: la ayuda de `db set-credentials` y la skill decían «No en Mongo».

### Backups y papelera

Core 1.67.0 y 1.69.0, bajo `/deploy/databases/{dbId}`: `GET /backups`
(`{available, policy, limits, backups[]}`), `PUT /backups/policy`
(`{enabled, interval_minutes, max_copies}`; `enabled` obligatorio),
`POST /backups` (manual, 202, `pending` → `running` → `succeeded|failed`),
`POST /backups/{backupId}/restore` (la base pasa a `restoring`; si falla
vuelve a `ready` con el error y los datos intactos), `DELETE /backups/{backupId}`,
`POST /undelete` (`{name}` opcional) y `GET /organizations/{id}/trash`.
`POST /deploy/databases` acepta `backups`. Errores: `503 deploy.backups_unavailable`,
`409 deploy.backup_in_progress|database_not_ready|backup_not_restorable|backup_required|database_not_trashed|database_restore_name_taken`,
`422 deploy.backup_policy_invalid`, `403 quota.deploy.db_backup_interval|db_backup_copies`.

No hay descarga: el material de un backup (llave privada y URL firmada) solo
sale por la ruta interna del deployer (`/internal/deploy/backups/{id}/material`).

Tokens: listar con `read`; el resto pide `admin`. Con `project_ids`, Core
resuelve los proyectos de la base, así que un token de proyecto vale para sus
bases, pero no para `trash` (ruta de organización).

Gateway: las siete rutas responden `404`.

### Desde 0.1.7, además

- `pause`/`resume`, `rollback`, logs y `deploys --job` ya estaban en 0.1.3–0.1.7.
- `GET /deploy/limits` (1.72.0) es para el panel: `fdt` no lo usa (la lista
  de dominios trae `limit` y `used`, y `org usage` el resto), así que no se
  expone en el gateway.
- El registry (`/registry/repository`, tags e imágenes) es del panel y el
  gateway lo deja fuera a propósito (README del gateway). `fdt rollback --to
  <deployment>` cubre volver a una imagen sin listar el registry.
- El editor SQL y el explorador Mongo están en `scopedForbiddenRoutes` de Core:
  ningún token de CI consulta datos; no se tocan.

## Qué hace falta fuera de `fdt`

- **Gateway** (`fundathyon/gateway`): 13 endpoints nuevos, uno por método y
  ruta (6 de dominios, 5 de backups, `undelete` y `trash`). Hasta que se pegue
  el archivo en Dokploy, los comandos nuevos responden con el 404 del gateway,
  que `fdt` ya explica («la ruta no existe o el gateway no la expone»).
- **Core**: nada para lo que se implementa. Queda sin hacer, por no existir en
  Core: descargar un backup y restaurar sobre otra base (hoy solo sobre la
  misma).
