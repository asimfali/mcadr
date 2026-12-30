# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Умный вид (`feat/smart-view`, [план](status/smart-view.md)):**
- **Этап 1 (точки форматов и настройки):** `SmartViewInsideMode`, `FormatViewAnchors`, `SmartViewSettings` (дефолты ЕСКД A4–A0, `fit_short_side_with_break`, `planned_view_count`) в [sheet.rs](crates/mcadr-drawing/src/sheet.rs), секция «Умный вид» в [drawing_settings.rs](crates/mcadr-view/src/app/drawing_settings.rs) и [ru.ftl](crates/mcadr-view/locales/ru.ftl).
- **Этап 2 (решатель `Space`):** детерминированные `base_view_candidates` / `derived_view_candidates` в [smart_view.rs](crates/mcadr-model/src/drawing/smart_view.rs) (5 unit-тестов).
- **Этап 3 (автомат `A`):** `Act::DrawingSmartView` (`A`, `Context::Drawing`), сужение `Act::Pattern` до `Context::ModelOrSketch`, панель «Параметры вида», ортогональная привязка проекций, живой контур превью, авторазрыв, HUD, цепочка, `Esc`/Undo в [smart_view.rs](crates/mcadr-view/src/drawing/smart_view.rs).
- **Этап 4:** 8 `egui_kittest` тестов (вкл. детерминизм PDF 1/4/16 потоков и `sheet_panel_tabs.json`), ручная приёмка в Windows пройдена, открыт PR.

## Следующий шаг

- **Автооформление гибов (`obt.mpt` и следующие детали):** разобрать оставшиеся нюансы на `obt.mpt` (уточнение квадранта угла `95°41'4"**`, привязка верхней полки `13,43**`) и перейти к следующим деталям/правилам (отверстия и т.д.).
- **CAM-ядро ([концепция и план](status/cam-concept.md), ветка `feat/cam-stage1`):** реализованы Этапы 1 и 2 — `crates/mcadr-cam` (CAM IR, профили `amada-lcg3015aj-2kwt.json` и `hsg-cypcut.json`, умные врезки, подетальный безопасный общий рез с лимитом кластера, авто-микроперемычки `tip-up`, переезды `FrogLeap`, `validate_toolpath`, `dry_run`, постпроцессор `Amada .NC`), CLI `mcadr cam`, оверлей `CAM Dry Run` в `nest_preview.rs`, 12 тестов (вкл. C4). Ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md), ветка `feat/smart-view`):** этапы 1–4 (код и тесты) готовы; осталась ручная приёмка автором в Windows и PR.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **CAM-ядро этапы 1–2:** #467. **Автооформление гибов и листа в один клик:** #464–#466. **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Гибка и развёртка в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456.

## Проверки

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` — чисто;
- `cargo test -p mcadr-drawing -p mcadr-model -p mcadr-mcp` (86 + 236 unit + 285 integration + 20 MCP) и тест `mcadr-view` — все зелёные.
- В `scripts/check.sh` в sandbox-окружении упал только несвязанный тест `mcadr-sketch::text::tests::available_fonts_lists_bundled_fonts_only` (шрифты).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
