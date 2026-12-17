# AURA OS — Contexto Ejecutivo del Proyecto

## 1. Objetivo actual
Consolidar la versión local **AURA OS v6.5.0** (aún sin `git push` ni publicación en GitHub) con las **8 mejoras/correcciones clave** más la **reparación del instalador nativo Android (WSA) en AuraAPK**: `AuraShell-Setup.exe` v6.5.0 (`207,115,249` bytes, `AURAPAYL`) y `dist/AuraOS-v6.5.0-Windows-x64.zip` ya empaquetados y desplegados en local.

## 2. Arquitectura y stack clave
- **Repo principal (`D:\AURAOS`)**: Shell de escritorio 100% Rust (`edition 2021`, Windows x64, D2D/D3D11/Win32).
  - **Shell y UI**: `src/main.rs`, `src/shell_actions.rs`, `src/shell_timers.rs`, `src/shell_windows.rs`, `src/win32_shell.rs`, `src/win_events.rs`, `src/ui_state.rs`, `src/ui_topbar.rs`, `src/ui_dock.rs`, `src/ui_bloom_dock.rs`, `src/ui_bloom_notch.rs`, `src/ui_control_center.rs`, `src/ui_radio_popover.rs`, `src/ui_launchpad.rs`, `src/ui_widgets.rs`, `src/ui_desktop_clock.rs`.
  - **Sub-sistemas**: audio (`src/audio.rs`), radios BT/Wi-Fi (`src/radios.rs`), captura/grabación (`src/screen_recorder.rs`, `src/wgc_engine.rs`, `src/bin/aura_shot.rs`), fondos GPU aislados (`src/wallpaper.rs`, `src/bin/aura_wallpaper.rs`, `src/waves_gpu.rs`, `src/holo_mosaic_gpu.rs`, `src/reactbits_gpu.rs`), motor de miniaturas PDF (`src/pdf_engine.rs`) + visor/editor externo **PdfCraft v0.23.2** (`D:\AuraPdfCraft\` → `AuraPDF.exe`), transferencia LAN (`src/aura_share.rs`, `src/quickshare.rs`, `src/ui_aurashare.rs`), instalador standalone (`src/bin/aura_setup.rs`, `build.ps1`).
- **Repos hermanos del ecosistema**:
  - `D:\AuraBeats` — DAW (fork GPL-3.0 de Lemon Studio en Rust, compilado con `stable-x86_64-pc-windows-gnu` + `D:\AuraBeats\.winlibs\mingw64\bin`).
  - `D:\AURAvocal` — Plugin vocal VST3/CLAP en Rust (`nih-plug` + `femtovg`).
  - `D:\AuraSpotifast` — Cliente Spotify nativo (`AuraSpotify.exe`, auto-updater `app/aura_spotifast_autoupdate.ps1`).
  - `D:\AuraFiles`, `D:\AuraTube`, `D:\AuraYTM`.
- **Despliegue local**: `%LOCALAPPDATA%\AuraShell`, `%LOCALAPPDATA%\AuraBeats`, `%LOCALAPPDATA%\Programs\Common\{VST3,CLAP}`.

## 3. Estado actual (Completado)
- **v6.4.0 publicada (`88155f8`)**: foco en primer plano al abrir previews del dock, tecla Windows abriendo Launchpad de Aura, AuraShare (ventana estilo AirDrop/Quick Share + menú contextual global), optimizaciones de CPU/RAM.
- **Auditoría post-v6.4.0 aplicada en local (sin `git push`)**:
  - Eliminación de ventanas negras minimizadas abajo a la izquierda (`SPI_SETMINIMIZEDMETRICS` + `ARW_HIDE` + `IsIconic` guard).
  - Fondos de pantalla robustecidos para instalaciones limpias (Win11 24H2+ Raised `Progman` y `WorkerW`, `WS_CHILD`, monitores con offset negativo, fallback D3D11/WARP, 18/18 shaders HLSL verificados).
  - Indicador de porcentaje de batería para portátiles en TopBar clásico, Bloom Notch (idle/música/Command Center), Control Center y widget Monitor.
  - Arreglo de widgets de escritorio que desaparecían al hacer clic en el escritorio y parpadeaban al arrastrar (`position_desktop_widget()`, `WM_WINDOWPOSCHANGING`, `SWP_NOZORDER`).
- **AuraBeats restaurado y optimizado (en local, sin `git push`)**:
  - Compilados e instalados los **28 plugins** VST3 + CLAP junto con `AURAvocal` (**29 plugins totales** en `%LOCALAPPDATA%\Programs\Common\{VST3,CLAP}`).
  - Micrófono de ultra-baja latencia: captura WASAPI nativa (`eCapture` `IAudioClient3`/Exclusive + MMCSS `"Pro Audio"`), salida `IAudioClient3` automática (`480` frames / `10 ms` en compartido; `144` frames / `3.0 ms` en Exclusive), margen de feeder reducido (`1–2 ms`) + MMCSS `"Pro Audio"`, y bypass de PDC en pistas con micrófono monitoreado en vivo.
- **Grabador de pantalla fluido en `AuraShot` (Punto #1 completado en local, sin `git push`)**:
  - `src/wgc_engine.rs`: WGC nativo en el **mismo** `ID3D11Device` (`CreateFreeThreaded` con 3 buffers y sin copias/Flush dentro de `FrameArrived`), eliminando la contención cross-device.
  - `src/screen_recorder.rs`: pool NV12 rastreado con `IMFTrackedSample` + `IMFAsyncCallback` (16–32 superficies sin sobrescrituras en vuelo), `MFCreateVideoSampleFromSurface(None)` + `MFCreateDXGISurfaceBuffer`, verificación activa de `NVIDIA H.264 Encoder MFT`, pacing CFR sin huecos con duración diferida de 1 frame, temporizador `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` y limpieza de MP4 vacíos. Verificado a `1920x1080 @ 60 FPS` con `max_gap_ms=16.67` y sync A/V `0.00 ms` inicio / `5.33 ms` fin.
- **Cambio de salida de audio y conmutación inmediata en `AuraSpotify` (Punto #2 completado en local, sin `git push`)**:
  - `src/audio.rs`: añadido fallback `IPolicyConfigVista`, ejecución MTA segura (`run_on_mta_or_inline`), verificación de que tanto `eConsole` como `eMultimedia` cambian al dispositivo elegido, lectura por `eConsole` y señal IPC atómica en `%LOCALAPPDATA%\AuraShell\ipc\audio_output_changed.txt`.
  - UI de AuraOS (`src/ui_state.rs`, `src/shell_actions.rs`, `src/shell_timers.rs`, `src/shell_windows.rs`, `src/ui_control_center.rs`, `src/ui_bloom_notch.rs`): guardia `audio_switch_guard_until` (1200 ms) frente a telemetría atrasada, refresco al abrir Bloom Notch y hasta 6 dispositivos en Control Center / 5 dinámicos en Bloom Notch.
  - `D:\AuraSpotifast` (`src/aura_ipc.rs`, `src/sink.rs`): detección rápida de `audio_output_changed.txt` en `RodioSink::start()`, `open_if_needed()` y `write()` para liberar el dispositivo anterior y reabrir el nuevo predeterminado de Windows en <150 ms.
- **Reemplazo de `AuraPDF` por `PdfCraft v0.23.2` (completado en local, sin `git push`)**:
  - Descargada y desplegada la release oficial estable `storytold/pdfcraft v0.23.2` en `D:\AuraPdfCraft\` y como `AuraPDF.exe` (`248,588,144` bytes) con modelos OCR offline (`models\text-detection.onnx`, `models\text-recognition.onnx`) y atribuciones (`AuraPDF-LICENSE.txt`) en `D:\AURAOS\app\` y `%LOCALAPPDATA%\AuraShell\`.
  - Protegido en `src/bin/aura_builder.rs` para no sobrescribirlo con el stub `src/bin/aura_pdf.rs`, excluido de `window_styler.rs`, enlazado en `win32_shell.rs`, `system.rs`, `ui_overview.rs`, `aura_settings.rs` y `aura_setup.rs` (con `src/pdf_engine.rs` intacto para vistas previas en `AuraFiles`).
- **Previsualización rápida y ventanillas con clic derecho de Wi-Fi y Bluetooth (completado en local, sin `git push`)**:
  - `src/radios.rs`: banda Wi-Fi (`2.4/5/6 GHz`), escaneo activo `WlanScan`, y descubrimiento/conexión Bluetooth nativa (`bthprops.cpl` + BLE `BluetoothLEAdvertisementWatcher`).
  - `src/ui_radio_popover.rs`, `src/ui_topbar.rs`, `src/ui_control_center.rs`, `src/ui_bloom_notch.rs`: previsualización directa de redes Wi-Fi y dispositivos Bluetooth en **Bloom** (Isla Centro de Control) y **Aura clásico** (TopBar con iconos separados Wi-Fi/BT + Centro de Control), más ventanilla flotante con clic derecho animada con resorte interrumpible desde el origen del clic y cierre no bloqueante.
- **Widget de hora y ubicación robusta en cualquier dispositivo (completado en local, sin `git push`)**:
  - `src/renderer.rs`: detección de `Segoe UI Variable Display` con fallback automático a `Segoe UI` en Windows 10 o builds sin fuentes modernas, ajuste de `Clock72Light` (`64px`, peso `350`) y exclusión de elipsis (`SetTrimming`) en dígitos de reloj/temperatura.
  - `src/system.rs`: geolocalización nativa WinRT (`Windows.Devices.Geolocation::Geolocator`) + geocodificación inversa (BigDataCloud + Nominatim), respaldo IP de 5 proveedores (`ipwho.is`, `get.geojs.io`, `ipinfo.io`, `ipapi.co`, `ip-api.com`), formato unificado 12h/24h (`format_local_clock_parts`) y respaldo offline por zona horaria (`GetDynamicTimeZoneInformation`).
  - `src/shell_timers.rs`, `src/shell_actions.rs`, `src/ui_widgets.rs`, `src/ui_desktop_clock.rs`: redibujo inmediato al descubrir el escritorio (`desktop_covered` `true -> false`), reintento rápido de ubicación al conectar a Internet (cada 20 s si falta), cache inicial inmediato en `AppState`, ciudad priorizada antes de la condición del clima y clic en la ubicación para refrescar (`RefreshWeather`).
- **Barra de tareas / Dock personalizable en Clásico y Bloom (completado en local, sin `git push`)**:
  - `src/models.rs` (`PinnedDockApp`, `CustomItemsStore::pinned_dock_apps`, `dock_pins_initialized`): persistencia JSON compatible hacia atrás en `custom_items.json`, sembrado único de accesos por defecto, deduplicación por ruta/nombre/stem, tope de 16 accesos, reordenamiento y restauración.
  - `src/ui_dock.rs`, `src/ui_bloom_dock.rs`: `build_middle_entries` alimenta tanto el Dock clásico como el Bloom Dock con accesos fijados persistentes sin duplicar ventanas abiertas; menú contextual dinámico (`DOCK_MENU_W=264`) con **Fijar en el Dock**, **Quitar del Dock**, **Mover antes / Mover después**, **Añadir app personalizada...** (`.exe`/`.lnk`/`.url`/`.bat`/`.cmd`), **Restaurar accesos predeterminados**, y clic derecho en el botón Launchpad para añadir apps al Dock.
  - `src/ui_launchpad.rs`, `src/shell_actions.rs`, `src/shell_timers.rs`: indicador visual de fijado en tiles del Launchpad, clic derecho para fijar/quitar directamente, botón superior **"+ Fijar app"** y prewarm de iconos al arranque y al fijar.
- **Filtros por categoría y letra en Launchpad (completado en local, sin `git push`)**:
  - `src/models.rs` (`LaunchpadCategory`, `launchpad_initial_bucket`, `launchpad_sort_key`, `launchpad_app_matches_category`): 8 tipos (`Todas`, `AuraOS`, `Apps`, `Juegos`, `Dev / IA`, `Media`, `Sistema`, `Fijadas`) e inicial normalizada `A–Z`/`#` con plegado de tildes/diacríticos.
  - `src/ui_launchpad.rs`, `src/ui_state.rs`, `src/shell_actions.rs`, `src/shell_windows.rs`, `src/shell_timers.rs`, `src/main.rs`: selector segmentado animado con `Spring::ui_snappy`, barra alfabética interactiva combinable con categoría y buscador, ordenación A–Z, estado vacío con restablecimiento en un clic y soporte de tecla `Esc` para limpiar filtros activos antes de cerrar.
- **Spotify AI DJ / DJ Livi en `AuraSpotify` (`D:\AuraSpotifast`, completado en local sin `git push`)**:
  - `src/app.rs` (`start_play`): eliminada la captura forzosa hacia `librespot` cuando **Spotify Soloist** está habilitado; ahora enruta `spotify:playlist:37i9dQZF1EYkqdzj48dyYq` hacia Soloist (respetando claves DRM oficiales en cuentas bloqueadas en `librespot` con `error audio key 0 1`) y mantiene `librespot` parcheado cuando Soloist está desactivado.
  - `src/soloist/protocol.rs`, `src/backend.rs`, `src/aura_dj.rs`: comando directo WS `{"command":"play","uri":...}` para contexto DJ independientemente de Autoplay, registro de errores Soloist y fallback automático hacia Web API y Connect state service (`sonos::command`), detección de URIs `hm://lexicon/` y `spotify:lexicon:`, y tarjeta de diagnóstico dinámica en `draw_dj_page`. Desplegado en `D:\AURAOS\app\AuraSpotify.exe` y `%LOCALAPPDATA%\AuraShell\AuraSpotify.exe`.
- **Instalador/reparación nativa Android WSA en `AuraAPK` (completado y reempaquetado en `v6.5.0` local, sin `git push`)**:
  - `src/apk_engine.rs`: verificación de integridad real del paquete WSA (`RuntimeKind::WsaCorrupted` + `%LOCALAPPDATA%\AuraWSA`), prioridad al alias MSIX `WindowsApps\WsaClient.exe` (evita error `gfxstream_backend.dll`), manejo de `127.0.0.1:58526 unauthorized`, espera limpia tras arranque de WSA (9 s) y auto-reinicio único a ventana `wsa://com.android.settings` tras 10 s de bloqueo para desbloquear `AdbPromptRedirector` y mostrar el diálogo de permiso ADB.
  - `src/bin/aura_apk.rs` y `src/bin/aura_setup.rs`: interfaz de reparación/autorización WSA y protección de `android\wsa` heredado durante desinstalaciones.
- **Actualizador directo sin bucles ni múltiples instancias (completado y reempaquetado en `v6.5.0` local, sin `git push`)**:
  - `src/bin/aura_setup.rs`: mutex único `AuraOS_Setup_SingleInstance_v1`, flag `--source-dir`, omisión del payload embebido desactualizado en auto-actualización (`should_skip_embedded_payload_for_self_update`) priorizando `--source-dir` / `SourceDir` / GitHub.
  - `src/updater.rs` y `src/shell_actions.rs`: `UPDATE_TRIGGERED_IN_PROCESS`, deduplicación por `(Version, BuildNumber)` en `spawn_update_watcher()`, selección de `AuraShell-Setup.exe` junto al `SourceDir` y sincronización local de `AuraShell-Setup.exe` (`207,136,732` bytes) + `version.json`.

## 4. Decisiones y reglas importantes
- **Entorno**: Windows PowerShell 5.1 (usar `;` y comprobar `$LASTEXITCODE`; no usar `&&` ni `||`).
- **NO sobrescribir `D:\AURAOS\app\AuraFiles.exe` (`55,035,904` bytes)**, **`D:\AURAOS\app\AuraPDF.exe` (`248,588,144` bytes, `PdfCraft v0.23.2`)** ni **`D:\AURAOS\app\AuraSpotify.exe` (`39,201,792` bytes)**: jamás reemplazarlos con los stubs antiguos al recompilar/empaquetar.
- **No hacer `git push` ni publicar releases** sin autorización explícita del usuario.
- **Compilación de `D:\AuraBeats`**: requiere toolchain `stable-x86_64-pc-windows-gnu`, `PATH` con `D:\AuraBeats\.winlibs\mingw64\bin`, `LIBCLANG_PATH` apuntando a esa carpeta, y `CARGO_TARGET_DIR=D:\AuraBeats\target` (sin prefijo UNC `\\?\`) al ejecutar `bundle-plugins`.
- **Compilación de `D:\AuraSpotifast`**: compila y pasa pruebas en Windows con `--no-default-features --features soloist-native-audio` (omite `milkdrop`/`projectm-sys` que requiere `vcpkg`).
- **Diseño UI**: aplicar las skills de diseño cargadas (`apple-design`, `emil-design-eng`, `animate`, `choreograph`, `interrupt-ui`) en nuevos popovers, menús y controles interactivos.
- **Integridad de widgets**: nunca usar `HWND_BOTTOM` directo; usar `position_desktop_widget()` para mantenerlos entre escritorio y ventanas normales.

## 5. Próximos pasos (Pendientes)
Lista priorizada de los puntos restantes de la nota de cambios para **AURA OS**:
Las **8 tareas** del roadmap quedan completadas y desplegadas en local. Pendiente solo si el usuario autoriza:
1. Pruebas finales en vivo por el usuario (WSA ADB con el aviso de permiso tras el reinicio automático y confirmación de actualización en 1 sola pasada sin bucles) y, cuando dé luz verde, publicar en GitHub (`git push` / Release). *(No ejecutar `git push` sin confirmación explícita)*
