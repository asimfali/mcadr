# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этап 6 ЕСКД «Шероховатость» (влит, принят 2027-01-01):** `mcadr-drawing::roughness` (знак ГОСТ 2.309, поворот по нормали, общая/местная шероховатость), `RoughnessAnnotation`, таблица отверстий, `dim_check_sheet_thickness`, клавиши R/N/T; план [06-roughness.md](status/ESKD/06-roughness.md).

**Этап 7.2 ЕСКД «Предельные отклонения и посадки» (ветка `feat/eskd-stage7-size-tolerances`, план [status/ESKD/07-size-tolerances.md](status/ESKD/07-size-tolerances.md), D526):**
- Ядро/модель: `DimensionTolerance` во всех 7 видах размеров (через `DrawingAnnotation`), `ToleranceStyle` из `StandardTemplate` в `DimensionGeometry`, `place_with_texts` выводит скобки/дроби/`Ⓜ`/`max`/`min` в лист, bbox и коллизии; поле `ledge` для п. 6.4в.
- Лист: `general_tolerance` синхронизируется в ТТ без дублей (таблица 1); автотаблица отклонений (таблица 2) из уникальных размеров с полями допусков; участки п. 6.9 тонкой линией с вырезанием заштрихованных `HatchRegion`; заметки п. 6.10/6.12 (`ToleranceNote`, `Ⓜ`).
- Нормоконтроль: `dim_check_tolerance_fields` (пп. 6.4, 6.5), `dim_check_general_tolerance` (п. 6.1), структурные отклонения в 4.13/4.14; команды `drawing` (`set_dimension_tolerance`, `set_general_tolerance`, `set_tolerance_table`, `move_tolerance_table`, `set_tolerance_zone_boundaries`, `set_tolerance_notes`), MCP-тест и `examples/tolerances_demo.mdw` (деталь `tolerances_demo.json`).

**Этап 7.3 ЕСКД «UI-редактор допусков и посадок» (та же ветка, D527, D520):**
- `crates/mcadr-view/src/drawing/tolerance.rs`: секция «Допуск и посадка» в inline-редакторе размера (режимы Нет/±/предельные/угловые/поле/посадка/предельный, lookup и override поля, расчёт зазора/натяга и Ⓜ, валидация) и окно общей записи (квалитеты/класс ГОСТ 30893.1/свой текст, синхронизация ТТ).
- D520: общая запись из панели/дерева, таблица 2 (кнопка добавления/удаления, узел дерева, синхронное выделение, drag/сброс, двойной клик редактор, Del + Undo/Redo), узлы и Del + Undo/Redo для `ToleranceZoneBoundary`/`ToleranceNote`, подсветка на листе.
- Настройки: раздел «Допуски (ГОСТ 2.307)» со всеми полями `ToleranceStyle`, наследованием/сбросом/фильтром и живым образцом; новые флаги нормоконтроля; оконные тесты `dimension_tolerance_editor_*`, `general_tolerance_editor_*`, `tolerance_table_tree_*`, `tolerance_zone_and_note_*`, `tolerance_settings_*`; локализация `ru.ftl`; `overlay` стандартов заменяет tagged-enum при смене вида.

**Оптимизация CI (ветка `ci/optimize-linux-test-builds`, `3c78291`, план [status/ci.md](status/ci.md)):**
- Rolling target+Cargo-кэш: `actions/cache` с ключом на `github.sha` и `restore-keys` по профилю/тулчейну; `main` сохраняет свежий снимок, PR восстанавливает последний. Переходный `Swatinem/rust-cache` только засевает первый прогон старым кэшем.
- Обёртка `.github/scripts/test-rustc.rs` общая для Windows и Linux, понижает `opt-level` только тестовых целей ядра (включая `mcadr-trace`); локально `mcadr-ops --no-run`: 136,8 → 66,8 с.
- Linux OCP кэшируется как `--user`-дерево: установка 14 → 1 с, все 98 STEP проходят.
- `scripts/check.sh`: `determinism-check` и STEP read-back параллельны; CLI собирает `cargo test` для `apps/mcadr-cli/tests/cli.rs`, отдельной сборки нет.
- Замер [53132622475](https://github.com/asimfali/mcadr/actions/runs/53132622475) против `main` [53114171153](https://github.com/asimfali/mcadr/actions/runs/53114171153): Linux 236 → 173 с, Windows 360 → 245 с, общий wall-clock 362 → 249 с (**−31%**); тесты зелёные (+1 CLI-тест). Это тёплый прогон без изменений Rust; реальный PR пересоберёт затронутые крейты.
- Хвост: первый `main` после слияния засеется старым кэшем и сохранит новый (~200 с на Windows, только `main`).

## Следующий шаг

- **CI:** собрать 2–3 замера на реальных PR/`main` для медиан; при желании сократить сохранение Windows-кэша (~200 с на `main`), затем doc-tests (~5,8 с) и `lint --offline/--locked`; переходный `Swatinem` можно убрать после обновления main-кэша.
- **ЕСКД:** этапы 3.4–3.5, 5, 6 и план этапа 9 влиты; **Этап 7.1–7.3** в ветке `feat/eskd-stage7-size-tolerances`, дальше — приёмка и слияние, затем остаток Этапа 3/8.
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по входу для HSG.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1`.

## Влито в `main`

- **ЕСКД 3.4–3.5, размеры и нормоконтроль:** #480. **Этап 5 (гибы, D520):** #478. **Этап 4 (выноски, ТТ, нормоконтроль):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474.

## Проверки

- Для этапа 7.3: полный `scripts/check.sh` (fmt, clippy `-D warnings`, тесты воркспейса, детерминизм); OCP-проверка STEP пропускается без OCP.

## Не трогать

- Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
