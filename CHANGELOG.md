# Changelog

Cambios de `fdt` por versión. Las notas de cada release en GitHub se generan
al publicar el tag; aquí queda lo que cambia para quien usa el CLI.

## [Unreleased]

- Skills al día con los environments por proyecto (organización → proyecto → environment → recursos): `fdt-basics` (0.8.0) explica el modelo, `enabled: false` y las rutas de environments por `fdt api` (listar, crear, renombrar, cambiar el de por defecto, mover recursos, borrar) con sus errores; `fdt-deploy` (0.8.0), varios servicios por app (otro environment u otra rama, `auto_deploy` por servicio) con `POST …/apps/{app}/deploy/services`; `fdt-databases` (0.5.0), el environment de una base y cómo moverla; `fdt-org` (0.3.0), cuotas y tokens en todos los environments; `fdt-troubleshoot` (0.7.0), los scopes nuevos y un push que no despliega un servicio; `foundathyon` (0.3.0), el mapa. `fdt` aún no tiene `--environment`. `fdt db rename` ante `deploy.database_name_taken` pide elegir otro nombre en vez de sugerir `--if-not-exists`, y `fdt service create` ya no dice que una app tiene un solo servicio ([#30](https://github.com/fundathyon/fdt-cli/pull/30)).

## [0.2.2] - 2026-12-12

- `fdt db unlink` queda obsoleto y oculto de la ayuda y del árbol de comandos: una base pertenece a su proyecto y Core responde 409 `deploy.database_unlink_forbidden` al quitársela (el subcomando sigue ahí para bases antiguas en varios proyectos). Pistas nuevas para `deploy.database_unlink_forbidden` (muévela de environment o bórrala con `fdt db delete`), `deploy.database_in_another_project` y `deploy.database_name_invalid`. `fdt db link` dice que solo vale para bases sin proyecto. `fdt-databases` (0.4.1) lo explica ([#28](https://github.com/fundathyon/fdt-cli/pull/28)).
- Comando nuevo `fdt db rename <base> <nombre-nuevo>` (`--dry-run`): cambia solo el nombre de la base, sin tocar host, usuario ni credenciales. Necesita el `PATCH /deploy/databases/:id` de Core ([#28](https://github.com/fundathyon/fdt-cli/pull/28)).

## [0.2.1] - 2026-12-11

- `fdt service delete` ya no manda quitar el workflow ni el secreto del repo cuando la app tiene otros servicios: los siguen usando (Core reescribe el workflow sin el servicio borrado). `github_leftovers.remove` sale vacío y trae `shared_with` (cuántos servicios más tiene la app); si GitHub rechaza el commit del workflow (`data.workflow.status` `failed`), avisa. Con el último servicio de la app, todo igual que antes. Necesita el borrado de Core 1.80.0 para que el workflow se reescriba ([fundathyon/core#202](https://github.com/fundathyon/core/pull/202)); contra un Core anterior solo cambia el aviso. `fdt-deploy` (0.7.2) lo explica ([#26](https://github.com/fundathyon/fdt-cli/pull/26)).

## [0.2.0] - 2026-12-10

- Comandos nuevos para lo que Core ya tenía y `fdt` no: `fdt domains list|show|add|routes set|verify|remove` (dominios propios con rutas por path: registros DNS que hay que crear, estado y `last_error` explicados, cupo del plan comprobado antes de enviar con exit 6 `quota.custom_domains_exceeded`, `verify --wait` hasta `active` o con los registros que faltan), `fdt db backups list|create|restore|delete|policy`, `fdt db trash`, `fdt db undelete` y `fdt db create --backups-every --backup-copies`. Las acciones destructivas piden `--confirm` (el dominio, el nombre de la base al restaurar, el id del backup al borrarlo). `db set-credentials` ya no dice que solo sirve para Postgres. Pistas nuevas para `deploy.domain_taken`, `deploy.verify_too_soon` y los errores de backups. El análisis está en `docs/analysis-2026-12.md`. Necesita las rutas nuevas del gateway público ([fundathyon/gateway#10](https://github.com/fundathyon/gateway/pull/10)); sin ellas responden el 404 del gateway. Skill nueva `fdt-domains` (0.1.0); `fdt-databases` (0.4.0) con MongoDB, backups y papelera; `foundathyon` (0.2.0), `fdt-basics` (0.7.0), `fdt-troubleshoot` (0.6.0) y `fdt-org` (0.2.0) los enrutan y explican sus errores ([#24](https://github.com/fundathyon/fdt-cli/pull/24)).

## [0.1.7] - 2026-11-27

- `fdt-deploy` (0.7.1): el modo `dockerize` ya no ejecuta Docker. Antes, si Docker estaba disponible, el agente corría `docker build` y `docker run` para probar el Dockerfile, y podía intentar arrancar Docker. El build real corre en GitHub Actions; si la persona quiere probar en local, el agente le da el comando ([#21](https://github.com/fundathyon/fdt-cli/pull/21)).

## [0.1.6] - 2026-11-26

- `fdt-deploy` (0.7.0) tiene modo `dockerize` (`/fdt-deploy dockerize`): el agente solo lee el repo y dice dónde está o dónde va el Dockerfile, el build context, el puerto, el host, la ruta de salud, el comando de arranque y las variables; revisa el Dockerfile regla por regla, propone los flags de `fdt service create` y solo escribe el Dockerfile y el `.dockerignore` si la persona dice que sí ([#18](https://github.com/fundathyon/fdt-cli/pull/18)).

## [0.1.5] - 2026-11-25

- Skills nuevas `foundathyon` (punto de entrada y app desde cero) y `fdt-org` (plan, cuotas, miembros y tokens); `fdt-basics` y `fdt-deploy` (0.6.1), `fdt-databases` (0.3.1) y `fdt-troubleshoot` (0.5.1) remiten a ellas y recogen lo que encontraron agentes de prueba: receta de migraciones al arrancar el servicio, variables antes del primer build (`--workflow-mode manual`), repo en GitHub como requisito, detectar el puerto y las variables, `fdt status` como primer paso y cuándo vale `fdt api`. `accounts-integration` a 0.33.1: en la plataforma la app se crea en el panel y la secret key la guarda la persona (`fdt` no opera Accounts) ([fundathyon/accounts#215](https://github.com/fundathyon/accounts/pull/215)) ([#15](https://github.com/fundathyon/fdt-cli/pull/15)).
- Si macOS tiene pendiente el aviso de acceso al llavero (pasa tras instalar o actualizar fdt), fdt ya no se queda colgado sin decir nada: a los 3 s avisa por stderr de que hay que aceptarlo o usar `FDT_TOKEN`, y a los 60 s sale con 3 ([#15](https://github.com/fundathyon/fdt-cli/pull/15)).
- `evals/agent-prompts.md`: cómo probar las skills con un agente y los cuatro prompts de `setup.sh` ([#15](https://github.com/fundathyon/fdt-cli/pull/15)).

## [0.1.4] - 2026-11-25

- `setup.sh`: instala el CLI, inicia sesión y deja todas las skills en tu usuario en un solo comando (`curl -fsSL …/releases/latest/download/setup.sh | sh`); al terminar da la bienvenida y sugiere prompts para empezar con tu agente (desplegar, crear una base de datos, una app con Foundathyon Accounts, revisar deploys); se publica con cada release ([#12](https://github.com/fundathyon/fdt-cli/pull/12)).
- `skills add|update` ya no se cortan a la mitad si chocan con una skill que no instaló fdt: revisan antes de escribir, saltan la carpeta con el mismo nombre o la skill que declara el mismo `name:`, avisan dónde está e instalan el resto (`skipped` en `--json`) ([#12](https://github.com/fundathyon/fdt-cli/pull/12)).
- Nueva skill `accounts-integration` (0.33.0, de `fundathyon/accounts`): el agente sabe integrar signup, signin, tokens, OAuth, magic link, MFA, webhooks y RBAC de Foundathyon Accounts; `scripts/sync-accounts-skill.sh` la actualiza desde un checkout de accounts ([#12](https://github.com/fundathyon/fdt-cli/pull/12)).

## [0.1.3] - 2026-11-24

- `deploy --rebuild --wait` ya no espera hasta el `--timeout` cuando el build produce la misma imagen que corre: lo detecta con el run y la imagen de `…/diagnostics` y termina con 0 y `unchanged: true`; si el build falla, sale con 7 con la URL del run, y el timeout dice qué vio del build ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `deploy|redeploy|rollback|service resume --wait` con exit 7: el error trae los comandos exactos para ver por qué (`fdt deploys <svc> <id>`, `fdt logs <svc> --since <inicio>`) en `error.details.commands` ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `redeploy` dice qué imagen va a redesplegar y avisa si hay una más nueva (tras un rollback) y cómo volver a ella (`fdt deploy`); la ayuda y las skills explican redeploy frente a deploy ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `rollback --to` rechaza un deployment que no terminó bien (failed, cancelled o en curso) con exit 2 ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `service delete` (también `--dry-run`) avisa de que en el repo de GitHub quedan `.github/workflows/foundathyon.yml` y el secreto `FOUNDATHYON_REGISTRY_TOKEN`, con los comandos para quitarlos (`github_leftovers`) ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `env set|unset|import --wait` espera al reinicio `env_change`; `env set|unset` aceptan el slug del servicio primero cuando no puede ser una variable ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- `status`, `service list|show` y `logs` avisan de un servicio pausado (su URL responde 502); los errores de uso dicen qué valor falló y `--since` explica los formatos aceptados ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
- Skills `fdt-basics`, `fdt-deploy` y `fdt-troubleshoot` a 0.5.0 ([#9](https://github.com/fundathyon/fdt-cli/pull/9)).
