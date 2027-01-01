# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этап 6 ЕСКД «Шероховатость» (ветка `feat/eskd-stage6-roughness`, план [status/ESKD/06-roughness.md](status/ESKD/06-roughness.md)):**
- Ядро: `crates/mcadr-drawing/src/roughness.rs` — три формы знака (общий, с удалением слоя, без удаления), пропорции H/h и угол 60°, состав (Ra/Rz/Rmax/Sm/S/tp, диапазоны, несколько строк, способ обработки, базовая длина, направление неровностей, примечание, «по контуру» 4–5 мм, скобки общей шероховатости); `RoughnessStyle` в `sheet.rs` (слои знака/текста, масштаб шрифта, H/h, отступы полки, префикс Ra, диаметр «по контуру», отступ и масштаб 1,5× общего знака в правом верхнем углу), сердцевина `#[serde(default, deny_unknown_fields)]`. Окно и PDF используют одну раскладку.
- Модель/привязки: `DrawingAnnotation::Roughness(RoughnessAnnotation)` (контур/ребро/грань через `TopoId`, выносная линия размера, участок с границей, самостоятельная полка, «по контуру»); `OverallRoughness` (все поверхности / часть поверхностей, явный или авто знак в скобках, ручное размещение); шероховатость групп в сводной таблице отверстий (рис. 77, колонка «Шероховатость поверхности») вектором; нормоконтроль (дубли и скобки общей/локальной, потерянная привязка, коллизии). Команды JSON/MCP: `add_roughness`, `update_drawing_dimension`, `remove_drawing_annotation`, `set_overall_roughness`, `set_hole_group_roughness`, `drawing` edits, Undo/Redo и `inspect` (метаданные листа).
- Окно: инструмент «Шероховатость» (контур/поверхность, выносная линия размера, самостоятельная полка, участок, по контуру), редакторы локального знака, общей шероховатости и группы отверстий, дерево и D520 (выделение, перетаскивание с ручным положением, двойной клик, Del, Undo/Redo, «Режим выбора: Шероховатость»), настройки «Оформление → Шероховатость» с наследованием СТП и «Нормоконтроль» с тремя флагами.
- Контрольный лист: `examples/roughness_demo.json`; тесты `mcadr-drawing` roughness 9 шт., `normcontrol.rs` 4 интеграционных, `mcadr-mcp` 2, окно `roughness` 5 шт.; детерминизм PDF 1/4/16 потоков проверен.

**Оптимизация CI (ветка `ci/optimize-linux-test-builds`, `3c78291`, план [status/ci.md](status/ci.md)):**
- Rolling target+Cargo-кэш: `actions/cache` с ключом на `github.sha` и `restore-keys` по профилю/тулчейну; `main` сохраняет свежий снимок, PR восстанавливает последний. Переходный `Swatinem/rust-cache` только засевает первый прогон старым кэшем.
- Обёртка `.github/scripts/test-rustc.rs` общая для Windows и Linux, понижает `opt-level` только тестовых целей ядра (включая `mcadr-trace`); локально `mcadr-ops --no-run`: 136,8 → 66,8 с.
- Linux OCP кэшируется как `--user`-дерево: установка 14 → 1 с, все 98 STEP проходят.
- `scripts/check.sh`: `determinism-check` и STEP read-back параллельны; CLI собирает `cargo test` для `apps/mcadr-cli/tests/cli.rs`, отдельной сборки нет.
- Замер [53132622475](https://github.com/asimfali/mcadr/actions/runs/53132622475) против `main` [53114171153](https://github.com/asimfali/mcadr/actions/runs/53114171153): Linux 236 → 173 с, Windows 360 → 245 с, общий wall-clock 362 → 249 с (**−31%**); тесты зелёные (+1 CLI-тест). Это тёплый прогон без изменений Rust; реальный PR пересоберёт затронутые крейты.
- Хвост: первый `main` после слияния засеется старым кэшем и сохранит новый (~200 с на Windows, только `main`).

## Следующий шаг

- **CI:** собрать 2–3 замера на реальных PR/`main` для медиан; при желании сократить сохранение Windows-кэша (~200 с на `main`), затем doc-tests (~5,8 с) и `lint --offline/--locked`; переходный `Swatinem` можно убрать после обновления main-кэша.
- **ЕСКД:** этапы 3.4–3.5 и 5 влиты (#478, #480); **Этап 6 Шероховатость** готов к приёмке в ветке `feat/eskd-stage6-roughness`, следующий — остаток Этапа 3 или **Этап 7** ([07-size-tolerances.md](status/ESKD/07-size-tolerances.md)).
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по входу для HSG.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1`.

## Влито в `main`

- **ЕСКД 3.4–3.5, размеры и нормоконтроль:** #480. **Этап 5 (гибы, D520):** #478. **Этап 4 (выноски, ТТ, нормоконтроль):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474.

## Проверки

- Для этапа 6: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` зелёные; `scripts/check.sh` — по итогу сессии DeepSeek (см. отчёт `~/agent-bus/runs/20270101T063407-mcadr-31418/result.md`).

## Не трогать

- Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
