# Guía de usuario de HackLang

Esta guía enseña a instalar, escribir, comprobar, ejecutar y compilar un programa HackLang. Describe la versión **0.1.0** y distingue entre lo que hace el intérprete y lo que admite el backend nativo.

## 1. Qué es HackLang

HackLang es un lenguaje pequeño cuyo compilador y runtime están escritos en Rust. El comando se llama \`hl\` y trabaja con archivos \`.hl\`.

Tiene dos formas de ejecutar un programa:

- **Interpretada:** \`hl run programa.hl\`. El propio runtime de HackLang evalúa el programa.
- **Nativa:** \`hl build programa.hl -o programa\`. HackLang traduce el subconjunto nativo a C y utiliza GCC o Clang para producir un ejecutable del sistema.

También existe \`hl check\`, que analiza el programa sin ejecutarlo.

> Importante: que una construcción funcione en el intérprete no significa automáticamente que esté disponible en el backend nativo. La cobertura nativa es un subconjunto probado y el compilador debe rechazar explícitamente lo que aún no soporta.

## 2. Instalar

Descarga el paquete de la plataforma disponible desde [GitHub Releases](https://github.com/aratan/hacklang/releases).

La versión 0.1.0 ofrece un paquete para **Linux x86_64 GNU/glibc**. No se deben asumir binarios para Windows, macOS u otras arquitecturas hasta que se publiquen y prueben expresamente.

En Linux, descomprime el archivo y coloca el ejecutable en una ruta del PATH:

~~~sh
tar -xzf hacklang-0.1.0-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 0755 hacklang-0.1.0-x86_64-unknown-linux-gnu/hl /usr/local/bin/hl
~~~

Comprueba que está disponible:

~~~sh
hl run examples/test.hl
~~~

Para usar \`hl build\` también necesitas tener instalado GCC o Clang. Los comandos \`hl run\` y \`hl check\` no necesitan el compilador C.

Si prefieres compilar desde el código fuente, necesitas Rust estable y Cargo:

~~~sh
cargo build --release
~~~

El ejecutable quedará en \`target/release/hl\`.

## 3. Tu primer programa

Crea un archivo llamado \`hola.hl\`:

~~~hacklang
let nombre = "HackLang";
print "Hola, " + nombre;
~~~

Ejecútalo:

~~~sh
hl run hola.hl
~~~

También se conserva la forma abreviada histórica:

~~~sh
hl hola.hl
~~~

Ambas formas ejecutan el archivo con el intérprete.

## 4. Sintaxis básica

La sintaxis legacy es la forma predeterminada. Usa \`let\` para declarar variables, punto y coma para terminar sentencias y paréntesis para delimitar bloques.

### Variables y operaciones

~~~hacklang
let precio = 12;
let unidades = 3;
let total = precio * unidades;

print total;
~~~

La reasignación se hace sin repetir \`let\`:

~~~hacklang
let contador = 0;
contador = contador + 1;
print contador;
~~~

### Tipos y valores demostrados

Los ejemplos y pruebas actuales utilizan números, cadenas, booleanos, arrays y mapas. Las colecciones pueden indexarse:

~~~hacklang
let valores = [10, 20, 30];
print valores[0];

let servidor = @(
  "host": "127.0.0.1",
  "port": 8080
);
print servidor["host"];
~~~

### Condiciones

~~~hacklang
let temperatura = 28;

if (temperatura > 25) (
  print "Hace calor";
) else (
  print "Temperatura moderada";
)
~~~

### Bucles

~~~hacklang
let n = 3;
while (n > 0) (
  print n;
  n = n - 1;
)
~~~

Dentro de bucles están disponibles \`break\` y \`continue\` en el subconjunto probado.

### Funciones y closures

Las funciones se expresan mediante lambdas y se asignan a variables:

~~~hacklang
let sumar = |a, b| (a + b);
print sumar(20, 22);
~~~

También se pueden pasar funciones como argumentos y usar recursión:

~~~hacklang
let factorial = |n| ((n < 2) ? 1 : n * factorial(n - 1));
print factorial(5);
~~~

### Operadores

La sintaxis actual incluye aritmética (\`+\`, \`-\`, \`*\`, \`/\`), comparación (\`<\`, \`>\`, \`~=\`, \`^\`) y el operador ternario (\`condicion ? valor_si : valor_no\`). En los ejemplos de la implementación, \`~=\` representa igualdad y \`^\` representa desigualdad. No sustituyas estos operadores por los habituales \`==\` o \`!=\`: no son la sintaxis documentada de esta versión.

## 5. Modo compacto

HackLang dispone de un modo compacto experimental, que se activa de forma explícita con \`--compact\`. No es el modo predeterminado.

~~~hacklang
n:=10
suma:=0
while n>0{
  suma=suma+n
  n=n-1
}
print suma
~~~

Ejecuta el archivo así:

~~~sh
hl run --compact programa.hl
~~~

Puedes pedir al formateador que genere la forma compacta canónica:

~~~sh
hl run --compact --format programa.hl
~~~

El modo compacto busca reducir caracteres y facilitar la generación automática, pero no hay que confundir menos caracteres con un ahorro de tokens garantizado: eso depende del tokenizer del modelo. La guía específica para generación asistida por IA está en [AI_AUTHORING.md](AI_AUTHORING.md).

## 6. Los tres comandos principales

| Comando | Qué hace | Requisito adicional |
|---|---|---|
| \`hl run archivo.hl\` | Analiza y ejecuta con el intérprete | Ninguno aparte de \`hl\` |
| \`hl check archivo.hl\` | Analiza y muestra diagnósticos estáticos, sin ejecutar | Ninguno aparte de \`hl\` |
| \`hl build archivo.hl -o programa\` | Genera un ejecutable nativo | GCC o Clang |

Ejemplos:

~~~sh
hl check hola.hl
hl run hola.hl
hl build hola.hl -o hola
./hola
~~~

Los avisos de \`hl check\` no son, por sí solos, una barrera de compilación. El comando informa de incompatibilidades detectadas, pero un resultado sin avisos no demuestra que el programa sea seguro ni que todas las rutas estén libres de errores.

Opciones adicionales de ejecución incluyen límites de profundidad, pasos y tiempo, por ejemplo:

~~~sh
hl run --max-eval-steps 500000 --max-eval-millis 10000 programa.hl
~~~

Consulta \`hl\` sin argumentos para ver el uso y las opciones admitidas por el binario instalado.

## 7. Qué está soportado en la versión 0.1.0

### Intérprete

El intérprete actual dispone de variables, expresiones, cadenas, números, booleanos, arrays, mapas, indexación, condiciones, bucles, saltos de bucle, ternarios, funciones lambda, closures, recursión y llamadas de orden superior. También incorpora diagnósticos y límites defensivos de ejecución.

### Backend nativo

El backend nativo tiene cobertura más limitada. El subconjunto probado incluye:

- números, booleanos, cadenas y variables;
- operaciones y expresiones ternarias;
- \`if\`, \`while\`, \`break\` y \`continue\`;
- arrays, mapas, indexación y asignación indexada;
- \`len(x)\`;
- funciones, closures, parámetros, retornos, capturas mutables, llamadas de orden superior y recursión.

La referencia de capacidades debe mantenerse ligada a pruebas del repositorio. Si el backend encuentra una construcción no implementada, debe producir un error y no generar un ejecutable que simule soportarla.

## 8. Entrada/salida y permisos

La biblioteca inicial incluye lectura de línea desde stdin, lectura de archivos UTF-8, escritura exclusiva de archivos nuevos y \`len(x)\`. Hay límites de tamaño para las operaciones de archivo.

El acceso al filesystem está deshabilitado por defecto y requiere \`HACKLANG_ALLOW_FS=1\`. **Esto no es un sandbox:** al habilitarlo, el programa hereda los permisos del proceso y no obtiene aislamiento de rutas, symlinks ni carreras. No ejecutes programas no confiables con ese permiso habilitado.

La biblioteca estándar sigue siendo pequeña. No se debe asumir que existen sockets, HTTP, TLS, DNS, acceso general al sistema operativo ni todas las funciones habituales de otros lenguajes.

## 9. Ventajas y compromisos

### Lo que ofrece

- **Un solo ejecutable de herramientas:** \`hl\` reúne análisis, ejecución e invocación del backend nativo.
- **Dos vías de ejecución:** permite probar rápidamente con el intérprete y generar ejecutables para el subconjunto nativo.
- **Frontend compartido:** \`run\`, \`check\` y \`build\` reutilizan lexer y parser, reduciendo divergencias entre modos.
- **Implementación en Rust:** el compilador y buena parte de la lógica del runtime aprovechan el ecosistema Rust.
- **Sintaxis compacta opcional:** útil para experimentación y generación automatizada, sin imponerla a todos los usuarios.
- **Pruebas diferenciales:** el proyecto compara resultados del intérprete y del backend nativo en programas cubiertos.

### Límites y costes actuales

- **No es un lenguaje de propósito general completo:** la biblioteca estándar y las capacidades del backend están en desarrollo.
- **Paridad parcial:** algunos programas interpretables todavía no pueden compilarse a código nativo.
- **Dependencia de C para compilar programas:** \`hl build\` requiere GCC o Clang en el equipo del usuario.
- **Distribución inicial limitada:** la Release 0.1.0 publicada ofrece Linux x86_64 GNU/glibc.
- **Seguridad no equivalente a sandbox:** los límites de ejecución y el permiso de filesystem no aíslan procesos ni sustituyen un entorno de ejecución seguro.
- **Madurez inicial:** la sintaxis, la biblioteca y el backend pueden evolucionar; no conviene prometer estabilidad o rendimiento superior a otros lenguajes sin benchmarks reproducibles.

## 10. Cómo informar de un problema

Al comunicar un fallo, incluye:

1. versión de HackLang y sistema operativo;
2. comando exacto (\`run\`, \`check\` o \`build\`);
3. programa mínimo \`.hl\` que reproduce el problema;
4. salida completa y código de salida;
5. si el fallo ocurre solo en intérprete, solo en backend nativo o en ambos.

Esto permite convertir el informe en una prueba de regresión y evita corregir síntomas sin reproducirlos.

## 11. Ejemplos y documentación técnica

- [Ejemplos ejecutables](../examples/)
- [Perfil de generación con IA](AI_AUTHORING.md)
- [Diseño de HIR](HIR_DESIGN.md)
- [Diseño del backend nativo](NATIVE_COMPILER_DESIGN.md)
- [Modelo de memoria](MEMORY_MODEL.md)

Los documentos de diseño explican decisiones internas y pueden contener notas históricas. Para conocer el alcance público de una versión, prevalecen esta guía, el README y las pruebas de esa versión.
