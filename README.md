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

La consola tiene memoria unificada: la CPU y la GPU leen los mismos bytes. En el PC no, así que casi todo el coste está en mantener copias de la memoria del título en la tarjeta y devolver lo que escriben los shaders. Ahí se centra este fork.

## En qué se diferencia de otros forks

No hay todavía una comparativa lado a lado con otros forks. Las cifras de abajo son de ejecuciones propias o del fork donde se midió el cambio, y se indica cuál.

### Memoria de vídeo

| Qué | Efecto |
|---|---|
| **Presupuesto por tamaño de tarjeta** (8, 12, 16, 24 GB), leído del sistema en cada decisión | Los límites de texturas y copias siguen al presupuesto que da Windows, no a un valor fijo. |
| **Texturas en bloques de 64 MiB** | Una asignación propia cuesta unos 310 µs; cortada de un bloque, 6 µs (RX 7900 XTX). |
| **Solo los niveles que se ven** | En una partida, 3,5 GB en la tarjeta para texturas que enteras ocuparían 21,9 GB. |
| **Nada nuevo por encima del presupuesto** | Las copias dejan de crecer y los bloques dejan de crearse al llegar al presupuesto. Una RX 7700 XT se quedaba 0,5 GB por encima durante toda la partida. Nuevo en 0.2.0, sin medir aún. |
| **Borroso antes que negro** | Con la tarjeta llena, una textura se sube sin sus niveles mayores (portado de Zip-NVIDIA). |

### Tiempo de fotograma

| Qué | Efecto |
|---|---|
| **Envíos por adelantado con un hilo de relevo** | El hilo que envía no espera a la tarjeta en cada envío; otro hilo trae lo que escribieron los shaders. |
| **Constantes rellenadas en la tarjeta** | Evita una espera que medía 25–30 ms de un fotograma de 105 ms. Activo por defecto desde 0.2.0, sin medir aún. |
| **Memoria del título leída en su sitio** | Las ventanas en memoria privada no se copian. Medido en Solarpancake/VIctory-7700XT: CPU de 34,6 a 26,3 ms por fotograma. |
| **12 ms por fotograma para subir texturas** | Eran 250 ms. Medido en EpicCrash05/victory-amd-6700xt: fotograma mediano 5 ms más corto; las texturas nuevas tardan algo más en verse. |
| **Un pipeline que no está hecho se espera una vez** | Con la caché vacía, un solo pipeline de cómputo detenía 17 fotogramas seguidos 400 ms cada uno. |
| **Presupuesto de espera compartido entre hilos** | Cinco hilos esperaban medio segundo cada uno: 2,5 s por fotograma mientras se hacían pipelines. |
| **Shaders y pipelines guardados en disco** | La segunda partida no traduce ni compila lo que ya hizo la primera. |

### Medir en vez de suponer

Cada partida deja un registro con el reparto del fotograma, la memoria de la tarjeta minuto a minuto y lo que esperó cada hilo.

```powershell
cargo xtask log
```

```powershell
cargo xtask compare
```

`log` resume la última partida en unas líneas. `compare` pone dos partidas lado a lado y dice qué hace injusta la comparación. El lanzador conserva los registros de las diez últimas.

## Empezar

Necesitas Windows 10 u 11, [Rust](https://rustup.rs) y tu propio volcado del título.

1. Copia `zip.example.toml` a `zip.toml` y apunta `game_dir` a tu volcado, fuera del repositorio.
2. Ejecuta `build.cmd`. Compila Zip y el lanzador y descarga las DLL de FidelityFX.
3. Abre `zip-launcher.exe` y elige resolución, FSR y consola (Series S o Series X).

El repositorio no contiene ni acepta archivos del título: `cargo xtask policy` lo comprueba en cada commit.

> [!NOTE]
> Zip está hecho para tarjetas AMD RDNA. En NVIDIA e Intel arranca, pero puede haber pantallas en negro o cierres antes de entrar en escena.

## Créditos

Parte del trabajo de rendimiento viene de otros forks, citados en el código junto a cada cambio: codec-d/cool_fox (presión de memoria del PC), Zip-NVIDIA (niveles bajo presión), Solarpancake/VIctory-7700XT, EpicCrash05/victory-amd-6700xt y elaboratecl/VIctory-AMD-4K.

FidelityFX es de AMD y se distribuye bajo su licencia: [third_party/AMD-FidelityFX-SDK-LICENSE.md](third_party/AMD-FidelityFX-SDK-LICENSE.md).

## Licencia

[GPL-3.0-or-later](LICENSE).
