<p align="center">
  <picture>
    <img src="assets/icon.svg" width="128" height="128" alt="icono de wheelsdown: tren de aterrizaje desplegado sobre una pista donde convergen dos líneas de ramas de Git">
  </picture>
</p>

<h1 align="center">wheelsdown</h1>

<p align="center"><strong>Una cola de aterrizaje para Git, local y sin cuentas.</strong><br>
Agentes y personas trabajan en worktrees paralelos; wheelsdown aterriza sus ramas en <code>main</code> de una en una, con las comprobaciones ejecutadas sobre el resultado exacto.</p>

<p align="center">Licencia MIT · Rust · Solo Linux en v0.1</p>

```sh
wheelsdown land my-feature
```

[English](README.md) · **Español** · [中文](README.zh-CN.md)

> Traducción de [README.md](README.md). Si no coinciden, manda la versión en inglés.

## Por qué

Varios agentes (o personas) en paralelo terminan una rama cada uno y quieren verla en `main` ya. Sin una barrera:

- **`main` roto.** Cada rama pasó sus propias comprobaciones; nadie comprobó el resultado de la fusión.
- **Carreras de push.** Dos sesiones hacen fetch, merge y push a la vez; se rechaza un push, o un reintento aterriza algo que nunca se comprobó.
- **Worktrees abandonados.** Los worktrees terminados se acumulan, y limpiarlos a mano arriesga borrar trabajo sin entregar.

wheelsdown pone los aterrizajes en serie en tu máquina, sin servidor, sin función de forja y sin cuenta. Se extrajo del lander de un entorno de agentes privado, que lleva semanas aterrizando trabajo a diario.

## Cómo funciona

```
 wheelsdown land <branch>
        |
        v
  queue (FIFO)        the branch is pinned to a full commit id at admission
        |
        v
  scratch merge       remote target tip + your commit, in a private worktree
        |
        v
  checks              the commands from wheelsdown.toml on the target,
        |             run on that exact candidate
        v
  fast-forward        local target moves only if checks passed and it is
        |             still where the merge started
        v
  push                explicit commit id, never forced
        |
        v
  proof               ask the remote that the commit really arrived
        |
        v
  cleanup             retire worktree + local branch + remote branch,
                      only when provably safe
```

Cada paso queda registrado en un ticket. Tras una caída, el siguiente `land`, `wait`, `resume` o `cleanup` observa lo que contiene Git y continúa (`status` no hace avanzar los tickets, pero puede crear o reforzar los permisos del directorio de estado privado). Detalles: [docs/how-it-works.md](docs/how-it-works.md) (en inglés).

## Instalación

### Binario de release (recomendado)

Linux, x86_64 o aarch64. Descarga la release fijada, verifica su SHA-256 (el checksum viene de la misma release, así que detecta una descarga corrupta, no una release manipulada) e instala en `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Heeervas/wheelsdown/v0.1.4/install.sh | sh
```

Si prefieres leerlo antes, descarga e inspecciona `install.sh` y luego ejecuta `sh install.sh`.

