# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Дерево чертежа (подписи, модификаторы, размеры), inline-редактор надписей и фиксы видов (`feat/drawing-tree-callouts`).** На ветке `feat/drawing-tree-callouts` реализовано:
- **Дерево чертежа и фокус:** реальные подписи видов (`Выносной Б (2:1)`, `Доп. вид А ↺`, `Местный вид А`, `Разрез А–А`), кликабельные подстроки подписей, модификаторов (`Обрыв`, `Разрыв #N`, `Местный разрез #N`) и размеров; клик центрирует холст и подсвечивает элемент, двойной клик по модификатору открывает его редактирование.
- **Доп. надписи и inline-редактор:** поле `note` на всех 8 типах размеров (`mcadr-drawing` + `mcadr-model`, с пересчётом ширины и PDF) и `DimensionLabelMark` (плюс фикс сдвига индексов размеров на развёртках); двойной клик и ПКМ по надписи вида или размера на чертеже открывает всплывающий мини-редактор прямо под надписью (`2 места`, `по месту`, `Enter`/`Esc`, `Ctrl+Z`).
- **Геометрия и UX видов:** распознавание кругов, точных дуг, осевых и силуэтов цилиндров/конусов/торов на наклонных видах (`axis_parallel_to_view` / `axis_perpendicular_to_view` в `mcadr-brep/src/orthographic.rs`), компактный штрихпунктир с крестом по центру на малых диаметрах (`radius < 6 мм`), `Tab` (смена стороны в `CropTool` и оси в `PartBreakTool`) + завершение по клику / замыканию контура / `Enter` и автозакрытие в `view_tools`, исправление 2D-габаритов проекции для волнистой линии обрыва и поворота доп. вида.

## Следующий шаг

- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json` (местный вид, сложный разрез, местный разрез, разрыв) и закрыть чекбокс ручной приёмки.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **Подложка этап 2 ([план](status/underlay-trace.md)):** Этапы 1–2 влиты (#449); Этапы 3–4 готовы на ветке `feat/underlay-pdf-crop` (PDF-подложка на `hayro`/`hayro-interpret`, выбор страницы/DPI, кадрирование `Mode::Crop`, прямой импорт векторов `import_sketch_pdf`, кэшируемая осевая трассировка `mcadr-ops::trace` + `trace_underlay` с пипеткой, живой маской, ROI и режимом одного контура, тесты + `egui_kittest`, `scripts/check.sh` зелёный); следующий шаг — `win-build`, ручная приёмка на реальном скане (PDF/PNG) и PR.
- **Слои в эскизе ([план](status/sketch-layers.md)):** 16/16 влито в `main` (#447).
- **Производительность эскиза ([план](status/sketch-perf.md)):** Этапы 0–4 и аудит влиты (#444, #445, #446); остался тест на Windows 7 у коллег.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** 32/32; приёмка в Windows. **Эскиз ([план](status/sketch-usability.md)):** приёмка этапов 1–3 в Windows. **Гибка деталей ([план](status/part-bending.md)):** сверить и начать этап 1.

## Влито в `main`

- **Слои в эскизе:** #447 (`SketchLayer`, панель «Слои», фильтр `Extrude`, импорт DXF со слоями).
- **Производительность эскиза:** #444 (`status/sketch-perf.md`), #445 (рендеринг, `DragSketch`, разреженный `J Jᵀ` + skyline `L D Lᵀ`), #446 (фиксы по аудиту: `solve_incremental`, `DragSketch`, `cancel_drag`, `topology_gen`, пропуск 3D `paint_frame`).
- **UI/UX и виды:** #443 (дерево чертежа, inline-надписи, наклонные круги), #442 (авторазвёртка без `unfold`, `Ctrl+D`, тёмная тема чертежей, `Delete`, `S`/`ы`, интерактивный доп. вид по ребру, авторазмещение и перетаскивание выносок/стрелок/надписей), #440 (7 команд видов, D510), #422, #423, #417, #420.
- **Планы:** #441 (`status/sketch-layers.md`), #439 (`status/smart-view.md`).
- **Релиз 0.6.4 и CI:** #431–#438. **Раскладка DXF:** #425, #427, #429, #430. **Эскиз:** #426, #428. **Умный размер (D503):** #413, #416. **ЕСКД (#397–#411)**, **Отрисовка (#405)**, ядро оформления D502.

## Проверки

- `feat/underlay-pdf-crop`: `scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `model-hashes.json`, `determinism-check` 1/4/16).
- `feat/sketch-bezier`: `scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `model-hashes.json`, `determinism-check` 1/4/16); `win-build` (`c394494b0`) принят автором в Windows.
- `feat/sketch-layers`: `scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `model-hashes.json`, `determinism-check` 1/4/16); `win-build` (`995e44e61`) принят автором в Windows.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
