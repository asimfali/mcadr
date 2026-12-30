# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Инлайн-редактор основной надписи и метаданные документов (`feat/title-block-editor`, [план](status/title-block-editor.md)):**
- **Этапы 1–2 (`mcadr-model`):** `properties` в `File`/`Doc`, `Level` (с наследованием и `Option<String>`), `DrawingFile` + `title_block_source`; резолвер каскада с provenance (`PropertyOrigin`: проект → вычисляемые `mass`/`material`/`sheet.thickness` → модель → исполнение → авто листа → чертёж → лист) и write-back в [properties.rs](crates/mcadr-model/src/drawing/properties.rs), команды `query_document_properties`/`edit_document_properties` в [session.rs](crates/mcadr-model/src/session.rs), `apply_title_block_edit` в [document.rs](crates/mcadr-model/src/drawing/document.rs).
- **Этап 3 (`mcadr-drawing`):** `TitleCellOverride`, `apply_title_block_overrides`, `layout_sheet_with_overrides` в [sheet.rs](crates/mcadr-drawing/src/sheet.rs) (90 тестов).
- **Этап 4 (`mcadr-view`):** «вход в надпись» двойным кликом (зум + приглушение листа, возврат камеры), компактный верхний тулбар (высота ГОСТ, наклон, жирный, выравнивание, быстрые спецсимволы + `SPECIAL_SYMBOLS`, дробь `[ | ]`, `DRAWING_FIELDS`, источник/цель записи, «↺ Наследовать», `Ctrl+Enter`/`Esc`), инлайн-сетка `TextEdit` + `Tab` в [title_block_editor.rs](crates/mcadr-view/src/drawing/title_block_editor.rs), 4 `egui_kittest` теста, локализация `ru.ftl`.
- **Приёмка:** ручная приёмка автором в Windows пройдена, открыт PR.

## Следующий шаг

- **Табличный редактор связанных свойств `Alt+C` ([план](status/linked-properties-editor.md)):** следующий этап поверх слоя метаданных из `title-block-editor.md`.

- **Автооформление гибов (`obt.mpt` и следующие детали):** разобрать оставшиеся нюансы на `obt.mpt` (уточнение квадранта угла `95°41'4"**`, привязка верхней полки `13,43**`) и перейти к следующим деталям/правилам (отверстия и т.д.).
- **CAM-ядро ([концепция и план](status/cam-concept.md), ветка `feat/cam-stage1`):** реализованы Этапы 1 и 2 — `crates/mcadr-cam` (CAM IR, профили `amada-lcg3015aj-2kwt.json` и `hsg-cypcut.json`, умные врезки, подетальный безопасный общий рез с лимитом кластера, авто-микроперемычки `tip-up`, переезды `FrogLeap`, `validate_toolpath`, `dry_run`, постпроцессор `Amada .NC`), CLI `mcadr cam`, оверлей `CAM Dry Run` в `nest_preview.rs`, 12 тестов (вкл. C4). Ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md), ветка `feat/smart-view`):** этапы 1–4 (код и тесты) готовы; осталась ручная приёмка автором в Windows и PR.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Планы основной надписи и `Alt+C`:** #469. **Умный вид (`A`):** #468. **CAM-ядро этапы 1–2:** #467. **Автооформление гибов и листа в один клик:** #464–#466. **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Гибка и развёртка в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456.

## Проверки

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` — чисто;
- `cargo test -p mcadr-drawing -p mcadr-model -p mcadr-mcp` (86 + 236 unit + 285 integration + 20 MCP) и тест `mcadr-view` — все зелёные.
- В `scripts/check.sh` в sandbox-окружении упал только несвязанный тест `mcadr-sketch::text::tests::available_fonts_lists_bundled_fonts_only` (шрифты).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
