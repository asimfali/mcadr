# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Оптимизация CI (ветка `ci/optimize-linux-test-builds`, `3910384`, план [status/ci.md](status/ci.md)):**
- Обёртка `.github/scripts/test-rustc.rs` общая для Windows и Linux, понижает `opt-level` только тестовых целей крейтов ядра (включая `mcadr-trace`); локально `mcadr-ops --no-run`: 136,8 → 66,8 с.
- Linux OCP кэшируется как `--user`-дерево (`~/.local/lib/python*`, `~/.local/bin`): установка 14 → 1 с при попадании, все 98 STEP проходят.
- `scripts/check.sh`: `determinism-check` и STEP read-back идут параллельно от одного бинаря; CLI не пересобирается после тестов — его собирает `cargo test` для нового `apps/mcadr-cli/tests/cli.rs` (Windows: разрыв тесты → determinism 29,1 → 6,6 с).
- Прогоны GitHub: ветка зелёная (последний [53121760924](https://github.com/asimfali/mcadr/actions/runs/53121760924), `main` [53114171153](https://github.com/asimfali/mcadr/actions/runs/53114171153)). Шум Windows-раннеров больше выигрыша; медианы и цель 20–30% ещё не зафиксированы. Детали и чекбоксы — в `status/ci.md`.
- Не сделано в этой ветке: обновление target-кэша workspace на `main` (текущий ключ `rust-cache` неизменен, свежие workspace-артефакты не сохраняются), `lint --offline/--locked`, doc-tests (~5,8 с Windows).

## Следующий шаг

- **CI:** решить, останавливаться ли на текущем выигрыше (~10 с Linux, ~23 с Windows на пересборке CLI и OCP) или продолжить: прежде всего ключ target-кэша на коммит с `restore-keys` вместо неизменного `rust-cache`, затем doc-tests и `lint`.
- **ЕСКД:** этапы 3.4–3.5 и 5–6 влиты (#478, #480); следующий — **Этап 6 Шероховатость** ([06-roughness.md](status/ESKD/06-roughness.md)) или остаток Этапа 3.
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по входу для HSG.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1`.

## Влито в `main`

- **ЕСКД 3.4–3.5, размеры и нормоконтроль:** #480. **Этап 5 (гибы, D520):** #478. **Этап 4 (выноски, ТТ, нормоконтроль):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474.

## Проверки

- Полный локальный `scripts/check.sh` зелёный (с фейковым OCP проверен и параллельный STEP-путь; без OCP STEP пропускается). CI-прогоны Linux/Windows зелёные, тестов на 1 больше (интеграционный тест CLI), детерминизм совпадает.

## Не трогать

- Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
