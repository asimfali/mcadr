# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Гибка деталей и ориентация развёртки (`feat/part-bending-orientation`, [план](status/part-bending.md), D512).**
- Этап 4 (ориентация развёртки, симметрия в ядре и данные гибов) реализован:
  - `mcadr-math::symmetry`: поиск осей зеркальной симметрии 2D (`SymPrimitive2`, `SymmetryAxis2`, `find_symmetry_axes`, `preferred_symmetry_rotation`) с детерминированным выбором горизонтальной/вертикальной оси; `mcadr-drawing` подключён к `mcadr-math`.
  - `mcadr-ops::unfold`: `BendKind`, расширенный `BendCenter` (`angle_deg`, `inner_radius`, `length`, `kind`, `inner_angle_deg()`), `FlatOrientation` (`base_face`, `flip`, `align_edge`, `align_axis`, `rotation_deg`, `auto_symmetry`), `Flat::apply_orientation`, `unfold_base`, `unfold_oriented`, сохранение точности `frame`/`planes` и диагностика `orientation_warning`.
  - `mcadr-model`: `FlatSettings` с `orientations` / `active_orientation`, команда `set_flat`, кеш `FlatMemo` и единое применение ориентации для просмотра, DXF и чертежа.
  - `mcadr-view`: селектор именованных ориентаций («По умолчанию» + сохранённые), панель настройки (выбор ребра на развёртке, ось H/V, угол, `Обратить`, автосимметрия, показ осей симметрии и `bend_centers`), локализация `ru.ftl`.

## Следующий шаг

- **Гибка деталей ([план](status/part-bending.md)):**
  - Завершить проверку `feat/part-bending-orientation` и перейти к Этапу 3 (порядок гибки: нумерация, группировка коллинеарных, правка и отметки) → Этапы 1–2 (справочник оборудования, общий справочник матриц/пуансонов, правила гибки, метаданные) → Этапы 5–6 (настраиваемая таблица гибки по Macros с объединением ячеек, отметки и `ЛС (N)`).
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** 32/32; приёмка в Windows. **Эскиз ([план](status/sketch-usability.md)):** приёмка этапов 1–3 в Windows.

## Влито в `main`

- **Чистка `datum`:** #452. **Библиотека и тёмная тема развёртки (D511):** #451. **Подложка этап 2:** #450. **Слои в эскизе:** #447. **Производительность эскиза:** #444–#446. **UI/UX и виды:** #440, #442, #443. **Релиз 0.6.4 и CI:** #431–#438. **Раскладка DXF:** #425, #427, #429, #430. **Эскиз:** #426, #428. **Умный размер (D503):** #413, #416. **ЕСКД (#397–#411)**, ядро оформления D502.

## Проверки

- `feat/part-bending-orientation`: `bash scripts/check.sh` — зелёный (fmt, clippy `-D warnings`, все тесты workspace, `determinism-check tests/models`, все эталонные хеши сохранены).
- Windows-сборка (`win-build.sh`): ручная приёмка пройдена на `examples/flat_orientation_demo.json` и `examples/loft_circle_square_demo.json`.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
