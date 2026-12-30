# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Табличный редактор связанных свойств `Alt+C` (`feat/linked-properties-editor`, [план](status/linked-properties-editor.md)):**
- **Этапы 1–2 (`mcadr-model`):** сборщик связанных документов (`Drawing`, `ActiveModel`, `Folder` с фильтром исключений `property_exclude_dirs`), профили колонок (`ЕСКД (основной)`, `ЕСКД (краткий)` + пользовательские `property_profiles` из `mcadr-project.json`), валидатор (`DuplicateDesignation`, `MissingRequired`, `MissingDrawing`), атомарная пакетная запись `apply_property_table_batch`, экспорт CSV/TSV и команды `query_linked_properties` / `apply_linked_properties` в [linked_properties.rs](crates/mcadr-model/src/drawing/linked_properties.rs) и [session.rs](crates/mcadr-model/src/session.rs).
- **Этап 3 (`mcadr-view`):** действие `Act::LinkedProperties` (`Alt+C`, `Context::Anywhere`) в [actions.rs](crates/mcadr-view/src/actions.rs), табличное окно [linked_properties.rs](crates/mcadr-view/src/app/linked_properties.rs) (выбор области, профили, поиск/фильтр, сортировка, цветовая индикация источника/правок/дубликатов, выделение диапазонов, `Ctrl+C`/`Ctrl+V` TSV, массовое заполнение, «↺ Наследовать», переход к модели/чертежу, пакетное применение и обновление открытых чертежей), локализация `ru.ftl` и `i18n.rs`.
- **Нумерация чертежей и сборок (`numbering.rs`, отдельная вкладка «Нумерация» в настройках + панель в `Alt+C`):** режимы «Децимальная (на изделие)» (`КЭВ-П3112W.00.000` / `01.010` / `00.006` / `-01`) и «Сквозная по заводу» (`СБ`), настраиваемые цвета строк главной сборки / сборки / детали, живая перекраска таблицы, сохранение в `mcadr-project.json`.
- **Приёмка:** ручная приёмка автором в Windows пройдена, открыт PR.

## Следующий шаг

- **Автооформление гибов (`obt.mpt` и следующие детали):** разобрать оставшиеся нюансы на `obt.mpt` (уточнение квадранта угла `95°41'4"**`, привязка верхней полки `13,43**`) и перейти к следующим деталям/правилам (отверстия и т.д.).
- **CAM-ядро ([концепция и план](status/cam-concept.md), ветка `feat/cam-stage1`):** реализованы Этапы 1 и 2 — `crates/mcadr-cam` (CAM IR, профили `amada-lcg3015aj-2kwt.json` и `hsg-cypcut.json`, умные врезки, подетальный безопасный общий рез с лимитом кластера, авто-микроперемычки `tip-up`, переезды `FrogLeap`, `validate_toolpath`, `dry_run`, постпроцессор `Amada .NC`), CLI `mcadr cam`, оверлей `CAM Dry Run` в `nest_preview.rs`, 12 тестов (вкл. C4). Ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md), ветка `feat/smart-view`):** этапы 1–4 (код и тесты) готовы; осталась ручная приёмка автором в Windows и PR.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Инлайн-редактор основной надписи и метаданные документов:** #470. **Планы основной надписи и `Alt+C`:** #469. **Умный вид (`A`):** #468. **CAM-ядро этапы 1–2:** #467. **Автооформление гибов и листа в один клик:** #464–#466. **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Гибка и развёртка в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456.

## Проверки

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` — чисто;
- `cargo test -p mcadr-drawing -p mcadr-model -p mcadr-mcp` (86 + 236 unit + 285 integration + 20 MCP) и тест `mcadr-view` — все зелёные.
- В `scripts/check.sh` в sandbox-окружении упал только несвязанный тест `mcadr-sketch::text::tests::available_fonts_lists_bundled_fonts_only` (шрифты).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
