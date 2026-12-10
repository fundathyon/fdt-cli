---
name: fdt-domains
description: Sirve servicios de Foundathyon Deploy en un dominio propio (acme.com, app.acme.com) con `fdt domains`: rutas por path hacia uno o varios servicios, los registros DNS exactos que la persona crea en su proveedor, estados, `last_error`, comprobar y quitar. Actívala cuando la persona pida "pon mi dominio", "conecta app.midominio.com", "usa mi dominio en vez del de Foundathyon", HTTPS en su dominio, repartir /api a otro servicio, o pregunte por qué su dominio no carga, sigue en pending_dns o falló.
metadata:
  version: "0.1.0"
  owner: fundathyon
---

# fdt-domains: dominios propios

Lee antes `fdt-basics` (sesión, `--json`, códigos de salida, permisos).

Un dominio propio sirve uno o varios servicios de la organización con HTTPS
automático. La URL `*.foundathyon.dev` del servicio sigue funcionando.

## Lo que hay que saber antes

- **Cupo del plan**: Free 0, Starter 1, Pro 5, Enterprise sin límite.
  `fdt domains list --json` trae `limit` y `used` (`-1` sin límite, `0` la
  función no está en el plan). Sin cupo, `domains add` sale con 6
  `quota.custom_domains_exceeded` sin enviar nada: díselo y para (subir de
  plan es de la persona, en el panel).
- **Token**: leer vale con cualquier nivel; `add`, `routes set`, `verify` y
  `remove` piden `admin`. Un token limitado a proyectos no ve dominios (exit 4
  `cli.token_scope`): son de la organización.
- **La persona crea los registros DNS** en su proveedor (Namecheap, GoDaddy,
  Route 53, Cloudflare…). Tú le das la tabla exacta; no le pidas acceso a su
  proveedor ni sus credenciales. **No necesita Cloudflare.**
- Nunca hay una IP: el tráfico va por nombre (CNAME o ALIAS) a un destino propio
  de cada dominio.

## Flujo

```sh
fdt domains list --json                                     # cupo y dominios que ya hay
fdt service list --json                                     # slugs de los servicios
fdt domains add app.acme.com -s web --dry-run --json        # todo el dominio a un servicio
fdt domains add acme.com --route /=web --route /api=api --strip-prefix /api --dry-run --json
fdt domains add acme.com --route /=web --route /api=api --strip-prefix /api --json
fdt domains show acme.com --json                            # registros y estado
fdt domains verify acme.com --wait --timeout 10m --json     # «Comprobar ahora» y seguirlo
```

- Dominio: el nombre completo, sin `https://`, rutas ni comodines. Un subdominio
  (`app.acme.com`) o la raíz (`acme.com`). `www.acme.com` es otro dominio aparte.
- Rutas: de 1 a 10, `PREFIJO=SERVICIO`. Gana el prefijo más largo; `/` recibe
  todo lo demás. Prefijo: `/` o `/api`, `/v1/users` (letras, números, `. _ ~ -`,
  sin `/` final). `--strip-prefix /api`: el servicio recibe `/users` en vez de
  `/api/users`. Sin `--route`, `-s <servicio>` (o el de `.fdt.toml`) lo recibe todo.
- `--if-not-exists`: si el dominio ya es de esta organización, lo devuelve.
- Antes del `add` real, di a la persona el dominio y qué servicio responde en
  cada ruta: es lo que va a ver el público.

## Los registros DNS

`fdt domains show <dominio> --json` → `dns_records[]`, siempre dos:

| `purpose` | Subdominio `app.acme.com` | Raíz `acme.com` |
|---|---|---|
| `traffic` | `CNAME` `app` → `<target>` | `ALIAS` (o `ANAME`, o CNAME flattening) `@` → `<target>` |
| `ownership` | `TXT` `_foundathyon.app` = `fd-verify=…` | `TXT` `_foundathyon` = `fd-verify=…` |

Entrégalos así, uno por fila: tipo, **`host_label`** (lo que va en la columna
«Nombre» de casi todos los proveedores; `@` es la raíz), `name` (el nombre
completo, por si el proveedor lo pide entero) y `value` tal cual. Cada registro
trae `ok`: di cuáles ya están y cuáles faltan. El `fd-verify=…` no es un
secreto, pero es de ese dominio: cópialo exacto.

Avisa siempre de estas dos cosas:

- **Cloudflare**: si el DNS de la persona está en Cloudflare, los dos
  registros van con la **nube en gris (solo DNS)**. Con proxy (nube naranja)
  no se puede emitir el certificado.
- **Raíz sin ALIAS**: si su proveedor no admite ALIAS/ANAME para la raíz, que use
  `www.acme.com` con CNAME (otro `fdt domains add`) y redirija la raíz a `www`
  desde su registrador, o que mueva su DNS a Cloudflare (gratis) con la nube en gris.

