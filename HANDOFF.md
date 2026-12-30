# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Умный вид (`feat/smart-view`, [план](status/smart-view.md)):**
- **Этап 1 (точки форматов и настройки):** `SmartViewInsideMode`, `FormatViewAnchors`, `SmartViewSettings` (дефолты ЕСКД для A4–A0) в [sheet.rs](crates/mcadr-drawing/src/sheet.rs), секция «Умный вид» с редактором якорных точек и порядка `Tab` в [drawing_settings.rs](crates/mcadr-view/src/app/drawing_settings.rs) и [ru.ftl](crates/mcadr-view/locales/ru.ftl).
- **Этап 2 (решатель авторазмещения `Space`):** детерминированный генератор кандидатов `base_view_candidates` / `derived_view_candidates` в [smart_view.rs](crates/mcadr-model/src/drawing/smart_view.rs) (5 unit-тестов).
- **Этап 3 (контекстный автомат `A`):** `Act::DrawingSmartView` (`A`, `Context::Drawing`), сужение `Act::Pattern` до `Context::ModelOrSketch`, иконка `view_smart`, плитка первой в секции «Виды», [smart_view.rs](crates/mcadr-view/src/drawing/smart_view.rs) (пустой лист → базовый вид; снаружи вида → проекция/доп./изометрия; наклонное ребро → доп. вид; внутри вида → цикл `Tab` по настройке + 3+ точки → ломаный/местный разрез; `Space` перебирает слоты; HUD; цепочка; `Esc` шаг назад/выход; 1 шаг Undo).
- **Этап 4 (тесты):** 7 `egui_kittest` тестов (`smart_view` + `drawing_settings`), включая детерминизм PDF на 1/4/16 потоках; `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, 213 тестов `mcadr-model --lib drawing`, 12 `actions::tests` — все зелёные. Попутные фиксы (описать в PR): пустой `drawing.views: []` после удаления развёртки рендерит пустой лист без ошибки `requires a body`; [install-release-files.sh](scripts/install-release-files.sh) обновляет встроенные шрифты `fonts/` рядом с exe (сохраняя пользовательские шрифты); `pick_view_at` в [drawing.rs](crates/mcadr-view/src/drawing.rs) выделяет и перетаскивает все перекрывающиеся виды (выбирая меньший/верхний вид + клик по кругу/полке выносного элемента). Осталась ручная приёмка в Windows.

**Этапы 4–6 + расширение автооформления гибов (`feat/drawing-bends-stage4`, влито в `main`):**
- **Этап 1–3:** влиты в `main` (#464) — секция правил «Автоматизация чертежа», детектор осей симметрии X/Y, анализатор 3D-требований гибов и карта занятости видов.
- **Этапы 4–5 и интерактивность:** синтез размеров гибов на 3D-видах (`*`/`**`, антиколлизионная раскладка + `blocked_new_annotation_indices`), автооформление развёртки (ориентация, масштаб ЕСКД по короткой стороне, 1 или 2 разрыва `PartBreak` с защитой центральной оси симметрии, знак развёртки 7 мм, ТТ над таблицей гибов), интерактивное выделение/перетаскивание/удаление развёртки и разрывов.
- **Расширение правил по реальным деталям (`flange.mpt`, `obt.mpt`):**
  - иерархия настроек «Автоматизация чертежа» (`Виды и плотность`, `Гибы`, `Развёртка`) в [drawing_settings.rs](crates/mcadr-view/src/app/drawing_settings.rs);
  - автооформление пустого листа в один клик (`plan_initial_sheet_views`, `auto_layout_sheet_with_default`) + быстрые параметры рядом с кнопкой (`⚙`: ориентация развёртки, форматы листов 1/2, размещение развёртки на 1 или 2 листе);
  - наклонные гибы на развёртке и 3D-видах, редактируемые размеры на развёртке (`synthesize_flat_dimensions`, можно выделять и двигать);
  - толщина листа `s*` ищет открытый «выход металла» и ставит векторные знаки ГОСТ 2.309 «без удаления слоя материала» на выносных линиях (`LinearMark::NoRemoval`);
  - вальцовка (`R**`), угол между дугой вальцовки и полкой (`(отрезок, дуга)` в [dimensions.rs](crates/mcadr-model/src/drawing/dimensions.rs)), авторазрыв длинного 3D-проекционного вида (`projected_view_with_breaks`) и 2 симметричных разрыва вокруг центральной осевой на развёртке.
- **Тесты:** [drawing_bends_auto.rs](crates/mcadr-model/tests/drawing_bends_auto.rs) (7 интеграционных тестов, включая `flange.mpt` и `obt.mpt`), 208 unit-тестов `mcadr-model --lib drawing`, `egui_kittest` в `mcadr-view`.

## Следующий шаг

- **Автооформление гибов (`obt.mpt` и следующие детали):** разобрать оставшиеся нюансы на `obt.mpt` (уточнение квадранта угла `95°41'4"**`, привязка верхней полки `13,43**`) и перейти к следующим деталям/правилам (отверстия и т.д.).
- **CAM-ядро ([концепция и план](status/cam-concept.md), ветка `feat/cam-stage1`):** реализованы Этапы 1 и 2 — `crates/mcadr-cam` (CAM IR, профили `amada-lcg3015aj-2kwt.json` и `hsg-cypcut.json`, умные врезки, подетальный безопасный общий рез с лимитом кластера, авто-микроперемычки `tip-up`, переезды `FrogLeap`, `validate_toolpath`, `dry_run`, постпроцессор `Amada .NC`), CLI `mcadr cam`, оверлей `CAM Dry Run` в `nest_preview.rs`, 12 тестов (вкл. C4). Ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md), ветка `feat/smart-view`):** этапы 1–4 (код и тесты) готовы; осталась ручная приёмка автором в Windows и PR.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Черновик сборок:** #459, #460. **Гибка и оформление развёртки в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456. **Гибка (D514):** #455, #454, #453.

## Проверки

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` — чисто;
- `cargo test -p mcadr-drawing -p mcadr-model -p mcadr-mcp` (86 + 236 unit + 285 integration + 20 MCP) и тест `mcadr-view` — все зелёные.
- В `scripts/check.sh` в sandbox-окружении упал только несвязанный тест `mcadr-sketch::text::tests::available_fonts_lists_bundled_fonts_only` (шрифты).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
