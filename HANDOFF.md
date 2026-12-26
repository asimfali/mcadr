# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Чистка наследия `datum` (`chore/cleanup-datum-legacy`).**
- Форматы файлов переведены на `mcadr/1`, `mcadr-drawing/1`, `mcadr-lesson/1` с обратной совместимостью на чтение старых `datum/*` (добавлены unit-тесты обратной совместимости); 126 JSON-фикстур (`tests/models`, `examples`, `tests/drawings`, `lessons`) обновлены.
- Ключи `eframe::Storage` в `mcadr-view` (`app.rs`, `app/native_windows.rs`) переведены на `mcadr_*` с мягкой миграцией при чтении со старых `datum_*` / `datum_rules_window`.
- Переименованы иконки `assets/icon/mcadr.{png,ico}` (`build.rs`, `wix/mcadr.wxs`, `app.rs`), sidecar-заметки STEP/DXF (с очисткой старых заметок), заголовок STEP, PDF CMap, хеш листа, `egui::Id`, wgpu labels, описания `Cargo.toml`, скрипты/CI (`MCADR_OCP_PYTHON`/`MCADR_WIN`/`MCADR_NO_UPDATE_CHECK` с fallback на `DATUM_*`), скиллы, промпты `.opencode/agent/`, `LICENSE-MIT` и документация.
- Не тронуты инженерный термин `datum_plane` (`work_axis`), legacy-fallback в `workspace.rs` и исторические записи (`decisions.md`, `status/`, `README*.md`).

## Следующий шаг

- **Приёмка и PR `chore/cleanup-datum-legacy`:** коммит, при необходимости проверка `win-build` в Windows, PR в `main`.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json` (местный вид, сложный разрез, местный разрез, разрыв) и закрыть чекбокс ручной приёмки.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **Слои в эскизе ([план](status/sketch-layers.md)):** 16/16 влито в `main` (#447). **Подложка этап 2 ([план](status/underlay-trace.md)):** влито в `main` (#450).
- **Производительность эскиза ([план](status/sketch-perf.md)):** Этапы 0–4 и аудит влиты (#444–#446); остался тест на Windows 7 у коллег.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** 32/32; приёмка в Windows. **Эскиз ([план](status/sketch-usability.md)):** приёмка этапов 1–3 в Windows. **Гибка деталей ([план](status/part-bending.md)):** сверить и начать этап 1.

## Влито в `main`

- **Подложка этап 2:** #450 (PDF-подложка, кадрирование, прямой импорт векторов PDF, осевая трассировка, профили округления).
- **Слои в эскизе:** #447. **Производительность эскиза:** #444–#446. **UI/UX и виды:** #440, #442, #443. **Планы:** #439, #441. **Релиз 0.6.4 и CI:** #431–#438. **Раскладка DXF:** #425, #427, #429, #430. **Эскиз:** #426, #428. **Умный размер (D503):** #413, #416. **ЕСКД (#397–#411)**, **Отрисовка (#405)**, ядро оформления D502.

## Проверки

- `chore/cleanup-datum-legacy`: `bash scripts/check.sh` — все проверки зелёные (`ctx-cost`, install-скрипты, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `determinism-check tests/models`).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