Quita también cualquier otro registro `A`/`AAAA`/`CNAME` del mismo nombre que
apunte a otro sitio: si quedan, el certificado no sale.

## Estados

| `status` | Qué pasa | Qué hacer |
|---|---|---|
| `pending_dns` | faltan registros o aún no se propagan. Core comprueba cada minuto la primera hora y luego cada 15 min, hasta 72 h | dar la tabla; tras crearlos, `fdt domains verify <dominio> --wait` |
| `issuing` | el DNS está bien; se prepara HTTPS (minutos; a los 30 se da por fallido) | esperar con `verify --wait` |
| `active` | en línea con HTTPS; el DNS se revisa cada 6 h | entregar `https://<dominio>` |
| `dns_disconnected` | el DNS dejó de apuntar a Foundathyon; a los 7 días se da de baja | volver a poner los registros |
| `failed` | se dejó de intentar: mira `last_error` | corregir y `fdt domains verify <dominio>` (vuelve a empezar) |

`verify --wait`: exit 0 en `active`; exit 1 si queda `failed` (con
`error.details.last_error`); exit 8 al acabar `--timeout`, con
`error.details.missing_records`. Un 8 no es un fallo: el DNS puede tardar horas
y Core sigue comprobando solo. No repitas `verify` en bucle (Core admite una
cada 10 s: `deploy.verify_too_soon`); di a la persona qué falta y que vuelva a
mirar más tarde (`fdt domains show <dominio>`).

## `last_error`

| Código | Qué hacer |
|---|---|
| `dns_timeout` | pasaron 72 h sin los registros correctos: revisarlos y `verify` |
| `caa_blocks_letsencrypt` | un registro CAA del dominio (o de su raíz) no permite a Let's Encrypt emitir certificados: añadir un CAA `0 issue "letsencrypt.org"` o quitar el que lo bloquea, y `verify` |
| `certificate_not_issued` | no salió HTTPS en 30 min: el DNS debe apuntar solo a Foundathyon (sin proxy de Cloudflare ni otros A/AAAA); luego `verify` |
| `certificate_renewal_failed` | no se pudo renovar HTTPS (sigue sirviendo): revisar DNS y CAA, `verify` |
| `dns_disconnected_too_long` | 7 días sin DNS: volver a poner los registros, `verify` |
| `deployer_unavailable` | la plataforma no pudo publicar la ruta; se reintenta sola. Si sigue, soporte |
| `no_routes` | se borró el servicio al que apuntaba: `fdt domains routes set <dominio> --route /=<servicio>` |

No hables del emisor del certificado ni de su fecha de caducidad: la
plataforma lo renueva sola. La única excepción es `caa_blocks_letsencrypt`, que
exige nombrar `letsencrypt.org` en el registro CAA.

## Cambiar rutas o quitar

```sh
fdt domains routes set acme.com --route /=web --route /api=api-v2 --strip-prefix /api --dry-run --json
fdt domains remove acme.com --confirm acme.com --dry-run --json
```

- `routes set` **reemplaza todas** las rutas: incluye las que deben quedarse.
  Con el dominio activo cambia el tráfico al momento; di qué cambia antes.
- `remove` deja de servir el dominio y libera el nombre. Exige `--confirm
  <dominio>` y permiso explícito de la persona para ese dominio. Los registros del
  proveedor no se borran: díselo.

## Errores

| `error.scope` | Qué hacer |
|---|---|
| `quota.custom_domains_exceeded` (exit 6) | informa `used`/`limit` (`error.details.meta`) y para |
| `deploy.domain_taken` (exit 1) | el dominio ya está en Foundathyon, en otra organización: si es de la persona, que lo quite allí primero. Si es de esta, `--if-not-exists` lo devuelve |
| `deploy.invalid_hostname` | nombre completo, sin comodines, IPs ni dominios de Foundathyon |
| `deploy.invalid_path_prefix`, `deploy.duplicate_path_prefix`, `deploy.routes_required`, `deploy.too_many_routes` | corrige las `--route` |
| `deploy.route_service_not_found` | `fdt service list --json` y usa un slug que exista |
| `deploy.verify_too_soon` | espera 10 s; o `fdt domains show` |
| `deploy.deployer_unavailable` (503) | no se guardó nada: reintenta en unos minutos, una vez |
| 404 sin scope, "el gateway no la expone" | este entorno aún no publica las rutas de dominios: dilo y que la persona use el panel (Deploy → Dominios) |

## Informe

Entrega: dominio, rutas (`/ → web · /api → api`), estado, y si falta algo, la
tabla de registros pendientes con los dos avisos (nube gris, raíz sin ALIAS).
Cuando quede `active`, la URL `https://<dominio>`.
