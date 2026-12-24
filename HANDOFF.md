# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Раскладка DXF — фикс дуг/наложений и Этап 2: интерактивное редактирование (PR, ветка `feat/dxf-nest-edit`).** В `mcadr-nest`: исправлена ориентация дуг `pieces_to_loop` (выбор обхода по расстоянию до соседей — убрано наложение деталей с пологими дугами из DXF) и точные габариты `PlacedBlank::bounds()` через `loop_extent`; добавлен `edit.rs` (хит-тест, проверка пересечений/полей, прилипание к `margin`/`gap`/`kerf`, поворот/зеркало вокруг центра, `find_free_position`, ручные и подавленные перемычки в `SheetNest`/`sheet_cut_layout`, живой пересчёт `recompute_sheet_edit`, сохранение/открытие `.mcnest.json`). В `mcadr-view`: выделение, панель свойств, перетаскивание с прилипанием и красной подсветкой наложений, клавиши `R`/`M`/`Del`/`Ctrl+Z`/`Ctrl+Y` (EN/RU), добавление/дублирование/перенос на лист, режим перемычек, Undo/Redo, «Сбросить», «Сохранить…»/«Открыть…». [План](status/dxf-nesting.md).

**Влито в `main`:**
- **Раскладка DXF (#429):** CP1251/SPLINE, оптимизация укладки и кэш предпросмотра. [План](status/dxf-nesting.md).
- **Эскиз, этапы 2–3 (`feat/sketch-underlay`):** подложка PNG/JPEG с масштабом и 9 якорями, импорт DXF в эскиз, настройки наклона/цвета шрифта, верхняя панель и фиксы приёмки. [План](status/sketch-usability.md).
- **Раскладка DXF (#427):** настройки «Деталь», полигональный упаковщик, предпросмотр и импорт папки DXF. [План](status/dxf-nesting.md).
- **Эскиз, этап 1 (#426):** сетка F5, привязка, тёмный холст, компактная панель, подсказка `D`. [План](status/sketch-usability.md).
- **UI/UX: режим экрана и переходы «Чертёж детали» ↔ «Деталь» (#422, #423):** `WorkspaceMode::{Single, Split}` (F11/Shift+F11), `LinkIndex`, переходы без дублей. [План](status/drawing-ui.md).
- **Умный размер (D503, этапы 3–4):** `smart_placement`, перетаскивание, ручная приёмка пройдена. [План](status/ESKD/smart-dimension.md).
- **ЕСКД (#397–#411):** точные дуги, В0–В8, В1.5 §2–§5, вкладки/Ctrl+P/цвета; **Отрисовка (#405):** `Geometry::Line`, `GalleyCache`.
- **Остальное:** типовые центры D456, поля D450/D476, фаски D420–D425, отбортовки D352–D373, гиб/штампы D312–D336, метаданные D308–D310.
- **Ядро оформления и решатель чертежа (D502, концепция):** [architecture/drawing-kernel.md](architecture/drawing-kernel.md), [план](status/ESKD/drawing-kernel.md).
- **Windows 7 (D374):** таргет `x86_64-win7-windows-msvc` в `release.yml`; осталась приёмка GT 710 и релиз.

## Следующий шаг

- **Раскладка DXF ([план](status/dxf-nesting.md)):** принять PR (`feat/dxf-nest-edit`) — все 32/32 пункта плана закрыты.
- **Эскиз:** приёмка этапов 1–3 в Windows ([план](status/sketch-usability.md)).
- **UI/UX:** приёмка режима экрана/переходов в Windows, затем UI-команды видов ([план](status/drawing-ui.md)).
- **Гибка деталей:** сверить [план](status/part-bending.md) и начать этап 1.
- Отрисовка: приёмка в Windows, затем зум-свип и дуги; CI ([план](status/ci.md)); виды/редактор ([план](status/ESKD/views.md)); ядро оформления D502 (этапы 0–1); расширение F12/метаданных.

## Проверки

- `feat/dxf-nest-edit`: `fmt`, `clippy --workspace -D warnings`, тесты `mcadr-nest` (87/87), `mcadr-view` (включая `nest_preview_select_drag_rotate_and_mirror` и `i18n`), `determinism-check`, Windows-сборка проверена автором.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
