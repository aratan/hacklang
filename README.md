# HackLang

HackLang es un lenguaje pequeño con frontend e intérprete en Rust y un backend nativo experimental/operativo para un subconjunto del lenguaje. El ejecutable de la herramienta se llama `hl`.

## Aprende a usar HackLang

Consulta la [Guía de usuario](docs/GUIA_USUARIO.md) para instalar HackLang, escribir tu primer programa, aprender la sintaxis, conocer los comandos, distinguir el intérprete del backend nativo y entender las capacidades, ventajas y limitaciones de la versión 0.1.0.

## Estado del proyecto

HackLang ya permite:

- interpretar programas `.hl` con `hl run` (y mediante el alias legacy `hl archivo.hl`);
- analizar sintaxis y emitir diagnósticos con `hl check`;
- generar ejecutables nativos con `hl build`, usando HIR, generación de C y GCC o Clang;
- ejecutar funciones, closures, recursión, arrays, mapas y control de flujo en el intérprete;
- ejecutar un subconjunto nativo experimental con Cranelift mediante `hl cranelift-run` en Linux x86-64: entrypoint de módulo, funciones, control de flujo, arrays/mapas/strings y los builtins `print`, `io_read_line`, `fs_read` y `fs_write`, con restricciones documentadas y pruebas diferenciales.

**No es todavía una implementación completa de todas las características del lenguaje ni una distribución multiplataforma empaquetada.** La cobertura nativa es deliberadamente parcial y se amplía con pruebas.

## Requisitos

- Rust estable y Cargo para compilar HackLang desde el repositorio.
- GCC o Clang para `hl build` (compilación nativa de programas HackLang).
- `hl run` y `hl check` no necesitan invocar el compilador C.
- `hl cranelift-run` es experimental y requiere Linux x86-64, `ld`/binutils y un entorno capaz de cargar objetos compartidos (`dlopen`). No invoca GCC/Clang, pero enlaza el objeto generado en tiempo de ejecución y no produce un ejecutable autónomo por programa.

## Compilar y usar

Desde la raíz del repositorio:

```bash
cargo build --release

# Interpretar
./target/release/hl run examples/native_smoke.hl

# Comprobar sin ejecutar
./target/release/hl check examples/native_smoke.hl

# Compilar a ejecutable nativo (requiere GCC o Clang)
./target/release/hl build examples/native_smoke.hl -o native-smoke
./native-smoke
```

Durante el desarrollo también se puede usar Cargo:

```bash
cargo run -- run examples/native_smoke.hl
cargo run -- check examples/native_smoke.hl
cargo run -- build examples/native_smoke.hl -o native-smoke
```

La invocación legacy `hl archivo.hl` sigue interpretando el archivo. `hl check` ejecuta el análisis estático no bloqueante: sus avisos no son, por sí solos, un requisito para compilar.

## Sintaxis

Modo legacy:

```hacklang
let x = 40 + 2;
print x;

let add = |a, b| (a + b);
print add(3, 4);

let data = @("host": "127.0.0.1", "port": 80);
print data["host"];
```

Existe un modo compacto experimental, activado explícitamente con `--compact`. El modo legacy continúa siendo el predeterminado:

```hacklang
n:=10
sum:=0
while n>0{
  sum=sum+n
  n=n-1
}
print sum
```

```bash
./target/release/hl run --compact programa.hl
./target/release/hl run --format programa.hl
```

## Arquitectura

El frontend es compartido: lexer → parser → AST → HIR. Desde HIR parten tres rutas diferenciadas:

- **Intérprete:** evaluación de referencia en Rust (`hl run`).
- **Backend de producto actual:** generación C, runtime C y compilación con GCC o Clang (`hl build`).
- **Backend experimental:** lowering Cranelift y runtime Rust con ABI C (`hl cranelift-run`).

HIR resuelve ámbitos e identidades de bindings y se reutiliza en ambos backends. No hay un segundo parser ni un AST alternativo. Cranelift ya emite un entrypoint de módulo y reutiliza el lowering existente de funciones, control, agregados y builtins. Su subconjunto incluye `let`, asignación, `if/else`, `while`, `break`, `continue`, `return`, llamadas directas, arrays/mapas/strings con restricciones, `print`, `io_read_line`, `fs_read` y `fs_write`. La cobertura real y sus límites están en [CRANELIFT_RUNTIME_ABI.md](docs/CRANELIFT_RUNTIME_ABI.md). La CI también valida `hl cranelift-run` sin GCC/Clang. Esto no equivale a paridad completa ni a un ejecutable autónomo por programa: el runner usa `ld` y carga código nativo dentro del proceso anfitrión `hl`. `hl build` sigue usando C hasta superar los gates de cobertura diferencial y empaquetado nativo.

