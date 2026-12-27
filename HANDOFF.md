# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка деталей: порядок гибки и ориентация развёртки (`feat/part-bending-order`, [план](status/part-bending.md), D512–D513).**
- Этап 4 (ориентация развёртки, симметрия в ядре и данные гибов) влит в `main` (#453).
- Этап 3 (порядок гибки, группировка коллинеарных, правка и отметки) реализован:
  - `mcadr-ops::unfold`: `BendCenter::order`, `BendGroup`, детерминированная группировка коллинеарных/совпадающих гибов (`collinear_bend_components`), автоматический порядок по умолчанию (внешние гибы первыми, разрыв ничьих по координатам и `TopoId`), применение ручных переопределений `Flat::apply_bend_orders` и отсортированные группы `Flat::bend_groups`.
  - `mcadr-model` / `mcadr-drawing`: `FlatSettings::bend_orders` (по `TopoId` граней), `set_flat`, кеш `FlatMemo`, `bends` в `flats_report`; на виде развёртки чертежа — выноски номеров гибов и `ЛС (N)` под 45° без пересечений с настраиваемым `LeaderStyle::bend_ending` (`None` по умолчанию / `Dot` / `Arrow`), убрана автолегенда «Линия гиба», починен `delete_view` на неявных дефолтных видах, поддержана передача типов линий гибов из настроек детали (`DrawingPreview::set_flat_bend_line_types`).
  - `mcadr-view`: бейджи номеров гибов (`flat.rs`), редактор порядка гибки (`app.rs`), автообновление открытых чертежей при смене порядка/ориентации развёртки, **Настройки → Деталь → Развёртка** (типы линий гибов Вверх/Вниз в `settings.json`, синхронизированы с чертежом), обновлённые шрифты `GOST2.304-81TypeB-*.ttf` (стрелки ГОСТ `U+2190..U+2193`, узкие пробелы `U+2009`/`U+202F`/`U+200A`), `ru.ftl`.

## Следующий шаг

- **Гибка деталей ([план](status/part-bending.md)):**
  - Проверить и влить `feat/part-bending-order`, затем перейти к Этапам 1–2 (справочник оборудования, общий справочник матриц/пуансонов, правила гибки, метаданные) → Этапам 5–6 (настраиваемая таблица гибки по Macros с объединением ячеек, отметки и `ЛС (N)`).
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** 32/32; приёмка в Windows. **Эскиз ([план](status/sketch-usability.md)):** приёмка этапов 1–3 в Windows.

## Влито в `main`

- **Чистка `datum`:** #452. **Библиотека и тёмная тема развёртки (D511):** #451. **Подложка этап 2:** #450. **Слои в эскизе:** #447. **Производительность эскиза:** #444–#446. **UI/UX и виды:** #440, #442, #443. **Релиз 0.6.4 и CI:** #431–#438. **Раскладка DXF:** #425, #427, #429, #430. **Эскиз:** #426, #428. **Умный размер (D503):** #413, #416. **ЕСКД (#397–#411)**, ядро оформления D502.

## Проверки

- `feat/part-bending-order`: `ctx-cost`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, тесты `mcadr-brep`, `mcadr-ops`, `mcadr-drawing` (80/80), `mcadr-model` (186/186 `drawing::` + `flat_bend_order_persists_and_draws_marks`), `mcadr-sketch` (38/38), `mcadr-view` (892/892), `determinism-check tests/models` — зелёные. Ручная приёмка в Windows (`win-build.sh`) пройдена автором.
- `feat/part-bending-orientation` (#453): влит в `main`.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
