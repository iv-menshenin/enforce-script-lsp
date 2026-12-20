# diagnostics: ложный `Incompatible parameter 'to'` на `Class.CastTo(typedVar, obj)`

- **Дата**: 2026-12-20
- **Источник**: ревью/разработка `dayz-devaliada` (`tR_Custom`, BanditCamp), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics` (`--profile server`), `hover`
- **Severity**: false positive (ERROR на валидном идиоме Enforce)

## Симптом
`diagnostics` по `dayz-devaliada/src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/DM_BanditCampManager.c`
(профиль `server`, файл целиком под `#ifdef SERVER`):
```
ERROR   582: Incompatible parameter 'to' (expected 'Class', got 'eAIBase') at line 582
```
Код (`DM_BanditCampManager.c:581-582`, метод `SpawnCampBot`):
```c
eAIBase ai;
if (!Class.CastTo(ai, obj))
```
`hover` на `Class.CastTo` (строка 582, колонка 14):
`(method) CastTo(out Class to, Class from): Primitive("bool")`.

## Ожидание
`Class.CastTo(typedVar, expr)` — штатный идиом DayZ EnforceScript: компилятор принимает
out-переменную любого типа-наследника `Class`/`Managed` (каст in-place, возвращает `bool`).
Ложный ERROR не должен выдаваться:
- первый параметр (`out to`) — принимать типы-наследники `Class`/`Managed` (фактически любые
  классы/примитивные обёртки-классы), а не только ровно `Class`;
- `from` — также принимать любой тип-наследник (у нас `Object obj`).

Проверить по ванили: `DayZ Projects/scripts/3_game/dayzgame.c:373,730-737`
(`Class.CastTo(m_TextWidgetTitle, m_WidgetRoot.FindAnyWidget(...))`, где поле —
`TextWidget`, и т.п.) — компилятор ошибок не даёт. Аналогично в `tR_Custom`/`OneShotDevaliada`
паттерн используется повсеместно (`Class.CastTo(ai, obj)`, `Class.CastTo(ent, obj)` и т.д.).

## Минимальное воспроизведение
- `python3 /opt/enf-lsp/lsp_query.py diagnostics src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/DM_BanditCampManager.c --root /home/devalio/dayz/Work/dayz-devaliada --profile server`
  → 1 error на `:582` (`Incompatible parameter 'to' (expected 'Class', got 'eAIBase')`);
  новых строк правки (`:826-831`, `DespawnReset`) нет в ошибках.
- `hover ... DM_BanditCampManager.c 582 14 --profile server` → `CastTo(out Class to, Class from)`.
- Воспроизводится на `HEAD`-версии файла (не связано с текущей правкой; строка 582 не менялась).

## Заметки
- Не дубль: в `index.md` упоминался `CastTo` только в контексте implicit root `Class`/`Cast`-цепочек
  (`undefined-field-not-caught`), отдельного фидбэка по out-параметру не было.
- Смежное: LSP уже умеет ловить несовместимые аргументы (`Incompatible parameter`), поэтому
  для `CastTo` стоит либо спец-кейс сигнатуры (wildcard/derived-from-`Class` для `to`/`from`),
  либо общее правило: `out`-параметр принимает наследников объявленного типа.
