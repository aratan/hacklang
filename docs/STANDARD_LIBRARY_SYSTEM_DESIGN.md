# Diseño de la biblioteca estándar de sistema

Estado: consola integrada en `main` mediante PR #51 (squash `b0c75b9`, CI #1491 verde). Filesystem fase 1 integrada mediante PR #52 (squash `7f12238`, CI #1526 verde). `io_read_line()`, `fs_read(path)` y `fs_write(path, content)` están disponibles en intérprete Rust y backend nativo C. Metadatos/listado, capacidades de ruta, procesos y red siguen pendientes.

## Principios

- El mismo programa debe conservar semántica entre `hl run` y `hl build`.
- El frontend único y el HIR son la frontera de compilación. Los builtins se reconocen explícitamente durante AST→HIR; no se simulan como variables globales ni closures.
- La biblioteca se organiza en módulos (`io`, `fs`, `net`) cuando exista sistema de imports. Hasta entonces, los nombres builtin deben llevar prefijo estable (`io_read_line`, `fs_read`, `net_tcp_connect`) para evitar colisiones con funciones del usuario.
- Las llamadas de sistema devuelven errores explícitos. EOF no puede confundirse con una línea vacía.
- Límites configurables de bytes, tiempo y conexiones; sin operaciones de red ilimitadas.
- El modo restringido debe poder deshabilitar filesystem y red. La política no puede diferir entre intérprete y ejecutable nativo.
- No modificar ni reabrir el modelo de memoria/escape analysis existente por esta funcionalidad.

## Primera entrega: consola

API inicial:
- `io_read_line()`: builtin de cero argumentos que devuelve una línea UTF-8 sin terminador. Acepta LF/CRLF y una última línea sin salto final; una línea vacía es una cadena vacía. EOF antes de leer bytes y errores de lectura son errores de runtime distintos. Límite actual: 65.536 bytes de contenido, igual en ambos motores.
- `print expr;`: salida estándar existente, conservando el formato actual.
- Más adelante: salida de error y lectura de bytes.

Subaceptación de consola cubierta por tests de integración: UTF-8, CRLF, línea vacía, última línea sin LF, EOF, UTF-8 inválido y límites exactos/superados, comparando `hl run` y `hl build`. La calculadora interactiva completa queda pendiente hasta disponer de conversión numérica o parseo de números.

## Segunda entrega: filesystem

**Primera fase integrada mediante PR #52**, squash `7f12238` (CI #1526 verde):
- `fs_read(path)`: devuelve el contenido UTF-8 de un fichero, con máximo de 1 MiB.
- `fs_write(path, content)`: crea un fichero nuevo y devuelve `true`; falla si ya existe y nunca lo sobrescribe. Contenido máximo: 1 MiB.
- Ruta máxima: 4.096 bytes; se rechazan rutas vacías y con NUL.
- Las dos funciones requieren concesión explícita: `HACKLANG_ALLOW_FS=1`. Sin ella, el acceso se deniega tanto en `hl run` como en ejecutables `hl build`.
- Las dos operaciones están implementadas en el evaluador Rust y runtime C; los tests de integración comparan ambos motores.

**Límite de seguridad importante:** esta concesión habilita los permisos de filesystem que ya tiene el proceso. Las rutas se resuelven desde el directorio de trabajo (o pueden ser absolutas); todavía no existe sandbox de rutas ni protección frente a symlinks. No ejecutar código no confiable con `HACKLANG_ALLOW_FS=1`. Esta primera fase no promete aislamiento. La siguiente fase debe introducir capacidades basadas en directorios/handles antes de añadir permisos granulares.

Pendiente para fases posteriores:
- `fs_exists(path)`, `fs_is_file(path)`, `fs_is_dir(path)`.
- `fs_list(path)`: listado ordenado y determinista.
- Reemplazo atómico explícito, metadatos, creación de directorios y lectura/escritura binaria mediante `bytes`.

## Tercera entrega: sockets

API TCP prevista:
- `net_tcp_connect(host, port, timeout_ms)`
- `net_send(socket, data)`
- `net_recv(socket, max_bytes, timeout_ms)`
- `net_close(socket)`

Contrato:
- Los handles de socket son recursos opacos, no números reutilizables por el usuario.
- Cierre determinista y también en errores.
- Límites de conexiones simultáneas, tamaño de payload y timeout.
- Recepción parcial es válida; TCP es un flujo, no conserva límites de mensajes.
- Errores DNS, conexión rechazada, timeout, EOF remoto y cierre local deben distinguirse.
- Los sockets no se habilitan por defecto en un modo sandbox/restringido.
- UDP, TLS, HTTP y servidores se implementan después de validar la API TCP.

## Arquitectura necesaria

1. Añadir un catálogo tipado de builtins al HIR, con validación de aridad en lowering.
2. Implementar cada operación en el evaluador Rust y en el runtime nativo C con el mismo contrato.
3. Definir propiedad y vida de handles de archivo/socket, incluyendo cierre por error.
4. Mantener errores y límites equivalentes entre motores.
5. Tests unitarios, integración, pruebas diferenciales y pruebas de estrés locales sin depender de servicios externos.
6. Documentar ejemplos ejecutables y actualizar `ROADMAP.md` solo al cerrar cada subconjunto.

## Compilación sin GCC/Clang

El backend actual genera C y llama a GCC/Clang; no es una dependencia accidental, sino parte explícita del diseño vigente. Eliminarla requiere un backend que emita código máquina u objetos.

Ruta recomendada:
1. Separar el contrato semántico del backend C y completar pruebas diferenciales.
2. Evaluar Cranelift como backend Rust nativo para x86-64/AArch64, reutilizando HIR y los análisis actuales. Esto elimina la compilación C externa para generar código, pero no resuelve por sí solo el enlazado final.
3. Emitir objetos mediante una biblioteca como `object` y enlazar con un linker disponible o distribuido con la toolchain.
4. Para ejecutables totalmente autónomos, incorporar runtime compilado al mismo backend y resolver libc/ABI, relocaciones, símbolos, TLS, syscalls y formatos ELF/PE/Mach-O. No prometer independencia completa del linker antes de validar esa etapa.
5. Mantener temporalmente backend C como fallback de compatibilidad; retirar GCC/Clang solo cuando CI demuestre paridad y builds reproducibles.

No introducir LLVM/Cranelift ni un linker propio antes de medir coste, madurez, licencia, tamaño y soporte real de targets. La primera meta verificable es generar un objeto nativo sin invocar un compilador C externo.
