# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Этап 4 ЕСКД — выноски, надписи, ТТ, нормоконтроль и интерактивность на листе ([план](status/ESKD/04-leaders.md), D502/D520, ветка `feat/eskd-stage4-leaders`):**
- **Ядро выносок (`mcadr-drawing`):** `LeaderCallout` (`leader.rs`), окончания ГОСТ 2.316 (`Arrow`/`Dot`/`None`), правило угла >30°/45° (D410), компактная полка, несколько указателей, многострочный текст над/под полкой, `Note`/`Position`, обход препятствий `layout_avoiding_obstacles` и общий точный предикат `segments_intersect_exact`; второй ряд `note_below` для размеров (`below_note_texts`).
- **Настройки в обеих вкладках (`sheet.rs`, `drawing_settings.rs`):** расширен `LeaderStyle` (`contour_ending`, `surface_ending`, `below_text_gap_mm`, `line_spacing_factor`, `position_text_scale`) и добавлена секция `AutomationLeaders` в `DrawingAutomationSettings` (5 правил выносок/ТТ) с наследованием СТП.
- **Модель, ТТ и нормоконтроль (`mcadr-model`):** `DrawingAnnotation::Leader` (`Contour`/`Surface`/`Point`, потеря привязки, `add_leader`, `DrawingEdit::AddLeader`), word-wrap и перенос колонок ТТ (`layout_technical_requirements_detailed`, `tech_req_rects`), детерминированный нормоконтроль `analyze_leaders_and_tt_normcontrol` (`*`/`**`, буквенные ссылки, пересечения) + команда `check_drawing_normcontrol`.
- **Интерфейс и интерактивность D520 (`mcadr-view`):** переключатель «Режим выбора» (`All/Views/Dimensions/Leaders/Tables`) в верхней панели, узлы листа в дереве с синхронным выделением, приоритет аннотаций над видом в `All`, выделение перед перетаскиванием, `Del` (Undo/Redo), непрерывный цикл выносок (`L` — выноска, `N` — доп. указатель, живая линия после 1-го клика), общий компактный 2-рядный `TwoRowInlineEditor` (`Tab`, `Enter`, `Shift+Enter`, `Esc`, тёмная/светлая тема) для выносок и размеров, инлайн-редактор ТТ по месту на листе.
- **Приёмка:** принято автором в Windows, открыт PR по ветке `feat/eskd-stage4-leaders`.

## Следующий шаг

- **ЕСКД ([план](status/ESKD/README.md)):** после слияния PR этапа 4 перейти к следующему этапу через концепцию ядра чертежа и D520 — **3.3 Координатная и сводная таблицы** ([03-groups.md](status/ESKD/03-groups.md)) либо **Этап 5/6** ([05-bends.md](status/ESKD/05-bends.md), [06-roughness.md](status/ESKD/06-roughness.md)).
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по открытому входу для HSG (`.lxd` / `.nc` / `.dxf`) для Этапа 3.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1` перед стартом реализации.
- **CI ([план](status/ci.md)):** `--locked`/индекс в `lint`, кэш OCP, обёртка `windows-test-rustc` для Linux, A/B-медианы.

## Влито в `main`

- **Требования ядра чертежа и интерактивности D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474. **Редактор связанных свойств `Alt+C`:** #471. **Инлайн-редактор основной надписи:** #470. **Умный вид (`A`):** #468. **CAM-ядро этапы 1–2:** #467. **Автооформление гибов:** #464–#466.

## Проверки

- Полный `bash scripts/check.sh` зелёный (fmt, clippy `-D warnings`, все тесты workspace, `determinism-check tests/models`; STEP read-back пропущен — OCP не установлен).
- Ручная приёмка в Windows пройдена автором.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
