# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**UI/UX чертежа: 7 команд видов (ветка `feat/drawing-ui-views`, до ручной приёмки без PR) и план «Умного вида» (`status/smart-view.md`).** Режимы экрана, единое рабочее место и переходы деталь ↔ чертёж приняты автором в Windows (**D510**). На ветке `feat/drawing-ui-views` реализованы все 7 команд видов в интерфейсе (`auxiliary`, `local`, `detail` + `as_section`, `crop`/`ViewBreak`, `local_sections`, `breaks`/`PartBreak` + `PartBreakImpact`, `complex_section`): мутаторы `DrawingDocument`/`DrawingSession`/`DrawingEdit` и `delete_view`, 7 действий `Act::DrawingView*` (D131), векторные иконки, `ru.ftl`, модуль `crates/mcadr-view/src/drawing/view_tools.rs` с предпросмотром, правкой, Undo/Redo в 1 шаг и 9 оконными тестами + PDF-детерминизм на 1/4/16 потоках. По пути исправлены 2 бага в `mcadr-model`: `used_section_letters()` теперь учитывает все 5 типов видов, а `ViewTarget.size`/`view_size()` — реальный размер `detail`/`local`/`breaks`. Согласован план **«Умного вида»** (`V`, `Tab`, `Space`, настраиваемые оптимальные точки видов для форматов) — [status/smart-view.md](status/smart-view.md).

## Следующий шаг

- **CI ([план](status/ci.md)):** смержить #436; следующий релиз проверит тёплый dev-кэш в `release.yml`. Осталось из плана: `--locked`/индекс в `lint`, кэш OCP-пакета, обёртка `windows-test-rustc` для Linux, профили тестовых целей и doc-tests, `determinism-check` без пересборки, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** этап 2 влит (#430), 32/32 пунктов плана закрыты; приёмка в Windows.
- **Эскиз:** приёмка этапов 1–3 в Windows ([план](status/sketch-usability.md)).
- **UI/UX ([план](status/drawing-ui.md)):** ручная приёмка 7 команд видов на ветке `feat/drawing-ui-views` в Windows и доработка найденных нюансов перед PR.
- **Умный вид ([план](status/smart-view.md)):** PR с планом; после приёмки 7 команд видов — этап 1 (оптимальные точки видов для форматов и настройки поведения).
- **Гибка деталей:** сверить [план](status/part-bending.md) и начать этап 1.
- Отрисовка: приёмка в Windows, затем зум-свип и дуги; виды/редактор ([план](status/ESKD/views.md)); ядро оформления D502 (этапы 0–1); расширение F12/метаданных.

## Влито в `main`

- **Релиз 0.6.4:** #431 заметки, #432 версия, #433 пин Rust и фиксы clippy 1.101, #434 nightly для Windows 7 в `release.yml`.
- **CI:** #435 профильный ключ кэша, `save-if`, кэш обёртки, `CARGO_INCREMENTAL=0`.
- **Раскладка DXF:** #425 (ядро), #427 (настройки/предпросмотр/импорт), #429 (CP1251/SPLINE/укладка), #430 (фикс дуг + редактор этапа 2).
- **Эскиз:** #426 (сетка/тёмный холст), #428 (подложка, DXF, шрифт, панель).
- **UI/UX:** #422, #423 (режимы экрана, переходы), #417, #420 (команды в боковой панели).
- **Умный размер (D503, этапы 3–4):** #413, #416.
- **ЕСКД (#397–#411):** точные дуги, В0–В8, В1.5 §2–§5, вкладки/Ctrl+P/цвета; **Отрисовка (#405)**; остальное: D456, D450/D476, D420–D425, D352–D373, D312–D336, D308–D310; ядро оформления D502.

## Проверки

- `feat/drawing-ui-views`: `scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace включая 9 оконных тестов `view_tools` и PDF-детерминизм на 1/4/16 потоках, `determinism-check`).
- `main` (`b2e3a67`): CI зелёный; `v0.6.4` опубликован.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
