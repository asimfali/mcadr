# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этапы 1–3 плана автообразмеривания гибов и развёртки (`feat/drawing-automation-settings`).**
- **Этап 1:** секция правил **«Автоматизация чертежа»** (`StandardTemplate::automation: DrawingAutomationSettings`, DRY поверх `view_gap_mm`, `part_break`, `StandardProvenance`, `RuleGrid`) в `mcadr-drawing` и `mcadr-view` (`ru.ftl`, тесты).
- **Этап 2:** единый детерминированный детектор осей симметрии X/Y (`SymmetryAxes`, `detect_symmetry_axes` / `detect_flat_symmetry_axes`) для 3D-видов и развёртки в `mcadr-model` с учётом `template.automation`, обрезкой по `PartBreak`/`crop`/`local_sections` и подавлением дубля креста отверстий на оси.
- **Этап 3:** модуль [drawing/automation.rs](crates/mcadr-model/src/drawing/automation.rs) — детерминированный решатель-анализатор поверх 3D-топологии (`TopoId`):
  - `extract_sheet_requirements` (пары коаксиальных цилиндров гибов, полки, углы, радиусы, толщина листа, габариты);
  - `evaluate_view_suitability` (ось гиба ⊥ плоскости вида, истинная величина, видимость опор);
  - `analyze_existing_coverage` (глобальный учёт ручных/авто размеров по всем видам, симметрия, запрет дублей);
  - `ViewOccupancyMap` + `pick_best_view_and_side` + `analyze_sheet_bends` (свободные коридоры по 4 сторонам, ярусы, перенос на менее загруженный вид).

## Следующий шаг

- **Автообразмеривание гибов и развёртки ([план](status/drawing-bends-auto.md)):** Этап 4 — генерация штатных размеров гибов на 3D-видах по плану `analyze_sheet_bends` + команда UI и MCP.
- **CAM-ядро ([черновик](status/cam-concept.md)):** получить с производства ответы по чеклисту и 1–2 примера рабочих УП, затем уточнить формат профиля станка и постпроцессора.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Черновик сборок:** #459, #460. **Гибка и оформление развёртки в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456. **Гибка (D514):** #455, #454, #453.

## Проверки

- Только документация (`.md`), проверки кода не требуются.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
