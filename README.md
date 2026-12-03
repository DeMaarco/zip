<div align="center">

# Zip

**Un título de Xbox Series, en Windows.**
Capa de compatibilidad escrita en Rust: carga el ejecutable de la consola, implementa su sistema y traduce D3D12.X a D3D12 del PC.

`v0.2.0` · Rust 1.88+ · Windows 10/11 · GPL-3.0-or-later

</div>

---

## Qué es

Zip ejecuta tu propio volcado de un título de Xbox Series sin emular la CPU: el código de la consola corre nativo y Zip sustituye lo que hay alrededor.

| Crate | Qué hace |
|---|---|
| `zip-loader`, `zip-pe` | Cargan y preparan el ejecutable de la consola. |
| `zip-hle` | El sistema de la consola: memoria, DirectStorage, audio, entrada. |
| `zip-gpu` | D3D12.X sobre D3D12 del PC. Es la mayor parte del código. |
| `zip-shader` | Traduce los shaders de la consola a DXIL. |
| `zip-formats` | Formatos de la consola: texturas, BCPack, audio. |

La consola tiene memoria unificada: la CPU y la GPU leen los mismos bytes. En el PC no, y casi todo el coste de ejecutar el título está en salvar esa diferencia. Ahí se centra este fork.

## Mejoras de rendimiento

### Memoria de vídeo

| Mejora | Qué consigue |
|---|---|
| **Presupuesto adaptado a la tarjeta** | Zip se ajusta a tarjetas de 8, 12, 16 y 24 GB y sigue en todo momento el presupuesto que Windows le concede, también cuando cambia a mitad de partida. |
| **Texturas a la medida de lo que se ve** | Una textura ocupa en la tarjeta solo lo que la escena necesita de ella. En una partida, 3,5 GB para texturas que enteras ocuparían 21,9 GB. |
| **Crear una textura cuesta 50 veces menos** | De unos 310 µs a 6 µs por textura. Al cargar el mundo hay decenas de miles en cola: al coste anterior eran unos cuarenta segundos de mundo sin sus texturas. |
| **Freno al llegar al presupuesto** | Al alcanzar el presupuesto de la tarjeta, las texturas dejan de crecer y de pedir memoria nueva. Pasarse obliga a Windows a mover la memoria del juego a la RAM, que es lo que provoca los tirones más largos. |
| **Borroso antes que negro** | Con la tarjeta llena, una textura nueva aparece con menos detalle y lo recupera cuando hay sitio, en vez de quedarse sin dibujar. |
| **Menos copias en la RAM** | Parte de la memoria del título se usa directamente, sin duplicarla: menos RAM ocupada y menos trabajo por fotograma. |

### Tiempo de fotograma

| Mejora | Qué consigue |
|---|---|
| **CPU y tarjeta trabajan a la vez** | El título sigue preparando fotogramas mientras la tarjeta trabaja en los anteriores, en lugar de detenerse en cada envío. |
| **Los datos de cada dibujo llegan sin parar el fotograma** | Reduce una espera que se llevaba hasta una cuarta parte de cada fotograma en mundo abierto. |
| **Solo viaja lo que cambió** | Entre la memoria del título y la tarjeta se mueve lo que de verdad cambió en ese fotograma, no bloques enteros. |
| **Las texturas se suben sin tirones** | La subida de texturas tiene un tiempo acotado por fotograma: llegan repartidas en lugar de congelar la imagen al entrar en una zona nueva. |
| **Pipelines en segundo plano** | Los pipelines se compilan fuera del hilo del juego, y un fotograma espera por ellos un tiempo acotado. Uno lento ya no detiene un fotograma tras otro: antes, uno solo podía parar 17 seguidos casi medio segundo cada uno. |
| **Esperas compartidas entre hilos** | Los hilos que graban el fotograma comparten las esperas en vez de sumarlas: una pausa de 2,5 s por fotograma al entrar en el mundo queda en medio segundo como mucho. |
| **La segunda partida arranca hecha** | Los shaders traducidos y los pipelines se guardan en disco. Lo que una partida ya preparó, la siguiente no lo repite. |
| **FSR y generación de fotogramas del PC** | El título usa el escalado y la generación de fotogramas de AMD para PC, con resolución de salida, versión y nivel de calidad elegibles desde el lanzador. |

## Medir en vez de suponer

Cada partida deja un registro con el reparto del fotograma, la memoria de la tarjeta minuto a minuto y lo que esperó cada hilo. El lanzador conserva los de las diez últimas partidas.

```powershell
cargo xtask log
```

```powershell
cargo xtask compare
```

`log` resume la última partida en unas líneas. `compare` pone dos partidas lado a lado.

El panel de estadísticas (F3) muestra en pantalla los FPS, la gráfica de tiempo por fotograma, el uso de CPU por núcleo y qué ocupa la memoria de vídeo y la RAM.

Si quieres ayudar a mejorar Zip, el lanzador puede enviar el registro al terminar cada partida. Está desactivado hasta que lo marques, y antes de enviarlo quita las rutas de tu carpeta de usuario, del juego y del proyecto.

## Empezar

Necesitas Windows 10 u 11 (con el runtime WebView2, que Windows 11 ya trae), [Rust](https://rustup.rs) y tu propio volcado del título.

1. Copia `zip.example.toml` a `zip.toml` y apunta `game_dir` a tu volcado, fuera del repositorio.
2. Ejecuta `build.cmd`. Compila Zip y el lanzador y descarga las DLL de FidelityFX.
3. Abre `zip-launcher.exe`, elige el juego, pulsa «Precargar shaders» y espera a que la pantalla de carga termine. Después elige resolución, FSR y consola (Series S o Series X) e inicia.

El repositorio no contiene ni acepta archivos del título: `cargo xtask policy` lo comprueba en cada commit.

> [!NOTE]
> Zip está hecho para tarjetas AMD RDNA. En NVIDIA e Intel arranca, pero puede haber pantallas en negro o cierres antes de entrar en escena.

## Créditos

FidelityFX es de AMD y se distribuye bajo su licencia: [third_party/AMD-FidelityFX-SDK-LICENSE.md](third_party/AMD-FidelityFX-SDK-LICENSE.md).

## Licencia

[GPL-3.0-or-later](LICENSE).
