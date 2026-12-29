# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этапы 4–6 плана автообразмеривания гибов и развёртки (`feat/drawing-bends-stage4`, план закрыт 20/20).**
- **Этап 1–3:** влиты в `main` (#464) — секция правил «Автоматизация чертежа», детектор осей симметрии X/Y, анализатор 3D-требований гибов и карта занятости видов.
- **Этап 4:** синтез штатных размеров гибов на 3D-видах (`synthesize_sheet_bend_dimensions` в [automation.rs](crates/mcadr-model/src/drawing/automation.rs)), суффиксы `*`/`**` без пробела в [dimension.rs](crates/mcadr-drawing/src/dimension.rs), антиколлизионная раскладка + post-check `blocked_new_annotation_indices`, исправление симметрии фрагментированных дуг и дублей стенок/габаритов, команды `auto_dimension_bends` / `DrawingEdit::AutoDimensionBends` и кнопка **«Образмерить гибы на видах»** в `mcadr-view`.
- **Этап 5:** автооформление развёртки (`Flat::rotated_90_ccw`, `orient_flat_for_drawing`, `compute_free_flat_zone`, `plan_flat_auto_breaks` — 1 центральный или 2 симметричных разрыва, `plan_flat_auto_layout` — масштаб ЕСКД по короткой стороне + перенос на лист 2), обрезка осей симметрии и линий гибов по разрывам, 7 мм знак развёртки `\u{e001}` выше вида, ТТ (`* Размеры для справок.`) над таблицей гибов, выноски `1`/`2` вне разрыва, кнопка **«Автооформление листа»** / **«Автооформление развёртки»**.
- **Интерактивность развёртки и разрывов:** выделение, перетаскивание, дерево листа и удаление развёртки (`DimensionView::Flat`), а также прямое выделение, перетаскивание левой/правой границы (изменение ширины выреза), `Shift`-сдвиг, двойной клик и `Delete` для `PartBreak` на всех видах.
- **Этап 6:** [drawing_bends_auto.rs](crates/mcadr-model/tests/drawing_bends_auto.rs) (4 эталонных примера + побайтовый детерминизм PDF на 1/4/16 потоках), оконные тесты `egui_kittest::Harness` в [drawing.rs](crates/mcadr-view/src/drawing.rs), Windows-приёмка на `швеллер.mdw`.

## Следующий шаг

- **Автообразмеривание гибов и развёртки ([план](status/drawing-bends-auto.md)):** после слияния PR продолжить ручную проверку на более сложных деталях (наклонные полки, 2 разрыва, трапеция, перенос на лист 2) и дорабатывать по результатам.
- **CAM-ядро ([черновик](status/cam-concept.md)):** получить с производства ответы по чеклисту и 1–2 примера рабочих УП, затем уточнить формат профиля станка и постпроцессора.
- **Сборки, `PLM` и `RBAC` ([архитектура и план](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **UI/UX и чертежи ([план](status/drawing-ui.md)):** завершить ручную проверку оставшихся видов/разрезов на `C:\Users\Simanov\datum-demo\part\views_demo.json`.
- **Умный вид ([план](status/smart-view.md)):** этап 1 (оптимальные точки форматов и настройки поведения, клавиша `A`).
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Архитектура сборок, `.mpt`, `PLM` и `RBAC` (D515–D518):** #462. **Черновик CAM-ядра:** #461. **Черновик сборок:** #459, #460. **Гибка и оформление развёртки в PDF:** #458. **Трассировка подложки:** #457. **Релиз 0.6.5:** #456. **Гибка (D514):** #455, #454, #453.

## Проверки

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` — чисто;
- `cargo test -p mcadr-drawing -p mcadr-model -p mcadr-mcp` (86 + 236 unit + 285 integration + 20 MCP) и тест `mcadr-view` — все зелёные.
- В `scripts/check.sh` в sandbox-окружении упал только несвязанный тест `mcadr-sketch::text::tests::available_fonts_lists_bundled_fonts_only` (шрифты).

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
