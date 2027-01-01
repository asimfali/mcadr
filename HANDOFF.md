# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Оптимизация CI (ветка `ci/optimize-linux-test-builds`, `3c78291`, план [status/ci.md](status/ci.md)):**
- Rolling target+Cargo-кэш: `actions/cache` с ключом на `github.sha` и `restore-keys` по профилю/тулчейну; `main` сохраняет свежий снимок, PR восстанавливает последний. Переходный `Swatinem/rust-cache` только засевает первый прогон старым кэшем.
- Обёртка `.github/scripts/test-rustc.rs` общая для Windows и Linux, понижает `opt-level` только тестовых целей ядра (включая `mcadr-trace`); локально `mcadr-ops --no-run`: 136,8 → 66,8 с.
- Linux OCP кэшируется как `--user`-дерево: установка 14 → 1 с, все 98 STEP проходят.
- `scripts/check.sh`: `determinism-check` и STEP read-back параллельны; CLI собирает `cargo test` для `apps/mcadr-cli/tests/cli.rs`, отдельной сборки нет.
- Замер [53132622475](https://github.com/asimfali/mcadr/actions/runs/53132622475) против `main` [53114171153](https://github.com/asimfali/mcadr/actions/runs/53114171153): Linux 236 → 173 с, Windows 360 → 245 с, общий wall-clock 362 → 249 с (**−31%**); тесты зелёные (+1 CLI-тест). Это тёплый прогон без изменений Rust; реальный PR пересоберёт затронутые крейты.
- Хвост: первый `main` после слияния засеется старым кэшем и сохранит новый (~200 с на Windows, только `main`).

## Следующий шаг

- **CI:** собрать 2–3 замера на реальных PR/`main` для медиан; при желании сократить сохранение Windows-кэша (~200 с на `main`), затем doc-tests (~5,8 с) и `lint --offline/--locked`; переходный `Swatinem` можно убрать после обновления main-кэша.
- **ЕСКД:** этапы 3.4–3.5 и 5–6 влиты (#478, #480); следующий — **Этап 6 Шероховатость** ([06-roughness.md](status/ESKD/06-roughness.md)) или остаток Этапа 3.
- **CAM-ядро ([план](status/cam-concept.md)):** этапы 1–2 влиты; ждём ответ из цеха по входу для HSG.
- **Сборки, `PLM` и `RBAC` ([концепция](status/assemblies-concept.md)):** детальная проработка этапа `A1`.

## Влито в `main`

- **ЕСКД 3.4–3.5, размеры и нормоконтроль:** #480. **Этап 5 (гибы, D520):** #478. **Этап 4 (выноски, ТТ, нормоконтроль):** #477. **Требования ядра и D520:** #476. **Автооформление `obt.mpt` и D519:** #475. **Релиз 0.6.6:** #474.

## Проверки

- Полный локальный `scripts/check.sh` зелёный (с фейковым OCP проверен и параллельный STEP-путь; без OCP STEP пропускается). CI-прогоны Linux/Windows зелёные, тестов на 1 больше (интеграционный тест CLI), детерминизм совпадает.

## Не трогать

- Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
