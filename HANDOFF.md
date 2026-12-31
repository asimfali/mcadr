# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этап 5 ЕСКД — оформление гибов, выноски гибов, таблица, нормоконтроль и интерактивность D520 ([план](status/ESKD/05-bends.md), D502/D520, ветка `feat/eskd-stage5-bends`):**
- **Настройки в обеих вкладках (`mcadr-bends`, `sheet.rs`, `drawing_settings.rs`):** `bend_direction_on_callout` (`None` / `Arrow` / `Text`), `bend_show_ls_callout`, `bend_table_angle_mode` (`InnerAngle` `120°` / `TurnAngle` `60°`) с живым образцом и наследованием СТП; в `DrawingAutomationSettings` добавлены `bend_check_table_sync`, `bend_check_angle_match_end_view`, `bend_check_callout_collisions`.
- **Ядро выносок и таблицы гибов (`mcadr-model`):** устойчивые ключи (`bend_group_key`, `bend-ls`), ручные переопределения (`placement`, `hidden`, `note`) в `drawing.bend_callouts` с Undo/Redo и MCP-командами (`move_bend_callout`, `reset_bend_callout`, `set_bend_callout_note`, `set_bend_callout_hidden`, `show_all_bend_callouts`), `PlacedBendCallout` в `DrawingPage`, синхронизация номеров, `ЛС (N)` и таблицы гибов.
- **Нормоконтроль (`automation.rs`, `leaders.rs`):** проверки соответствия номеров и `ЛС (N)` таблице гибов, совпадения угла с торцевым видом и коллизий выносок с размерами, контуром и таблицей.
- **Интерактивность D520 (`mcadr-view`):** узлы выносок гибов и таблицы в дереве чертежа с синхронным выделением (`All` / `Leaders` / `Tables`), перетаскивание с сохранением и Undo/Redo, `Del` (Undo/Redo), двойной клик (примечание + сброс автопозиции у выносок; поповер выбора шаблона, «Настройки гибки…» и сброс положения у таблицы гибов).
- **Приёмка:** принято автором, открыт PR по ветке `feat/eskd-stage5-bends`.

## Следующий шаг

- **ЕСКД ([план](status/ESKD/README.md)):** после слияния PR этапа 5 перейти к **3.3 Координатная и сводная таблицы отверстий** ([03-groups.md](status/ESKD/03-groups.md)) с переиспользованием архитектуры таблицы гибов, выносок и интерактивности D520; далее — **Этап 6 Шероховатость** ([06-roughness.md](status/ESKD/06-roughness.md)).
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Этап 4 ЕСКД (выноски, ТТ, нормоконтроль, D520):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474. **Редактор связанных свойств `Alt+C`:** #471. **Инлайн-редактор основной надписи:** #470. **Умный вид (`A`):** #468. **CAM-ядро этапы 1–2:** #467. **Автооформление гибов:** #464–#466.

## Проверки

- Полный `bash scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `determinism-check tests/models`; STEP read-back пропущен — OCP не установлен).
- Ручная приёмка в Windows пройдена автором.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
