# Cranelift: hoja de ruta del backend nativo

Estado: experimental; no sustituye todavía al backend C.

## Estado actual comprobado en el código

- Frontend único lexer/parser/AST y lowering a HIR.
- Análisis de capturas y memoria existentes; Cranelift debe consumirlos, no duplicarlos.
- Lowering compartido Number/Bool para literales, aritmética, comparaciones y ternarios.
- El emisor de control de flujo soporta bindings, asignación, bloques, `if/else`, `while`, `break`, `continue` y `return`.
- El emisor de funciones soporta activaciones independientes, parámetros, llamadas directas, recursión y closures léxicas no escapables con celdas numéricas compartidas.
- Esta rama generaliza el lowering de sentencias mediante callbacks para que el emisor de funciones reutilice el control de flujo existente, con acceso a llamadas directas y escrituras en celdas capturadas.

La última ampliación es código pendiente de validación CI en esta rama. No debe anunciarse como funcional hasta que pasen las pruebas del HEAD exacto.

## Comandos y responsabilidades

- `hl run`: intérprete Rust por defecto; referencia semántica y ruta de ejecución completa actual. La migración deberá ofrecer `hl run --backend cranelift` como ruta opt-in cuando Cranelift pueda ejecutar programas completos.
- `hl check`: análisis estático.
- `hl build`: backend C actual (HIR → C → GCC/Clang).
- Cranelift: backend experimental de generación de objetos. Todavía no está conectado a `hl build` ni proporciona runtime/ejecutable completo.

La independencia de C exige que la ruta Cranelift no genere C ni invoque GCC/Clang para compilar el código HackLang. Un linker del sistema puede mantenerse inicialmente. El self-hosting es posterior y distinto: el compilador deberá estar implementado en HackLang o disponer de un bootstrap reproducible.

## Fase A — control de flujo dentro de funciones

Reutilizar un único lowering de sentencias y un contexto de expresiones/ubicaciones:
- [x] Lowering existente de bloques, ramas, bucles y salidas a nivel de módulo.
- [x] Adaptar el lowering de sentencias para recibir callbacks de expresiones y escrituras.
- [x] Conectar el emisor de funciones al lowering común.
- [ ] Validar funciones sin capturas con bloques anidados, ramas con retornos, variables loop-carried, break/continue y llamadas en condiciones.
- [ ] Validar closures no escapables y capturas mutables compartidas en ramas/bucles.
- [ ] Ejecutar pruebas diferenciales contra el intérprete y CI completa en el SHA de la PR.

No convertir celdas capturadas en copias SSA. Las celdas compartidas quedan fuera de los merges SSA y las lecturas/escrituras se hacen a través de su ubicación estable.

## Fase B — runtime y modelo de valores

Definir ABI interno y ABI de runtime con pruebas de layout/alineación. Implementar valores etiquetados y helpers para strings, arrays, maps, closures, errores, E/S, límites de recursos y raíces vivas. No copiar layouts privados del runtime C por suposición.

## Fase C — closures escapables y llamadas dinámicas

Celdas heap-backed, descriptors de closure, dispatch dinámico, capturas de ancestros, closures devueltas/almacenadas/pasadas como argumentos, raíces y recolección seguras. Probar mutación compartida y vida útil tras retornar la activación padre.

## Fase D — lowering de programa completo

Bajar statements de módulo, globals/celdas de módulo, declaraciones y llamadas de funciones, builtins y superficie de E/S prometida por el lenguaje. Todo HIR no soportado debe diagnosticarse antes de emitir artefactos parciales.

## Fase E — integración de producto

Añadir `hl run --backend cranelift` y `hl build --backend cranelift` como rutas opt-in cuando A–D estén completas. `run` ejecutará el programa nativo temporal y propagará stdout/stderr/exit status; `build` conservará el artefacto solicitado. Enlazar y empaquetar runtime, validar rutas, recursos y plataformas. Ejecutar corpus completo por intérprete, backend C y Cranelift.

Solo cambiar el backend predeterminado cuando exista paridad completa, CI de release, sanitizers, documentación de plataformas y rollback probado. Eliminar C es posterior a esa aceptación, no un requisito para empezar a usar Cranelift.

## No hacer

- No rehacer memoria, ownership ni escape analysis sin demostrar un defecto semántico.
- No modificar C para ocultar carencias de Cranelift.
- No conectar el backend experimental al `hl build` predeterminado prematuramente.
- No llamar «self-hosting» a compilar programas de usuario con Cranelift.
- No declarar una fase completada por el mero hecho de generar un objeto.

