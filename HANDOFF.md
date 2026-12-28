# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка и оформление развёртки в чертежах и PDF (`fix-pdf-bend-line-styles`).**
- Реализовано, проверено (`scripts/check.sh` и `win-build.sh`), открывается PR:
  - **Паритет линий гиба и настроек гибки в PDF** (`mcadr-model`, `mcadr-view`): добавлен `DrawingRenderSettings` (`flat_bend_line_types` + `bending_config`), проброшен в `run_drawing_with_settings`, `write_pdf_files_with_settings`, `Session` и воркер `mcadr-view` (`Request::SetFlatDisplay`).
  - **Упрощённая таблица гибов (4 колонки) + автообразмеривание гибов / упор из `Macros`** (`mcadr-bends`, `mcadr-model`, `mcadr-view`): добавлена 4-я колонка `R сгиба, мм` в шаблон «Простой», чистый детерминированный `compute_flat_bend_dimensions` (упор), семантическое поле `"backgauge"` (`Упор, мм`), настройка `PartBendingConfig::auto_dimension_bends` (по умолчанию `false`) и чекбокс в **Настройки → Деталь → Развёртка**.
  - **Шаговая гибка («вальцовка гранями») и вальцовка** (`mcadr-ops`, `mcadr-bends`, `mcadr-model`, `mcadr-view`): непрерывная авто-нумерация серий (`>= 3` параллельных равношаговых гибов) в `apply_bend_orders`, сворачивание в одну строку таблицы (`1-8`, упор = шаг), группировка бейджей и редактора порядка гибов на вкладке «Развёртка», 3 размера серии на развёртке (край до 1-го `*`, шаг `*`, `N×шаг=длина`); для вальцовки (`BendKind::Rolled` или `R > 10 мм`) в `Примеч.` остаётся `"-"` с горизонтальным слиянием 7 колонок `Матрица..Примеч.`, для обычных гибов — `Упор=... мм`.
  - **Перетаскивание таблицы гибов вручную по листу** (`mcadr-drawing`, `mcadr-model`, `mcadr-view`): `append_table_at` с клампом в рамку, метаданные `drawing.bend_table_origin` с undo/redo и сохранением в PDF, перетаскивание мышью с предпросмотром и сбросом двойным кликом / через ПКМ.
  - Обновлены описание и теги репозитория `asimfali/mcadr` на GitHub (CAD/CAM).

## Следующий шаг

- Слияние PR `fix-pdf-bend-line-styles` автором.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Трассировка подложки и привязка кадрирования:** #457. **Релиз 0.6.5:** #456. **Гибка деталей (D514):** #455, #454, #453. **Подложка этап 2:** #450.

## Проверки

- `fix-pdf-bend-line-styles`: `scripts/check.sh` (fmt, clippy `-D warnings`, все тесты, `determinism-check`, STEP read-back OpenCASCADE) и `win-build.sh` пройдены.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