- `WHEELSDOWN_VERSION=0.1.4` elige una release; `WHEELSDOWN_INSTALL_DIR` cambia el directorio de destino.
- `--wt-land` crea además el enlace `wt-land` que usa Worktrunk (más abajo).
- Rechaza un checksum que no coincide o una plataforma no soportada. Cada [release](https://github.com/Heeervas/wheelsdown/releases) incluye `wheelsdown-<target>.tar.gz` y un `.sha256`. Desde v0.1.1 cada archivo tiene además una attestation de procedencia de build de GitHub; verifica uno descargado con `gh attestation verify wheelsdown-<target>.tar.gz -R Heeervas/wheelsdown` (el instalador solo comprueba el checksum).

### Desde el código fuente

```sh
cargo install --locked --git https://github.com/Heeervas/wheelsdown --tag v0.1.4
```

### Complemento recomendado: Worktrunk, fijado en v0.83.0

[Worktrunk](https://github.com/max-sixty/worktrunk) (`wt`) crea, cambia y lista worktrees. wheelsdown no lo necesita ni lo instala, pero es la forma recomendada de gestionar los worktrees que wheelsdown aterriza.

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/max-sixty/worktrunk/releases/download/v0.83.0/worktrunk-installer.sh | sh
# or
cargo install --locked --version '=0.83.0' worktrunk
```

Por qué está fijado: Worktrunk es pre-1.0 y documenta cambios incompatibles en su CLI y su configuración. Su soporte de subcomandos personalizados, que usa `wt land`, es experimental. La integración de wheelsdown se escribió contra v0.83.0.

Con un enlace `wt-land` junto al binario (`install.sh --wt-land`, o `ln -s wheelsdown ~/.local/bin/wt-land`), `wt land` ejecuta `wheelsdown land`. Un binario invocado como `wt-land` se comporta exactamente igual que `wheelsdown land`.

## Inicio rápido

En el repositorio que quieres proteger:

```sh
wheelsdown init            # writes a commented wheelsdown.toml (suggests npm / cargo / make)
$EDITOR wheelsdown.toml    # set the real check command(s)
git add wheelsdown.toml
git commit -m "Add wheelsdown config"
```

Las comprobaciones se leen de `wheelsdown.toml` tal como está confirmado en la rama destino. Haz el commit directamente en `main`, o aterriza esa primera configuración desde una rama con `wheelsdown land <branch> --bootstrap` (confía una vez en el archivo del propio candidato).

Después trabaja en un worktree y aterriza desde el principal. Con [Worktrunk](#complemento-recomendado-worktrunk-fijado-en-v0830) y su integración con la shell (`wt config shell install`):

```sh
wt switch --create feature       # new branch and worktree, and cd into it
# ... work, commit ...
wt switch ^                      # back to the main worktree
wt land feature                  # same as `wheelsdown land feature`
```

Con Git a secas:

```sh
git worktree add ../feature -b feature
cd ../feature
# ... work, commit ...
cd -                             # back to the main worktree
wheelsdown land feature
```

Si todo va bien, la rama destino tiene tu trabajo, el remoto también si hay uno configurado, y el worktree y las ramas se eliminan cuando la limpieza lo considera seguro. Aterriza desde fuera del worktree: una shell que siga dentro (por ejemplo, `wheelsdown land` sin rama) cuenta como uso, así que el aterrizaje se completa pero el worktree y la rama se conservan. Ejecuta `wheelsdown cleanup <id>` cuando hayas salido, o pasa `--keep` para seguir trabajando en él.

Para obtener pruebas sin aterrizar nada (ejecuta las comprobaciones, o reutiliza un resultado correcto equivalente):

```sh
wheelsdown land feature --check
```

Un `land` posterior de la misma rama, commit y nota, con la rama destino, el remoto y las entradas sin cambios, puede reutilizar ese resultado correcto. La reutilización nunca está garantizada: un resultado que solo pasó tras un reintento, un recibo ausente o entradas cambiadas o no observables vuelven a ejecutar las comprobaciones ([detalles](docs/how-it-works.md#receipts-keying-and-reuse)).

## Uso desde un entorno de agentes

Cualquier agente que pueda ejecutar comandos de shell puede usar wheelsdown.

1. **La skill.** `wheelsdown skill` imprime una Agent Skill neutra respecto al entorno (también en [`skills/wheelsdown/SKILL.md`](skills/wheelsdown/SKILL.md)). Guárdala donde tu entorno lea skills, o pégala en las instrucciones del proyecto:

   ```sh
   mkdir -p ~/.claude/skills/wheelsdown && wheelsdown skill > ~/.claude/skills/wheelsdown/SKILL.md
   ```
2. **Resultados legibles por máquinas.** `--json` imprime un único objeto JSON por stdout (el progreso, por stderr); el [código de salida](#códigos-de-salida) indica qué hacer a continuación. Los errores de uso con `--json` también son JSON (`error`, `fix`, salida `2`).

Comportamiento con agentes:

- **Un timeout de la shell no detiene el aterrizaje.** El comando imprime antes por stderr el id del ticket y `wheelsdown wait <id>`; si el entorno mata la llamada, ejecútalo para volver a engancharte. `--wait-timeout SECS` y `--no-wait` se desenganchan a propósito (salida `3`).
- **`--keep`** mientras el agente siga usando el worktree; ejecuta `wheelsdown cleanup <id>` más tarde.
- **`--check`** da pruebas para revisión sobre el candidato exacto sin tocar la rama destino.
- **Guarda opcional.** `wheelsdown guard install` añade un hook pre-push que rechaza los push directos a la rama destino salvo que `WHEELSDOWN_PUSH=1`. Protege la rama destino definida en el momento de la instalación (tras cambiar `target`: `guard uninstall`, `guard install` y después `guard status`; solo nombres con letras, dígitos, `.`, `_`, `/`, `-`), respeta `core.hooksPath` y nunca sobrescribe ni elimina un hook que no escribió él.

## Referencia de comandos

| Comando | Qué hace |
|---|---|
| `wheelsdown land [<branch>]` | Pone la rama en la cola y la aterriza. Sin rama, usa la rama actual. |
| `wheelsdown wait <id>` | Se engancha a un ticket e imprime su resultado. |
| `wheelsdown resume <id>` | Continúa un ticket que aterrizó en local pero no se ha entregado (salida `4`) o que espera a reanudarse. Antes lee el remoto, así que nunca se repite un push ya aceptado. |
| `wheelsdown cleanup <id>` | Reanuda la limpieza a partir de un aterrizaje registrado y verificado. Nunca acepta un nombre de rama suelto. |
| `wheelsdown status` | Cola, quién tiene el bloqueo y resultados recientes. |
| `wheelsdown init` | Escribe una plantilla comentada de `wheelsdown.toml`. |
| `wheelsdown guard install\|uninstall\|status` | Gestiona el hook pre-push opcional. |
| `wheelsdown skill` | Imprime la skill de agente incorporada. |

Opciones de `land`:

| Opción | Significado |
|---|---|
| `--check` | Ejecuta las comprobaciones sobre el candidato, o reutiliza un resultado correcto equivalente, e informa; no mueve la rama destino. |
| `--keep` | Aterriza, pero conserva el worktree, la rama local y la rama remota. |
| `--push-branch <nombre>` | Avanza la rama destino local como siempre, pero empuja el commit aterrizado a esta rama del remoto (por defecto, la rama destino). Incompatible con `--check`. |
| `--note <text>` | Se guarda en el ticket y se usa en el mensaje del commit de merge (`Merge <branch>: <note>`). |
| `--expect-tip <sha>` | Rechaza la admisión salvo que la rama apunte ahora mismo a este commit. |
| `--bootstrap` | Usa el `wheelsdown.toml` del candidato cuando la rama destino no tiene uno. |
| `--wait-timeout <secs>` | Deja de observar pasado este tiempo (salida `3`); el aterrizaje continúa. |
| `--no-wait` | Admite e imprime el id del ticket, y vuelve (salida `3`). |
| `--json` | Un objeto JSON por stdout; el progreso, por stderr. |

`wait`, `resume` y `cleanup` aceptan `--json`, `--wait-timeout <secs>` y `--no-wait`. `status` acepta `--json` y `--limit <N>` (10 por defecto).

Ejecutar de nuevo el mismo `land` (misma rama, commit, rama destino, remoto, modo, `--keep`, nota y `--bootstrap`) se engancha al ticket pendiente en lugar de encolar un duplicado.

`target`, `remote` y los nombres de `env.pass` se leen en el momento del envío desde `wheelsdown.toml` en el `HEAD` del worktree principal; el worker rechaza el ticket si la copia de la rama destino nombra otra rama destino u otro remoto. Un ticket que necesita nombres de `env.pass` sin capturar espera a `wheelsdown resume <id>`, que los captura de tu shell. El remoto debe tener exactamente una URL de push ([detalles](docs/how-it-works.md#target-move-and-push)).

## `wheelsdown.toml`

Confirmado en la raíz del repositorio de la rama destino. Solo `[[checks]]` es obligatorio.

| Clave | Por defecto | Significado |
|---|---|---|
| `target` | `main` | Rama que recibe los aterrizajes. |
| `remote` | ninguno | Remoto del que hacer fetch y al que hacer push. Sin él, los aterrizajes son solo locales. |
| `[[checks]]` `name`, `command` | obligatorios | Un comando de shell con nombre, ejecutado con `sh -c` en el worktree temporal. Al menos una comprobación. |
| `[[checks]]` `timeout` | `1800` | Segundos antes de matar el grupo de procesos de la comprobación (TERM y, tras 10 s, KILL). |
| `[[checks]]` `retries` | `0` | `0` o `1`. Un pase que necesitó el reintento (inestable) nunca se reutiliza. |
| `[receipts] inputs` | `[]` | Archivos o directorios adicionales cuyo estado decide si se puede reutilizar un resultado guardado (el contenido del archivo; en un directorio, la ruta, el tamaño, la mtime y el modo de cada entrada). Se admite `~`. |
| `[checkout] links` | `[]` | Rutas relativas (sin `..`) que se enlazan simbólicamente desde tu worktree principal al worktree temporal (por ejemplo, `node_modules`); cuentan como entradas de los recibos. Se rechaza un candidato que tenga su propio archivo o enlace simbólico en un enlace o en la ruta hacia él. |
| `[git] network_timeout` | `300` | Segundos tras los cuales un fetch, push o ls-remote se da por fallido. |
| `[env] pass` | `[]` | Nombres de variables de entorno adicionales que se pasan a las comprobaciones. |
| `[cleanup] allow_ignored` | `[]` | Rutas ignoradas que no impiden eliminar un worktree. |

Las comprobaciones reciben un entorno restringido: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `XDG_*`, los nombres de `env.pass` y cinco variables `WHEELSDOWN_*` congeladas (`BASE`, `INTEGRATION_BASE`, `TIP`, `CANDIDATE`, `TARGET`; [significados](docs/how-it-works.md#checks-and-their-environment)). No se filtra nada más.

### Ejemplo: proyecto Node

```toml
target = "main"
remote = "origin"

[[checks]]
name = "typecheck"
command = "npm run typecheck"

[[checks]]
name = "test"
command = "npm test"
timeout = 900

[checkout]
links = ["node_modules"]
```

### Ejemplo: proyecto Rust

```toml
target = "main"
remote = "origin"

[[checks]]
name = "fmt"
command = "cargo fmt --check"

[[checks]]
name = "clippy"
command = "cargo clippy --all-targets --locked -- -D warnings"

[[checks]]
name = "test"
command = "cargo test --locked"
timeout = 1200

[receipts]
inputs = ["rust-toolchain.toml"]
```

## Códigos de salida

| Código | Significado |
|---|---|
| `0` | Aterrizado (o, con `--check`, las comprobaciones pasaron). |
| `1` | Rechazado: conflicto, fallo de comprobaciones, o la rama destino local y la remota han divergido. |
| `2` | Error de uso, de configuración o local. La salida incluye un `fix`. |
| `3` | Pendiente: o bien el observador se desenganchó y el ticket está en cola o en ejecución, o bien el ticket está aparcado hasta `resume` y no se ejecuta nada. Ejecuta el comando `again` del resultado: `wheelsdown wait <id>` o `wheelsdown resume <id>`. |
| `4` | Aterrizado en local, entrega no demostrada (push pendiente o sin confirmar). Usa `wheelsdown resume <id>`. |

Un resultado de fallo indica la comprobación que falló, su código de salida, las últimas 40 líneas de salida, la ruta del log y una reproducción sobre el candidato conservado (`refs/wheelsdown/candidates/<id>`; se conservan los últimos 20). La reproducción no recrea `checkout.links` ni `env.pass`; añádelos a mano.

## Garantías de seguridad

Se explican en [docs/how-it-works.md](docs/how-it-works.md).

- **Entrada fijada.** La rama se fija a un id de commit completo en la admisión; los commits posteriores no cambian lo que aterriza.
- **Los comandos de comprobación están fijados.** Los comandos salen de `wheelsdown.toml` en el commit base de la rama destino, no del candidato. Sin uno, se rechaza el aterrizaje salvo con `--bootstrap`. Una rama solo los cambia aterrizando un commit, o una vez mediante `--bootstrap`. Aun así, una rama controla lo que ejecutan: puede redefinir `npm test` o editar pruebas y scripts de build, y así debilitar lo que verifica una comprobación. Fijarlos impide que se los salte o los sustituya, pero no que ejecute su propio código dentro de ellos.
- **Sin verde obsoleto.** El worktree temporal debe ser exactamente el candidato antes y después de las comprobaciones, y el estado de las entradas no debe cambiar (véanse los recibos en el documento); si la desviación persiste tras una nueva comprobación, se rechaza. No se inspeccionan los archivos sin seguimiento e ignorados que escriben las comprobaciones ([detalles](docs/how-it-works.md#checks-and-their-environment)).
- **Rama destino con compare-and-swap.** La rama destino solo se mueve al candidato comprobado, y solo si la rama destino local sigue donde estaba cuando empezó el merge (lo que puede diferir de la base remota usada). Si no, wheelsdown integra de nuevo, 3 intentos en total ([detalles](docs/how-it-works.md#target-move-and-push)).
- **Los worktrees de las ramas no se tocan.** La fusión y las comprobaciones ocurren en un worktree privado, `.worktrees/wheelsdown`. El worktree que tiene la rama destino en checkout se actualiza con `git merge --ff-only`; los worktrees de las ramas no se tocan hasta la limpieza.
- **Nunca forzado.** Los push nombran el commit y no se fuerzan. La única operación forzada es el borrado, protegido por lease, de la rama remota aterrizada.
- **Prueba de entrega.** Tras un push, wheelsdown consulta la URL de push del remoto. Sin prueba, el resultado es la salida `4` y no se limpia nada.
- **Mismas comprobaciones en el reintento del push.** Si la rama destino remota se movió a un commit que el aterrizaje no tiene, wheelsdown la fusiona una vez y reintenta. Si la política de comprobaciones del remoto (`[[checks]]`, `env.pass`, `checkout.links`, `receipts.inputs`) es distinta, no se ejecuta nada y el resultado es la salida `4`; revisa la política modificada antes de `wheelsdown resume <id>`, que ejecuta las comprobaciones nuevas. Las ediciones de otras claves, como los timeouts o `[cleanup]`, no lo detienen ([detalles](docs/how-it-works.md#push-retry-and-a-changed-config)).
- **Limpieza protegida.** El worktree, la rama local y la rama remota se eliminan solo si las tres son demostrablemente seguras (incluido que la rama local del destino registrado en el ticket siga existiendo y contenga el commit aterrizado); si no, se conservan las tres. La eliminación es una secuencia de pasos de Git, no atómica. El resultado lista `removed`, `kept` o `absent` por recurso, con el motivo ([elegibilidad](docs/how-it-works.md#cleanup-eligibility)).
- **Recuperación desde Git, no desde etiquetas.** Si la rama destino o el remoto ya tienen el candidato, ese paso está hecho. Un ticket solo de comprobación nunca entra en la recuperación con escritura.
- **Worker desacoplado.** Matar la CLI no detiene un aterrizaje. Git se ejecuta con los avisos de terminal desactivados; fetch, push y ls-remote tienen el timeout de red.
- **Estado privado.** Directorio de estado `0700`, archivos `0600`. Los valores de `env.pass` de 4 o más bytes se muestran como `***` (los más cortos no se enmascaran). wheelsdown nunca imprime ni guarda las credenciales de las URL, pero el propio Git pone las credenciales incrustadas de la URL de un remoto en la línea de comandos de su helper `git remote-http(s)`, haga lo que haga wheelsdown; que otros usuarios locales la vean depende de los ajustes de visibilidad de procesos del SO (por ejemplo, `/proc` de Linux con `hidepid`): usa un credential helper. El texto de `--note` y los logs sin procesar de las comprobaciones se guardan tal como se escribieron, así que no metas secretos en ellos.

## Limitaciones conocidas

- **Solo Linux en v0.1.** Depende de `flock` y `/proc`; otras plataformas no tienen soporte.
- **Los demonios que lanzan las comprobaciones retienen la cola.** Una comprobación que inicia un proceso que escapa de su grupo de procesos (por ejemplo, con `setsid`) bloquea la cola hasta que termine; `wheelsdown status` muestra su PID (`--json` muestra además el `worker_pid` de cada ticket). No hay recuperación por antigüedad. Los propios fetch, push y ls-remote de wheelsdown no transmiten el bloqueo, así que las cachés de credenciales y los ssh control masters no causan problemas.
- **El bloqueo serializa wheelsdown, no Git.** Un `git merge`, `git push` o `git reset` manual sobre la rama destino no se bloquea. El compare-and-swap detecta muchas colisiones; usa `wheelsdown guard install` y disciplina.
- **Las comprobaciones ejecutan tus comandos, y el código del candidato, con tus permisos.** Las comprobaciones ejecutan los scripts, las pruebas y los archivos de build del candidato. El entorno está restringido, no aislado en un sandbox. Aterriza solo ramas cuyo código ejecutarías tú mismo; revisa los cambios en `wheelsdown.toml` como si fueran código. wheelsdown también ejecuta tu `git`, incluidos los hooks y los credential helpers.
- **Sin revisiones firmadas ni servicio alojado.** wheelsdown demuestra que las comprobaciones pasaron sobre un candidato, no que alguien lo aprobara.
- **Casos límite conocidos de v0.1.**
  - Una ruta de push relativa (como `../origin.git`) que otro remoto también nombra no se detecta como el mismo destino.
  - Si una caída ocurre entre las eliminaciones de la limpieza y la misma rama se recrea en la misma ruta con el mismo HEAD antes del reintento, la limpieza la trata como el worktree registrado en el journal.
  - Si un ticket espera a reanudarse porque `env.pass` ganó un nombre y ese cambio se revierte, `resume` sigue pidiéndolo. Pon cualquier valor.
  - Los logs sin procesar de las comprobaciones conservan todo lo que estas imprimen (privados, `0600`).
- **No está en v0.1:** agrupación de aterrizajes con bisección, una ref «verde» posterior al envío o tren, selección por impacto en las pruebas, y una ubicación temporal distinta de `.worktrees/wheelsdown`.

## Comparación

A fecha de noviembre de 2026. Basada en la documentación pública de cada proyecto leída en ese momento, no en ejecutarlos; «no establecido» significa que no lo encontramos documentado, no que no exista. Es probable que los detalles cambien.

| Proyecto | Qué es | Dónde es más fuerte | En qué se diferencia wheelsdown |
|---|---|---|---|
| [mergetrain](https://github.com/yongjip/mergetrain) (Python, MIT) | Cola de merge local para agentes LLM en paralelo en worktrees. | El pariente más cercano, por delante de v0.1: modos por lotes y ordenado, cola en SQLite, `reconcile`, reutilización de validación opcional, aprobación humana del push, puertas por ruta, hub multirrepositorio. | Un único binario estático; comprobaciones fijadas a la configuración confirmada en la rama destino; tickets fijados por id de commit; la reutilización restaura el commit exacto comprobado; limpieza protegida. |
| [claude-code-merge-queue](https://github.com/funador/claude-code-merge-queue) (TypeScript, MIT) | Cola de merge local para agentes de Claude Code. | Puesta en marcha: init con `npx`, hook de worktree con carriles numerados, guarda pre-push. | Neutral respecto al entorno; comprueba un merge temporal, no un rebase; prueba de push y recibos. |
| Colas de merge de GitHub y GitLab, Mergify, bors | Colas de merge de forja o de servicio. | Agrupación, candidatos especulativos, permisos de equipo, revisiones obligatorias. | Sin forja, cuenta ni servicio de CI; las comprobaciones se ejecutan en local. |
| `land` de Ataraxy | Servicio de aterrizaje alojado. | Veredictos por rama, identificación del culpable, reproducción con un solo comando; ejecutores en microVM remotas. | Local y sin cuentas; sin servicio de alojamiento aparte (los push van a tu propio remoto). |
| `wt merge` de [Worktrunk](https://github.com/max-sixty/worktrunk) | Gestor de worktrees con merge local. | Creación, cambio y listado de worktrees, hooks, una UX muy pulida. | Añade cola, push y prueba; es complementario (`wt land`). |
| Refinery de Gas Town | Cola de merge dentro de un espacio de trabajo multiagente. | Su README describe merge por lotes y bisección; su diseño influyó en el nuestro (fijado por SHA, prueba antes de limpiar). No pudimos confirmar que la bisección esté conectada a las rutas de producción. | Independiente, no forma parte de un orquestador. |

Resumen honesto: si necesitas agrupar aterrizajes hoy, mira mergetrain. Si usas solo Claude Code y quieres la puesta en marcha más rápida, mira claude-code-merge-queue. wheelsdown aspira a ser un binario único, pequeño, estricto y neutral respecto al entorno, cuyos efectos de aterrizaje y limpieza se puedan demostrar a partir de Git.

## Preguntas frecuentes

**¿Necesita GitHub?** No. Sirve cualquier remoto que acepte un `git push` normal, incluido un repositorio bare en disco. Sin `remote`, los aterrizajes son solo locales.

**¿Por qué se conservó mi worktree?** `wheelsdown status --json` y el resultado dan los motivos por recurso: `--keep`, archivos sin seguimiento o ignorados, una rama que se movió tras el envío, o un proceso que usa el directorio (a menudo la shell desde la que ejecutaste `land`). Soluciónalo y ejecuta `wheelsdown cleanup <id>`.

**¿Dónde está el estado?** En `<git-common-dir>/wheelsdown/` (tickets, logs, recibos) y `refs/wheelsdown/` (los últimos 20 candidatos, los 50 recibos más recientes). No los borres a mano.

## Contribuir

Consulta [AGENTS.md](AGENTS.md) para ver la estructura, las puertas de verificación y las reglas de seguridad, y [CHANGELOG.md](CHANGELOG.md) para las notas de cada release. Usa wheelsdown para aterrizar wheelsdown.

## Licencia

[MIT](LICENSE)
