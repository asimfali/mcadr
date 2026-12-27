# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка деталей: `mcadr-bends`, правила гибки, настраиваемые таблицы гибки и единые настройки «Деталь» (`feat/part-bending-rules-and-table`, [план](status/part-bending.md), D512–D514).**
- План `status/part-bending.md` завершён (32/32; ручная приёмка в Windows пройдена автором, открывается PR, далее релиз `0.6.5`):
  - **`mcadr-bends`**: отдельный крейт технологической логики гибки (`Equipment` с `allowed_materials`, общие справочники `DieTool`/`PunchTool`, упорядоченные `BendRule`/`BendRuleCondition` с мультивыбором `materials`, обратная совместимость со старым полем `"material"`, настраиваемые шаблоны `BendTableTemplate` — «Простой» по умолчанию и «Производство (Macros)», `auto_insert_bend_table`, парсер метаданных `bend.*`, `resolve_bend_groups`, `format_gost_number`).
  - **`mcadr-drawing`**: `TableTemplate::auto_merge`, `merge_adjacent_cells()`, `default_bend_table_template()` / `library/table/bends.json`, размещение таблицы строго по ширине основной надписи встык к её верхней границе (`title_block_rect`, `title_block_width_mm`, `append_table_above_title_block`).
  - **`mcadr-model`**: `FlatSettings` (`bend_overrides`, `rules`), `Session`/`DrawingPreview::set_bending_config`, `flats_report`, `TableSource::Bends`, автовставка таблицы гибки на листы с развёрткой и ручной переключатель `DrawingSession::set_sheet_bend_table`, доработанные отметки гибов и `ЛС (N)` без столкновений с дугами/размерами/таблицей.
  - **`mcadr-view`**: **Настройки → Деталь** объединяет Материалы (`library/material`), Правила листа (`library/rule`) и Гибку (Оборудование, Инструмент, Правила с мультивыбором материалов из библиотеки, Таблица гибки с редактором шаблонов); в отдельном чертеже добавлена секция **Оформление → Таблицы → Таблица гибки**; в **Настройки → Интерфейс** добавлена опция `ui.reopen_last_files` (`last_session.json`); универсальное авторасширение обрезанных колонок в `table::Editor::show`.

## Следующий шаг

- Слияние PR `feat/part-bending-rules-and-table` автором → релиз **0.6.5** (`/release`).
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Гибка деталей (этапы 3–4, D512–D513):** #453, #454. **Чистка `datum`:** #452. **Библиотека и тёмная тема развёртки (D511):** #451. **Подложка этап 2:** #450. **Слои в эскизе:** #447.

## Проверки

- `feat/part-bending-rules-and-table`: `scripts/check.sh`, `ctx-cost`, `determinism-check tests/models`, ручная приёмка в Windows (`win-build.sh`, коммит `38d77309`) пройдена автором.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
