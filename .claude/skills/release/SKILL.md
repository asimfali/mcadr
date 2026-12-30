---
name: release
description: Готовит или публикует релиз MCADR. Используй по команде «релиз».
---

Уточни у автора версию в формате `X.Y.Z`, если он её ещё не указал.

## Заметки для тестировщиков

Тело GitHub-релиза собирает `scripts/release-notes.py` из раздела `TESTERS.md`
«Что нового в X.Y.Z»: заголовок со ссылкой на `TESTERS.md` и краткий список
нового под спойлером. Поэтому:

- посмотри последний опубликованный релиз (`gh release view v<prev> --json body -q .body`)
  и пиши раздел в его стиле и объёме;
- держи раздел минимальным: короткие абзацы с жирным заголовком темы,
  без внутренних подробностей кода — они остаются в PR и `HANDOFF.md`
  (ориентир — объём последнего релиза, ~2k символов);
- ссылку на `TESTERS.md` и спойлер вручную не добавляй — их делает скрипт;
- раздел должен быть в `TESTERS.md` на `origin/main` до запуска `release.sh`
  (отдельный PR «Draft release notes for X.Y.Z»).

## Запуск

Из корня репозитория MCADR запусти `bash scripts/release.sh <version>`.
Скрипт готовит PR или публикует релиз после слияния. PR сливает автор.

Base directory for this skill: /home/simanov/develop/mcadr/.claude/skills/release
Relative paths in this skill (e.g., `scripts/...`) are relative to this base directory.