El modelo de memoria/vida útil y el análisis de escapes están implementados y probados para el subconjunto nativo actual. El runtime C utiliza almacenamiento regional, frames y celdas estables para capturas; el tracing collector está especializado en ciclos del grafo de celdas/closures, no es un GC general para todos los objetos. Este trabajo no forma parte de los pendientes del MVP y no debe reabrirse sin una regresión reproducible.

Diseño HIR: [documentación de HIR](docs/HIR_DESIGN.md). Los documentos de diseño del compilador nativo y del modelo de memoria conservan decisiones y notas de evolución de distintas fases; algunos apartados de estado no están sincronizados con la implementación actual. Para decidir qué está realmente disponible en esta primera entrega prevalecen este README, el código de `main` y las pruebas/CI. No deben utilizarse esos documentos históricos como inventario de capacidades actuales.

## Subconjunto nativo actual

El backend nativo cubre, entre otras construcciones probadas:

- números, booleanos, cadenas y variables;
- operadores, ternarios, `if`, `while`, `break` y `continue`;
- arrays, mapas, indexación y asignación indexada;
- `len(x)`;
- funciones y closures, parámetros, `return`, capturas mutables, llamadas directas/dinámicas, llamadas de orden superior y recursión.

Una característica del intérprete no debe darse por soportada en el backend nativo hasta que exista una prueba diferencial que lo demuestre. Las características no soportadas deben fallar explícitamente.

## Biblioteca estándar inicial y seguridad

- `io_read_line()`: lee una línea de stdin, distingue EOF de línea vacía, acepta LF/CRLF, valida UTF-8 y limita la entrada a 65.536 bytes.
- `fs_read(path)`: lee un fichero UTF-8, con límite de 1 MiB.
- `fs_write(path, content)`: crea un fichero UTF-8 nuevo de forma exclusiva, sin sobrescribir, con límite de 1 MiB.
- `len(x)`: longitud de strings (caracteres Unicode), arrays y mapas.

El acceso al filesystem está denegado por defecto y requiere `HACKLANG_ALLOW_FS=1`. **Esta variable no crea un sandbox de rutas**: concede los permisos del proceso y no protege frente a symlinks ni carreras de resolución. No ejecutes código no confiable con este permiso habilitado.

La biblioteca de E/S sigue incompleta. El confinamiento seguro del filesystem, metadatos/listados, argumentos y variables de entorno y sockets TCP están registrados como trabajo pendiente en la [issue #48](https://github.com/aratan/hacklang/issues/48). UDP, DNS, HTTP y TLS quedan fuera del MVP.

## Límites de ejecución

El intérprete y el runtime nativo aplican límites defensivos configurables. Entre los valores predeterminados están un presupuesto de 1.000.000 de pasos y 30 segundos: el intérprete aplica un límite temporal cooperativo y el runtime C mide tiempo de CPU. El runtime C añade presupuestos independientes para arenas y heap auxiliar. Estos límites no son un aislamiento de seguridad ni un límite absoluto de memoria RSS; las operaciones bloqueantes y llamadas externas no siempre pueden interrumpirse.

Consulta la documentación de diseño y el código para los detalles y variables de entorno de cada límite.

## Criterio de primera versión funcional (MVP)

La primera versión funcional se considera alcanzada cuando se cumplen conjuntamente estos puntos:

1. **CLI reproducible:** compila en modo release y produce el ejecutable `hl`.
2. **Flujo principal usable:** `hl run`, `hl check` y `hl build` funcionan con ejemplos reales.
3. **Backend nativo acotado:** el subconjunto anunciado compila y ejecuta correctamente; las diferencias frente al intérprete están cubiertas por pruebas diferenciales.
4. **Calidad mínima automatizada:** CI compila, ejecuta tests y ejemplos, compara intérprete/nativo y prueba también el binario release.
5. **Documentación honesta:** requisitos, capacidades, limitaciones y advertencias de seguridad coinciden con el comportamiento probado.

El MVP **no exige** completar toda la biblioteca estándar, un sandbox de filesystem, sockets, Cranelift, linker propio, GPU, cross-compilation ni paridad completa del backend nativo con todo el lenguaje. Esas tareas se mantienen separadas y no deben bloquear la primera entrega funcional.

## CI y desarrollo

La CI comprueba el proyecto Rust, los tests, los ejemplos y la comparación de salida entre intérprete y backend nativo. También construye el binario release y verifica que ese mismo binario puede ejecutar `check`, `run` y `build` sobre el ejemplo de smoke test.

Regla de mantenimiento: no declarar una capacidad implementada sin tests y CI que la demuestren. No reabrir memoria/escape analysis ni ampliar Cranelift como parte del cierre del MVP salvo decisión expresa y evidencia técnica concreta.
