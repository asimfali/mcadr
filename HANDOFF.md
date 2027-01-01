# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Доработка размеров ЕСКД (ветка `feat/eskd-stage3-4-reference-dims`):**
- **Диаметр/радиус:** полка/выноска диаметра (`DiameterLine::Inside`/`Broken`) теперь следует за перетаскиванием числа: выноску можно вытянуть за деталь; радиус уже следовал. При выноске диаметра по нормали (без Shift) сохраняется центр числа, Shift — свободное перемещение.
- **Наклонный линейный размер:** при выносе числа за линию (`label_offset` вне пролёта) вместо повёрнутого продолжения строится горизонтальная полка на продолжении линии; добавлен `NumberPlacement` (`auto` / `continuation` / `shelf` / `leader`) в модели и раскладке. `Tab` во время перетаскивания и в Smart-размере для одиночного наклонного линейного кандидата переключает ступени цепочки; курсор при перетаскивании сам выбирает полку, когда число уходит за линию. Старые чертежи без поля работают как `auto`.
- **Проверки:** unit-тесты раскладки, Smart Tab, drag диаметра; полный `scripts/check.sh` и Windows-сборка обновляются в этой задаче.

**Этап 3.3 ЕСКД — координатная и сводная таблицы отверстий, выноски, нормоконтроль и интерактивность D520 ([план](status/ESKD/03-groups.md), ГОСТ 2.307-2011 п. 5.52, рис. 76–77, D502/D520, ветка `feat/eskd-stage3-3-hole-tables`):**
- **Настройки в обеих вкладках (`mcadr-drawing`, `drawing_settings.rs`):** `HoleTableStyle` (`mode`: `Coordinate` / `Summary`, `summary_marker`: `Letter` А, Б, В… / векторные `Symbol`, `callout_ending`, `show_datum_axes`, `sort_order`, `fit_stamp_width`) с живым образцом и наследованием СТП; в `DrawingAutomationSettings` добавлены `hole_check_table_sync`, `hole_check_duplicate_dims`, `hole_check_callout_collisions`.
- **Ядро таблицы и выносок отверстий (`mcadr-model`, `mcadr-mcp`):** обобщён `CalloutOverride` (alias `BendCalloutOverride`), устойчивые ключи `hole_callout_key` по `TopoId`, метаданные `drawing.hole_table`, `drawing.hole_table_origin`, `drawing.hole_callouts`; координатная таблица (от базы + оси `0/X/Y`) и сводная таблица (буквы ЕСКД или векторные знаки рис. 77 в окне и PDF) на ортогональных видах и развёртке; 7 команд Undo/Redo и MCP (`set_hole_table`, `move_hole_table`, `move_hole_callout`, `reset_hole_callout`, `set_hole_callout_note`, `set_hole_callout_hidden`, `show_all_hole_callouts`).
- **Нормоконтроль (`automation.rs`, `leaders.rs`):** синхронизация выносок и строк таблицы (включая потерю базы и количество в сводной таблице), дубли несправочных размеров отверстий и коллизии выносок.
- **Интерактивность D520 (`mcadr-view`):** создание таблицы из панели и меню вида; узлы таблицы и выносок отверстий в дереве чертежа с синхронным выделением (`All` / `Tables` / `Leaders`), перетаскивание с Undo/Redo, `Del` (Undo/Redo), двойной клик (редактор таблицы с выбором/сбросом базы; примечание и сброс автопозиции у выносок).
- **Приёмка:** принято автором, открыт PR по ветке `feat/eskd-stage3-3-hole-tables`.

## Следующий шаг

- **ЕСКД ([план](status/ESKD/README.md)):** после слияния PR 3.3 перейти к **Этапу 6 Шероховатость** ([06-roughness.md](status/ESKD/06-roughness.md)) либо к остатку **Этапа 3** (3.4 справочные/установочные размеры и 3.5 полнота/дублирование, [03-groups.md](status/ESKD/03-groups.md)).
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Этап 5 ЕСКД (оформление гибов, D520):** #478. **Этап 4 ЕСКД (выноски, ТТ, нормоконтроль, D520):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474. **Редактор связанных свойств `Alt+C`:** #471. **Инлайн-редактор основной надписи:** #470. **Умный вид (`A`):** #468. **CAM-ядро этапы 1–2:** #467. **Автооформление гибов:** #464–#466.

## Проверки

- Полный `bash scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `determinism-check tests/models`; STEP read-back пропущен — OCP не установлен).
- Ручная приёмка в Windows пройдена автором.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
