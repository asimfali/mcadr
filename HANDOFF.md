# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка деталей: порядок гибки и ориентация развёртки (`feat/part-bending-order`, [план](status/part-bending.md), D512–D513).**
- Этап 4 (ориентация развёртки, симметрия в ядре и данные гибов) влит в `main` (#453).
- Этап 3 (порядок гибки, группировка коллинеарных, правка и отметки) реализован:
  - `mcadr-ops::unfold`: `BendCenter::order`, `BendGroup`, детерминированная группировка коллинеарных/совпадающих гибов (`collinear_bend_components`), автоматический порядок по умолчанию (внешние гибы первыми, разрыв ничьих по координатам и `TopoId`), применение ручных переопределений `Flat::apply_bend_orders` и отсортированные группы `Flat::bend_groups`.
  - `mcadr-model`: `FlatSettings::bend_orders` (по стабильным `TopoId` граней гибов), поддержка `bend_orders` в `set_flat`, кеширование в `FlatMemo`, раздел `bends` в `flats_report`, детерминированные выноски номеров гибов без пересечений на виде развёртки чертежа (`layout_flat` → `place_flat_bend_order_marks`, `mcadr-drawing::dimension::callout_with_leaders`).
  - `mcadr-view`: бейджи номеров гибов на предпросмотре развёртки (`flat.rs`), редактор порядка гибки в панели развёртки (`app.rs`: таблица групп, правка номера, перестановка `↑`/`↓`, «Авто», подсветка гиба), локализация `ru.ftl`.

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

- `feat/part-bending-order`: `ctx-cost`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, тесты `mcadr-brep` (74/74), `mcadr-ops` (421/421 + `bend_order_groups_collinear_bends_and_applies_manual_overrides`), `mcadr-model` (217/217 + `flat_bend_order_persists_and_draws_marks`), `mcadr-sketch` (38/38), `mcadr-view` (891/891 + `flat_view_toggles_bend_order_badges` + `i18n::every_text_can_be_drawn`), `determinism-check tests/models` — все зелёные, эталонные хеши сохранены.
- `feat/part-bending-orientation` (#453): влит в `main`.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
