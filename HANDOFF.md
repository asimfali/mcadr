# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка деталей: `mcadr-bends`, правила гибки, таблица Macros и отметки `ЛС (N)` (`feat/part-bending-rules-and-table`, [план](status/part-bending.md), D512–D514).**
- Этапы 3 и 4 (порядок гибки, ориентация развёртки, симметрия в ядре) влиты в `main` (#453, #454).
- Этапы 1, 2, 5 и 6 реализованы (31/32 пункта плана; осталась только ручная приёмка в Windows):
  - **`mcadr-bends`** (новый крейт технологической логики гибки, отделён от геометрии `mcadr-ops` и ядра чертежа `mcadr-drawing`): `Equipment`, общие справочники `DieTool`/`PunchTool`, упорядоченные `BendRule`/`BendRuleCondition`, `PartBendingConfig::validate`, парсер `BendMetadataOverride::from_node_metadata` (`bend.kind`/`equipment`/`tooling`/`order`/`note`), `resolve_bend_groups` (приоритет: метаданные гиба → правила детали → общие правила + диагностика), `format_gost_number` и `ResolvedBend::table_fields`.
  - **`mcadr-drawing` + `library/table/bends.json`**: `TableTemplate::auto_merge`, `merge_adjacent_cells()` (слияние смежных одинаковых ячеек, включая `-`, раздельно в шапке и теле), шаблон Macros по умолчанию `default_bend_table_template()` (12 колонок = 185 мм, 3-строчная шапка, ГОСТ тип B 2,5 мм курсив, семантические поля `{order}`..`{note}`).
  - **`mcadr-model`**: `FlatSettings` (`bend_overrides`, `rules`), `Session`/`DrawingPreview::set_bending_config`, `flats_report`, `TableSource::Bends` (семантические поля, автообъединение, PDF); `place_flat_bend_order_marks` перенесён после `layout_dimension_layers` (столкновения против линий/дуг/окружностей/размеров/текстов, `bend_curves`, синхронизация и дедупликация `ЛС (N)`).
  - **`mcadr-view`**: секция `part_bending` в `settings.json`, вкладка **Настройки → Деталь → Гибка** (Оборудование, Инструмент, Правила гибки с порядком и диагностикой), `ru.ftl`, проброс в сессии и автообновление открытых чертежей.

## Следующий шаг

- **Гибка деталей ([план](status/part-bending.md)):** ручная приёмка в Windows (`win-build.sh`) на реальных деталях (в т.ч. `path_flange` и `rolled`), PR и слияние `feat/part-bending-rules-and-table`.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** 32/32; приёмка в Windows. **Эскиз ([план](status/sketch-usability.md)):** приёмка этапов 1–3 в Windows.

## Влито в `main`

- **Гибка деталей (этапы 3–4, D512–D513):** #453, #454. **Чистка `datum`:** #452. **Библиотека и тёмная тема развёртки (D511):** #451. **Подложка этап 2:** #450. **Слои в эскизе:** #447. **Производительность эскиза:** #444–#446. **UI/UX и виды:** #440, #442, #443. **Релиз 0.6.4 и CI:** #431–#438. **Раскладка DXF:** #425, #427, #429, #430.

## Проверки

- `feat/part-bending-rules-and-table`: `ctx-cost`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, тесты `mcadr-bends` (7/7), `mcadr-drawing` (83/83), `mcadr-model` (507/507), `mcadr-view` (904/904), `mcadr-sketch` (38/38), `determinism-check tests/models` — зелёные.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
