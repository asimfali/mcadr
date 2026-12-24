# HANDOFF — текущая задача

> Решения — `architecture/decisions.md`, планы — `status/`.

**Релиз 0.6.4 и ускорение CI (PR `chore/release-cache-key` #436).** `v0.6.4` опубликован (тег на `4693827`). Rust закреплён (D509, #433): `rust-toolchain.toml` `1.101.0` (`rustfmt`, `clippy`), `rust-version = "1.101"` во всех крейтах, CI ставит toolchain через `rustup toolchain install`. Windows 7 в `release.yml` собирается с `RUSTUP_TOOLCHAIN: nightly-2026-12-15` (#434, иначе пин перекрывал nightly и `-Z build-std` падал). CI-ускорение #435 влито: ключ `rust-cache` по секциям `[profile.*]` (`.github/scripts/cargo-profile-hash.py`), `save-if` только `main`, кэш `windows-test-rustc.exe`, `CARGO_INCREMENTAL=0`. #436 переносит тот же ключ в `release.yml` (с префиксом `win7-nightly-2026-12-15-`). Замеры: release PR #432 и main #433 (сброс кэша от версии) — Linux 4:11/5:17, Windows 7:13/7:36; PR #435 (новый ключ, холодный) — 5:48/5:48; релиз `v0.6.4` (старый ключ в `release.yml`) — Windows 28:40, Linux 16:18. План — [status/ci.md](status/ci.md).

## Следующий шаг

- **CI ([план](status/ci.md)):** смержить #436; следующий релиз проверит тёплый dev-кэш в `release.yml`. Осталось из плана: `--locked`/индекс в `lint`, кэш OCP-пакета, обёртка `windows-test-rustc` для Linux, профили тестовых целей и doc-tests, `determinism-check` без пересборки, A/B-медианы.
- **Раскладка DXF ([план](status/dxf-nesting.md)):** этап 2 влит (#430), 32/32 пунктов плана закрыты; приёмка в Windows.
- **Эскиз:** приёмка этапов 1–3 в Windows ([план](status/sketch-usability.md)).
- **UI/UX:** приёмка режима экрана/переходов в Windows, затем UI-команды видов ([план](status/drawing-ui.md)).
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

- `chore/release-cache-key`: `scripts/check.sh` зелёный (YAML/скрипт, Rust-код не менялся); `cargo-profile-hash.py` проверен на LF/CRLF и смене версии.
- `main` (`bcdabfe`): CI зелёный; `v0.6.4` — все три джобы `release.yml` прошли, релиз опубликован.

## Не трогать

Untracked файлы автора: `crates/datum-ops/tests/stamp_spike.rs`, `examples/stamp-leaf.json`, `habr/`. Кэш `status/summary.md` исключён из Git.
