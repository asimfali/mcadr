# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Эскиз: растровая подложка, импорт DXF и шрифт интерфейса (этапы 2–3 + компромисс по шрифту; ветка `feat/sketch-underlay`, не закоммичено).** [План](status/sketch-usability.md): подложка PNG/JPEG в feature metadata (`underlay`, D309, относительный путь, `zune-jpeg`), блок «Подложка» — ширина/поворот/прозрачность/блокировка, масштаб по двум точкам с известным расстоянием, привязка 8 краевых точек к привязкам эскиза и «Привязать угол к точке»; импорт DXF (`LINE`/`ARC`/`CIRCLE`/`LWPOLYLINE`/`POLYLINE` с bulge) — `parse_dxf_geometry` + команда `import_sketch_dxf` (сварка концов `CONNECT_TOL`, уникальные имена, одна отмена), кнопка «Импорт DXF…». Наклонный шрифт по умолчанию возвращён; в «Настройки → Интерфейс» — наклон (`ui.slant`) и цвет основного шрифта (`ui.text_color`, таблица + пикер «Как в теме»). Исправлен баг со сменой шрифта: кэши галер таблицы/чертежа сбрасываются по эпохе шрифтов после `ctx.set_fonts`. `check.sh` зелёный; нужна ручная проверка в Windows.

**Раскладка DXF — настройки, оптимизация, предпросмотр и загрузка папки DXF (PR, ветка `feat/part-settings-nesting`).** Поддерево «Деталь» (сетка, скругления/фаски, профили раскроя в `settings.json`); в `mcadr-nest` — zero-alloc полигональный упаковщик (наклонные резы, валет 0°/180°, универсальные окна, `O(N log N)` `common_cuts`/`insertions`, `max_outer_part_size`, фиксы 6 багов, бенчмарк 64 детали за 85 мс), парсер/загрузка папки DXF (`dxf_import.rs`); в окне развёртки — «Развёртка | Раскрой DXF» с предпросмотром и экспортом. `check.sh` зелёный. [План](status/dxf-nesting.md).

**Влито в `main` (ждёт ручной приёмки в Windows):**
- **Эскиз, этап 1 (#426):** сетка F5, привязка, тёмный холст, компактная панель, подсказка `D`. [План](status/sketch-usability.md).
- **UI/UX: режим экрана и переходы «Чертёж детали» ↔ «Деталь» (#422, #423):** `WorkspaceMode::{Single, Split}` (F11/Shift+F11), `LinkIndex`, переходы без дублей. [План](status/drawing-ui.md).
- **Умный размер (D503, этапы 3–4):** `smart_placement`, перетаскивание, ручная приёмка пройдена. [План](status/ESKD/smart-dimension.md).
- **ЕСКД (#397–#411):** точные дуги, В0–В8, В1.5 §2–§5, вкладки/Ctrl+P/цвета; **Отрисовка (#405):** `Geometry::Line`, `GalleyCache`.
- **Остальное:** типовые центры D456, поля D450/D476, фаски D420–D425, отбортовки D352–D373, гиб/штампы D312–D336, метаданные D308–D310.
- **Ядро оформления и решатель чертежа (D502, концепция):** [architecture/drawing-kernel.md](architecture/drawing-kernel.md), [план](status/ESKD/drawing-kernel.md).
- **Windows 7 (D374):** таргет `x86_64-win7-windows-msvc` в `release.yml`; осталась приёмка GT 710 и релиз.

## Следующий шаг

- **Раскладка DXF ([план](status/dxf-nesting.md)):** принять PR (`feat/part-settings-nesting`), затем Этап 2 — ручное редактирование раскладки (перетаскивание, поворот/зеркало, ручные перемычки, Undo/Redo).
- **Эскиз:** принять в Windows этапы 2–3 в ветке `feat/sketch-underlay` (подложка PNG/JPEG с масштабом и привязкой углов, импорт DXF в геометрию); этап 1 ждёт приёмки в Windows.
- **UI/UX:** приёмка режима экрана/переходов в Windows, затем UI-команды видов ([план](status/drawing-ui.md)).
- **Гибка деталей:** сверить [план](status/part-bending.md) и начать этап 1.
- Отрисовка: приёмка в Windows, затем зум-свип и дуги; CI ([план](status/ci.md)); виды/редактор ([план](status/ESKD/views.md)); ядро оформления D502 (этапы 0–1); расширение F12/метаданных.

## Проверки

- `feat/part-settings-nesting`: `scripts/check.sh` зелёный (fmt, clippy `-D warnings`, `ctx-cost`, тесты, i18n, детерминизм 1/4/16 потоков); ручная сборка `mcadr.exe` проверена в Windows.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
