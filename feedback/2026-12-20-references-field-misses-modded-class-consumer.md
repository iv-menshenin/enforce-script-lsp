# `references` по полю теряет использования через типизированный параметр при `modded class` в другом моде

- **Дата**: 2026-12-20
- **Источник**: ревью `Travel.OffRadius` (`OneShotDevaliada`), dayz-reviewer
- **Команда LSP**: `references`
- **Severity**: improvement (средний приоритет; ложный негатив при ревизии радиуса изменений)

## Симптом
`references` по полю `OSD_ObjectiveToComplete.OffRadius` не находит использования в
`OSD_ObjectiveDispatch.c`:
```
lsp_query.py references src/mods/OneShotDevaliada/3_Game/OSD_ObjectiveToComplete.c 34 9 \
  --root /home/devalio/dayz/Work/dayz-devaliada
```
Фактически возвращает 3 ссылки: объявление `OSD_ObjectiveToComplete.c:34:8` и
`OSD_QuestValidator.c:520:13, :520:35`. Пропущены реальные использования:
- `OSD_ObjectiveDispatch.c:48`: `if (data && data.Completed && cond.OffRadius > 0)`
- `OSD_ObjectiveDispatch.c:49`: `effectiveRadius = cond.OffRadius;`

При этом `hover` в этих позициях резолвит поле корректно:
```
lsp_query.py hover src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 48 42 \
  --root /home/devalio/dayz/Work/dayz-devaliada
→ (field) OffRadius: Primitive("float")
```
То же воспроизводится для соседних полей того же класса:
- `OSD_ObjectiveToComplete.Radius` (`:33:8`) — references не включает `OSD_ObjectiveDispatch.c:47`
  (`IsInRange(..., cond.Radius)`);
- `OSD_ObjectiveToComplete.ClassNames` (`:27`) — references не включает `OSD_ObjectiveDispatch.c:40`
  (использование через `cond.ClassNames`).
Для сравнения: `references` на `OSD_ObjectiveData.Completed` (у класса нет `modded class`)
включает `OSD_ObjectiveDispatch.c:48:22`.
`--no-cache` воспроизводит то же поведение.

## Вероятная причина
- В монорепо есть `modded class OSD_ObjectiveToComplete`
  (`src/mods/tR_Custom/tR_Devaliada/3_Game/BanditCamp/DM_BanditCampModel.c:89`) и
  `modded class OSD_ObjectiveDispatch`
  (`tR_Custom/.../4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c:1`).
- Использования поля идут через параметр `cond` в static-методе `Check(PlayerBase, OSD_ObjectiveToComplete cond, ...)`.
  Индексер, видимо, теряет связь поля с базовым объявлением в контексте параметра static-метода
  при наличии `modded class` на класс-владелец в другом моде (или при merged-членах).

## Ожидание
`references` по полю базового класса находит использования через типизированные параметры/поля
(в т.ч. в static-методах), даже если в другом моде есть `modded class` этого же класса или
класса-потребителя.

## Минимальное воспроизведение
- Объявление: `dayz-devaliada/src/mods/OneShotDevaliada/3_Game/OSD_ObjectiveToComplete.c:34`
  (и `:27`, `:33`).
- Пропущенные использования: `src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:40,47,48,49`.
- Модовые override: `tR_Custom/tR_Devaliada/3_Game/BanditCamp/DM_BanditCampModel.c:89`,
  `tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c:1`.

## Повтор 2026-12-20 (фильтры GetObject Quantity/HealthMin)
Воспроизводится и без `modded class`-гипотезы:
- `references src/mods/OneShotDevaliada/3_Game/OSD_ObjectiveToComplete.c 29 8` (поле
  `Quantity`) → 5 ссылок (`self`, `OSD_QuestValidator.c:501,520x2`, `OSD_QuestHUD.c:288`),
  **пропущены** `OSD_ObjectiveDispatch.c:44` (`cond.Quantity`) и `OSD_QuestModule.c:2200`
  (`objective.ToComplete.Quantity`); то же с `--profile server`/`--no-cache`.
- `hover`/`goto` в `OSD_ObjectiveDispatch.c:44:128` резолвят
  `(field) Quantity: Primitive("float")` / `OSD_ObjectiveToComplete.c:29:2`;
  `references` из этой же позиции → `(no references found)`.
- Аналогично старое поле `Count` (`OSD_ObjectiveToComplete.c:28:6`): `references` не включает
  ни одной строки `OSD_ObjectiveDispatch.c` (`:37,:44`), хотя `hover` в `:37:20` даёт
  `(field) Count: int`.
Похоже, `references` не индексирует обращения к полю через параметр функции (`cond.Field` в
static-методе) и через цепочку `objective.ToComplete.Field` в `#ifdef SERVER`-файле; проблема не
только в `modded class` из первой гипотезы.
